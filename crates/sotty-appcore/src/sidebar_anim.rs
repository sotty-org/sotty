//! 侧栏展开、收起的动画：⌃⌘S、侧栏开关、菜单切换时侧栏滑进滑出，[`DURATION`] 长，ease-out。
//! 拖分隔条时照旧跟手；拖到待收起再松手，从松手时画的位置收起（[`SidebarAnim::starting_at`]）。
//!
//! 这里只算"侧栏露出来多少"（0 是全藏、1 是全露），时间由调用方传入。网格在动画开始时就
//! resize 到最终尺寸，画的时候只按这个比例平移（[`crate::chrome::sliding`]）。动画还没放完时
//! 再切换一次，从当前位置往回走，不跳回端点；时长按剩下的距离折算，速度和完整的一次一样。

use std::time::{Duration, Instant};

/// 从全藏到全露（或者反过来）的时长。
pub const DURATION: Duration = Duration::from_millis(200);

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct SidebarAnim {
    from: f32,
    to: f32,
    start: Instant,
    duration: Duration,
}

impl SidebarAnim {
    /// 开始往展开（`shown` 为 true）或收起走。`current` 是还没放完的那次动画，从它在 `now`
    /// 的位置出发；没有就从另一端出发。
    pub fn toward(current: Option<&SidebarAnim>, shown: bool, now: Instant) -> Self {
        let from = current.map_or(if shown { 0.0 } else { 1.0 }, |anim| anim.shown(now));
        Self::starting_at(from, shown, now)
    }

    /// 从侧栏露出 `from`（0–1）的地方开始往展开或收起走，比如拖分隔条到待收起时松手，侧栏
    /// 画在半路上。时长按要走的距离折算。
    pub fn starting_at(from: f32, shown: bool, now: Instant) -> Self {
        let to = if shown { 1.0 } else { 0.0 };
        let from = if from.is_finite() {
            from.clamp(0.0, 1.0)
        } else {
            1.0 - to
        };
        SidebarAnim {
            from,
            to,
            start: now,
            duration: DURATION.mul_f32((to - from).abs()),
        }
    }

    /// `now` 时侧栏露出来的比例，0–1。
    pub fn shown(&self, now: Instant) -> f32 {
        if self.duration.is_zero() {
            return self.to;
        }
        let t =
            now.saturating_duration_since(self.start).as_secs_f32() / self.duration.as_secs_f32();
        self.from + (self.to - self.from) * ease_out(t.min(1.0))
    }

    /// 放完了：`now` 起侧栏停在终点，按最终的布局画。
    pub fn finished(&self, now: Instant) -> bool {
        now.saturating_duration_since(self.start) >= self.duration
    }
}

/// 三次 ease-out：开始快、收尾慢。`t` 是 0–1 的时间进度。
pub(crate) fn ease_out(t: f32) -> f32 {
    1.0 - (1.0 - t).powi(3)
}

#[cfg(test)]
mod tests {
    use super::*;

    const MS: Duration = Duration::from_millis(1);

    #[test]
    fn eases_out_from_one_end_to_the_other() {
        let t0 = Instant::now();
        let open = SidebarAnim::toward(None, true, t0);
        assert_eq!(open.shown(t0), 0.0);
        assert!(!open.finished(t0 + 199 * MS));
        assert!(open.finished(t0 + DURATION));
        assert_eq!(open.shown(t0 + DURATION), 1.0);
        assert_eq!(open.shown(t0 + 2 * DURATION), 1.0);
        // ease-out：一半时间时已经走了一大半（1 - 0.5³ = 0.875），而且一路只增不减。
        assert!((open.shown(t0 + 100 * MS) - 0.875).abs() < 1e-3);
        let mut last = 0.0;
        for ms in 0..=200 {
            let v = open.shown(t0 + ms * MS);
            assert!((0.0..=1.0).contains(&v) && v >= last, "{ms} ms: {v}");
            last = v;
        }

        let close = SidebarAnim::toward(None, false, t0);
        assert_eq!(close.shown(t0), 1.0);
        assert!((close.shown(t0 + 100 * MS) - 0.125).abs() < 1e-3);
        assert_eq!(close.shown(t0 + DURATION), 0.0);
    }

    /// 中途再切换：从当前位置往回走，不跳；回去的距离短，时长也按比例短。
    #[test]
    fn reversing_midway_starts_where_it_is() {
        let t0 = Instant::now();
        let open = SidebarAnim::toward(None, true, t0);
        let mid = t0 + 50 * MS;
        let at = open.shown(mid);
        let close = SidebarAnim::toward(Some(&open), false, mid);
        assert_eq!(close.shown(mid), at);
        assert!(close.shown(mid + 10 * MS) < at);
        let back = DURATION.mul_f32(at);
        assert!(!close.finished(mid + back - MS));
        assert!(close.finished(mid + back));
        assert_eq!(close.shown(mid + back), 0.0);

        // 放完以后再切换就是一次完整的动画。
        let done = t0 + DURATION;
        let again = SidebarAnim::toward(Some(&open), false, done);
        assert_eq!(again.shown(done), 1.0);
        assert!(!again.finished(done + 199 * MS));
    }

    /// 从半路出发（拖到待收起时松手）：第一帧就在那里，时长按剩下的距离折算。
    #[test]
    fn starting_midway_takes_the_rest_of_the_way() {
        let t0 = Instant::now();
        let close = SidebarAnim::starting_at(0.8, false, t0);
        assert_eq!(close.shown(t0), 0.8);
        assert!(!close.finished(t0 + DURATION.mul_f32(0.8) - MS));
        assert!(close.finished(t0 + DURATION.mul_f32(0.8)));
        assert_eq!(close.shown(t0 + DURATION), 0.0);
        assert_eq!(SidebarAnim::starting_at(1.7, false, t0).shown(t0), 1.0);
        assert_eq!(SidebarAnim::starting_at(f32::NAN, false, t0).shown(t0), 1.0);
    }

    /// 同一时刻切两次：回到出发点，没有距离也就没有动画。
    #[test]
    fn toggling_back_at_once_is_already_finished() {
        let t0 = Instant::now();
        let open = SidebarAnim::toward(None, true, t0);
        let back = SidebarAnim::toward(Some(&open), false, t0);
        assert!(back.finished(t0));
        assert_eq!(back.shown(t0), 0.0);
    }
}
