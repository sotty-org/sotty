//! 鼠标上报编码（xterm 的 X10 / normal / button / any 跟踪，X10、UTF-8、SGR、URXVT、SGR-Pixels 格式）。
//! 行为以 libghostty 的鼠标编码器为准，由 sotty-vt-difftest 的 `tests/mouse.rs` 比对。

use std::io::Write as _;

use sotty_core::{Modifiers, MouseButton, MouseEvent, MouseEventKind};

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) enum Tracking {
    #[default]
    Off,
    /// 9：只报按下。
    X10,
    /// 1000：按下和松开。
    Normal,
    /// 1002：再加按住时的移动。
    Button,
    /// 1003：所有移动。
    Any,
}

/// 坐标的编码方式。后设置的格式生效，关掉当前格式时回到 X10。
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) enum Format {
    #[default]
    X10,
    /// 1005
    Utf8,
    /// 1006
    Sgr,
    /// 1015
    Urxvt,
    /// 1016
    SgrPixels,
}

fn button_code(b: MouseButton) -> u32 {
    match b {
        MouseButton::Left => 0,
        MouseButton::Middle => 1,
        MouseButton::Right => 2,
        MouseButton::Back => 128,
        MouseButton::Forward => 129,
    }
}

/// 编码一次鼠标事件。滚轮一格一个事件（`Wheel { y: 3 }` 发 3 次）。数字用 `write!` 直接写进 `out`
/// （写进 Vec<u8> 不会失败），不分配：1003 下指针每动一格都要编码一次。
pub(crate) fn encode(
    ev: &MouseEvent,
    tracking: Tracking,
    format: Format,
    out: &mut Vec<u8>,
) -> bool {
    if tracking == Tracking::Off {
        return false;
    }
    let before = out.len();
    // 编码一个事件：按键码、是不是松开、是不是移动。
    let mut emit = |button: u32, release: bool, motion: bool| {
        // X10 模式只认左中右三个键，不带修饰键。
        if tracking == Tracking::X10 && button > 2 {
            return;
        }
        let mut cb = button;
        if motion {
            cb += 32;
        }
        if tracking != Tracking::X10 {
            if ev.mods.contains(Modifiers::SHIFT) {
                cb += 4;
            }
            if ev.mods.contains(Modifiers::ALT) {
                cb += 8;
            }
            if ev.mods.contains(Modifiers::CTRL) {
                cb += 16;
            }
        }
        let (x, y) = (ev.point.col as u32 + 1, ev.point.row as u32 + 1);
        match format {
            Format::Sgr | Format::SgrPixels => {
                // SGR-Pixels 的像素坐标从 0 开始（和 libghostty 一致），格子坐标从 1 开始。
                let (x, y) = if format == Format::SgrPixels {
                    (ev.pixel.0, ev.pixel.1)
                } else {
                    (x, y)
                };
                let end = if release { 'm' } else { 'M' };
                let _ = write!(out, "\x1b[<{cb};{x};{y}{end}");
            }
            Format::Urxvt => {
                let cb = if release { (cb & !0b11) | 3 } else { cb };
                let _ = write!(out, "\x1b[{};{x};{y}M", cb + 32);
            }
            Format::X10 | Format::Utf8 => {
                let cb = if release { (cb & !0b11) | 3 } else { cb };
                let limit = if format == Format::Utf8 { 2015 } else { 223 };
                if x > limit || y > limit {
                    return;
                }
                out.extend_from_slice(b"\x1b[M");
                for v in [cb + 32, x + 32, y + 32] {
                    if format == Format::Utf8 {
                        let mut buf = [0u8; 4];
                        out.extend_from_slice(
                            char::from_u32(v)
                                .unwrap_or(' ')
                                .encode_utf8(&mut buf)
                                .as_bytes(),
                        );
                    } else {
                        out.push(v as u8);
                    }
                }
            }
        }
    };
    match ev.kind {
        MouseEventKind::Press(b) => emit(button_code(b), false, false),
        MouseEventKind::Release(b) => {
            if tracking == Tracking::X10 {
                return false;
            }
            emit(button_code(b), true, false);
        }
        MouseEventKind::Move { button } => match (tracking, button) {
            (Tracking::Any, None) => emit(3, false, true),
            (Tracking::Button | Tracking::Any, Some(b)) => emit(button_code(b), false, true),
            _ => return false,
        },
        MouseEventKind::Wheel { x, y } => {
            let (vert, horiz) = (if y > 0 { 64 } else { 65 }, if x > 0 { 67 } else { 66 });
            for _ in 0..y.unsigned_abs() {
                emit(vert, false, false);
            }
            for _ in 0..x.unsigned_abs() {
                emit(horiz, false, false);
            }
        }
    }
    out.len() > before
}
