//! 可撤销的 PTY 操作。权限锁只覆盖一次非阻塞 write 或 resize，不覆盖等待可写的时间。

use std::io;
use std::sync::{Arc, Mutex, PoisonError};

/// 已提交操作的状态；Written 只表示进入 PTY，不表示程序执行完成。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum InputStatus {
    Accepted {
        written: usize,
    },
    Written {
        bytes: usize,
    },
    Canceled,
    Partial {
        written: usize,
    },
    Failed {
        written: usize,
    },
    /// 本地输入已交给升级进程，后续结果不再由这份 receipt 跟踪。
    Transferred {
        written: usize,
        remaining: usize,
    },
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum InputError {
    Revoked,
    Full,
    Closed,
}

impl std::fmt::Display for InputError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(match self {
            Self::Revoked => "input authority revoked",
            Self::Full => "input queue full",
            Self::Closed => "PTY closed",
        })
    }
}
impl std::error::Error for InputError {}

struct State {
    generation: u64,
    bytes: usize,
    inputs: usize,
    resizes: usize,
    max_bytes: usize,
}

/// 一个 pane 的输入权限。所有人类输入必须共用它，内核的协议应答不受它限制。
/// 一个 authority 不能同时用于多个 PTY。permit 是进程内能力，不是网络认证凭据。
pub struct InputAuthority(Arc<Mutex<State>>);

impl InputAuthority {
    pub fn new(max_pending_bytes: usize) -> Self {
        Self(Arc::new(Mutex::new(State {
            generation: 1,
            bytes: 0,
            inputs: 0,
            resizes: 0,
            max_bytes: max_pending_bytes,
        })))
    }

    /// 调整后续入队的预算，不释放已占用的字节/操作数。usize::MAX 保留本地输入的无界队列策略。
    pub fn set_limit(&self, max_pending_bytes: usize) {
        self.0
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .max_bytes = max_pending_bytes;
    }

    pub fn permit(&self) -> InputPermit {
        self.make_permit(false)
    }

    /// 本地输入允许在升级交接时转移尚未写出的部分；远程输入用 permit()。
    pub fn local_permit(&self) -> InputPermit {
        self.make_permit(true)
    }

    fn make_permit(&self, handoff: bool) -> InputPermit {
        InputPermit {
            handoff,
            generation: self
                .0
                .lock()
                .unwrap_or_else(PoisonError::into_inner)
                .generation,
            state: self.0.clone(),
        }
    }

    /// 返回以后，旧代不会再写入一个字节或应用尺寸。已经写进 PTY 的字节不能撤回。
    /// 被撤销的队列内存仍计入预算，直到 PTY 线程丢弃它，避免撤销/重连绕过积压上限。
    /// 活 PTY 的调用方随后必须发送 PtyMsg::Activity 唤醒清理，即便后续输入/尺寸因预算不足被拒绝。
    pub fn revoke(&self) {
        let mut state = self.0.lock().unwrap_or_else(PoisonError::into_inner);
        state.generation = state
            .generation
            .checked_add(1)
            .expect("input generation exhausted");
    }
}

#[derive(Clone)]
pub struct InputPermit {
    handoff: bool,
    state: Arc<Mutex<State>>,
    generation: u64,
}

impl InputPermit {
    pub(crate) fn current(&self) -> Self {
        let mut current = self.clone();
        current.generation = self
            .state
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .generation;
        current
    }

    pub(crate) fn same_generation(&self, other: &Self) -> bool {
        Arc::ptr_eq(&self.state, &other.state) && self.generation == other.generation
    }

    pub(crate) fn reserve(&self, bytes: usize, resize: bool) -> Result<Operation, InputError> {
        let mut state = self.state.lock().unwrap_or_else(PoisonError::into_inner);
        if state.generation != self.generation {
            return Err(InputError::Revoked);
        }
        // 空输入也算一个操作，防止无字节消息把 channel 填满；尺寸有独立额度。
        if (resize && state.resizes >= 64)
            || (!resize
                && ((state.max_bytes != usize::MAX && state.inputs >= 1024)
                    || bytes > state.max_bytes.saturating_sub(state.bytes)))
        {
            return Err(InputError::Full);
        }
        if resize {
            state.resizes += 1;
        } else {
            state.inputs += 1;
            state.bytes += bytes;
        }
        Ok(Operation {
            receipt: InputReceipt {
                permit: self.clone(),
                status: Arc::new(Mutex::new(InputStatus::Accepted { written: 0 })),
            },
            bytes,
            resize,
        })
    }
}

/// 可以跨线程读取；不等待 PTY，不触发重放。
#[derive(Clone)]
pub struct InputReceipt {
    permit: InputPermit,
    status: Arc<Mutex<InputStatus>>,
}

impl InputReceipt {
    pub fn status(&self) -> InputStatus {
        let state = self
            .permit
            .state
            .lock()
            .unwrap_or_else(PoisonError::into_inner);
        let status = *self.status.lock().unwrap_or_else(PoisonError::into_inner);
        if state.generation != self.permit.generation {
            canceled(status)
        } else {
            status
        }
    }
}

fn canceled(status: InputStatus) -> InputStatus {
    match status {
        InputStatus::Accepted { written: 0 } => InputStatus::Canceled,
        InputStatus::Accepted { written } => InputStatus::Partial { written },
        other => other,
    }
}

/// 随队列移动的预算与完成状态；drop 覆盖 channel 断开、线程退出和交接取消。
pub(crate) struct Operation {
    receipt: InputReceipt,
    bytes: usize,
    resize: bool,
}

impl std::fmt::Debug for Operation {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Operation")
            .field("bytes", &self.bytes)
            .field("resize", &self.resize)
            .finish()
    }
}

impl Operation {
    pub(crate) fn permit(&self) -> InputPermit {
        self.receipt.permit.clone()
    }

    pub(crate) fn valid_for(&self, current: &InputPermit) -> bool {
        if Arc::ptr_eq(&self.receipt.permit.state, &current.state) {
            self.receipt.permit.generation == current.generation
        } else {
            self.valid()
        }
    }

    pub(crate) fn handoff(&self, remaining: &[u8], out: &mut Vec<u8>) {
        if !self.receipt.permit.handoff || self.resize {
            return;
        }
        let state = self
            .receipt
            .permit
            .state
            .lock()
            .unwrap_or_else(PoisonError::into_inner);
        let mut status = self
            .receipt
            .status
            .lock()
            .unwrap_or_else(PoisonError::into_inner);
        if state.generation != self.receipt.permit.generation {
            *status = canceled(*status);
            return;
        }
        if let InputStatus::Accepted { written } = *status {
            out.extend_from_slice(remaining);
            *status = InputStatus::Transferred {
                written,
                remaining: remaining.len(),
            };
        }
    }

    pub(crate) fn receipt(&self) -> InputReceipt {
        self.receipt.clone()
    }

    pub(crate) fn valid(&self) -> bool {
        self.receipt
            .permit
            .state
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .generation
            == self.receipt.permit.generation
    }

    /// None 表示已撤销。回调必须是非阻塞写或尺寸更新，不得再获取权限锁。
    pub(crate) fn run(
        &self,
        action: impl FnOnce() -> io::Result<usize>,
    ) -> Option<io::Result<usize>> {
        let state = self
            .receipt
            .permit
            .state
            .lock()
            .unwrap_or_else(PoisonError::into_inner);
        let mut status = self
            .receipt
            .status
            .lock()
            .unwrap_or_else(PoisonError::into_inner);
        if state.generation != self.receipt.permit.generation {
            *status = canceled(*status);
            return None;
        }
        let InputStatus::Accepted { written } = *status else {
            return None;
        };
        let result = action();
        match &result {
            Ok(n) => {
                let total = written + n;
                *status = if total == self.bytes {
                    InputStatus::Written { bytes: total }
                } else {
                    InputStatus::Accepted { written: total }
                };
            }
            Err(e)
                if matches!(
                    e.kind(),
                    io::ErrorKind::WouldBlock | io::ErrorKind::Interrupted
                ) => {}
            Err(_) => *status = InputStatus::Failed { written },
        }
        Some(result)
    }
}

impl Drop for Operation {
    fn drop(&mut self) {
        let mut state = self
            .receipt
            .permit
            .state
            .lock()
            .unwrap_or_else(PoisonError::into_inner);
        let mut status = self
            .receipt
            .status
            .lock()
            .unwrap_or_else(PoisonError::into_inner);
        if state.generation != self.receipt.permit.generation {
            *status = canceled(*status);
        } else if let InputStatus::Accepted { written } = *status {
            *status = InputStatus::Failed { written };
        }
        if self.resize {
            state.resizes -= 1;
        } else {
            state.inputs -= 1;
            state.bytes -= self.bytes;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn revoked_pending_and_partial_operations_cannot_write_again() {
        let authority = InputAuthority::new(8);
        let permit = authority.permit();
        let first = permit.reserve(4, false).unwrap();
        let second = permit.reserve(4, false).unwrap();
        let one = first.receipt();
        let two = second.receipt();
        assert_eq!(first.run(|| Ok(2)).unwrap().unwrap(), 2);
        authority.revoke();
        assert_eq!(one.status(), InputStatus::Partial { written: 2 });
        assert_eq!(two.status(), InputStatus::Canceled);
        assert!(first.run(|| panic!("old write")).is_none());
        assert!(second.run(|| panic!("old write")).is_none());
        assert!(matches!(permit.reserve(1, false), Err(InputError::Revoked)));
        assert!(matches!(
            authority.permit().reserve(1, false),
            Err(InputError::Full)
        ));
        drop((first, second));
        let fresh = authority.permit().reserve(8, false).unwrap();
        let receipt = fresh.receipt();
        fresh.run(|| Ok(8)).unwrap().unwrap();
        drop(fresh);
        authority.revoke();
        assert_eq!(receipt.status(), InputStatus::Written { bytes: 8 });
    }

    #[test]
    fn resize_budget_is_independent_and_empty_input_is_bounded() {
        let authority = InputAuthority::new(0);
        let permit = authority.permit();
        let inputs: Vec<_> = (0..1024)
            .map(|_| permit.reserve(0, false).unwrap())
            .collect();
        assert!(matches!(permit.reserve(0, false), Err(InputError::Full)));
        let resizes: Vec<_> = (0..64).map(|_| permit.reserve(0, true).unwrap()).collect();
        assert!(matches!(permit.reserve(0, true), Err(InputError::Full)));
        drop((inputs, resizes));
        assert!(permit.reserve(0, false).is_ok());
        assert!(permit.reserve(0, true).is_ok());
    }

    #[test]
    fn would_block_stays_pending_and_drop_reports_failure() {
        let authority = InputAuthority::new(8);
        let operation = authority.permit().reserve(8, false).unwrap();
        let receipt = operation.receipt();
        operation.run(|| Ok(3)).unwrap().unwrap();
        assert!(
            operation
                .run(|| Err(io::ErrorKind::WouldBlock.into()))
                .unwrap()
                .is_err()
        );
        assert_eq!(receipt.status(), InputStatus::Accepted { written: 3 });
        drop(operation);
        assert_eq!(receipt.status(), InputStatus::Failed { written: 3 });
    }

    #[test]
    fn revoke_and_write_share_the_same_critical_section() {
        let authority = Arc::new(InputAuthority::new(8));
        let operation = authority.permit().reserve(8, false).unwrap();
        let receipt = operation.receipt();
        let (entered_tx, entered_rx) = std::sync::mpsc::channel();
        let (finish_tx, finish_rx) = std::sync::mpsc::channel();
        let worker = std::thread::spawn(move || {
            operation
                .run(|| {
                    entered_tx.send(()).unwrap();
                    finish_rx.recv().unwrap();
                    Ok(2)
                })
                .unwrap()
                .unwrap();
            operation
        });
        entered_rx.recv().unwrap();
        // write 回调里确实持有 revoke 所用的同一把锁。
        assert!(authority.0.try_lock().is_err());
        finish_tx.send(()).unwrap();
        let operation = worker.join().unwrap();
        authority.revoke();
        assert!(operation.run(|| panic!("write after revoke")).is_none());
        assert_eq!(receipt.status(), InputStatus::Partial { written: 2 });
    }
}

#[cfg(test)]
mod limit_tests {
    use super::*;
    #[test]
    fn changing_limit_after_revoke_keeps_old_queue_reservations() {
        let authority = InputAuthority::new(usize::MAX);
        let permit = authority.permit();
        let old: Vec<_> = (0..1100)
            .map(|_| permit.reserve(1, false).unwrap())
            .collect();
        authority.revoke();
        authority.set_limit(1024);
        let remote = authority.permit();
        assert!(matches!(remote.reserve(0, false), Err(InputError::Full)));
        assert!(matches!(remote.reserve(1, false), Err(InputError::Full)));
        authority.set_limit(usize::MAX);
        let another = remote.reserve(1, false).unwrap();
        authority.set_limit(1024);
        assert!(matches!(remote.reserve(1, false), Err(InputError::Full)));
        drop((old, another));
        assert!(remote.reserve(1024, false).is_ok());
    }
}
