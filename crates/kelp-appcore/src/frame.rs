//! 渲染的节奏：这一帧之后事件循环怎么等。

use std::time::Instant;

/// 事件循环接下来怎么等。
#[derive(Debug, PartialEq, Eq)]
pub enum Wake {
    /// 到这个时间点再醒来画一帧（WaitUntil）。
    At(Instant),
    /// 时间点已经过去：现在就请求一帧，然后只等事件。不能拿过去的时间去 WaitUntil，
    /// 那样会立刻到期、空转。
    Now,
    /// 没有动画，或者窗口被遮挡：只等事件，`Occluded(false)` 会触发重画。
    Wait,
}

/// 窗口这一轮怎么等。`hidden`（被遮挡，或者 GPU 设备丢了）时只等事件，不去调用
/// `animation`（渲染器的 next_wakeup）。
pub fn window_wake(
    hidden: bool,
    animation: impl FnOnce() -> Option<Instant>,
    retry: Option<Instant>,
    now: Instant,
) -> Wake {
    if hidden {
        return Wake::Wait;
    }
    wake_plan(false, animation(), retry, now)
}

/// 根据动画（tab 上的 spinner）和失败帧重试的时间点决定怎么等。动画的时间点读到时可能
/// 已经过去了（它按帧开始时刻算下一格），这时必须马上画，否则 spinner 会停住。
pub fn wake_plan(
    occluded: bool,
    animation: Option<Instant>,
    retry: Option<Instant>,
    now: Instant,
) -> Wake {
    if occluded {
        return Wake::Wait;
    }
    match [animation, retry].into_iter().flatten().min() {
        Some(t) if t > now => Wake::At(t),
        Some(_) => Wake::Now,
        None => Wake::Wait,
    }
}

#[cfg(test)]
mod tests {
    use std::time::Duration;

    use super::*;

    /// 复查发现：设备丢失时转着的 spinner 让渲染器的 next_wakeup 一直报一个过去的时间。
    /// 设备丢了（和被遮挡一样）就只等事件：不 Now、不定时，也根本不去问渲染器。
    #[test]
    fn a_lost_or_hidden_window_never_wakes_for_animation() {
        let now = Instant::now();
        let past = now - Duration::from_millis(10);
        let later = now + Duration::from_millis(100);
        let plan = window_wake(
            true,
            || panic!("must not ask the renderer when the device is lost"),
            Some(past),
            now,
        );
        assert_eq!(plan, Wake::Wait);
        assert_eq!(
            window_wake(true, || Some(later), Some(later), now),
            Wake::Wait
        );
        // 正常的窗口照旧：过去的时间点马上画，以后的时间点定时。
        assert_eq!(window_wake(false, || Some(past), None, now), Wake::Now);
        assert_eq!(
            window_wake(false, || Some(later), None, now),
            Wake::At(later)
        );
    }

    #[test]
    fn wake_plan_redraws_now_for_past_deadlines_and_waits_when_hidden() {
        let now = Instant::now();
        let later = now + Duration::from_millis(125);
        let past = now - Duration::from_millis(1);
        assert_eq!(wake_plan(false, Some(later), None, now), Wake::At(later));
        // spinner 的下一格已经过去：马上画，而不是 Wait（以前 spinner 会停在这里）。
        assert_eq!(wake_plan(false, Some(past), None, now), Wake::Now);
        assert_eq!(wake_plan(false, None, Some(later), now), Wake::At(later));
        assert_eq!(
            wake_plan(
                false,
                Some(later),
                Some(now + Duration::from_millis(50)),
                now
            ),
            Wake::At(now + Duration::from_millis(50))
        );
        assert_eq!(wake_plan(false, None, None, now), Wake::Wait);
        // 被遮挡时不管有没有动画都只等事件。
        assert_eq!(wake_plan(true, Some(past), Some(past), now), Wake::Wait);
    }
}
