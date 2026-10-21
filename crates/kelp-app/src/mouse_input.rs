//! winit 前端的鼠标输入：滚动量换成 [`ScrollDelta`]，网格上的连击自己数（Swift 外壳直接用
//! `NSEvent.clickCount`，见 `docs/design/macos-shell.md` §2.3）。

use std::time::{Duration, Instant};

use kelp_core::ViewPoint;
use winit::event::MouseScrollDelta;

use crate::mouse::ScrollDelta;

pub fn scroll_delta(delta: MouseScrollDelta) -> ScrollDelta {
    match delta {
        MouseScrollDelta::LineDelta(x, y) => ScrollDelta::Lines { x, y },
        MouseScrollDelta::PixelDelta(p) => ScrollDelta::Pixels { x: p.x, y: p.y },
    }
}

/// 两次点击间隔不超过它、并且落在同一个格子上，算连击（双击、三击）。macOS 上读系统设置的
/// 双击间隔（默认 0.5 s）；测试里固定 0.5 s，不随本机设置变。
pub fn multi_click() -> Duration {
    #[cfg(all(target_os = "macos", not(test)))]
    {
        kelp_platform::double_click_interval()
    }
    #[cfg(not(all(target_os = "macos", not(test))))]
    {
        Duration::from_millis(500)
    }
}

/// 网格上左键的连击计数，结果交给 `mouse::Pointer::press`。
#[derive(Debug, Default)]
pub struct Clicks {
    last: Option<(Instant, ViewPoint, u8)>,
}

impl Clicks {
    /// 第几次连击（1、2、3，然后回到 1）。
    pub fn press(&mut self, at: ViewPoint, now: Instant, interval: Duration) -> u8 {
        let count = match self.last {
            Some((t, p, n)) if p == at && now.duration_since(t) <= interval && n < 3 => n + 1,
            _ => 1,
        };
        self.last = Some((now, at, count));
        count
    }
}

#[cfg(test)]
mod tests {
    use winit::dpi::PhysicalPosition;

    use super::*;

    #[test]
    fn clicks_count_up_to_three_on_the_same_cell_in_time() {
        let mut clicks = Clicks::default();
        let at = ViewPoint { row: 0, col: 4 };
        let t = Instant::now();
        let ms = |n| t + Duration::from_millis(n);
        let interval = multi_click();
        assert_eq!(clicks.press(at, ms(0), interval), 1);
        assert_eq!(clicks.press(at, ms(200), interval), 2);
        assert_eq!(clicks.press(at, ms(400), interval), 3);
        // 第四下回到单击。
        assert_eq!(clicks.press(at, ms(600), interval), 1);
        // 隔太久、或者换了格子，都不算连击。
        assert_eq!(clicks.press(at, ms(2000), interval), 1);
        assert_eq!(
            clicks.press(ViewPoint { row: 0, col: 5 }, ms(2100), interval),
            1
        );
    }

    #[test]
    fn winit_scroll_deltas_keep_their_signs() {
        assert_eq!(
            scroll_delta(MouseScrollDelta::LineDelta(-1.0, 2.0)),
            ScrollDelta::Lines { x: -1.0, y: 2.0 }
        );
        assert_eq!(
            scroll_delta(MouseScrollDelta::PixelDelta(PhysicalPosition::new(
                3.0, -4.5
            ))),
            ScrollDelta::Pixels { x: 3.0, y: -4.5 }
        );
    }
}
