//! 回到主线程的消息队列（`docs/design/macos-shell.md` §3.1）。后台线程（PTY、IPC、配置监视、
//! 进程探测、渲染的字形 worker）和原生回调经 [`MainSender`] 投递，主线程用
//! [`MainQueue::take_into`] 一次取走一批。队列从空变成非空时调一次宿主的 [`Waker`]。
//!
//! "队列非空"就是去重标志：上一次叫醒还没被取走时不再叫醒。send 和 take 交错时可能多叫醒
//! 一次、取到空队列，无害；不会漏叫醒。

use std::sync::{Arc, Mutex, MutexGuard, PoisonError};

/// 宿主提供：队列从空变成非空时调一次，叫主线程来取。
///
/// 任意线程都可能调（包括主线程），调用时不持有队列的锁。实现必须线程安全，而且只能投递
/// （winit 的 `EventLoopProxy::send_event`、`CFRunLoopWakeUp`、`DispatchQueue.main.async`），
/// 不能同步调回 appcore。
pub trait Waker: Send + Sync {
    fn wake(&self);
}

/// 换回队列里的缓冲区容量超过它就收缩：PTY 输出暴涨时的一大批过去以后，不一直占着那块内存。
const KEEP_CAPACITY: usize = 4096;

struct State<M> {
    queue: Vec<M>,
    /// 主线程那头（[`MainQueue`]）没了。
    closed: bool,
}

struct Shared<M> {
    state: Mutex<State<M>>,
    waker: Arc<dyn Waker>,
}

impl<M> Shared<M> {
    /// 持锁期间只做 push、判空和交换，不会 panic；万一中毒也照常用，不让一个线程的 panic
    /// 连累主线程。
    fn lock(&self) -> MutexGuard<'_, State<M>> {
        self.state.lock().unwrap_or_else(PoisonError::into_inner)
    }
}

/// 主线程持有的一头。drop 时关掉队列：之后 [`MainSender::send`] 返回 false，排着的消息跟着
/// 丢掉（消息里的回复通道随之断开，等回复的线程立刻知道）。
pub struct MainQueue<M> {
    shared: Arc<Shared<M>>,
}

/// 投递的一头，可以复制、可以发到任意线程。
pub struct MainSender<M> {
    shared: Arc<Shared<M>>,
}

impl<M> Clone for MainSender<M> {
    fn clone(&self) -> Self {
        MainSender {
            shared: self.shared.clone(),
        }
    }
}

impl<M> MainQueue<M> {
    pub fn new(waker: Arc<dyn Waker>) -> Self {
        MainQueue {
            shared: Arc::new(Shared {
                state: Mutex::new(State {
                    queue: Vec::new(),
                    closed: false,
                }),
                waker,
            }),
        }
    }

    pub fn sender(&self) -> MainSender<M> {
        MainSender {
            shared: self.shared.clone(),
        }
    }

    /// 主线程调：按发送顺序取走全部消息，放进 `out`。
    ///
    /// `out` 是空的时候和内部的缓冲区整个交换，调用方处理完 `clear` 掉、下一轮再传进来，两边的
    /// 容量都留着，稳态下不分配内存。换进队列的缓冲区超过 [`KEEP_CAPACITY`] 条时收缩。`out`
    /// 不空时接在后面。
    ///
    /// 处理这一批时又 send 的消息不会进这一批：它进的是换进去的那个空缓冲区，会再叫醒一次，
    /// 下一轮才取到。
    pub fn take_into(&self, out: &mut Vec<M>) {
        let mut state = self.shared.lock();
        if out.is_empty() {
            std::mem::swap(&mut state.queue, out);
            if state.queue.capacity() > KEEP_CAPACITY {
                state.queue.shrink_to(KEEP_CAPACITY);
            }
        } else {
            out.append(&mut state.queue);
        }
    }
}

impl<M> Drop for MainQueue<M> {
    fn drop(&mut self) {
        let mut state = self.shared.lock();
        state.closed = true;
        let dropped = std::mem::take(&mut state.queue);
        drop(state);
        // 消息的析构（比如回复通道断开）放在锁外面。
        drop(dropped);
    }
}

impl<M> MainSender<M> {
    /// 任意线程调。返回 false 表示主线程那头已经没了，`msg` 丢掉。
    pub fn send(&self, msg: M) -> bool {
        let mut state = self.shared.lock();
        if state.closed {
            return false;
        }
        let first = state.queue.is_empty();
        state.queue.push(msg);
        drop(state);
        if first {
            self.shared.waker.wake();
        }
        true
    }
}

#[cfg(test)]
mod tests {
    use std::sync::atomic::{AtomicUsize, Ordering};
    use std::sync::{OnceLock, mpsc};
    use std::time::Duration;

    use super::*;

    #[derive(Default)]
    struct Count(AtomicUsize);

    impl Waker for Count {
        fn wake(&self) {
            self.0.fetch_add(1, Ordering::SeqCst);
        }
    }

    impl Count {
        fn get(&self) -> usize {
            self.0.load(Ordering::SeqCst)
        }
    }

    fn queue() -> (MainQueue<u32>, MainSender<u32>, Arc<Count>) {
        let waker = Arc::new(Count::default());
        let queue = MainQueue::new(waker.clone());
        let tx = queue.sender();
        (queue, tx, waker)
    }

    #[test]
    fn wakes_once_per_batch_and_keeps_the_order() {
        let (queue, tx, waker) = queue();
        let mut out = Vec::new();
        queue.take_into(&mut out);
        assert!(out.is_empty());
        assert_eq!(waker.get(), 0, "taking from an empty queue does not wake");

        for n in 1..=3 {
            assert!(tx.send(n));
        }
        assert_eq!(waker.get(), 1, "three sends, one wake");
        queue.take_into(&mut out);
        assert_eq!(out, [1, 2, 3]);
        out.clear();

        assert!(tx.send(4));
        assert_eq!(waker.get(), 2, "the queue was empty again");
        queue.take_into(&mut out);
        assert_eq!(out, [4]);
    }

    #[test]
    fn sends_while_handling_a_batch_wait_for_the_next_round() {
        let (queue, tx, waker) = queue();
        tx.send(1);
        let mut out = Vec::new();
        queue.take_into(&mut out);
        assert_eq!(waker.get(), 1);
        for msg in out.drain(..) {
            // 处理消息时主线程自己又发了一条。
            tx.send(msg + 10);
        }
        assert_eq!(waker.get(), 2, "the new message wakes again");
        queue.take_into(&mut out);
        assert_eq!(out, [11]);
    }

    #[test]
    fn buffers_are_swapped_not_reallocated() {
        let (queue, tx, _) = queue();
        let mut out: Vec<u32> = Vec::with_capacity(64);
        let ours = out.as_ptr();
        tx.send(1);
        queue.take_into(&mut out);
        assert_eq!(out, [1]);
        assert_ne!(out.as_ptr(), ours, "swapped, not appended");
        out.clear();
        // 第一轮换进去的是我们那个容量 64 的缓冲区，这 10 条不用扩容，第二轮原样换回来。
        for n in 0..10 {
            tx.send(n);
        }
        queue.take_into(&mut out);
        assert_eq!(out.as_ptr(), ours);
        assert_eq!(out.len(), 10);
    }

    #[test]
    fn a_burst_does_not_keep_its_capacity() {
        let (queue, tx, _) = queue();
        let mut out = Vec::new();
        for n in 0..10_000 {
            tx.send(n);
        }
        queue.take_into(&mut out);
        assert!(out.capacity() >= 10_000);
        out.clear();
        // 大缓冲区换回队列时收缩，下一轮换出来的就是收缩过的。
        tx.send(1);
        queue.take_into(&mut out);
        out.clear();
        tx.send(2);
        queue.take_into(&mut out);
        assert_eq!(out, [2]);
        assert!(out.capacity() < 10_000, "{}", out.capacity());
    }

    #[test]
    fn a_non_empty_out_gets_the_batch_appended() {
        let (queue, tx, _) = queue();
        let mut out = vec![7];
        tx.send(8);
        tx.send(9);
        queue.take_into(&mut out);
        assert_eq!(out, [7, 8, 9]);
        out.clear();
        queue.take_into(&mut out);
        assert!(out.is_empty());
    }

    #[test]
    fn dropping_the_queue_closes_it_and_drops_queued_messages() {
        let waker = Arc::new(Count::default());
        let queue = MainQueue::new(waker.clone());
        let tx = queue.sender();
        let (reply, replies) = mpsc::channel::<()>();
        assert!(tx.send(reply));
        drop(queue);
        // 排着的回复通道断开了：等回复的一方不用等到超时。
        assert_eq!(replies.try_recv(), Err(mpsc::TryRecvError::Disconnected));
        let (late, _keep) = mpsc::channel::<()>();
        assert!(!tx.send(late));
        assert_eq!(waker.get(), 1);
    }

    /// 宿主的 wake 里同步再 send 一次：要是 send 持着锁调 wake，这里会死锁。
    #[test]
    fn wake_runs_without_the_lock_held() {
        struct Resend(OnceLock<MainSender<u32>>);
        impl Waker for Resend {
            fn wake(&self) {
                if let Some(tx) = self.0.get() {
                    tx.send(99);
                }
            }
        }
        let waker = Arc::new(Resend(OnceLock::new()));
        let queue = MainQueue::new(waker.clone());
        waker.0.set(queue.sender()).ok().unwrap();
        let tx = queue.sender();
        let (done, finished) = mpsc::channel();
        std::thread::spawn(move || {
            tx.send(1);
            done.send(()).unwrap();
        });
        if finished.recv_timeout(Duration::from_secs(5)).is_err() {
            // 锁被卡死的线程拿着：drop 队列也要拿锁，会把测试一起卡住。
            std::mem::forget(queue);
            panic!("send deadlocked while waking");
        }
        let mut out = Vec::new();
        queue.take_into(&mut out);
        assert_eq!(out, [1, 99]);
    }

    /// 主线程只在被叫醒时才取：漏一次叫醒，排着的消息就再没人取（afb 的变异：判空和 push
    /// 分两次拿锁，第 0 轮就卡住）。
    #[test]
    fn no_wake_is_lost_under_contention() {
        const THREADS: u32 = 8;
        const EACH: u32 = 20_000;
        struct Signal(Mutex<mpsc::Sender<()>>);
        impl Waker for Signal {
            fn wake(&self) {
                let _ = self.0.lock().unwrap().send(());
            }
        }
        for round in 0..5 {
            let (signal, woken) = mpsc::channel();
            let queue = MainQueue::new(Arc::new(Signal(Mutex::new(signal))));
            let senders: Vec<_> = (0..THREADS)
                .map(|t| {
                    let tx = queue.sender();
                    std::thread::spawn(move || {
                        for i in 0..EACH {
                            tx.send(t * EACH + i);
                        }
                    })
                })
                .collect();
            let mut got = 0;
            let mut out = Vec::new();
            while got < (THREADS * EACH) as usize {
                if woken.recv_timeout(Duration::from_secs(3)).is_err() {
                    queue.take_into(&mut out);
                    panic!(
                        "round {round}: no wake for 3 s, {} received, {} left queued",
                        got,
                        out.len()
                    );
                }
                queue.take_into(&mut out);
                got += out.len();
                out.clear();
            }
            for s in senders {
                s.join().unwrap();
            }
        }
    }

    #[test]
    fn concurrent_senders_lose_nothing() {
        const THREADS: u32 = 8;
        const EACH: u32 = 1000;
        let (queue, tx, waker) = queue();
        let senders: Vec<_> = (0..THREADS)
            .map(|t| {
                let tx = tx.clone();
                std::thread::spawn(move || {
                    for i in 0..EACH {
                        assert!(tx.send(t * EACH + i));
                    }
                })
            })
            .collect();
        let mut got = Vec::new();
        let mut out = Vec::new();
        while got.len() < (THREADS * EACH) as usize {
            queue.take_into(&mut out);
            got.append(&mut out);
            std::thread::yield_now();
        }
        for s in senders {
            s.join().unwrap();
        }
        // 每个线程自己的消息保持发送顺序。
        for t in 0..THREADS {
            let mine: Vec<_> = got.iter().filter(|&&m| m / EACH == t).copied().collect();
            assert_eq!(mine, (t * EACH..(t + 1) * EACH).collect::<Vec<_>>());
        }
        let wakes = waker.get();
        assert!(
            (1..=(THREADS * EACH) as usize).contains(&wakes),
            "{wakes} wakes"
        );
    }
}
