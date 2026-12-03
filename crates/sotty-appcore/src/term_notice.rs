//! 终端里的程序要发的系统通知（OSC 9、777、99）发不发（`docs/design/term-notify.md` §4）。纯逻辑：
//! 不碰窗口和时钟，时间由调用方（`Session::sync_attention`）传进来。
//!
//! 按顺序检查，碰到一条就丢掉：
//! 1. 标题和正文都是空的；
//! 2. 用户正看着这个 pane，或者这个 pane 所在的 tab 有用户还没看到的 agent 通知（调用方判断）；
//! 3. Sotty 在前台：pane 在别的 tab 也不发（用户 10-26 定）；
//! 4. 这个 pane 在 [`AGENT_QUIET`] 内发过 agent 通知：agent 报了 done 又用 OSC 9 报一遍时只留一条；
//! 5. 限频：同一个 pane 两条之间至少隔 [`PANE_GAP`]；同一个 pane 标题和正文都一样的
//!    [`REPEAT_WINDOW`] 内只发一次；全 app 最多连发 [`BURST`] 条，之后每 [`REFILL`] 补一条。
//!
//! 超了直接丢，不排队：一个 tab 只显示最新的一条，排队要加定时器，意义不大。agent 通知不受这里
//! 的限制，也不会因为终端通知被丢掉。

use std::collections::HashMap;
use std::hash::{DefaultHasher, Hash, Hasher};
use std::time::{Duration, Instant};

/// 这么久以内这个 pane 发过 agent 通知，终端通知就不发。
pub const AGENT_QUIET: Duration = Duration::from_secs(10);
/// 同一个 pane 两条终端通知之间至少隔这么久。
pub const PANE_GAP: Duration = Duration::from_secs(5);
/// 同一个 pane 标题和正文都一样的，这么久以内只发一次。
pub const REPEAT_WINDOW: Duration = Duration::from_secs(60);
/// 全 app 最多连发几条。
pub const BURST: u32 = 5;
/// 连发完以后每隔这么久补一条。
pub const REFILL: Duration = Duration::from_secs(12);

/// 一条清理过的通知（[`crate::sanitize`]）。`title` 是程序给的标题，没给时是 None。
#[derive(Clone, PartialEq, Eq)]
pub struct Notice<K> {
    pub pane: K,
    pub title: Option<String>,
    pub body: String,
    pub silent: bool,
}

// 程序给的文字可能带路径、命令行：只给字节数。
impl<K: std::fmt::Debug> std::fmt::Debug for Notice<K> {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        let Self {
            pane,
            title,
            body,
            silent,
        } = self;
        f.debug_struct("Notice")
            .field("pane", pane)
            .field("title_bytes", &title.as_ref().map(String::len))
            .field("body_bytes", &body.len())
            .field("silent", silent)
            .finish()
    }
}

/// 记着限频和去重要用的时间。只记文字的哈希，不留通知的内容。
#[derive(Debug)]
pub struct TermNotices<K> {
    /// 每个 pane 发出去的终端通知：时间和内容的哈希，只留 [`REPEAT_WINDOW`] 以内的。
    sent: HashMap<K, Vec<(Instant, u64)>>,
    /// 每个 pane 最近一次 agent 通知的时间，只留 [`AGENT_QUIET`] 以内的。
    agent: HashMap<K, Instant>,
    /// 令牌桶，按时间记：每发一条往后推 [`REFILL`]，推到比现在晚 `BURST` 条以上就不能再发。
    /// 用 `Duration` 算，没有小数的误差。没发过时是 None。
    due: Option<Instant>,
}

impl<K> Default for TermNotices<K> {
    fn default() -> Self {
        TermNotices {
            sent: HashMap::new(),
            agent: HashMap::new(),
            due: None,
        }
    }
}

impl<K: Copy + Eq + Hash> TermNotices<K> {
    /// `pane` 这时发了一条 agent 通知。
    pub fn agent_notified(&mut self, pane: K, now: Instant) {
        // 一直没有终端通知时 `select` 不会跑，在这里也清一次，关掉的 pane 不会一直留着。
        self.forget_old(now);
        self.agent.insert(pane, now);
    }

    /// 从 `pending` 里挑出要发的，按原来的顺序。`skip(pane)`：用户正看着它，或者它所在的 tab 有
    /// 用户还没看到的 agent 通知。`app_active`：Sotty 在前台。
    pub fn select(
        &mut self,
        pending: Vec<Notice<K>>,
        app_active: bool,
        now: Instant,
        skip: impl Fn(K) -> bool,
    ) -> Vec<Notice<K>> {
        self.forget_old(now);
        let mut out = Vec::new();
        let mut dropped = 0;
        for notice in pending {
            if self.allow(&notice, app_active, now, &skip) {
                out.push(notice);
            } else {
                dropped += 1;
            }
        }
        if dropped > 0 {
            log::debug!("dropped {dropped} terminal notifications");
        }
        out
    }

    fn allow(
        &mut self,
        n: &Notice<K>,
        app_active: bool,
        now: Instant,
        skip: &impl Fn(K) -> bool,
    ) -> bool {
        if n.title.is_none() && n.body.is_empty() {
            return false;
        }
        if skip(n.pane) || app_active {
            return false;
        }
        if self
            .agent
            .get(&n.pane)
            .is_some_and(|&t| now.saturating_duration_since(t) < AGENT_QUIET)
        {
            return false;
        }
        let digest = digest(n);
        let sent = self
            .sent
            .get(&n.pane)
            .map(Vec::as_slice)
            .unwrap_or_default();
        if sent
            .last()
            .is_some_and(|&(t, _)| now.saturating_duration_since(t) < PANE_GAP)
        {
            return false;
        }
        if sent
            .iter()
            .any(|&(t, d)| d == digest && now.saturating_duration_since(t) < REPEAT_WINDOW)
        {
            return false;
        }
        if !self.take_token(now) {
            return false;
        }
        self.sent.entry(n.pane).or_default().push((now, digest));
        true
    }

    /// 令牌桶：闲着时最多连发 [`BURST`] 条，之后每 [`REFILL`] 一条。
    fn take_token(&mut self, now: Instant) -> bool {
        let due = self.due.map_or(now, |due| due.max(now));
        if due > now + REFILL * (BURST - 1) {
            return false;
        }
        self.due = Some(due + REFILL);
        true
    }

    /// 过了时间、不再起作用的记录扔掉，pane 关了也不会一直留着。
    fn forget_old(&mut self, now: Instant) {
        self.agent
            .retain(|_, t| now.saturating_duration_since(*t) < AGENT_QUIET);
        self.sent.retain(|_, sent| {
            sent.retain(|&(t, _)| now.saturating_duration_since(t) < REPEAT_WINDOW);
            !sent.is_empty()
        });
    }
}

fn digest<K>(n: &Notice<K>) -> u64 {
    let mut h = DefaultHasher::new();
    (&n.title, &n.body).hash(&mut h);
    h.finish()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn notice(pane: u32, title: Option<&str>, body: &str) -> Notice<u32> {
        Notice {
            pane,
            title: title.map(Into::into),
            body: body.into(),
            silent: false,
        }
    }

    /// 后台、谁也没看着时，`pending` 里哪几个 pane 的通知发出去了。
    fn sent(t: &mut TermNotices<u32>, pending: Vec<Notice<u32>>, now: Instant) -> Vec<u32> {
        t.select(pending, false, now, |_| false)
            .into_iter()
            .map(|n| n.pane)
            .collect()
    }

    #[test]
    fn a_background_notice_goes_out_with_its_fields() {
        let mut t = TermNotices::default();
        let n = Notice {
            silent: true,
            ..notice(1, Some("Tests"), "All passed")
        };
        let out = t.select(vec![n.clone()], false, Instant::now(), |_| false);
        assert_eq!(out, [n]);
    }

    #[test]
    fn empty_notices_are_dropped() {
        let mut t = TermNotices::default();
        let now = Instant::now();
        assert_eq!(sent(&mut t, vec![notice(1, None, "")], now), [] as [u32; 0]);
        // 只有标题、只有正文的都发。
        assert_eq!(
            sent(
                &mut t,
                vec![notice(2, Some("t"), ""), notice(3, None, "b")],
                now
            ),
            [2, 3]
        );
    }

    #[test]
    fn nothing_goes_out_while_watched_or_in_front() {
        let mut t = TermNotices::default();
        let now = Instant::now();
        let out = t.select(
            vec![notice(1, None, "a"), notice(2, None, "b")],
            false,
            now,
            |p| p == 1,
        );
        assert_eq!(out.iter().map(|n| n.pane).collect::<Vec<_>>(), [2]);
        // Sotty 在前台：没人看着的 pane 也不发。
        let later = now + REPEAT_WINDOW;
        assert!(
            t.select(vec![notice(3, None, "c")], true, later, |_| false)
                .is_empty()
        );
        // 被丢掉的不占限频：同一个 pane 马上在后台再发，照样发出去。
        assert_eq!(sent(&mut t, vec![notice(3, None, "c")], later), [3]);
    }

    #[test]
    fn a_recent_agent_notice_holds_back_the_terminal_one() {
        let mut t = TermNotices::default();
        let now = Instant::now();
        t.agent_notified(1, now);
        assert_eq!(
            sent(&mut t, vec![notice(1, None, "done")], now),
            [] as [u32; 0]
        );
        let soon = now + AGENT_QUIET - Duration::from_millis(1);
        assert_eq!(
            sent(&mut t, vec![notice(1, None, "done")], soon),
            [] as [u32; 0]
        );
        // 别的 pane 不受影响。
        assert_eq!(sent(&mut t, vec![notice(2, None, "done")], soon), [2]);
        assert_eq!(
            sent(&mut t, vec![notice(1, None, "done")], now + AGENT_QUIET),
            [1]
        );
    }

    #[test]
    fn one_pane_waits_between_notices() {
        let mut t = TermNotices::default();
        let now = Instant::now();
        assert_eq!(
            sent(
                &mut t,
                vec![notice(1, None, "a"), notice(1, None, "b")],
                now
            ),
            [1],
            "two in one batch"
        );
        let soon = now + PANE_GAP - Duration::from_millis(1);
        assert_eq!(
            sent(&mut t, vec![notice(1, None, "c")], soon),
            [] as [u32; 0]
        );
        assert_eq!(
            sent(&mut t, vec![notice(2, None, "c")], soon),
            [2],
            "another pane"
        );
        assert_eq!(
            sent(&mut t, vec![notice(1, None, "c")], now + PANE_GAP),
            [1]
        );
        // 间隔从上一条算，不从第一条算。
        let later = now + PANE_GAP + Duration::from_secs(1);
        assert_eq!(
            sent(&mut t, vec![notice(1, None, "d")], later),
            [] as [u32; 0]
        );
    }

    #[test]
    fn the_same_text_waits_a_minute() {
        let mut t = TermNotices::default();
        let now = Instant::now();
        let a = || notice(1, Some("Build"), "ok");
        assert_eq!(sent(&mut t, vec![a()], now), [1]);
        let mut at = now;
        // 过了 PANE_GAP，内容不同的照发；一样的要等满 REPEAT_WINDOW，中间发过别的也一样。
        at += PANE_GAP;
        assert_eq!(
            sent(&mut t, vec![notice(1, Some("Build"), "failed")], at),
            [1]
        );
        at += PANE_GAP;
        assert_eq!(sent(&mut t, vec![a()], at), [] as [u32; 0]);
        // 标题不同也算不同。
        assert_eq!(sent(&mut t, vec![notice(1, None, "ok")], at), [1]);
        assert_eq!(
            sent(
                &mut t,
                vec![a()],
                now + REPEAT_WINDOW - Duration::from_millis(1)
            ),
            [] as [u32; 0]
        );
        assert_eq!(sent(&mut t, vec![a()], now + REPEAT_WINDOW), [1]);
    }

    #[test]
    fn the_app_sends_a_burst_then_one_per_refill() {
        let mut t = TermNotices::default();
        let now = Instant::now();
        let many = |from: u32| (from..from + 8).map(|p| notice(p, None, "x")).collect();
        assert_eq!(sent(&mut t, many(0), now), [0, 1, 2, 3, 4]);
        let soon = now + REFILL - Duration::from_millis(1);
        assert_eq!(sent(&mut t, many(10), soon), [] as [u32; 0]);
        assert_eq!(sent(&mut t, many(20), now + REFILL), [20]);
        // 闲久了补满，但不超过 BURST。
        let idle = now + REFILL * 100;
        assert_eq!(sent(&mut t, many(30), idle).len(), BURST as usize);
    }

    #[test]
    fn old_records_are_forgotten() {
        let mut t = TermNotices::default();
        let now = Instant::now();
        t.agent_notified(1, now);
        sent(&mut t, vec![notice(2, None, "x")], now);
        sent(&mut t, vec![], now + REPEAT_WINDOW);
        assert!(t.agent.is_empty());
        assert!(t.sent.is_empty());
    }

    /// 一直没有终端通知（`select` 不跑）时，记 agent 通知也会扔掉过时的记录。
    #[test]
    fn agent_notices_alone_forget_old_records() {
        let mut t = TermNotices::default();
        let now = Instant::now();
        t.agent_notified(1, now);
        t.agent_notified(2, now + AGENT_QUIET);
        assert_eq!(t.agent.keys().collect::<Vec<_>>(), [&2]);
    }

    #[test]
    fn debug_shows_no_text() {
        let n = notice(1, Some("secret title"), "secret body");
        let shown = format!("{n:?}");
        assert!(!shown.contains("secret"), "{shown}");
        assert!(shown.contains("title_bytes: Some(12)"), "{shown}");
    }
}
