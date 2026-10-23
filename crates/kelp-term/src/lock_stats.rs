//! PTY 线程持有内核锁的统计（feature `lock-stats`，默认不编译，零开销）。
//!
//! 用来回答 kelp-render 设计文档 §9.1 的问题：负载高时主线程拿锁要等几十毫秒，是 PTY 线程
//! 持锁本身就长（解析得慢），还是持锁期间被调度器挤下了 CPU。每次持锁记下墙钟时长、这段
//! 时间里本线程实际用掉的 CPU 时间（`CLOCK_THREAD_CPUTIME_ID`）和解析的字节数：墙钟远大于
//! CPU 时间就是被挤下了 CPU。
//!
//! 记录放在进程级的缓冲里（基准程序在一个进程里跑），[`take`] 取走，[`Summary`] 汇总。

use std::sync::Mutex;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{Duration, Instant};

/// 一次持锁。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Hold {
    /// 拿到锁到放锁的墙钟时长。
    pub wall: Duration,
    /// 同一段时间里本线程实际在 CPU 上的时长。
    pub cpu: Duration,
    /// 这次交给内核解析的字节数。
    pub bytes: usize,
}

/// 最多攒这么多条，再多就只计数不记（256 MB 的日志按 64 KB 一块约 4000 条）。
const MAX_RECORDS: usize = 1 << 20;

static RECORDS: Mutex<Vec<Hold>> = Mutex::new(Vec::new());
static DROPPED: AtomicU64 = AtomicU64::new(0);

/// 取走目前攒下的记录，以及因为超过上限没记下的条数。
pub fn take() -> (Vec<Hold>, u64) {
    let records = std::mem::take(&mut *RECORDS.lock().unwrap_or_else(|e| e.into_inner()));
    let dropped = DROPPED.swap(0, Ordering::Relaxed);
    (records, dropped)
}

pub(crate) fn record(hold: Hold) {
    let mut records = RECORDS.lock().unwrap_or_else(|e| e.into_inner());
    if records.len() < MAX_RECORDS {
        records.push(hold);
    } else {
        DROPPED.fetch_add(1, Ordering::Relaxed);
    }
}

/// 本线程到目前为止用掉的 CPU 时间。
#[cfg(unix)]
pub(crate) fn thread_cpu() -> Duration {
    let mut ts = libc::timespec {
        tv_sec: 0,
        tv_nsec: 0,
    };
    // SAFETY: ts 是有效的 timespec，CLOCK_THREAD_CPUTIME_ID 在 macOS 和 Linux 上都支持。
    if unsafe { libc::clock_gettime(libc::CLOCK_THREAD_CPUTIME_ID, &mut ts) } != 0 {
        return Duration::ZERO;
    }
    Duration::new(ts.tv_sec as u64, ts.tv_nsec as u32)
}

// TODO(windows): GetThreadTimes。拿不到时 CPU 时间记 0，只看墙钟。
#[cfg(not(unix))]
pub(crate) fn thread_cpu() -> Duration {
    Duration::ZERO
}

/// 一次持锁的计时：拿到锁时 [`start`](Self::start)，drop 时记录（没 start 过就不记）。
/// 调用方让它比锁晚 drop（先声明），记录就发生在放锁之后；提前返回时也会记。
#[derive(Default)]
pub(crate) struct HoldGuard {
    started: Option<(Instant, Duration)>,
    /// 到目前为止解析的字节数，调用方边解析边更新。
    pub(crate) bytes: usize,
}

impl HoldGuard {
    pub(crate) fn start(&mut self) {
        self.started = Some((Instant::now(), thread_cpu()));
    }
}

impl Drop for HoldGuard {
    fn drop(&mut self) {
        if let Some((wall, cpu)) = self.started.take() {
            record(Hold {
                wall: wall.elapsed(),
                cpu: thread_cpu().saturating_sub(cpu),
                bytes: self.bytes,
            });
        }
    }
}

/// 一组记录的分布。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Summary {
    pub count: usize,
    pub wall_p50: Duration,
    pub wall_p99: Duration,
    pub wall_max: Duration,
    pub cpu_p50: Duration,
    pub cpu_p99: Duration,
    pub cpu_max: Duration,
    /// 被挤下 CPU 的时间（墙钟减 CPU）的 p99 和最大值。
    pub off_cpu_p99: Duration,
    pub off_cpu_max: Duration,
    pub bytes_p50: usize,
    pub bytes_p99: usize,
    pub bytes_max: usize,
}

impl Summary {
    /// 没有记录时是 `None`。
    pub fn of(holds: &[Hold]) -> Option<Summary> {
        if holds.is_empty() {
            return None;
        }
        let sorted = |f: &dyn Fn(&Hold) -> Duration| {
            let mut v: Vec<Duration> = holds.iter().map(f).collect();
            v.sort_unstable();
            v
        };
        let wall = sorted(&|h| h.wall);
        let cpu = sorted(&|h| h.cpu);
        let off = sorted(&|h| h.wall.saturating_sub(h.cpu));
        let mut bytes: Vec<usize> = holds.iter().map(|h| h.bytes).collect();
        bytes.sort_unstable();
        Some(Summary {
            count: holds.len(),
            wall_p50: percentile(&wall, 50),
            wall_p99: percentile(&wall, 99),
            wall_max: *wall.last().unwrap(),
            cpu_p50: percentile(&cpu, 50),
            cpu_p99: percentile(&cpu, 99),
            cpu_max: *cpu.last().unwrap(),
            off_cpu_p99: percentile(&off, 99),
            off_cpu_max: *off.last().unwrap(),
            bytes_p50: percentile(&bytes, 50),
            bytes_p99: percentile(&bytes, 99),
            bytes_max: *bytes.last().unwrap(),
        })
    }
}

impl std::fmt::Display for Summary {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        let ms = |d: Duration| d.as_secs_f64() * 1e3;
        write!(
            f,
            "{} holds; wall p50/p99/max {:.3}/{:.3}/{:.3} ms; cpu p50/p99/max {:.3}/{:.3}/{:.3} ms; \
             off-cpu p99/max {:.3}/{:.3} ms; bytes p50/p99/max {}/{}/{}",
            self.count,
            ms(self.wall_p50),
            ms(self.wall_p99),
            ms(self.wall_max),
            ms(self.cpu_p50),
            ms(self.cpu_p99),
            ms(self.cpu_max),
            ms(self.off_cpu_p99),
            ms(self.off_cpu_max),
            self.bytes_p50,
            self.bytes_p99,
            self.bytes_max,
        )
    }
}

/// 最近秩法：第 ceil(p% × n) 个（从 1 数）。
fn percentile<T: Copy>(sorted: &[T], p: usize) -> T {
    let rank = (sorted.len() * p).div_ceil(100).max(1);
    sorted[rank - 1]
}

#[cfg(test)]
mod tests {
    use super::*;

    fn hold(wall_ms: u64, cpu_ms: u64, bytes: usize) -> Hold {
        Hold {
            wall: Duration::from_millis(wall_ms),
            cpu: Duration::from_millis(cpu_ms),
            bytes,
        }
    }

    #[test]
    fn summary_separates_slow_parsing_from_being_descheduled() {
        assert_eq!(Summary::of(&[]), None);
        // 99 次 1 ms 都在 CPU 上；1 次墙钟 40 ms 但只用了 2 ms CPU：被挤下了 38 ms。
        let mut holds: Vec<Hold> = (0..99).map(|_| hold(1, 1, 65_535)).collect();
        holds.push(hold(40, 2, 65_535));
        let s = Summary::of(&holds).unwrap();
        assert_eq!(s.count, 100);
        assert_eq!(s.wall_p50, Duration::from_millis(1));
        assert_eq!(s.wall_p99, Duration::from_millis(1));
        assert_eq!(s.wall_max, Duration::from_millis(40));
        assert_eq!(s.cpu_max, Duration::from_millis(2));
        assert_eq!(s.off_cpu_max, Duration::from_millis(38));
        assert_eq!(s.bytes_max, 65_535);
        assert!(
            s.to_string()
                .starts_with("100 holds; wall p50/p99/max 1.000/1.000/40.000 ms")
        );
    }

    /// 复查发现：拿到锁以后中途 `return Err`，这次持锁没有记录。guard 在 drop 时记，提前
    /// 返回也一样；没开始过（没拿到锁）就不记。
    #[test]
    fn a_hold_is_recorded_even_on_an_early_return() {
        fn read(fail: bool) -> Result<(), ()> {
            let mut hold = HoldGuard::default();
            hold.start();
            hold.bytes = 7;
            if fail {
                return Err(());
            }
            hold.bytes = 9;
            Ok(())
        }
        let _ = take();
        let _ = read(true);
        let _ = read(false);
        drop(HoldGuard::default());
        let (holds, dropped) = take();
        assert_eq!(dropped, 0);
        let bytes: Vec<usize> = holds.iter().map(|h| h.bytes).collect();
        assert_eq!(bytes, [7, 9]);
    }

    #[test]
    fn thread_cpu_time_advances_with_work_but_not_with_sleep() {
        let t0 = thread_cpu();
        std::thread::sleep(Duration::from_millis(50));
        let slept = thread_cpu().saturating_sub(t0);
        assert!(slept < Duration::from_millis(20), "{slept:?}");
        // 忙等到 CPU 时间涨了 5 ms（负载高时墙钟会长得多，最多等 5 s）。
        let t1 = thread_cpu();
        let start = Instant::now();
        let mut x = 0u64;
        while thread_cpu().saturating_sub(t1) < Duration::from_millis(5) {
            assert!(
                start.elapsed() < Duration::from_secs(5),
                "cpu time never advanced"
            );
            for _ in 0..10_000 {
                x = x.wrapping_mul(6364136223846793005).wrapping_add(1);
            }
        }
        std::hint::black_box(x);
    }
}
