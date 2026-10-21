//! 光标闪烁：跟着程序（快照里的 `cursor.blinking`，来自 DECSCUSR 1/3/5 和 mode 12），每
//! [`PERIOD`] 在亮和灭之间切换一次。窗口失焦、或者 [`IDLE_STOP`] 内既没有键盘输入也没有 PTY
//! 输出时停在常亮；有新输入、回到焦点时重新开始，先亮。
//!
//! 停闪以后不再要求定时唤醒，空闲时 CPU 回到接近 0。只有纯计算，时间由调用方传入；app
//! 负责把 [`Blink::next_change`] 并进事件循环的醒来时间，到点重画。
//!
//! 文字闪烁（SGR 5）周期相同，但相位按固定时钟走（从创建时算起），不随输入归零，也不管
//! `[cursor] blink` 和空闲上限：程序每不到半秒刷一次屏时，字照样闪。只在窗口有焦点时闪，
//! 否则停在亮。两者都在闪时一个周期最多醒两次（不对齐：打字时光标要马上亮）。

use std::time::{Duration, Instant};

/// 亮、灭各持续多久。
pub const PERIOD: Duration = Duration::from_millis(500);
/// 这么久没有输入、没有输出就停在常亮。
pub const IDLE_STOP: Duration = Duration::from_secs(10);

#[derive(Debug)]
pub struct Blink {
    /// 配置 `[cursor] blink`；false 时永远常亮。
    enabled: bool,
    focused: bool,
    /// 这一轮闪烁从什么时候开始（这一刻是亮的开头）。
    start: Instant,
    /// 最近一次键盘输入或 PTY 输出。
    last_activity: Instant,
    /// 文字闪烁的固定时钟（创建时刻是亮的开头），不随输入归零。
    epoch: Instant,
}

impl Blink {
    pub fn new(enabled: bool, now: Instant) -> Blink {
        Blink {
            enabled,
            focused: true,
            start: now,
            last_activity: now,
            epoch: now,
        }
    }

    /// 配置 `[cursor] blink` 改了（热重载）。打开时从亮开始。
    pub fn set_enabled(&mut self, enabled: bool, now: Instant) {
        if enabled && !self.enabled {
            self.activity(now);
        }
        self.enabled = enabled;
    }

    /// 有键盘输入或 PTY 输出：重新开始闪，先亮。
    pub fn activity(&mut self, now: Instant) {
        self.start = now;
        self.last_activity = now;
    }

    /// 窗口焦点变了。回到焦点算一次输入：重新开始，先亮。
    pub fn set_focused(&mut self, focused: bool, now: Instant) {
        if focused && !self.focused {
            self.activity(now);
        }
        self.focused = focused;
    }

    /// 现在该不该闪（不闪就是常亮）。`blinking` 是程序要不要闪烁光标。
    fn active(&self, blinking: bool, now: Instant) -> bool {
        self.enabled
            && blinking
            && self.focused
            && now.duration_since(self.last_activity) < IDLE_STOP
    }

    /// `now` 时光标是亮的吗。
    pub fn on(&self, blinking: bool, now: Instant) -> bool {
        if !self.active(blinking, now) {
            return true;
        }
        let phase = now.duration_since(self.start).as_nanos() / PERIOD.as_nanos();
        phase.is_multiple_of(2)
    }

    /// 下一次亮灭会变的时刻，事件循环到点重画。停在常亮（不闪、失焦、空闲太久）时是
    /// `None`：不再需要定时唤醒。到了空闲上限那一刻如果正好是灭的，也要醒来一次，把它画亮。
    pub fn next_change(&self, blinking: bool, now: Instant) -> Option<Instant> {
        if !self.active(blinking, now) {
            return None;
        }
        let elapsed = now.duration_since(self.start).as_nanos();
        let period = PERIOD.as_nanos();
        let next = self.start + Duration::from_nanos(((elapsed / period + 1) * period) as u64);
        let stop = self.last_activity + IDLE_STOP;
        Some(next.min(stop))
    }

    /// `now` 时闪烁的文字是亮的吗。按固定时钟算，和屏上有没有闪烁的字无关：每一帧都要设，
    /// 否则之后新写进来的闪烁字会沿用过期的相位。失焦时常亮。
    pub fn text_on(&self, now: Instant) -> bool {
        if !self.focused {
            return true;
        }
        let phase = now.duration_since(self.epoch).as_nanos() / PERIOD.as_nanos();
        phase.is_multiple_of(2)
    }

    /// 文字下一次亮灭会变的时刻。`has_text`：上一帧画出来的内容里有闪烁的字
    /// （`PaneView::has_blinking_text`）。没有、或者失焦时是 None，不为文字定时醒来。
    pub fn next_text_change(&self, has_text: bool, now: Instant) -> Option<Instant> {
        if !has_text || !self.focused {
            return None;
        }
        let elapsed = now.duration_since(self.epoch).as_nanos();
        let period = PERIOD.as_nanos();
        Some(self.epoch + Duration::from_nanos(((elapsed / period + 1) * period) as u64))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn ms(n: u64) -> Duration {
        Duration::from_millis(n)
    }

    #[test]
    fn alternates_every_half_second_starting_on() {
        let t = Instant::now();
        let b = Blink::new(true, t);
        assert!(b.on(true, t));
        assert!(b.on(true, t + ms(499)));
        assert!(!b.on(true, t + ms(500)));
        assert!(!b.on(true, t + ms(999)));
        assert!(b.on(true, t + ms(1000)));
        assert_eq!(b.next_change(true, t), Some(t + ms(500)));
        assert_eq!(b.next_change(true, t + ms(700)), Some(t + ms(1000)));
    }

    #[test]
    fn steady_when_the_program_does_not_ask_or_blink_is_off() {
        let t = Instant::now();
        let b = Blink::new(true, t);
        assert!(b.on(false, t + ms(600)));
        assert_eq!(b.next_change(false, t), None);
        let off = Blink::new(false, t);
        assert!(off.on(true, t + ms(600)));
        assert_eq!(off.next_change(true, t), None);
    }

    #[test]
    fn stops_lit_after_ten_quiet_seconds_and_stops_waking() {
        let t = Instant::now();
        let b = Blink::new(true, t);
        // 最后一个周期：下一次醒来不晚于空闲上限。
        assert_eq!(b.next_change(true, t + ms(9_900)), Some(t + IDLE_STOP));
        // 到了上限：常亮，不再唤醒。
        assert!(b.on(true, t + IDLE_STOP));
        assert!(b.on(true, t + IDLE_STOP + ms(500)));
        assert_eq!(b.next_change(true, t + IDLE_STOP), None);
    }

    #[test]
    fn input_restarts_lit_and_resets_the_idle_clock() {
        let t = Instant::now();
        let mut b = Blink::new(true, t);
        assert!(!b.on(true, t + ms(700)), "off phase");
        b.activity(t + ms(700));
        assert!(b.on(true, t + ms(700)), "input shows the cursor at once");
        assert_eq!(b.next_change(true, t + ms(700)), Some(t + ms(1200)));
        // 闲了 10 s 停下以后，新输入让它重新闪。
        b.activity(t + ms(20_000));
        assert_eq!(b.next_change(true, t + ms(20_000)), Some(t + ms(20_500)));
    }

    #[test]
    fn turning_blink_off_and_on_at_runtime() {
        let t = Instant::now();
        let mut b = Blink::new(true, t);
        assert!(!b.on(true, t + ms(600)));
        // 重载关掉：马上常亮，不再唤醒。
        b.set_enabled(false, t + ms(600));
        assert!(b.on(true, t + ms(600)));
        assert_eq!(b.next_change(true, t + ms(600)), None);
        // 再打开：从亮开始。
        b.set_enabled(true, t + ms(700));
        assert!(b.on(true, t + ms(700)));
        assert_eq!(b.next_change(true, t + ms(700)), Some(t + ms(1200)));
    }

    /// 文字闪烁的相位按固定时钟走：输入（activity）不让它归零，所以程序频繁刷屏时字照样
    /// 闪；也不受 `[cursor] blink` 和 10 s 空闲上限影响。
    #[test]
    fn text_blinks_on_a_fixed_clock() {
        let t = Instant::now();
        let mut b = Blink::new(false, t);
        assert!(b.text_on(t));
        assert!(!b.text_on(t + ms(500)));
        assert!(b.text_on(t + ms(1000)));
        assert_eq!(b.next_text_change(true, t), Some(t + ms(500)));
        assert_eq!(b.next_text_change(true, t + ms(700)), Some(t + ms(1000)));
        // 每 300 ms 一次输出：光标一直停在亮，文字照常翻转。
        for i in 1..=4 {
            b.activity(t + ms(300 * i));
        }
        assert!(!b.text_on(t + ms(1500)), "not reset by activity");
        assert_eq!(b.next_text_change(true, t + ms(1200)), Some(t + ms(1500)));
        // 空闲很久以后照样闪、照样要唤醒（复查：要从最后一次输入 1.2 s 算起，过了 IDLE_STOP
        // 才算空闲）。
        let idle = t + ms(1200) + IDLE_STOP + ms(100);
        assert_eq!(
            b.next_text_change(true, idle),
            Some(t + IDLE_STOP + ms(1500))
        );
    }

    #[test]
    fn text_only_wakes_with_blinking_text_and_focus() {
        let t = Instant::now();
        let mut b = Blink::new(true, t);
        assert_eq!(b.next_text_change(false, t), None, "no blinking text");
        b.set_focused(false, t + ms(600));
        assert!(b.text_on(t + ms(600)), "lit while unfocused");
        assert_eq!(b.next_text_change(true, t + ms(600)), None);
        // 回焦不让文字相位重新开始（光标会）。
        b.set_focused(true, t + ms(700));
        assert!(!b.text_on(t + ms(700)));
        assert_eq!(b.next_text_change(true, t + ms(700)), Some(t + ms(1000)));
    }

    #[test]
    fn unfocused_is_steady_and_refocus_restarts_lit() {
        let t = Instant::now();
        let mut b = Blink::new(true, t);
        b.set_focused(false, t + ms(600));
        assert!(b.on(true, t + ms(600)), "steady while unfocused");
        assert_eq!(b.next_change(true, t + ms(600)), None);
        // 回焦的时刻按原来的节奏正好是灭（5.5–6.0 s）：重新开始，所以是亮的。
        b.set_focused(true, t + ms(5_700));
        assert!(b.on(true, t + ms(5_700)));
        assert!(!b.on(true, t + ms(6_200)));
        // 已经有焦点时再报一次有焦点，不算重新开始。
        b.set_focused(true, t + ms(6_300));
        assert!(!b.on(true, t + ms(6_300)));
    }
}
