//! 鼠标滚轮和触控板滚动：把 winit 的滚动量换成行数，再按终端模式决定交给谁。
//! 只有纯计算，app 和 pane 负责调用。

use kelp_core::{
    Key, KeyEvent, KeyLocation, KeyState, Modes, Modifiers, MouseTracking, NamedKey, Viewport,
};
use winit::event::MouseScrollDelta;

/// 鼠标滚轮每格滚几行。
pub const LINES_PER_NOTCH: f32 = 3.0;

/// 触控板的像素级滚动：按像素累加，满一行高才滚一行，余数留到下一次；方向变了余数清零，
/// 免得反向时先要"还"掉上一个方向攒下的半行。
#[derive(Debug, Default)]
pub struct PixelScroll {
    pending: f64,
}

impl PixelScroll {
    /// 加上 `dy` 个物理像素（正数是往回看历史），返回这次要滚的行数。
    pub fn add(&mut self, dy: f64, line_px: f64) -> i32 {
        if line_px <= 0.0 || dy == 0.0 {
            return 0;
        }
        if self.pending != 0.0 && dy.signum() != self.pending.signum() {
            self.pending = 0.0;
        }
        self.pending += dy;
        let lines = (self.pending / line_px).trunc();
        self.pending -= lines * line_px;
        lines as i32
    }

    pub fn reset(&mut self) {
        self.pending = 0.0;
    }
}

/// winit 的滚动量 → 行数（正数往回看历史，和 `ViewportScroll::Lines`、滚轮上报的方向一致）。
/// `line_px` 是一行的物理像素高度。
pub fn wheel_lines(delta: MouseScrollDelta, line_px: f64, pixels: &mut PixelScroll) -> i32 {
    match delta {
        MouseScrollDelta::LineDelta(_, y) => {
            pixels.reset();
            let lines = (y * LINES_PER_NOTCH).round() as i32;
            // 有的鼠标一格报 0.1 之类的小数：至少滚一行，不能吞掉。
            if lines == 0 && y != 0.0 {
                y.signum() as i32
            } else {
                lines
            }
        }
        MouseScrollDelta::PixelDelta(pos) => pixels.add(pos.y, line_px),
    }
}

/// macOS 上按住 Shift 拨鼠标滚轮，系统会把竖向滚动换成横向（y 是 0、量在 x 上）。Shift 加
/// 滚轮是用来绕过鼠标上报、滚视口的，所以这时把横向的量当成竖向。【推断】方向和不按 Shift
/// 时一致，待手动验证。
pub fn vertical(delta: MouseScrollDelta, shift: bool) -> MouseScrollDelta {
    match delta {
        MouseScrollDelta::LineDelta(x, y) if shift && y == 0.0 => {
            MouseScrollDelta::LineDelta(0.0, x)
        }
        MouseScrollDelta::PixelDelta(p) if shift && p.y == 0.0 => {
            MouseScrollDelta::PixelDelta(winit::dpi::PhysicalPosition::new(0.0, p.x))
        }
        other => other,
    }
}

/// 这次滚动交给谁。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum WheelTarget {
    /// 程序开了鼠标上报：按滚轮事件发给它。
    Program,
    /// alt screen 开了 1007：转成方向键（vim、less 这类全屏程序靠它滚）。
    Arrows,
    /// 滚视口，看 scrollback。
    Viewport,
}

/// 按住 Shift 时一律滚视口，绕过程序的鼠标上报（和选区的规则一样）。
pub fn wheel_target(modes: &Modes, shift: bool) -> WheelTarget {
    if shift {
        WheelTarget::Viewport
    } else if modes.mouse != MouseTracking::Off {
        WheelTarget::Program
    } else if modes.alt_screen && modes.alternate_scroll {
        WheelTarget::Arrows
    } else {
        WheelTarget::Viewport
    }
}

/// 视口往 `lines` 的方向还能不能动。惯性滚动到顶或到底以后就不必再滚、再重画。
pub fn viewport_can_move(viewport: Viewport, lines: i32) -> bool {
    match lines {
        0 => false,
        n if n > 0 => viewport.display_offset < viewport.history,
        _ => viewport.display_offset > 0,
    }
}

/// 1007 用的方向键：往回看历史（正数）是上箭头。
pub fn arrow_key(lines: i32) -> KeyEvent {
    let named = if lines > 0 {
        NamedKey::ArrowUp
    } else {
        NamedKey::ArrowDown
    };
    KeyEvent {
        logical: Key::Named(named),
        unmodified: Key::Named(named),
        base_layout: None,
        location: KeyLocation::Standard,
        state: KeyState::Press,
        mods: Modifiers::empty(),
        text: None,
    }
}

#[cfg(test)]
mod tests {
    use winit::dpi::PhysicalPosition;

    use super::*;

    #[test]
    fn pixels_accumulate_to_whole_lines_and_keep_the_rest() {
        let mut p = PixelScroll::default();
        // 一行 20 px：7 + 7 不够一行，再 7 凑满一行，余 1。
        assert_eq!(p.add(7.0, 20.0), 0);
        assert_eq!(p.add(7.0, 20.0), 0);
        assert_eq!(p.add(7.0, 20.0), 1);
        assert_eq!(p.add(19.0, 20.0), 1, "the remainder of 1 px counts");
        // 快速甩动：一次很多像素，滚多行。
        assert_eq!(p.add(130.0, 20.0), 6);
        // 往下（负数）同理。
        let mut p = PixelScroll::default();
        assert_eq!(p.add(-45.0, 20.0), -2);
    }

    #[test]
    fn changing_direction_drops_the_remainder() {
        let mut p = PixelScroll::default();
        assert_eq!(p.add(15.0, 20.0), 0);
        // 反向 10 px：如果不清零，要先抵掉 15，结果是 +5，还在原方向。
        assert_eq!(p.add(-10.0, 20.0), 0);
        assert_eq!(p.add(-10.0, 20.0), -1, "10 + 10 px down is one line");
    }

    #[test]
    fn wheel_notches_scroll_three_lines() {
        let mut p = PixelScroll::default();
        assert_eq!(
            wheel_lines(MouseScrollDelta::LineDelta(0.0, 1.0), 20.0, &mut p),
            3
        );
        assert_eq!(
            wheel_lines(MouseScrollDelta::LineDelta(0.0, -2.0), 20.0, &mut p),
            -6
        );
        assert_eq!(
            wheel_lines(MouseScrollDelta::LineDelta(0.0, 0.1), 20.0, &mut p),
            1
        );
        assert_eq!(
            wheel_lines(MouseScrollDelta::LineDelta(0.0, 0.0), 20.0, &mut p),
            0
        );
        let px = |y| MouseScrollDelta::PixelDelta(PhysicalPosition::new(0.0, y));
        assert_eq!(wheel_lines(px(30.0), 20.0, &mut p), 1);
        assert_eq!(
            wheel_lines(px(10.0), 20.0, &mut p),
            1,
            "10 px left over + 10"
        );
    }

    #[test]
    fn shift_wheel_turned_horizontal_counts_as_vertical() {
        let h = MouseScrollDelta::LineDelta(1.0, 0.0);
        assert_eq!(vertical(h, true), MouseScrollDelta::LineDelta(0.0, 1.0));
        assert_eq!(
            vertical(h, false),
            h,
            "without Shift a sideways scroll stays sideways"
        );
        let both = MouseScrollDelta::LineDelta(1.0, 2.0);
        assert_eq!(vertical(both, true), both);
    }

    #[test]
    fn wheel_target_follows_modes_and_shift() {
        let plain = Modes::default();
        let reporting = Modes {
            mouse: MouseTracking::Click,
            ..Modes::default()
        };
        let vim = Modes {
            alt_screen: true,
            alternate_scroll: true,
            ..Modes::default()
        };
        let alt_without_1007 = Modes {
            alt_screen: true,
            ..Modes::default()
        };
        assert_eq!(wheel_target(&plain, false), WheelTarget::Viewport);
        assert_eq!(wheel_target(&reporting, false), WheelTarget::Program);
        assert_eq!(wheel_target(&reporting, true), WheelTarget::Viewport);
        assert_eq!(wheel_target(&vim, false), WheelTarget::Arrows);
        assert_eq!(wheel_target(&vim, true), WheelTarget::Viewport);
        assert_eq!(
            wheel_target(&alt_without_1007, false),
            WheelTarget::Viewport
        );
        // 鼠标上报优先于 1007。
        let both = Modes {
            mouse: MouseTracking::Motion,
            ..vim
        };
        assert_eq!(wheel_target(&both, false), WheelTarget::Program);
    }

    #[test]
    fn viewport_stops_at_the_ends() {
        let top = Viewport {
            display_offset: 100,
            history: 100,
        };
        let bottom = Viewport {
            display_offset: 0,
            history: 100,
        };
        assert!(!viewport_can_move(top, 3));
        assert!(viewport_can_move(top, -3));
        assert!(viewport_can_move(bottom, 3));
        assert!(!viewport_can_move(bottom, -3));
        assert!(!viewport_can_move(bottom, 0));
    }

    #[test]
    fn alternate_scroll_arrows() {
        assert_eq!(arrow_key(2).logical, Key::Named(NamedKey::ArrowUp));
        assert_eq!(arrow_key(-1).logical, Key::Named(NamedKey::ArrowDown));
        assert_eq!(arrow_key(1).state, KeyState::Press);
    }
}
