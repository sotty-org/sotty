//! 后台的 agent 进程探测（设计草案 §6.3）。主线程只把 pane 的前台进程组号发过来（`tcgetpgrp`
//! 很便宜），列进程、读路径和 argv、读 Claude 会话文件都在这个线程上做。

use std::sync::mpsc::{self, Sender};
use std::time::{Duration, Instant};

use log::warn;
use sotty_agents::AgentKind;
use sotty_agents::process::{self, DetectedAgent};
use sotty_agents::sessions_file::{self, ClaudeSession};

use crate::pane_tree::PaneId;

/// 同一个 pane 两次探测之间至少隔这么久（有输出就探测，但不超过每秒一次）。
pub const MIN_INTERVAL: Duration = Duration::from_secs(1);

/// pane、探测的前台进程组、探测到的 agent 和它的 Claude 会话文件。
pub type ProbeResult = (PaneId, i32, Option<DetectedAgent>, Option<ClaudeSession>);

pub struct Prober {
    tx: Sender<(PaneId, i32)>,
}

impl Prober {
    /// 起探测线程。`on_result` 在探测线程上调用，app 里把结果经 `MainSender` 送回主线程。
    pub fn spawn(on_result: impl Fn(ProbeResult) + Send + 'static) -> Option<Prober> {
        let (tx, rx) = mpsc::channel::<(PaneId, i32)>();
        let spawned = std::thread::Builder::new()
            .name("sotty-agents".into())
            .spawn(move || {
                let sessions_dir = sessions_file::default_dir();
                let mut launches = process::CodexLaunches::default();
                while let Ok((pane, pgid)) = rx.recv() {
                    let detected = process::foreground_agent(pgid, &mut launches);
                    let session = match (&detected, &sessions_dir) {
                        (Some(agent), Some(dir)) if agent.kind == AgentKind::Claude => {
                            sessions_file::read(dir, agent.pid)
                        }
                        _ => None,
                    };
                    on_result((pane, pgid, detected, session));
                }
            });
        match spawned {
            Ok(_) => Some(Prober { tx }),
            Err(err) => {
                warn!("agent detection is off, could not start its thread: {err}");
                None
            }
        }
    }

    pub fn request(&self, pane: PaneId, pgid: i32) {
        let _ = self.tx.send((pane, pgid));
    }
}

/// 这次要不要探测：上次探测超过 [`MIN_INTERVAL`] 才再来。
pub fn due(last: Option<Instant>, now: Instant) -> bool {
    last.is_none_or(|t| now.duration_since(t) >= MIN_INTERVAL)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::pane_tree::PaneIds;

    #[test]
    fn probes_at_most_once_per_interval() {
        let now = Instant::now();
        assert!(due(None, now));
        assert!(!due(Some(now), now + Duration::from_millis(500)));
        assert!(due(Some(now), now + MIN_INTERVAL));
    }

    /// 真实的进程组：一个普通程序（sleep）不是 agent，结果是 None，并且结果回到了调用方。
    #[test]
    fn reports_results_for_real_process_groups() {
        use std::os::unix::process::CommandExt;
        let (tx, rx) = mpsc::channel();
        let prober = Prober::spawn(move |result| {
            let _ = tx.send(result);
        })
        .unwrap();
        let mut child = std::process::Command::new("/bin/sleep")
            .arg("5")
            .process_group(0)
            .spawn()
            .unwrap();
        let pane = PaneIds::default().alloc();
        prober.request(pane, child.id() as i32);
        let (got_pane, got_pgid, detected, session) =
            rx.recv_timeout(Duration::from_secs(2)).unwrap();
        child.kill().unwrap();
        let _ = child.wait();
        assert_eq!(got_pane, pane);
        assert_eq!(got_pgid, child.id() as i32);
        assert!(detected.is_none());
        assert!(session.is_none());
    }
}
