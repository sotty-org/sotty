// Adapted from alacritty_terminal 0.26.0 (src/event_loop.rs).
// Copyright Alacritty contributors. Licensed under the Apache License, Version 2.0;
// see pty/LICENSE-APACHE. Modified for Sotty; changes are marked "Sotty:".

//! 每个 tab 一个的 PTY I/O 线程（设计草案 §1.2–§1.5）。
//!
//! 一个线程用 poll 同时等 PTY 可读、可写、子进程退出和主线程消息。读到的字节在
//! [`FairMutex`] 里交给内核解析：每次持锁最多解析 [`MAX_LOCKED_READ`] 字节，
//! 主线程走公平锁插队取快照（锁的约定见 [`TerminalCore`] 的文档）。
//!
//! Sotty: 和上游的区别：
//! - 不绑定 alacritty 的 `Term`，内核通过 [`PtyHandler`]（[`TerminalCore`] 的子集）接入；
//! - 内核的应答（DA、DECRQM、`OSC 7501;?` 等）在本线程直接写回 PTY，不绕主线程；
//! - 解析产生的事件放锁之后再一次性交给 [`PtyListener`]；
//! - 定时器（DEC 2026 超时等）按 `tick` 返回的时间判断，不靠"poll 返回空"推断；
//! - 线程结束时 `Pty` 在本线程 drop，不通过 `JoinHandle` 交还给调用方；drop 之前先放掉内核
//!   和 listener（子进程不理挂断时 drop 可能一直不返回）；
//! - feature `lock-stats` 下记录每次持有内核锁的时长、CPU 时间和字节数（见 `lock_stats`），
//!   不开时这部分代码不编译；
//! - 待写的应答有字节上限（[`MAX_PENDING_REPLIES`]）；
//! - macOS 上本线程的 QoS 是 user-initiated（见 `set_pty_thread_qos`）。
//! - [`PtyTracker`] 数着还没收完尸的 PTY 线程，退出前可以等它们。
//! - 空闲时压 scrollback：内核的活动计数停住一段时间以后，一次持锁压一页（见 `Compress`）。
//! - 升级交接时可以停下线程、把 `Pty` 和没写出去的字节交还，不挂断（[`PtySender::pause`]）。

use std::any::Any;
use std::borrow::Cow;
use std::collections::VecDeque;
use std::io::{self, ErrorKind, Read, Write};
use std::num::NonZeroUsize;
use std::process::ExitStatus;
use std::sync::mpsc::{self, Receiver, Sender};
use std::sync::{Arc, Condvar, Mutex, PoisonError};
use std::thread::{Builder, JoinHandle};
use std::time::{Duration, Instant};

use sotty_core::{CompressStep, GridSize, TermEvent, TerminalCore};

use log::{debug, error};
use polling::{Event as PollingEvent, Events, PollMode, Poller};

use crate::input::{InputError, InputPermit, InputReceipt, Operation};
use crate::pty::{self, EventedPty, OnResize, PtySize};
use crate::sync::FairMutex;

/// 积压超过这个量时，PTY 线程不再礼让，强制加锁解析。
pub(crate) const READ_BUFFER_SIZE: usize = 0x10_0000;

/// 每次持锁最多解析的字节数，之后放锁让主线程有机会取快照。
///
/// Sotty: 主线程拿着锁时攒下的积压（最多 [`READ_BUFFER_SIZE`]）也按它分几次持锁解析，每次之间
/// 公平地放锁。上游一次解析完，一次持锁最多约 1.06 MiB：主线程卡顿 30 ms 之后那一帧拿锁要等
/// 约 3 ms，分开以后约 0.2 ms（离屏 render-bench `lock --stall-ms 30`，每次运行里的最大值取 5 次的
/// 中位数，3.16 → 0.18 ms；测量条件见 sotty-render.md §9.2）。
const MAX_LOCKED_READ: usize = u16::MAX as usize;

/// Sotty: 排着队、还没写进 PTY 的应答最多这么多字节，再来的整批丢掉。
///
/// 子进程不读输入（比如 `cat` 一个文件，文件里全是查询）时应答写不出去，队列一直长：1 MiB 的
/// `DCS + q Setulc ST` 能换来 8.5 MB 应答（复查实测）。积压是 0 时一批可以超过这个数，最多
/// [`MAX_REPLY_BATCH`]，留给一次性的大应答（OSC 52 读剪贴板）。
///
/// 实际的数字：
/// - 一批是一次持锁解析出来的应答。输入最多是 [`MAX_LOCKED_READ`] 字节（积压也按它分几次持锁，
///   见 `pty_read`）。主线程的 [`PtyMsg::FlushReplies`] 另算一批。
/// - 最坏的放大约 13.2 倍，是 DECRQSS `m` 一条接一条（复查实测），所以按放大算一批最多约
///   845 KiB。更大的一批是一次性的大应答（OSC 52 读剪贴板，见 [`MAX_REPLY_BATCH`]），超过
///   [`MAX_REPLY_BATCH`] 的整批丢掉。
/// - 积压是 0 时最多收一批 4 MiB，不是 0 时总数不超过 1 MiB。所以每个 pane 的积压（含正在写的
///   那块）最多 4 MiB。
///
/// 正常程序的应答很小：tmux、Neovim 启动时查 DA、XTVERSION、XTGETTCAP、DECRQM、OSC 10/11，
/// 加起来不到几 KiB；就算查满 256 色的 OSC 4 也只有约 8 KiB【推断，按每条应答约 30 字节算】。
/// 1 MiB 比这多两个数量级。
///
/// Ghostty 的做法不同【事实，读 Ghostty 源码 termio/mailbox.zig、termio/Exec.zig】：应答经过一个
/// 64 条的队列交给写线程，队列满了解析线程等着，写线程那边排着的写请求没有上限；libghostty-vt
/// 只把应答交给嵌入方的回调。sotty 的 PTY 线程既解析又写，不能等，所以丢。
pub const MAX_PENDING_REPLIES: usize = 1 << 20;

/// Sotty: 积压是 0 时一批应答最多这么多字节，再大的整批丢掉（见 [`MAX_PENDING_REPLIES`]）。
///
/// 要放得下一整条 OSC 52 读剪贴板的应答：sotty-appcore 用默认的 `ClipboardPolicy`，`max_bytes`
/// 是 1 MiB，base64 以后约 1.33 MiB（测试 `a_full_clipboard_reply_fits_in_a_batch`）。这个上限
/// 取 4 MiB 和它中较大的那个，现在就是 4 MiB。剪贴板上限改成可配置的话，这里要跟着改。
pub const MAX_REPLY_BATCH: usize = 4 << 20;

/// Sotty: 内核的压缩活动计数停住这么久以后开始压 scrollback（`docs/design/sotty-vt-compress.md` §8）。
/// 拿不到锁时也隔这么久再试。
pub const COMPRESS_IDLE: Duration = Duration::from_millis(250);

/// Sotty: 压完一页、内核说还有时，隔这么久压下一页，中间让读 PTY 和主线程的消息先走。
const COMPRESS_NEXT: Duration = Duration::from_millis(1);

/// PTY 线程用到的内核方法，是 [`TerminalCore`] 的子集。
///
/// 单独成 trait 是为了测试 I/O 线程时不必实现整个内核；app 持有的
/// `Box<dyn TerminalCore>` 已经实现了它。
pub trait PtyHandler: Send + 'static {
    /// 有序的远程尺寸更新；不支持的测试/备用内核明确拒绝。
    fn resize(&mut self, _size: GridSize) -> io::Result<()> {
        Err(io::Error::new(
            ErrorKind::Unsupported,
            "ordered resize unsupported",
        ))
    }
    fn advance(&mut self, bytes: &[u8], now: Instant);
    fn take_replies(&mut self, out: &mut Vec<u8>);
    fn drain_events(&mut self, out: &mut Vec<TermEvent>);
    fn tick(&mut self, now: Instant) -> Option<Instant>;
    fn on_child_exit(&mut self);
    /// Sotty: 见 [`TerminalCore::compression_activity`]。
    fn compression_activity(&self) -> u64 {
        0
    }
    /// Sotty: 见 [`TerminalCore::compress_step`]。
    fn compress_step(&mut self) -> CompressStep {
        CompressStep::Unsupported
    }
}

impl PtyHandler for Box<dyn TerminalCore> {
    fn resize(&mut self, size: GridSize) -> io::Result<()> {
        (**self).resize(size);
        Ok(())
    }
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

    fn compression_activity(&self) -> u64 {
        (**self).compression_activity()
    }

    fn compress_step(&mut self) -> CompressStep {
        (**self).compress_step()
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
    /// 带控制代际和预算的输入/尺寸，使用 PtySender 的 guarded 方法构造。
    Guarded(Guarded),
    Resize(PtySize),
    /// 主线程调用了会产生应答的内核方法（目前只有 `reply_clipboard`）之后发送。PTY 线程
    /// 持锁取走应答写出，应答顺序始终由 PTY 线程决定，也不用等子进程的下一次输出。
    FlushReplies,
    /// Sotty: 主线程看到内核的压缩活动计数变了（滚动、选区、写快照时解开了页）。PTY 线程把压缩的
    /// 空闲计时重新开始。PTY 线程自己解析输出时看到的变化不用发。
    Activity,
    Shutdown,
    /// Sotty: 停下线程，把 PTY 交还，见 [`PtySender::pause`]。
    Pause(PauseReply),
}

/// 受权限约束的操作；字段不公开，不能绕过预算构造。
pub struct Guarded {
    bytes: Vec<u8>,
    operation: Operation,
    resize: Option<GridSize>,
}

impl std::fmt::Debug for Guarded {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Guarded")
            .field("bytes", &self.bytes.len())
            .field("resize", &self.resize)
            .finish()
    }
}

/// Sotty: [`PtyMsg::Pause`] 的回信地址：`Sender<Paused<T>>`，`T` 是线程里的 PTY 类型。`PtyMsg` 不带
/// 类型参数，所以装箱，线程里按自己的 `T` 取出来。
pub struct PauseReply(Box<dyn Any + Send>);

impl std::fmt::Debug for PauseReply {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("PauseReply")
    }
}

/// Sotty: [`PtySender::pause`] 交还的东西。
///
/// 不用了要 drop 时交给 [`drop_in_background`]：自己起的子进程，`Pty` 的 drop 挂断以后一直补发
/// SIGHUP，等它退出才返回。
pub struct Paused<T> {
    pub pty: T,
    /// 还没写进 PTY 的输入和应答，按原来的顺序。仅未撤销的 local_permit 输入可以交接，
    /// 其 receipt 变为 Transferred；远程输入不交接，变为 Failed（已撤销的为 Canceled/Partial）。
    /// 接着用这个 PTY 时先发出去
    /// （[`PtyMsg::Input`]），交给新进程时随状态一起交。
    pub unwritten: Vec<u8>,
}

// Sotty: 没写出去的字节里可能有用户敲的密码，只给字节数。
impl<T> std::fmt::Debug for Paused<T> {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        let Self { pty: _, unwritten } = self;
        f.debug_struct("Paused")
            .field("unwritten_bytes", &unwritten.len())
            .finish_non_exhaustive()
    }
}

/// 往 PTY 线程发消息，顺便唤醒它的 poll。
#[derive(Clone)]
pub struct PtySender {
    sender: Sender<PtyMsg>,
    poller: Arc<Poller>,
}

impl PtySender {
    /// 有界入队，不等待上一键完成。撤销后不会重放；结果通过 receipt 查询。
    pub fn guarded_input(
        &self,
        bytes: Vec<u8>,
        permit: &InputPermit,
    ) -> Result<InputReceipt, InputError> {
        let operation = permit.reserve(bytes.len(), false)?;
        self.send_guarded(Guarded {
            bytes,
            operation,
            resize: None,
        })
    }

    /// 和 guarded_input 同一个队列；在先前输入写完/取消后更新内核和 PTY。
    /// Written{bytes:0} 表示内核更新且 on_resize 返回；底层 on_resize 不报告 ioctl 错误。
    pub fn guarded_resize(
        &self,
        size: GridSize,
        permit: &InputPermit,
    ) -> Result<InputReceipt, InputError> {
        let operation = permit.reserve(0, true)?;
        self.send_guarded(Guarded {
            bytes: Vec::new(),
            operation,
            resize: Some(size.clamped()),
        })
    }

    fn send_guarded(&self, guarded: Guarded) -> Result<InputReceipt, InputError> {
        let receipt = guarded.operation.receipt();
        // 入 channel 已算 accepted；notify 失败不能声称没接收，否则调用方可能重发。
        self.sender
            .send(PtyMsg::Guarded(guarded))
            .map_err(|_| InputError::Closed)?;
        let _ = self.poller.notify();
        Ok(receipt)
    }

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

    /// Sotty: 让 PTY 线程停下来，把 PTY 和还没写出去的字节交还（升级交接，
    /// docs/design/upgrade-handoff.md §3.4、§4.2）。不挂断子进程，也不调 `child_exit`。
    ///
    /// 这条消息之前发的消息照常处理（输入排进写队列），之后发的丢掉。线程停下以前把内核里攒着
    /// 的应答也取出来排进队列。停下以后不再读 PTY，还没读的输出留在内核的缓冲里，接手的一方
    /// 接着读。`T` 要和起线程时的 PTY 类型一样，不一样时线程记 error、接着跑，返回的
    /// `Receiver` 收不到东西（断开）。线程已经结束时（子进程退出了）也是断开。
    pub fn pause<T: Send + 'static>(&self) -> io::Result<Receiver<Paused<T>>> {
        let (tx, rx) = mpsc::channel::<Paused<T>>();
        self.send(PtyMsg::Pause(PauseReply(Box::new(tx))))?;
        Ok(rx)
    }
}

/// Sotty: 数还没收完尸的 PTY：PTY 线程和 [`drop_in_background_tracked`] 的线程起来之前加一，
/// `Pty` 的 drop 返回、线程结束时减一。线程起不来、宁可泄漏的不算。
///
/// 退出前用 [`PtyTracker::wait`] 等它们：`Pty` 的 drop 在子进程退出之前一直补发 SIGHUP（见
/// `pty::unix` 的 Drop），进程一退出这些线程就没了，之后才出生的 shell 收不到挂断，会留成孤儿。
#[derive(Clone, Debug, Default)]
pub struct PtyTracker(Arc<(Mutex<usize>, Condvar)>);

impl PtyTracker {
    /// 现在还有几个。
    pub fn live(&self) -> usize {
        *self.0.0.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// 等到全部收完或者到 `deadline`，返回还剩几个。到期不杀子进程，剩下的随进程一起结束。
    pub fn wait(&self, deadline: Instant) -> usize {
        let (count, done) = &*self.0;
        let mut n = count.lock().unwrap_or_else(PoisonError::into_inner);
        while *n > 0 {
            let now = Instant::now();
            if now >= deadline {
                break;
            }
            n = done
                .wait_timeout(n, deadline - now)
                .unwrap_or_else(PoisonError::into_inner)
                .0;
        }
        *n
    }

    fn enter(&self) -> Live {
        *self.0.0.lock().unwrap_or_else(PoisonError::into_inner) += 1;
        Live(self.clone())
    }
}

/// 一个算进 [`PtyTracker`] 的线程，drop 时减一。
struct Live(PtyTracker);

impl Drop for Live {
    fn drop(&mut self) {
        let (count, done) = &*self.0.0;
        let mut n = count.lock().unwrap_or_else(PoisonError::into_inner);
        *n -= 1;
        if *n == 0 {
            done.notify_all();
        }
    }
}

/// 起一个算进 `tracker` 的线程：`f` 返回（它拿走的东西都 drop 完）之后才减一，panic 展开时也是。
/// 线程起不来时闭包连同计数在这里就 drop 了，不会让 [`PtyTracker::wait`] 白等。
fn spawn_tracked_thread<F>(
    builder: Builder,
    tracker: &PtyTracker,
    f: F,
) -> io::Result<JoinHandle<()>>
where
    F: FnOnce() + Send + 'static,
{
    let live = tracker.enter();
    builder.spawn(move || {
        let _live = live;
        f();
    })
}

/// 启动 PTY 线程。`pty` 的所有权交给新线程，在那里 drop。不算进任何 [`PtyTracker`]，见
/// [`spawn_tracked`]。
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
    spawn_tracked(
        pty,
        handler,
        listener,
        drain_on_exit,
        &PtyTracker::default(),
    )
}

/// 同 [`spawn`]，线程（起不来时是替它 drop `pty` 的线程）算进 `tracker`。
pub fn spawn_tracked<T, H, L>(
    pty: T,
    handler: Arc<FairMutex<H>>,
    listener: L,
    drain_on_exit: bool,
    tracker: &PtyTracker,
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
            drop_in_background_tracked(pty, tracker);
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
    let spawned = spawn_tracked_thread(
        Builder::new().name("sotty-pty-io".into()),
        tracker,
        move || {
            #[cfg(target_os = "macos")]
            set_pty_thread_qos();
            if let Ok(io) = job_rx.recv() {
                io.run();
            }
        },
    );
    match spawned {
        Ok(handle) => {
            // 线程活着、channel 刚建好，send 不会失败。
            let _ = job_tx.send(io);
            Ok((sender, handle))
        }
        Err(err) => {
            drop_in_background_tracked(io, tracker);
            Err(err)
        }
    }
}

/// Sotty: PTY 线程的 QoS 设成 user-initiated，只改本线程。主线程是 user-interactive；PTY 线程
/// 默认是 default，CPU 满载时和别的 default 线程平分时间片，占着 lease 被挤下 CPU，主线程拿锁
/// 跟着等。user-initiated 比 default 高、比主线程低，不会和主线程抢。测量见 sotty-render.md
/// §9.1（第 3 轮）。从终端起的进程不是前台 app role，这一档被压在 default 的优先级上，设了也
/// 不生效。
#[cfg(target_os = "macos")]
fn set_pty_thread_qos() {
    // SAFETY: 只改调用线程自己的 QoS。
    let rc = unsafe {
        libc::pthread_set_qos_class_self_np(libc::qos_class_t::QOS_CLASS_USER_INITIATED, 0)
    };
    if rc != 0 {
        debug!("pthread_set_qos_class_self_np failed: {rc}");
    }
}

/// 在后台线程上 drop `value`。用于 `Pty` 这类 drop 会阻塞的值（发 SIGHUP 后 wait 子进程），
/// 保证调用方（通常是主线程）不会卡住。连线程都起不来时宁可泄漏，也不在调用方线程上 drop。
/// 不算进任何 [`PtyTracker`]，见 [`drop_in_background_tracked`]。
pub fn drop_in_background<T: Send + 'static>(value: T) {
    drop_in_background_tracked(value, &PtyTracker::default());
}

/// 同 [`drop_in_background`]，drop 它的线程算进 `tracker`；泄漏掉的不算。
pub fn drop_in_background_tracked<T: Send + 'static>(value: T, tracker: &PtyTracker) {
    reap(
        Builder::new().name("sotty-pty-reaper".into()),
        tracker,
        value,
    );
}

fn reap<T: Send + 'static>(builder: Builder, tracker: &PtyTracker, value: T) {
    let slot = Arc::new(std::sync::Mutex::new(Some(value)));
    let moved = slot.clone();
    let spawned = spawn_tracked_thread(builder, tracker, move || {
        drop(moved.lock().ok().and_then(|mut v| v.take()));
    });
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

// Sotty: 字段按 drop 的顺序排：内核（连同 scrollback）、listener 和消息接收端排在 `pty` 前面。
// 接收端先关闭，待写 guarded 操作及时报告失败，不等子进程退出。`pty` 的
// drop 会挂断子进程并阻塞 wait，子进程不理挂断时可能一直不返回，先放掉前两样，卡住的就只剩
// 这个线程。panic 展开时也是这个顺序。
struct PtyIo<T, H, L> {
    handler: Arc<FairMutex<H>>,
    listener: L,
    rx: Receiver<PtyMsg>,
    pty: T,
    poll: Arc<Poller>,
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
            // Sotty: 定时器和压缩，哪个先到等哪个。
            let wake = match (state.next_tick, state.compress.due) {
                (Some(a), Some(b)) => Some(a.min(b)),
                (a, b) => a.or(b),
            };
            let timeout = wake.map(|deadline| deadline.saturating_duration_since(Instant::now()));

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

            // Sotty: 按 `tick` 给的时间判断定时器到期。主线程的 `notify()` 也会让 poll
            // 返回空事件，不能拿"没有事件"当作超时。
            if state.next_tick.is_some_and(|d| Instant::now() >= d) {
                collect(&mut *self.handler.lock(), Instant::now(), &mut state);
                self.dispatch(&mut state);
            }

            match self.drain_recv_channel(&mut state) {
                None => {}
                Some(Stop::Shutdown) => break,
                Some(Stop::Pause(reply)) => return self.pause(state, reply),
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
                                collect(&mut *handler, Instant::now(), &mut state);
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

            // Sotty: 到期了就压一页。这一轮有 PTY 可读时不压，先读：读的时候看到活动计数变了会重新计时，
            // 没变（全屏程序在原地重画）就下一轮再压。没有测试：level 模式下数据什么时候算可读取决于
            // 子进程和调度，测试分不出"这一轮可读"。
            let readable = events
                .iter()
                .any(|e| e.key == pty::PTY_READ_WRITE_TOKEN && e.readable);
            if !readable && state.compress.is_due(Instant::now()) {
                let step = self
                    .handler
                    .try_lock()
                    .map(|mut h| (h.compression_activity(), h.compress_step()));
                state.compress.stepped(step, Instant::now());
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

        // Sotty: `Pty` 的 drop 会挂断子进程并阻塞 wait，必须留在本线程完成，所以 `self` 在
        // 这里 drop，而不是像上游那样把它通过 JoinHandle 交还给调用方。顺序见 `PtyIo` 的
        // 字段。
    }

    /// 返回 `Some` 表示收到了 `Shutdown` 或 `Pause`，剩下的消息不再处理。
    fn drain_recv_channel(&mut self, state: &mut State) -> Option<Stop<T>> {
        state.discard_revoked();
        while let Ok(msg) = self.rx.try_recv() {
            match msg {
                PtyMsg::Input(input) => state.write_list.push_back(Queued::input(input)),
                PtyMsg::Guarded(guarded) => {
                    if guarded.operation.valid() {
                        state
                            .control
                            .get_or_insert_with(|| guarded.operation.permit());
                        state.write_list.push_back(Queued {
                            bytes: guarded.bytes.into(),
                            reply: false,
                            operation: Some(guarded.operation),
                            resize: guarded.resize,
                        });
                    }
                }
                PtyMsg::Resize(size) => {
                    self.pty.on_resize(size);
                    state.compress.restart(Instant::now());
                }
                PtyMsg::Activity => state.compress.restart(Instant::now()),
                PtyMsg::FlushReplies => {
                    let mut replies = Vec::new();
                    self.handler.lock().take_replies(&mut replies);
                    if !replies.is_empty() {
                        state.queue_reply(replies);
                    }
                }
                PtyMsg::Shutdown => return Some(Stop::Shutdown),
                PtyMsg::Pause(reply) => match reply.0.downcast::<Sender<Paused<T>>>() {
                    Ok(reply) => return Some(Stop::Pause(*reply)),
                    Err(_) => error!("pause asked for a different PTY type; ignored"),
                },
            }
        }
        None
    }

    /// Sotty: [`PtySender::pause`]：取出内核里攒着的应答，把 PTY 和没写出去的字节交还。PTY 不在这里
    /// drop（不挂断）；收信的一方已经不在了时才在这里 drop，照常挂断。
    fn pause(mut self, mut state: State, reply: Sender<Paused<T>>) {
        let _ = self.pty.deregister(&self.poll);
        {
            let mut handler = self.handler.lock();
            collect(&mut *handler, Instant::now(), &mut state);
        }
        self.dispatch(&mut state);
        let unwritten = state.unwritten();
        let PtyIo { pty, .. } = self;
        if reply.send(Paused { pty, unwritten }).is_err() {
            error!("nobody took the paused PTY; hanging it up");
        }
    }

    fn pty_read(&mut self, state: &mut State, buf: &mut [u8]) -> io::Result<()> {
        let mut unprocessed = 0;
        // Sotty: 手上还有没解析的字节时读出了错（Linux 上子进程退出以后读到 EIO）：不再读，把手上的
        // 解析完再返回这个错误，不丢输出的尾巴。
        let mut failed = None;
        // Sotty: 一次持锁解析不完的积压（见 [`MAX_LOCKED_READ`]）：放锁让主线程插进来，挪到 buf
        // 开头，下一轮持锁接着解析。
        loop {
            let mut left = 0..0;
            let mut processed = 0;
            // Sotty: 上一轮剩下的积压。这一轮拿锁之前不读 PTY，直接等锁：主线程这时正拿着锁（刚才
            // 公平地交给了它），先读再 try_lock 只会空转、把 buf 读满以后每 64 KB 搬一次 1 MiB；
            // Linux 上子进程退出以后 read 报 EIO，`return Err` 会把手里的积压丢掉。
            let backlog = unprocessed > 0;
            {
                // Sotty: feature `lock-stats` 下记录这次持锁（见 lock_stats）。guard 必须在
                // `lease`、`handler` 之前声明：局部变量按声明的相反顺序 drop，它最后 drop，
                // 记录（要抢全进程共用的锁、可能扩容）发生在内核锁放掉之后，不拉长持锁时间；
                // 中途 `return Err` 时也照样记下。
                #[cfg(feature = "lock-stats")]
                let mut hold = crate::lock_stats::HoldGuard::default();
                // Sotty: lock-stats 下也记占着 lease 的时长，和 `hold` 一样先声明、最后 drop。
                #[cfg(feature = "lock-stats")]
                let mut lease_hold = crate::lock_stats::HoldGuard::lease();
                // Sotty: lock-stats 的实验开关 narrow：先不占 lease，要拿数据锁时再占（见 lock_stats）。
                #[cfg(feature = "lock-stats")]
                let narrow = crate::lock_stats::narrow_lease();
                #[cfg(not(feature = "lock-stats"))]
                let narrow = false;
                // 先占住下一次加锁的机会，主线程这时要锁会排在我们后面。
                let mut lease = (!narrow).then(|| self.handler.lease());
                #[cfg(feature = "lock-stats")]
                if lease.is_some() {
                    lease_hold.start();
                }
                let mut handler = None;

                loop {
                    // Sotty: 持着锁再读，也不超过这次持锁的上限。
                    let room = match handler {
                        Some(_) => MAX_LOCKED_READ - processed,
                        None => buf.len(),
                    };
                    let end = (unprocessed + room).min(buf.len());
                    let read = match handler {
                        _ if failed.is_some() => Ok(0),
                        None if backlog => Ok(0),
                        _ => self.pty.reader().read(&mut buf[unprocessed..end]),
                    };
                    // Sotty: 这次没读到新数据，手上还有没解析的。macOS 上子进程活着、暂时没数据时读到的是
                    // WouldBlock；读到 0 是 slave 全关了（子进程退出或挂断），这一轮先读到数据、紧接着
                    // 子进程退出时才会在手上有数据时碰到（macOS 27 实测，见 sotty-render.md §9.2）。
                    // 两种都该把手上的解析掉。
                    let mut drained = false;
                    match read {
                        // Windows 和 macOS 上没有更多数据时会读到 0。
                        // Sotty: macOS 上不对，见上面：只有 slave 全关了才读到 0。
                        Ok(0) if unprocessed == 0 => break,
                        Ok(0) => drained = true,
                        Ok(got) => unprocessed += got,
                        Err(err) => match err.kind() {
                            ErrorKind::Interrupted | ErrorKind::WouldBlock => {
                                if unprocessed == 0 {
                                    break;
                                }
                                drained = err.kind() == ErrorKind::WouldBlock;
                            }
                            _ if unprocessed == 0 => return Err(err),
                            _ => failed = Some(err),
                        },
                    }

                    let handler = match &mut handler {
                        Some(handler) => handler,
                        // Sotty: 拆成两步，拿到锁时开始计时（lock-stats）。
                        None => {
                            // Sotty: narrow 时到这里才占 lease。
                            if lease.is_none() {
                                lease = Some(self.handler.lease());
                                #[cfg(feature = "lock-stats")]
                                lease_hold.start();
                            }
                            let locked = match self.handler.try_lock_unfair() {
                                // 积压到上限了，或者是上一轮剩下的积压：强制加锁。
                                // Sotty: 这次没读到新数据也强制加锁：回去再读只会一直读不到，在主线程
                                // 持锁的整段时间里空转（sotty-render.md §9.2，主线程多拿 30 ms 锁时
                                // 每次白转最多约 10 ms CPU）。还有数据可读时照旧接着读、攒着。
                                // 等锁期间不读，新输出先堆在内核的 PTY 缓冲里，拿到锁以后这一轮
                                // 接着读出来解析。
                                None if backlog
                                    || failed.is_some()
                                    || drained
                                    || unprocessed >= READ_BUFFER_SIZE =>
                                {
                                    self.handler.lock_unfair()
                                }
                                None => continue,
                                Some(handler) => handler,
                            };
                            #[cfg(feature = "lock-stats")]
                            hold.start();
                            handler.insert(locked)
                        }
                    };

                    // Sotty: 只解析到这次持锁的上限，剩下的留给下一次持锁。
                    let n = unprocessed.min(MAX_LOCKED_READ - processed);
                    handler.advance(&buf[..n], Instant::now());
                    processed += n;
                    // Sotty: lock-stats 记下这次持锁解析了多少字节。
                    #[cfg(feature = "lock-stats")]
                    {
                        hold.bytes = processed;
                        lease_hold.bytes = processed;
                    }
                    if n < unprocessed {
                        left = n..unprocessed;
                        break;
                    }
                    unprocessed = 0;

                    if processed >= MAX_LOCKED_READ {
                        break;
                    }
                }

                if let Some(handler) = &mut handler {
                    collect(&mut **handler, Instant::now(), state);
                }
                // Sotty: 还有积压时公平地放掉 lease：排队的主线程直接拿到，不会被我们马上抢回去。
                // 普通的放锁只唤醒它，我们接着搬积压、再要 lease，可能在它醒来之前就抢到，它再等
                // 一块。证据是 sotty-render.md §9.2 的 stall30（卡顿之后那一帧最多等 0.18 ms）。
                // 没有测试：parking_lot 离上一次公平放锁超过一个随机的期限（0–1 ms）时，普通的放锁
                // 也直接交接（eventual fairness），两者只在亚毫秒的尺度上有区别，测试只能靠调度来
                // 分，会偶发失败（试过：公平放锁时排队的线程在机器忙时也会漏掉块边界）。
                drop(handler);
                if let Some(lease) = lease.filter(|_| !left.is_empty()) {
                    parking_lot::MutexGuard::unlock_fair(lease);
                }
            }

            self.dispatch(state);
            if left.is_empty() {
                return failed.map_or(Ok(()), Err);
            }
            buf.copy_within(left.clone(), 0);
            unprocessed = left.len();
        }
    }

    /// 放锁之后调用：应答排进写队列，`Damage` 合并成一次 `wakeup`，其余事件交给 listener。
    fn dispatch(&mut self, state: &mut State) {
        let Handover {
            replies,
            events,
            damaged,
        } = state.collected.hand_over();
        if let Some(replies) = replies {
            state.queue_reply(replies);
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
                let result = if let Some(operation) = &current.operation {
                    operation.run(|deadline| {
                        if let Some(size) = current.resize {
                            // 权限锁 -> 内核锁；app 端不得在内核锁内获取权限锁。
                            let mut handler = self.handler.lock();
                            if deadline.is_some_and(|at| Instant::now() >= at) {
                                return Err(ErrorKind::TimedOut.into());
                            }
                            handler.resize(size)?;
                            collect(&mut *handler, Instant::now(), state);
                            self.pty.on_resize(PtySize {
                                num_cols: size.cols,
                                num_lines: size.rows,
                                cell_width: size.cell_width_px,
                                cell_height: size.cell_height_px,
                            });
                            state.compress.restart(Instant::now());
                            Ok(0)
                        } else if current.remaining_bytes().is_empty() {
                            Ok(0)
                        } else {
                            self.pty.writer().write(current.remaining_bytes())
                        }
                    })
                } else {
                    Some(self.pty.writer().write(current.remaining_bytes()))
                };
                if current.resize.is_some() {
                    // resize 可以打破同步事务、产生 Damage；放开权限/内核锁再通知宿主。
                    self.dispatch(state);
                }
                let Some(result) = result else {
                    state.goto_next();
                    break 'write_one;
                };
                // 不支持有序尺寸更新只让这一操作失败，不结束整个 PTY。
                if current.resize.is_some() && result.is_err() {
                    state.goto_next();
                    break 'write_one;
                }
                if current.finished() && result.is_ok() {
                    state.written(&current);
                    state.goto_next();
                    break 'write_one;
                }
                match result {
                    Ok(0) => {
                        state.set_current(Some(current));
                        break 'write_many;
                    }
                    Ok(n) => {
                        current.advance(n);
                        if current.finished() {
                            state.written(&current);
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
/// Sotty: 放在 [`State`] 里一直用下去，不每批新建：纯输出的批次只有 `Damage`，事件 Vec 留着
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

/// 持锁时调用：先处理到期的定时器（可能产生事件），再取走应答和事件，记下次 tick 的时间。
/// Sotty: 顺便看一眼压缩的活动计数。
fn collect<H: PtyHandler>(handler: &mut H, now: Instant, state: &mut State) {
    state.next_tick = handler.tick(now);
    handler.take_replies(&mut state.collected.replies);
    handler.drain_events(&mut state.collected.events);
    state.compress.observe(handler.compression_activity(), now);
}

/// Sotty: scrollback 压缩的调度。内核的活动计数（[`PtyHandler::compression_activity`]）停住
/// [`COMPRESS_IDLE`] 以后，一次持锁压一页（[`PtyHandler::compress_step`]），隔 [`COMPRESS_NEXT`]
/// 再压下一页，直到内核说压完。
///
/// 计数的变化有两个来源：
/// - 本线程解析输出，在 `collect` 里看到；
/// - 主线程（resize、滚动、选区、写快照时解开了页），由 `PtyMsg::Resize` 和 `PtyMsg::Activity`
///   告诉本线程，这里直接重新计时。到期压的时候顺手记下当时的计数，不再因为它变了多等一轮。
///
/// 加锁用 `try_lock`：主线程占着或者排着队就不压，隔 [`COMPRESS_IDLE`] 再试，本线程不等锁。
#[derive(Default)]
struct Compress {
    /// 上次看到的活动计数。
    seen: u64,
    /// 到这个时间压下一页。None 是没有要压的。
    due: Option<Instant>,
}

impl Compress {
    /// 持锁时看到的活动计数，变了就重新计时。
    fn observe(&mut self, activity: u64, now: Instant) {
        if activity != self.seen {
            self.seen = activity;
            self.restart(now);
        }
    }

    fn restart(&mut self, now: Instant) {
        self.due = Some(now + COMPRESS_IDLE);
    }

    fn is_due(&self, now: Instant) -> bool {
        self.due.is_some_and(|due| now >= due)
    }

    /// 到期试过一次。`step` 是 None 时没拿到锁，否则是持锁时的活动计数和这一步的结果。
    fn stepped(&mut self, step: Option<(u64, CompressStep)>, now: Instant) {
        self.due = match step {
            None => Some(now + COMPRESS_IDLE),
            Some((activity, step)) => {
                self.seen = activity;
                match step {
                    CompressStep::Pending => Some(now + COMPRESS_NEXT),
                    CompressStep::Complete | CompressStep::Unsupported => None,
                }
            }
        };
    }
}

/// Sotty: 写队列里的一块，记下它是不是应答（应答计入 [`MAX_PENDING_REPLIES`]）。
struct Queued {
    bytes: Cow<'static, [u8]>,
    reply: bool,
    operation: Option<Operation>,
    resize: Option<GridSize>,
}

impl Queued {
    fn input(bytes: Cow<'static, [u8]>) -> Queued {
        Queued {
            bytes,
            reply: false,
            operation: None,
            resize: None,
        }
    }
}

/// 记录一块待写数据写到了哪里。
struct Writing {
    source: Cow<'static, [u8]>,
    written: usize,
    reply: bool,
    operation: Option<Operation>,
    resize: Option<GridSize>,
}

impl Writing {
    fn new(queued: Queued) -> Writing {
        Writing {
            source: queued.bytes,
            written: 0,
            reply: queued.reply,
            operation: queued.operation,
            resize: queued.resize,
        }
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
    /// 最近检查过的控制代际；只有撤销时才遍历清理积压。
    control: Option<InputPermit>,
    write_list: VecDeque<Queued>,
    writing: Option<Writing>,
    /// Sotty: 写队列里（含正在写的那块）应答的字节数，写完一块才减掉。
    pending_replies: usize,
    /// Sotty: 这一轮丢了多少字节应答。不是 0 时正在丢，收下一批时记日志并清零。
    dropped: usize,
    /// Sotty: 内核 `tick` 返回的下次需要调用的时间，在持锁时更新。
    next_tick: Option<Instant>,
    /// Sotty: 每批从内核取出的东西，复用（见 [`Collected`]）。
    collected: Collected,
    /// Sotty: scrollback 压缩的调度。
    compress: Compress,
}

impl State {
    fn discard_revoked(&mut self) {
        if !self.needs_write() {
            self.control = None;
            return;
        }
        let Some(previous) = &self.control else {
            return;
        };
        let current = previous.current();
        if previous.same_generation(&current) {
            return;
        }
        self.write_list
            .retain(|q| q.operation.as_ref().is_none_or(|op| op.valid_for(&current)));
        if self.writing.as_ref().is_some_and(|w| {
            w.operation
                .as_ref()
                .is_some_and(|op| !op.valid_for(&current))
        }) {
            self.writing = None;
        }
        self.control = self.needs_write().then_some(current);
    }

    fn ensure_next(&mut self) {
        if self.writing.is_none() {
            self.goto_next();
        }
    }

    fn goto_next(&mut self) {
        self.writing = self.write_list.pop_front().map(Writing::new);
        if self.writing.is_none() {
            self.control = None;
        }
    }

    /// Sotty: 一块写完了。
    fn written(&mut self, done: &Writing) {
        if done.reply {
            self.pending_replies -= done.source.len();
        }
    }

    /// Sotty: 一批应答排进写队列。积压加上这一批超过上限时整批丢掉（不会把一条应答切成两半）：积压
    /// 是 0 时上限是 [`MAX_REPLY_BATCH`]，否则是 [`MAX_PENDING_REPLIES`]。开始丢和重新收下时各记
    /// 一条日志。
    fn queue_reply(&mut self, bytes: Vec<u8>) {
        let limit = if self.pending_replies == 0 {
            MAX_REPLY_BATCH
        } else {
            MAX_PENDING_REPLIES
        };
        if self.pending_replies + bytes.len() > limit {
            if self.dropped == 0 {
                debug!(
                    "dropping terminal replies: {} bytes are still waiting to be written",
                    self.pending_replies
                );
            }
            self.dropped += bytes.len();
            return;
        }
        if self.dropped > 0 {
            debug!(
                "taking terminal replies again: dropped {} bytes",
                self.dropped
            );
            self.dropped = 0;
        }
        self.pending_replies += bytes.len();
        self.write_list.push_back(Queued {
            bytes: Cow::Owned(bytes),
            reply: true,
            operation: None,
            resize: None,
        });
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

    /// Sotty: 写队列里还没写出去的字节（正在写的那块剩下的，加上排着的），按顺序拼起来。
    fn unwritten(&self) -> Vec<u8> {
        let mut out = Vec::new();
        if let Some(writing) = &self.writing {
            if let Some(operation) = &writing.operation {
                operation.handoff(writing.remaining_bytes(), &mut out);
            } else {
                out.extend_from_slice(writing.remaining_bytes());
            }
        }
        for queued in &self.write_list {
            if let Some(operation) = &queued.operation {
                operation.handoff(&queued.bytes, &mut out);
            } else {
                out.extend_from_slice(&queued.bytes);
            }
        }
        out
    }
}

/// Sotty: [`PtyIo::drain_recv_channel`] 收到的让线程停下的消息。
enum Stop<T> {
    Shutdown,
    Pause(Sender<Paused<T>>),
}

#[cfg(test)]
mod tests {
    use super::*;

    /// 停下时交还的字节：正在写的那块剩下的，加上排着的输入和应答，按顺序。
    #[test]
    fn unwritten_bytes_keep_their_order() {
        let mut s = State::default();
        assert!(s.unwritten().is_empty());
        s.write_list
            .push_back(Queued::input(Cow::Borrowed(b"abcdef")));
        s.queue_reply(b"R1".to_vec());
        s.write_list.push_back(Queued::input(Cow::Borrowed(b"gh")));
        s.ensure_next();
        let mut current = s.take_current().unwrap();
        current.advance(4);
        s.set_current(Some(current));
        assert_eq!(s.unwritten(), b"efR1gh");
    }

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

    /// XTGETTCAP 的一条应答（复查时用来放大的那种请求）。
    const REPLY: &[u8] =
        b"\x1bP1+r536574756c63=5c455b3538323a323a25703125647825703225647825703325646d\x1b\\";

    /// 一块一块写完（模拟 PTY 可写）。
    fn write_all(s: &mut State) {
        s.ensure_next();
        while let Some(w) = s.take_current() {
            s.written(&w);
            s.goto_next();
        }
    }

    fn queued(s: &State) -> usize {
        s.write_list.iter().map(|q| q.bytes.len()).sum()
    }

    /// 子进程不读输入、应答写不出去：大量小应答排队，积压停在上限以内，多出来的整批丢掉。
    #[test]
    fn replies_stop_queueing_at_the_cap() {
        let mut s = State::default();
        for _ in 0..100_000 {
            s.queue_reply(REPLY.to_vec());
        }
        assert_eq!(queued(&s), s.pending_replies);
        assert!(s.pending_replies <= MAX_PENDING_REPLIES);
        assert!(s.pending_replies > MAX_PENDING_REPLIES - REPLY.len());
        assert!(
            s.write_list
                .iter()
                .all(|q| q.reply && q.bytes[..] == *REPLY)
        );
        assert!(s.dropped > 0);

        // 正好到上限的照收，多一个字节就丢。
        let mut s = State::default();
        s.queue_reply(REPLY.to_vec());
        s.queue_reply(vec![b'x'; MAX_PENDING_REPLIES - REPLY.len()]);
        assert_eq!(s.pending_replies, MAX_PENDING_REPLIES);
        assert_eq!(s.dropped, 0);
        s.queue_reply(vec![b'x']);
        assert_eq!(s.pending_replies, MAX_PENDING_REPLIES);
        assert_eq!(s.dropped, 1);
    }

    /// 写出去以后接着收，也不再算在丢；输入不计入积压，不会被丢。
    #[test]
    fn replies_are_taken_again_once_written() {
        let mut s = State::default();
        for _ in 0..100_000 {
            s.queue_reply(REPLY.to_vec());
        }
        s.write_list
            .push_back(Queued::input(Cow::Borrowed(b"typed")));
        assert_eq!(queued(&s), s.pending_replies + 5);
        write_all(&mut s);
        assert_eq!(s.pending_replies, 0);
        s.queue_reply(REPLY.to_vec());
        assert_eq!(s.dropped, 0);
        assert_eq!(s.pending_replies, REPLY.len());
        assert_eq!(queued(&s), REPLY.len());
    }

    /// 正在写的那块写完之前还算在积压里。
    #[test]
    fn the_reply_being_written_still_counts() {
        let mut s = State::default();
        s.queue_reply(REPLY.to_vec());
        s.ensure_next();
        assert_eq!(s.pending_replies, REPLY.len());
        assert!(s.write_list.is_empty() && s.writing.is_some());
        write_all(&mut s);
        assert_eq!(s.pending_replies, 0);
    }

    /// 队列空着时一批最多收 [`MAX_REPLY_BATCH`]（OSC 52 读剪贴板这种一次性的大应答）；之后再来的
    /// 丢掉，直到写出去。
    #[test]
    fn a_large_reply_is_taken_when_nothing_is_waiting() {
        let mut s = State::default();
        s.queue_reply(vec![b'x'; MAX_REPLY_BATCH]);
        assert_eq!(s.pending_replies, MAX_REPLY_BATCH);
        s.queue_reply(REPLY.to_vec());
        assert_eq!(queued(&s), MAX_REPLY_BATCH);
        assert_eq!(s.dropped, REPLY.len());
    }

    /// 积压是 0 时，超过 [`MAX_REPLY_BATCH`] 的一批也丢；丢了多少记着，重新收下时清零。
    #[test]
    fn a_batch_over_the_batch_cap_is_dropped() {
        let mut s = State::default();
        s.queue_reply(vec![b'x'; MAX_REPLY_BATCH + 1]);
        assert_eq!((s.pending_replies, s.dropped), (0, MAX_REPLY_BATCH + 1));
        assert!(s.write_list.is_empty());
        s.queue_reply(REPLY.to_vec());
        assert_eq!((s.pending_replies, s.dropped), (REPLY.len(), 0));
    }

    /// 默认的剪贴板上限下，一整条 OSC 52 读剪贴板的应答放得进一批。
    #[test]
    fn a_full_clipboard_reply_fits_in_a_batch() {
        let max = sotty_core::ClipboardPolicy::default().max_bytes;
        // `ESC ] 52 ; c ;`、base64、`ESC \`。
        let reply = 7 + max.div_ceil(3) * 4 + 2;
        assert!(reply <= MAX_REPLY_BATCH, "{reply}");
    }

    /// 活动计数变了才重新计时，没变时不往后推。
    #[test]
    fn compression_waits_for_the_activity_to_settle() {
        let t0 = Instant::now();
        let ms = |n| t0 + Duration::from_millis(n);
        let mut c = Compress::default();
        c.observe(0, t0);
        assert_eq!(c.due, None);
        c.observe(3, ms(10));
        assert_eq!(c.due, Some(ms(10) + COMPRESS_IDLE));
        c.observe(3, ms(200));
        assert_eq!(c.due, Some(ms(10) + COMPRESS_IDLE));
        assert!(!c.is_due(ms(200)));
        c.observe(4, ms(200));
        assert_eq!(c.due, Some(ms(200) + COMPRESS_IDLE));
        assert!(!c.is_due(ms(200) + COMPRESS_IDLE - Duration::from_millis(1)));
        assert!(c.is_due(ms(200) + COMPRESS_IDLE));
    }

    /// 还有能压的就隔 `COMPRESS_NEXT` 接着压；压完或者内核不支持就不再醒；没拿到锁隔
    /// `COMPRESS_IDLE` 再试。
    #[test]
    fn compression_steps_until_the_core_is_done() {
        let t0 = Instant::now();
        let mut c = Compress::default();
        c.restart(t0);
        c.stepped(None, t0);
        assert_eq!(c.due, Some(t0 + COMPRESS_IDLE));
        c.stepped(Some((0, CompressStep::Pending)), t0);
        assert_eq!(c.due, Some(t0 + COMPRESS_NEXT));
        c.stepped(Some((0, CompressStep::Complete)), t0);
        assert_eq!(c.due, None);
        c.restart(t0);
        c.stepped(Some((0, CompressStep::Unsupported)), t0);
        assert_eq!(c.due, None);
    }

    /// 主线程的活动已经重新计过时，到期压的时候记下当时的计数，下一次看到同样的计数不再多等一轮。
    #[test]
    fn a_step_takes_the_activity_it_saw() {
        let t0 = Instant::now();
        let mut c = Compress::default();
        c.restart(t0);
        c.stepped(Some((7, CompressStep::Pending)), t0 + COMPRESS_IDLE);
        let due = c.due;
        c.observe(7, t0 + COMPRESS_IDLE);
        assert_eq!(c.due, due);
    }

    /// 起不来的线程：栈大到分配不出来（1 PiB，超过 macOS 用户态的地址空间）。
    fn unstartable() -> Builder {
        Builder::new().stack_size(1 << 50)
    }

    /// 线程起不来、值泄漏掉时不算数，`wait` 不白等。
    #[test]
    fn a_leaked_value_is_not_waited_for() {
        struct Flag(Arc<std::sync::atomic::AtomicBool>);
        impl Drop for Flag {
            fn drop(&mut self) {
                self.0.store(true, std::sync::atomic::Ordering::SeqCst);
            }
        }
        let tracker = PtyTracker::default();
        assert!(spawn_tracked_thread(unstartable(), &tracker, || ()).is_err());
        assert_eq!(tracker.live(), 0);

        let dropped = Arc::new(std::sync::atomic::AtomicBool::new(false));
        reap(unstartable(), &tracker, Flag(dropped.clone()));
        assert!(
            !dropped.load(std::sync::atomic::Ordering::SeqCst),
            "leaked, not dropped"
        );
        assert_eq!(tracker.live(), 0);
        let started = Instant::now();
        assert_eq!(tracker.wait(started + std::time::Duration::from_secs(5)), 0);
        assert!(started.elapsed() < std::time::Duration::from_millis(50));
    }

    /// 计数在值 drop 完之后才减：`wait` 返回时 drop 已经做完；到期时报还剩几个。
    #[test]
    fn the_count_drops_once_the_value_is_dropped() {
        struct Slow(Arc<std::sync::atomic::AtomicBool>);
        impl Drop for Slow {
            fn drop(&mut self) {
                std::thread::sleep(std::time::Duration::from_millis(300));
                self.0.store(true, std::sync::atomic::Ordering::SeqCst);
            }
        }
        let tracker = PtyTracker::default();
        let dropped = Arc::new(std::sync::atomic::AtomicBool::new(false));
        drop_in_background_tracked(Slow(dropped.clone()), &tracker);
        assert_eq!(tracker.live(), 1);
        assert_eq!(tracker.wait(Instant::now()), 1, "already due");
        // 收完就醒，不等到期。
        let started = Instant::now();
        assert_eq!(
            tracker.wait(started + std::time::Duration::from_secs(10)),
            0
        );
        assert!(started.elapsed() < std::time::Duration::from_secs(5));
        assert!(dropped.load(std::sync::atomic::Ordering::SeqCst));
        assert_eq!(tracker.live(), 0);
    }

    /// panic 的线程也减。
    #[test]
    fn a_panicking_thread_is_not_counted_after_it_ends() {
        let tracker = PtyTracker::default();
        let thread =
            spawn_tracked_thread(Builder::new(), &tracker, || panic!("test panic")).unwrap();
        assert!(thread.join().is_err());
        assert_eq!(tracker.live(), 0);
    }
}

#[cfg(test)]
mod guarded_tests;
