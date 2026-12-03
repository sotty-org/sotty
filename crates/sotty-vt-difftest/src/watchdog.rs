//! 用例看门狗：一个测试卡住（变异检查里常见的死循环）超过时限，就打印测试名和卡住的用例、终止整个进程，
//! 免得一跑几个小时还占着共享的构建锁。
//!
//! 测试线程第一次建 [`crate::sotty::Sotty`] 时自动登记，从那时起计时；随机用例的循环每例调一次 [`case`]，
//! 记下种子和用例编号，计时从这一例重新算。线程结束时自动注销。时限默认 300 s，
//! `SOTTY_DIFFTEST_CASE_TIMEOUT`（秒）可以改。
//!
//! 超时直接 abort，不是 panic：卡住的是测试线程自己，看门狗线程 panic 只会结束它自己，停不下测试。
//! 信息直接写 stderr，不走 `eprintln!`（测试线程起的线程会继承输出捕获，abort 之后捕获的内容不打印）。

use std::collections::HashMap;
use std::io::Write;
use std::sync::{Mutex, Once};
use std::thread::{self, ThreadId};
use std::time::{Duration, Instant};

struct Slot {
    test: String,
    since: Instant,
    case: Option<(u64, usize)>,
}

static SLOTS: Mutex<Option<HashMap<ThreadId, Slot>>> = Mutex::new(None);
static START: Once = Once::new();

/// 线程退出时注销。
struct Guard;

impl Drop for Guard {
    fn drop(&mut self) {
        if let Ok(mut slots) = SLOTS.lock()
            && let Some(slots) = slots.as_mut()
        {
            slots.remove(&thread::current().id());
        }
    }
}

thread_local! {
    static GUARD: Guard = const { Guard };
}

fn limit() -> Duration {
    let secs = std::env::var("SOTTY_DIFFTEST_CASE_TIMEOUT")
        .ok()
        .and_then(|v| v.parse().ok())
        .unwrap_or(300);
    Duration::from_secs(secs)
}

fn watch(limit: Duration) {
    loop {
        thread::sleep(Duration::from_secs(1));
        let slots = SLOTS.lock().unwrap_or_else(|e| e.into_inner());
        let Some(stuck) = slots
            .as_ref()
            .and_then(|s| s.values().find(|s| s.since.elapsed() > limit))
        else {
            continue;
        };
        let at = match stuck.case {
            Some((seed, i)) => format!("seed {seed:#x} 的第 {i} 例"),
            None => "没有登记用例，从测试第一次建终端算起".to_string(),
        };
        let _ = writeln!(
            std::io::stderr(),
            "difftest 看门狗：{}（{at}）超过 {} s 没有结束，终止进程",
            stuck.test,
            limit.as_secs()
        );
        std::process::abort();
    }
}

/// 登记当前线程（已经登记过就只更新 `case`）。
fn touch(case: Option<(u64, usize)>) {
    START.call_once(|| {
        let limit = limit();
        thread::Builder::new()
            .name("difftest-watchdog".into())
            .spawn(move || watch(limit))
            .expect("起看门狗线程");
    });
    GUARD.with(|_| {});
    let me = thread::current();
    let mut slots = SLOTS.lock().unwrap_or_else(|e| e.into_inner());
    let slots = slots.get_or_insert_with(HashMap::new);
    let now = Instant::now();
    let slot = slots.entry(me.id()).or_insert_with(|| Slot {
        test: me.name().unwrap_or("?").to_string(),
        since: now,
        case: None,
    });
    if case.is_some() {
        slot.since = now;
        slot.case = case;
    }
}

/// 测试线程建终端时调，从这时起计时。
pub(crate) fn register() {
    touch(None);
}

/// 随机用例的循环每例开头调：记下种子和编号，计时从这一例重新算。
pub fn case(seed: u64, i: usize) {
    touch(Some((seed, i)));
}
