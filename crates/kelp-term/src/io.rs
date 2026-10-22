// Adapted from alacritty_terminal 0.26.0 (src/event_loop.rs).
// Copyright Alacritty contributors. Licensed under the Apache License, Version 2.0;
// see pty/LICENSE-APACHE. Modified for Kelp; changes are marked "Kelp:".

//! 每个 tab 一个的 PTY I/O 线程（设计草案 §1.2–§1.5）。
//!
//! 一个线程用 poll 同时等 PTY 可读、可写、子进程退出和主线程消息。读到的字节在
//! [`FairMutex`] 里交给内核解析：每次持锁最多解析 [`MAX_LOCKED_READ`] 字节，
//! 主线程走公平锁插队取快照（锁的约定见 [`TerminalCore`] 的文档）。
//!
//! Kelp: 和上游的区别：
//! - 不绑定 alacritty 的 `Term`，内核通过 [`PtyHandler`]（[`TerminalCore`] 的子集）接入；
//! - 内核的应答（DA、DECRQM、`OSC 7501;?` 等）在本线程直接写回 PTY，不绕主线程；
//! - 解析产生的事件放锁之后再一次性交给 [`PtyListener`]；
//! - 定时器（DEC 2026 超时等）按 `tick` 返回的时间判断，不靠"poll 返回空"推断；
//! - 线程结束时 `Pty` 在本线程 drop，不通过 `JoinHandle` 交还给调用方；drop 之前先放掉内核
//!   和 listener（子进程不理挂断时 drop 可能一直不返回）；
//! - feature `lock-stats` 下记录每次持有内核锁的时长、CPU 时间和字节数（见 `lock_stats`），
//!   不开时这部分代码不编译。

use std::borrow::Cow;
use std::collections::VecDeque;
use std::io::{self, ErrorKind, Read, Write};
use std::num::NonZeroUsize;
use std::process::ExitStatus;
use std::sync::Arc;
use std::sync::mpsc::{self, Receiver, Sender};
use std::thread::JoinHandle;
use std::time::Instant;

use kelp_core::{TermEvent, TerminalCore};
use log::error;
use polling::{Event as PollingEvent, Events, PollMode, Poller};

use crate::pty::{self, EventedPty, OnResize, PtySize};
use crate::sync::FairMutex;

/// 积压超过这个量时，PTY 线程不再礼让，强制加锁解析。
pub(crate) const READ_BUFFER_SIZE: usize = 0x10_0000;

/// 每次持锁最多解析的字节数，之后放锁让主线程有机会取快照。
const MAX_LOCKED_READ: usize = u16::MAX as usize;

/// PTY 线程用到的内核方法，是 [`TerminalCore`] 的子集。
///
/// 单独成 trait 是为了测试 I/O 线程时不必实现整个内核；app 持有的
/// `Box<dyn TerminalCore>` 已经实现了它。
pub trait PtyHandler: Send + 'static {
    fn advance(&mut self, bytes: &[u8], now: Instant);
    fn take_replies(&mut self, out: &mut Vec<u8>);
    fn drain_events(&mut self, out: &mut Vec<TermEvent>);
    fn tick(&mut self, now: Instant) -> Option<Instant>;
    fn on_child_exit(&mut self);
}

impl PtyHandler for Box<dyn TerminalCore> {
    fn advance(&mut self, bytes: &[u8], now: Instant) {
        (**self).advance(bytes, now)
    }

    fn take_replies(&mut self, out: &mut Vec<u8>) {
        (**self).take_replies(out)
    }

    fn drain_events(&mut self, out: &mut Vec<TermEvent>) {
        (**self).drain_events(out)
    }

    fn tick(&mut self, now: Instant) -> Option<Instant> {
        (**self).tick(now)
    }

    fn on_child_exit(&mut self) {
        (**self).on_child_exit()
    }
}

/// PTY 线程通知主线程用。实现方负责合并重复的 `wakeup`（设计草案 §1.3）。
pub trait PtyListener: Send + 'static {
    /// 有新内容可以画了。由 `TermEvent::Damage` 转换而来，一批只发一次。
    fn wakeup(&self);

    /// 一批内核事件（不含 `Damage`），已经放锁。
    fn events(&self, events: Vec<TermEvent>);

    /// 子进程退出。之后线程会结束。
    fn child_exit(&self, status: Option<ExitStatus>);
}

/// 主线程发给 PTY 线程的消息。
#[derive(Debug)]
pub enum PtyMsg {
    /// 已经编码好的字节：按键、粘贴、IME 提交等。
    Input(Cow<'static, [u8]>),
    Resize(PtySize),
    /// 主线程调用了会产生应答的内核方法（目前只有 `reply_clipboard`）之后发送。PTY 线程
    /// 持锁取走应答写出，应答顺序始终由 PTY 线程决定，也不用等子进程的下一次输出。
    FlushReplies,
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
    L: PtyListener,
{
    let poll = match Poller::new() {
        Ok(poll) => Arc::new(poll),
        Err(err) => {
            // 比如 fd 用完了（EMFILE）。`Pty` 的 drop 会阻塞 wait 子进程，不能留在调用方线程上。
            drop_in_background(pty);
            return Err(err);
        }
    };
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
    // 先起线程、再把 io 交过去：线程起不来时 io（含 Pty）还在手里，可以交给后台 drop，
    // 而不是在 `spawn` 失败时由标准库在调用方线程上 drop 掉。
    let (job_tx, job_rx) = mpsc::channel::<PtyIo<T, H, L>>();
    let spawned = std::thread::Builder::new()
        .name("kelp-pty-io".into())
        .spawn(move || {
            if let Ok(io) = job_rx.recv() {
                io.run();
            }
        });
    match spawned {
        Ok(handle) => {
            // 线程活着、channel 刚建好，send 不会失败。
            let _ = job_tx.send(io);
            Ok((sender, handle))
        }
        Err(err) => {
            drop_in_background(io);
            Err(err)
        }
    }
}

/// 在后台线程上 drop `value`。用于 `Pty` 这类 drop 会阻塞的值（发 SIGHUP 后 wait 子进程），
/// 保证调用方（通常是主线程）不会卡住。连线程都起不来时宁可泄漏，也不在调用方线程上 drop。
pub fn drop_in_background<T: Send + 'static>(value: T) {
    let slot = Arc::new(std::sync::Mutex::new(Some(value)));
    let moved = slot.clone();
    let spawned = std::thread::Builder::new()
        .name("kelp-pty-reaper".into())
        .spawn(move || drop(moved.lock().ok().and_then(|mut v| v.take())));
    if spawned.is_err() {
        error!("could not start a thread to release a PTY; leaking it");
        if let Some(value) = slot.lock().ok().and_then(|mut v| v.take()) {
            std::mem::forget(value);
        }
    }
}

/// 给 vendor 的 Windows PTY 代码用（替代上游的 `crate::thread::spawn_named`）。
#[cfg(windows)]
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

// Kelp: 字段按 drop 的顺序排：内核（连同 scrollback）和 listener 排在 `pty` 前面。`pty` 的
// drop 会挂断子进程并阻塞 wait，子进程不理挂断时可能一直不返回，先放掉前两样，卡住的就只剩
// 这个线程。panic 展开时也是这个顺序。
struct PtyIo<T, H, L> {
    handler: Arc<FairMutex<H>>,
    listener: L,
    pty: T,
    poll: Arc<Poller>,
    rx: Receiver<PtyMsg>,
    drain_on_exit: bool,
}

impl<T, H, L> PtyIo<T, H, L>
where
    T: EventedPty + OnResize + Send + 'static,
    H: PtyHandler,
    L: PtyListener,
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
                .next_tick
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

            // Kelp: 按 `tick` 给的时间判断定时器到期。主线程的 `notify()` 也会让 poll
            // 返回空事件，不能拿"没有事件"当作超时。
            if state.next_tick.is_some_and(|d| Instant::now() >= d) {
                state.next_tick = collect(
                    &mut *self.handler.lock(),
                    Instant::now(),
                    &mut state.collected,
                );
                self.dispatch(&mut state);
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
                            {
                                let mut handler = self.handler.lock();
                                handler.on_child_exit();
                                collect(&mut *handler, Instant::now(), &mut state.collected);
                            }
                            self.dispatch(&mut state);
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

        // Kelp: `Pty` 的 drop 会挂断子进程并阻塞 wait，必须留在本线程完成，所以 `self` 在
        // 这里 drop，而不是像上游那样把它通过 JoinHandle 交还给调用方。顺序见 `PtyIo` 的
        // 字段。
    }

    /// 返回 `false` 表示收到了 `Shutdown`。
    fn drain_recv_channel(&mut self, state: &mut State) -> bool {
        while let Ok(msg) = self.rx.try_recv() {
            match msg {
                PtyMsg::Input(input) => state.write_list.push_back(input),
                PtyMsg::Resize(size) => self.pty.on_resize(size),
                PtyMsg::FlushReplies => {
                    let mut replies = Vec::new();
                    self.handler.lock().take_replies(&mut replies);
                    if !replies.is_empty() {
                        state.write_list.push_back(Cow::Owned(replies));
                    }
                }
                PtyMsg::Shutdown => return false,
            }
        }
        true
    }

    fn pty_read(&mut self, state: &mut State, buf: &mut [u8]) -> io::Result<()> {
        let mut unprocessed = 0;
        let mut processed = 0;

        {
            // Kelp: feature `lock-stats` 下记录这次持锁（见 lock_stats）。guard 必须在
            // `_lease`、`handler` 之前声明：局部变量按声明的相反顺序 drop，它最后 drop，
            // 记录（要抢全进程共用的锁、可能扩容）发生在内核锁放掉之后，不拉长持锁时间；
            // 中途 `return Err` 时也照样记下。
            #[cfg(feature = "lock-stats")]
            let mut hold = crate::lock_stats::HoldGuard::default();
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
                    // Kelp: 拆成两步，拿到锁时开始计时（lock-stats）。
                    None => {
                        let locked = match self.handler.try_lock_unfair() {
                            // 积压到上限了，强制加锁。
                            None if unprocessed >= READ_BUFFER_SIZE => self.handler.lock_unfair(),
                            None => continue,
                            Some(handler) => handler,
                        };
                        #[cfg(feature = "lock-stats")]
                        hold.start();
                        handler.insert(locked)
                    }
                };

                handler.advance(&buf[..unprocessed], Instant::now());

                processed += unprocessed;
                unprocessed = 0;
                // Kelp: lock-stats 记下这次持锁解析了多少字节。
                #[cfg(feature = "lock-stats")]
                {
                    hold.bytes = processed;
                }

                if processed >= MAX_LOCKED_READ {
                    break;
                }
            }

            if let Some(handler) = &mut handler {
                state.next_tick = collect(&mut **handler, Instant::now(), &mut state.collected);
            }
        }

        self.dispatch(state);
        Ok(())
    }

    /// 放锁之后调用：应答排进写队列，`Damage` 合并成一次 `wakeup`，其余事件交给 listener。
    fn dispatch(&mut self, state: &mut State) {
        let Handover {
            replies,
            events,
            damaged,
        } = state.collected.hand_over();
        if let Some(replies) = replies {
            state.write_list.push_back(Cow::Owned(replies));
        }
        if let Some(events) = events {
            self.listener.events(events);
        }
        if damaged {
            self.listener.wakeup();
        }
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

/// 持锁时从内核取出、放锁后再处理的东西。
///
/// Kelp: 放在 [`State`] 里一直用下去，不每批新建：纯输出的批次只有 `Damage`，事件 Vec 留着
/// 接着用，这一批就不分配（[`Collected::hand_over`]）。
#[derive(Default)]
struct Collected {
    replies: Vec<u8>,
    events: Vec<TermEvent>,
}

/// [`Collected::hand_over`] 交出来的东西。
struct Handover {
    replies: Option<Vec<u8>>,
    events: Option<Vec<TermEvent>>,
    /// 这一批有过 `Damage`（合并成一次 `wakeup`）。
    damaged: bool,
}

impl Collected {
    /// 取出要交出去的应答和事件，`Damage` 去掉、合并成 `damaged`。有东西要交时整个 Vec 交出去
    /// （之后由接收方释放），没有时留在这里，容量下一批接着用。交完以后两个 Vec 都是空的。
    fn hand_over(&mut self) -> Handover {
        let replies = (!self.replies.is_empty()).then(|| std::mem::take(&mut self.replies));
        let before = self.events.len();
        self.events.retain(|e| !matches!(e, TermEvent::Damage));
        let damaged = self.events.len() != before;
        let events = (!self.events.is_empty()).then(|| std::mem::take(&mut self.events));
        Handover {
            replies,
            events,
            damaged,
        }
    }
}

/// 持锁时调用：先处理到期的定时器（可能产生事件），再取走应答和事件。返回下次 tick 的时间。
fn collect<H: PtyHandler>(handler: &mut H, now: Instant, out: &mut Collected) -> Option<Instant> {
    let next = handler.tick(now);
    handler.take_replies(&mut out.replies);
    handler.drain_events(&mut out.events);
    next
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
    /// Kelp: 内核 `tick` 返回的下次需要调用的时间，在持锁时更新。
    next_tick: Option<Instant>,
    /// Kelp: 每批从内核取出的东西，复用（见 [`Collected`]）。
    collected: Collected,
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

#[cfg(test)]
mod tests {
    use super::*;

    /// 只有 `Damage` 的一批：事件 Vec 留着下一批用（不重新分配），只报 `damaged`。
    #[test]
    fn a_damage_only_batch_keeps_its_buffer() {
        let mut c = Collected::default();
        c.events.extend([TermEvent::Damage, TermEvent::Damage]);
        let buffer = c.events.as_ptr();
        let capacity = c.events.capacity();
        let out = c.hand_over();
        assert!(out.damaged);
        assert!(out.events.is_none() && out.replies.is_none());
        assert!(c.events.is_empty());
        assert_eq!(c.events.as_ptr(), buffer);
        assert_eq!(c.events.capacity(), capacity);
    }

    /// 有别的事件和应答：交出去，`Damage` 不在里面；留下的是空的。
    #[test]
    fn other_events_and_replies_are_handed_over() {
        let mut c = Collected::default();
        c.events
            .extend([TermEvent::Damage, TermEvent::Bell, TermEvent::Damage]);
        c.replies.extend_from_slice(b"\x1b[?1;2c");
        let out = c.hand_over();
        assert!(out.damaged);
        assert!(matches!(out.events.as_deref(), Some([TermEvent::Bell])));
        assert_eq!(out.replies.as_deref(), Some(&b"\x1b[?1;2c"[..]));
        assert!(c.events.is_empty() && c.replies.is_empty());

        c.events.push(TermEvent::Bell);
        let out = c.hand_over();
        assert!(!out.damaged);
        assert!(matches!(out.events.as_deref(), Some([TermEvent::Bell])));
    }
}
