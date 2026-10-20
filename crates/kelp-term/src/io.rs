// Adapted from alacritty_terminal 0.26.0 (src/event_loop.rs).
// Copyright Alacritty contributors. Licensed under the Apache License, Version 2.0;
// see pty/LICENSE-APACHE. Modified for Kelp; changes are marked "Kelp:".

//! 每个 tab 一个的 PTY I/O 线程（设计草案 §1.2–§1.5）。
//!
//! 一个线程用 poll 同时等 PTY 可读、可写、子进程退出和主线程消息。读到的字节在
//! [`FairMutex`] 里交给 [`PtyHandler`] 解析：每次持锁最多解析 [`MAX_LOCKED_READ`] 字节，
//! 主线程走公平锁插队取快照。
//!
//! Kelp: 和上游的区别：
//! - 不绑定 alacritty 的 `Term`，内核通过 [`PtyHandler`] 接入；
//! - 内核的应答（DA、DECRQM、`OSC 7501;?` 等）在本线程直接写回 PTY，不绕主线程；
//! - 解析产生的事件放锁之后再一次性交给 [`PtyListener`]；
//! - 同步输出超时按截止时间判断，不靠"poll 返回空"推断；
//! - 线程结束时 `Pty` 在本线程 drop，不通过 `JoinHandle` 交还给调用方。

use std::borrow::Cow;
use std::collections::VecDeque;
use std::io::{self, ErrorKind, Read, Write};
use std::num::NonZeroUsize;
use std::process::ExitStatus;
use std::sync::Arc;
use std::sync::mpsc::{self, Receiver, Sender};
use std::thread::JoinHandle;
use std::time::Instant;

use log::error;
use polling::{Event as PollingEvent, Events, PollMode, Poller};

use crate::pty::{self, EventedPty, OnResize, PtySize};
use crate::sync::FairMutex;

/// 积压超过这个量时，PTY 线程不再礼让，强制加锁解析。
pub(crate) const READ_BUFFER_SIZE: usize = 0x10_0000;

/// 每次持锁最多解析的字节数，之后放锁让主线程有机会取快照。
const MAX_LOCKED_READ: usize = u16::MAX as usize;

/// PTY 线程这一侧对内核的要求。kelp-core 的 `TerminalCore` 定下来后由它实现。
pub trait PtyHandler: Send + 'static {
    type Event: Send + 'static;

    /// 在锁内调用。解析 `bytes`，需要回给 PTY 的应答追加到 `replies`。
    /// 返回值表示可见内容是否变化（同步输出期间应返回 `false`）。
    fn advance(&mut self, bytes: &[u8], replies: &mut Vec<u8>) -> bool;

    /// DEC 2026 同步输出的截止时间。
    fn sync_deadline(&self) -> Option<Instant> {
        None
    }

    /// 截止时间到了还没收到结束序列，强制结束同步。
    fn sync_timeout(&mut self) {}

    /// 取走解析时产生的事件（标题、BEL、OSC 52、OSC 7501 等）。
    fn drain_events(&mut self, _out: &mut Vec<Self::Event>) {}
}

/// PTY 线程通知主线程用。实现方负责合并重复的 `wakeup`（设计草案 §1.3）。
pub trait PtyListener<E>: Send + 'static {
    /// 有新内容可以画了。
    fn wakeup(&self);

    /// 一批内核事件，已经放锁。
    fn events(&self, events: Vec<E>);

    /// 子进程退出。之后线程会结束。
    fn child_exit(&self, status: Option<ExitStatus>);
}

/// 主线程发给 PTY 线程的消息。
#[derive(Debug)]
pub enum PtyMsg {
    /// 已经编码好的字节：按键、粘贴、IME 提交等。
    Input(Cow<'static, [u8]>),
    Resize(PtySize),
    Shutdown,
}

/// 往 PTY 线程发消息，顺便唤醒它的 poll。
#[derive(Clone)]
pub struct PtySender {
    sender: Sender<PtyMsg>,
    poller: Arc<Poller>,
}

impl PtySender {
    pub fn send(&self, msg: PtyMsg) -> io::Result<()> {
        // 发 0 字节会让终端卡住（上游注释）。
        if matches!(&msg, PtyMsg::Input(bytes) if bytes.is_empty()) {
            return Ok(());
        }
        self.sender
            .send(msg)
            .map_err(|_| io::Error::new(ErrorKind::BrokenPipe, "PTY thread has exited"))?;
        self.poller.notify()
    }
}

/// 启动 PTY 线程。`pty` 的所有权交给新线程，在那里 drop。
pub fn spawn<T, H, L>(
    pty: T,
    handler: Arc<FairMutex<H>>,
    listener: L,
    drain_on_exit: bool,
) -> io::Result<(PtySender, JoinHandle<()>)>
where
    T: EventedPty + OnResize + Send + 'static,
    H: PtyHandler,
    L: PtyListener<H::Event>,
{
    let poll = Arc::new(Poller::new()?);
    let (tx, rx) = mpsc::channel();
    let sender = PtySender {
        sender: tx,
        poller: poll.clone(),
    };
    let io = PtyIo {
        poll,
        pty,
        rx,
        handler,
        listener,
        drain_on_exit,
    };
    let handle = spawn_named("kelp-pty-io", move || io.run());
    Ok((sender, handle))
}

pub(crate) fn spawn_named<F, T>(name: &str, f: F) -> JoinHandle<T>
where
    F: FnOnce() -> T + Send + 'static,
    T: Send + 'static,
{
    std::thread::Builder::new()
        .name(name.into())
        .spawn(f)
        .expect("thread spawn works")
}

struct PtyIo<T, H, L> {
    poll: Arc<Poller>,
    pty: T,
    rx: Receiver<PtyMsg>,
    handler: Arc<FairMutex<H>>,
    listener: L,
    drain_on_exit: bool,
}

impl<T, H, L> PtyIo<T, H, L>
where
    T: EventedPty + OnResize + Send + 'static,
    H: PtyHandler,
    L: PtyListener<H::Event>,
{
    fn run(mut self) {
        let mut state = State::default();
        let mut buf = vec![0u8; READ_BUFFER_SIZE];

        let poll_opts = PollMode::Level;
        let mut interest = PollingEvent::readable(0);

        if let Err(err) = unsafe { self.pty.register(&self.poll, interest, poll_opts) } {
            error!("PTY registration error: {err}");
            return;
        }

        let mut events = Events::with_capacity(NonZeroUsize::new(1024).unwrap());

        'event_loop: loop {
            let timeout = state
                .sync_deadline
                .map(|deadline| deadline.saturating_duration_since(Instant::now()));

            events.clear();
            if let Err(err) = self.poll.wait(&mut events, timeout) {
                match err.kind() {
                    ErrorKind::Interrupted => continue,
                    _ => {
                        error!("PTY polling error: {err}");
                        break 'event_loop;
                    }
                }
            }

            // Kelp: 按截止时间判断同步输出超时。主线程的 `notify()` 也会让 poll 返回空事件，
            // 不能拿"没有事件"当作超时。
            if state.sync_deadline.is_some_and(|d| Instant::now() >= d) {
                let mut handler = self.handler.lock();
                handler.sync_timeout();
                state.sync_deadline = handler.sync_deadline();
                drop(handler);
                self.listener.wakeup();
            }

            if !self.drain_recv_channel(&mut state) {
                break;
            }

            for event in events.iter() {
                match event.key {
                    pty::PTY_CHILD_EVENT_TOKEN => {
                        if let Some(pty::ChildEvent::Exited(status)) = self.pty.next_child_event() {
                            if self.drain_on_exit {
                                let _ = self.pty_read(&mut state, &mut buf);
                            }
                            self.listener.child_exit(status);
                            break 'event_loop;
                        }
                    }

                    pty::PTY_READ_WRITE_TOKEN => {
                        if event.is_interrupt() {
                            // 不对已经关掉的 PTY 做 I/O。
                            continue;
                        }

                        if event.readable
                            && let Err(err) = self.pty_read(&mut state, &mut buf)
                        {
                            // Linux 上子进程挂断后读 master 会报 EIO，等随后的退出事件就行。
                            #[cfg(target_os = "linux")]
                            if err.raw_os_error() == Some(libc::EIO) {
                                continue;
                            }

                            error!("Error reading from PTY: {err}");
                            break 'event_loop;
                        }

                        if event.writable
                            && let Err(err) = self.pty_write(&mut state)
                        {
                            error!("Error writing to PTY: {err}");
                            break 'event_loop;
                        }
                    }
                    _ => (),
                }
            }

            // 有待写数据时才关注可写事件。
            let needs_write = state.needs_write();
            if needs_write != interest.writable {
                interest.writable = needs_write;
                if let Err(err) = self.pty.reregister(&self.poll, interest, poll_opts) {
                    error!("PTY re-registration error: {err}");
                    break;
                }
            }
        }

        let _ = self.pty.deregister(&self.poll);

        // Kelp: `Pty` 的 drop 会发 SIGHUP 并阻塞 wait 子进程，必须留在本线程完成，
        // 所以这里显式 drop，而不是像上游那样把它通过 JoinHandle 交还给调用方。
        drop(self.pty);
    }

    /// 返回 `false` 表示收到了 `Shutdown`。
    fn drain_recv_channel(&mut self, state: &mut State) -> bool {
        while let Ok(msg) = self.rx.try_recv() {
            match msg {
                PtyMsg::Input(input) => state.write_list.push_back(input),
                PtyMsg::Resize(size) => self.pty.on_resize(size),
                PtyMsg::Shutdown => return false,
            }
        }
        true
    }

    fn pty_read(&mut self, state: &mut State, buf: &mut [u8]) -> io::Result<()> {
        let mut unprocessed = 0;
        let mut processed = 0;
        let mut damaged = false;
        let mut replies = Vec::new();
        let mut core_events = Vec::new();

        {
            // 先占住下一次加锁的机会，主线程这时要锁会排在我们后面。
            let _lease = self.handler.lease();
            let mut handler = None;

            loop {
                match self.pty.reader().read(&mut buf[unprocessed..]) {
                    // Windows 和 macOS 上没有更多数据时会读到 0。
                    Ok(0) if unprocessed == 0 => break,
                    Ok(got) => unprocessed += got,
                    Err(err) => match err.kind() {
                        ErrorKind::Interrupted | ErrorKind::WouldBlock => {
                            if unprocessed == 0 {
                                break;
                            }
                        }
                        _ => return Err(err),
                    },
                }

                let handler = match &mut handler {
                    Some(handler) => handler,
                    None => handler.insert(match self.handler.try_lock_unfair() {
                        // 积压到上限了，强制加锁。
                        None if unprocessed >= READ_BUFFER_SIZE => self.handler.lock_unfair(),
                        None => continue,
                        Some(handler) => handler,
                    }),
                };

                damaged |= handler.advance(&buf[..unprocessed], &mut replies);

                processed += unprocessed;
                unprocessed = 0;

                if processed >= MAX_LOCKED_READ {
                    break;
                }
            }

            if let Some(handler) = &mut handler {
                state.sync_deadline = handler.sync_deadline();
                handler.drain_events(&mut core_events);
            }
        }

        // 以下都在放锁之后。
        if !replies.is_empty() {
            state.write_list.push_back(Cow::Owned(replies));
        }
        if !core_events.is_empty() {
            self.listener.events(core_events);
        }
        if damaged {
            self.listener.wakeup();
        }

        Ok(())
    }

    fn pty_write(&mut self, state: &mut State) -> io::Result<()> {
        state.ensure_next();

        'write_many: while let Some(mut current) = state.take_current() {
            'write_one: loop {
                match self.pty.writer().write(current.remaining_bytes()) {
                    Ok(0) => {
                        state.set_current(Some(current));
                        break 'write_many;
                    }
                    Ok(n) => {
                        current.advance(n);
                        if current.finished() {
                            state.goto_next();
                            break 'write_one;
                        }
                    }
                    Err(err) => {
                        state.set_current(Some(current));
                        match err.kind() {
                            ErrorKind::Interrupted | ErrorKind::WouldBlock => break 'write_many,
                            _ => return Err(err),
                        }
                    }
                }
            }
        }

        Ok(())
    }
}

/// 记录一块待写数据写到了哪里。
struct Writing {
    source: Cow<'static, [u8]>,
    written: usize,
}

impl Writing {
    fn new(source: Cow<'static, [u8]>) -> Writing {
        Writing { source, written: 0 }
    }

    fn advance(&mut self, n: usize) {
        self.written += n;
    }

    fn remaining_bytes(&self) -> &[u8] {
        &self.source[self.written..]
    }

    fn finished(&self) -> bool {
        self.written >= self.source.len()
    }
}

#[derive(Default)]
struct State {
    write_list: VecDeque<Cow<'static, [u8]>>,
    writing: Option<Writing>,
    /// Kelp: 内核最近一次报告的同步输出截止时间，在持锁时更新。
    sync_deadline: Option<Instant>,
}

impl State {
    fn ensure_next(&mut self) {
        if self.writing.is_none() {
            self.goto_next();
        }
    }

    fn goto_next(&mut self) {
        self.writing = self.write_list.pop_front().map(Writing::new);
    }

    fn take_current(&mut self) -> Option<Writing> {
        self.writing.take()
    }

    fn needs_write(&self) -> bool {
        self.writing.is_some() || !self.write_list.is_empty()
    }

    fn set_current(&mut self, new: Option<Writing>) {
        self.writing = new;
    }
}
