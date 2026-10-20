//! 测试用的小工具。

use std::sync::mpsc::{self, RecvTimeoutError};
use std::time::Duration;

/// GPU 测试的期限：正常几秒内画完，留足机器负载很高时的余量。
pub const GPU_DEADLINE: Duration = Duration::from_secs(120);

/// 在单独的线程里跑 `body`，最多等 `limit`：超时就让测试失败，而不是一直挂着。离屏渲染
/// 读回像素时等 GPU 没有超时（`device.poll(Wait)`），负载很高时可能一直不返回，CPU 是 0。
/// 卡住的线程留在后台，测试进程结束时一起退出。`body` 里的 panic 照原样传出来。
pub fn with_deadline<T: Send + 'static>(
    limit: Duration,
    body: impl FnOnce() -> T + Send + 'static,
) -> T {
    let (tx, rx) = mpsc::channel();
    let handle = std::thread::spawn(move || {
        let _ = tx.send(body());
    });
    match rx.recv_timeout(limit) {
        Ok(value) => value,
        Err(RecvTimeoutError::Disconnected) => match handle.join() {
            Err(panic) => std::panic::resume_unwind(panic),
            Ok(()) => unreachable!("the body sends before returning"),
        },
        Err(RecvTimeoutError::Timeout) => panic!("test did not finish within {limit:?}"),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn returns_the_value_or_fails_instead_of_hanging() {
        assert_eq!(with_deadline(Duration::from_secs(5), || 42), 42);
        let hang = std::panic::catch_unwind(|| {
            with_deadline(Duration::from_millis(100), || {
                std::thread::sleep(Duration::from_secs(60));
            })
        });
        assert!(hang.is_err(), "a body that never finishes fails the test");
        let inner = std::panic::catch_unwind(|| {
            with_deadline(Duration::from_secs(5), || panic!("boom"));
        });
        assert!(inner.is_err(), "panics inside the body propagate");
    }
}
