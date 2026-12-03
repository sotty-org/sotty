//! 键鼠编码。alacritty_terminal 只管解析，编码在 alacritty 应用层，这里按 xterm 的规则重写一份。
//!
//! 只做 legacy 编码：alacritty 后端关掉了 kitty 键盘协议（`Config::kitty_keyboard = false`），
//! 不应答 `CSI ? u` 查询，程序会退回 legacy 编码，所以这里不需要 kitty 编码。

use std::io::Write;

use alacritty_terminal::term::TermMode;
use sotty_core::{
    Key, KeyEvent, KeyLocation, KeyState, Modifiers, MouseButton, MouseEvent, MouseEventKind,
    NamedKey,
};

/// xterm 的修饰键参数：1 + Shift(1) + Alt(2) + Ctrl(4) + Super/Meta(8)
fn mod_param(mods: Modifiers) -> u8 {
    1 + mods.contains(Modifiers::SHIFT) as u8
        + 2 * mods.contains(Modifiers::ALT) as u8
        + 4 * mods.contains(Modifiers::CTRL) as u8
        + 8 * mods.intersects(Modifiers::SUPER | Modifiers::META) as u8
}

fn significant(mods: Modifiers) -> Modifiers {
    mods & (Modifiers::SHIFT
        | Modifiers::ALT
        | Modifiers::CTRL
        | Modifiers::SUPER
        | Modifiers::META)
}

pub(super) fn key(mode: TermMode, ev: &KeyEvent, out: &mut Vec<u8>) -> bool {
    if ev.state == KeyState::Release {
        return false;
    }
    let mods = significant(ev.mods);
    match ev.logical {
        Key::Named(named) => named_key(mode, named, ev.location, mods, out),
        Key::Char(_) | Key::Unidentified => char_key(ev, mods, out),
    }
}

fn char_key(ev: &KeyEvent, mods: Modifiers, out: &mut Vec<u8>) -> bool {
    let alt = mods.contains(Modifiers::ALT);
    if mods.contains(Modifiers::CTRL) {
        // Ctrl 组合用不带修饰的字符算控制码，和键盘布局里 Shift 产生的符号无关
        let base = match ev.unmodified {
            Key::Char(c) => c,
            _ => return false,
        };
        let Some(code) = ctrl_code(base) else {
            return false;
        };
        if alt {
            out.push(0x1b);
        }
        out.push(code);
        return true;
    }
    let Some(text) = ev.text.as_deref().filter(|t| !t.is_empty()) else {
        return false;
    };
    if alt {
        out.push(0x1b);
    }
    out.extend_from_slice(text.as_bytes());
    true
}

fn ctrl_code(c: char) -> Option<u8> {
    Some(match c.to_ascii_lowercase() {
        c @ 'a'..='z' => c as u8 - b'a' + 1,
        '@' | ' ' | '2' => 0,
        '[' | '3' => 0x1b,
        '\\' | '4' => 0x1c,
        ']' | '5' => 0x1d,
        '^' | '6' => 0x1e,
        '_' | '-' | '7' => 0x1f,
        '?' | '8' => 0x7f,
        _ => return None,
    })
}

fn named_key(
    mode: TermMode,
    key: NamedKey,
    location: KeyLocation,
    mods: Modifiers,
    out: &mut Vec<u8>,
) -> bool {
    let m = mod_param(mods);
    let app_cursor = mode.contains(TermMode::APP_CURSOR);
    // 光标键类：无修饰时 CSI/SS3 + 字母，有修饰时 CSI 1;m + 字母
    let letter = |out: &mut Vec<u8>, c: u8, ss3: bool| {
        if m > 1 {
            let _ = write!(out, "\x1b[1;{m}{}", c as char);
        } else if ss3 {
            let _ = write!(out, "\x1bO{}", c as char);
        } else {
            let _ = write!(out, "\x1b[{}", c as char);
        }
    };
    // 编辑键类：CSI n ~，有修饰时 CSI n;m ~
    let tilde = |out: &mut Vec<u8>, n: u8| {
        if m > 1 {
            let _ = write!(out, "\x1b[{n};{m}~");
        } else {
            let _ = write!(out, "\x1b[{n}~");
        }
    };
    let alt_prefix = |out: &mut Vec<u8>| {
        if mods.contains(Modifiers::ALT) {
            out.push(0x1b);
        }
    };
    match key {
        NamedKey::Enter => {
            alt_prefix(out);
            if location == KeyLocation::Numpad && mode.contains(TermMode::APP_KEYPAD) {
                out.extend_from_slice(b"\x1bOM");
            } else {
                out.push(b'\r');
            }
        }
        NamedKey::Tab if mods.contains(Modifiers::SHIFT) => out.extend_from_slice(b"\x1b[Z"),
        NamedKey::Tab => {
            alt_prefix(out);
            out.push(b'\t');
        }
        NamedKey::Backspace => {
            alt_prefix(out);
            out.push(if mods.contains(Modifiers::CTRL) {
                0x08
            } else {
                0x7f
            });
        }
        NamedKey::Escape => {
            alt_prefix(out);
            out.push(0x1b);
        }
        NamedKey::ArrowUp => letter(out, b'A', app_cursor),
        NamedKey::ArrowDown => letter(out, b'B', app_cursor),
        NamedKey::ArrowRight => letter(out, b'C', app_cursor),
        NamedKey::ArrowLeft => letter(out, b'D', app_cursor),
        NamedKey::Home => letter(out, b'H', app_cursor),
        NamedKey::End => letter(out, b'F', app_cursor),
        NamedKey::Insert => tilde(out, 2),
        NamedKey::Delete => tilde(out, 3),
        NamedKey::PageUp => tilde(out, 5),
        NamedKey::PageDown => tilde(out, 6),
        NamedKey::F(n @ 1..=4) => letter(out, b'P' + (n - 1), true),
        NamedKey::F(n @ 5..=20) => {
            const CODES: [u8; 16] = [
                15, 17, 18, 19, 20, 21, 23, 24, 25, 26, 28, 29, 31, 32, 33, 34,
            ];
            tilde(out, CODES[n as usize - 5]);
        }
        _ => return false,
    }
    true
}

/// 当前模式下鼠标事件是否要上报给程序
pub(super) fn mouse(mode: TermMode, ev: &MouseEvent, out: &mut Vec<u8>) -> bool {
    if !mode.intersects(TermMode::MOUSE_MODE) {
        return false;
    }
    let mut mods = 0u8;
    if ev.mods.contains(Modifiers::SHIFT) {
        mods += 4;
    }
    if ev.mods.contains(Modifiers::ALT) {
        mods += 8;
    }
    if ev.mods.contains(Modifiers::CTRL) {
        mods += 16;
    }
    let button_code = |b: MouseButton| match b {
        MouseButton::Left => Some(0),
        MouseButton::Middle => Some(1),
        MouseButton::Right => Some(2),
        MouseButton::Back => Some(128),
        MouseButton::Forward => Some(129),
    };
    match ev.kind {
        MouseEventKind::Press(b) => match button_code(b) {
            Some(code) => mouse_report(mode, ev, code + mods, true, out),
            None => false,
        },
        MouseEventKind::Release(b) => match button_code(b) {
            Some(code) => mouse_report(mode, ev, code + mods, false, out),
            None => false,
        },
        MouseEventKind::Move { button } => {
            let code = match button {
                Some(b) if mode.intersects(TermMode::MOUSE_DRAG | TermMode::MOUSE_MOTION) => {
                    button_code(b)
                }
                None if mode.contains(TermMode::MOUSE_MOTION) => Some(3),
                _ => None,
            };
            match code {
                Some(code) => mouse_report(mode, ev, code + 32 + mods, true, out),
                None => false,
            }
        }
        MouseEventKind::Wheel { x, y } => {
            let mut any = false;
            for (n, pos, neg) in [(y, 64, 65), (x, 67, 66)] {
                for _ in 0..n.unsigned_abs() {
                    any |= mouse_report(mode, ev, if n > 0 { pos } else { neg } + mods, true, out);
                }
            }
            any
        }
    }
}

fn mouse_report(
    mode: TermMode,
    ev: &MouseEvent,
    code: u8,
    pressed: bool,
    out: &mut Vec<u8>,
) -> bool {
    let (col, row) = (ev.point.col as u32 + 1, ev.point.row as u32 + 1);
    if mode.contains(TermMode::SGR_MOUSE) {
        let _ = write!(
            out,
            "\x1b[<{code};{col};{row}{}",
            if pressed { 'M' } else { 'm' }
        );
        return true;
    }
    // X10 / normal 编码：松开不区分按键，坐标超过 223 就报不了
    let code = if pressed { code } else { 3 + (code & !3) };
    if col > 223 || row > 223 {
        return false;
    }
    out.extend_from_slice(&[0x1b, b'[', b'M', 32 + code, 32 + col as u8, 32 + row as u8]);
    true
}

pub(super) fn focus(mode: TermMode, focused: bool, out: &mut Vec<u8>) -> bool {
    if !mode.contains(TermMode::FOCUS_IN_OUT) {
        return false;
    }
    out.extend_from_slice(if focused { b"\x1b[I" } else { b"\x1b[O" });
    true
}

/// 与 alacritty 应用层的做法一致：bracketed paste 时去掉 ESC，防止文本里伪造结束标记；
/// 否则把换行统一成回车。
pub(super) fn paste(mode: TermMode, text: &str, out: &mut Vec<u8>) {
    if mode.contains(TermMode::BRACKETED_PASTE) {
        out.extend_from_slice(b"\x1b[200~");
        out.extend(text.bytes().filter(|&b| b != 0x1b));
        out.extend_from_slice(b"\x1b[201~");
    } else {
        out.extend_from_slice(text.replace("\r\n", "\r").replace('\n', "\r").as_bytes());
    }
}
