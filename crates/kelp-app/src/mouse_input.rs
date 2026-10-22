//! winit 前端的鼠标输入：滚动量换成 [`ScrollDelta`]，读系统的双击间隔（推给 Session：前端读不到
//! 连击次数时由它数，见 `docs/design/macos-shell.md` §2.3）。

use std::time::Duration;

use winit::event::MouseScrollDelta;

use kelp_appcore::mouse::ScrollDelta;

pub fn scroll_delta(delta: MouseScrollDelta) -> ScrollDelta {
    match delta {
        MouseScrollDelta::LineDelta(x, y) => ScrollDelta::Lines { x, y },
        MouseScrollDelta::PixelDelta(p) => ScrollDelta::Pixels { x: p.x, y: p.y },
    }
}

/// 系统设置的双击间隔。macOS 上读系统设置（默认 0.5 s），别的平台先固定 0.5 s。
pub fn multi_click() -> Duration {
    #[cfg(target_os = "macos")]
    {
        kelp_platform::double_click_interval()
    }
    #[cfg(not(target_os = "macos"))]
    {
        Duration::from_millis(500)
    }
}

#[cfg(test)]
mod tests {
    use winit::dpi::PhysicalPosition;

    use super::*;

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
