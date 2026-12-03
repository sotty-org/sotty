//! 按键编码：kitty 键盘协议和传统 xterm 编码。
//!
//! 规则依据 kitty 的协议文档和 xterm 的 ctlseqs；行为以 libghostty 的编码器为准，
//! 由 sotty-vt-difftest 的按键矩阵逐项比对（`tests/keys.rs`）。

use std::io::Write as _;

use sotty_core::{Key, KeyEvent, KeyLocation, KeyState, Modifiers, NamedKey};

// 数字都用 `write!` 直接写进调用方的缓冲：写进 Vec<u8> 不会失败，也不经过临时字符串（每次按键不分配）。

/// 编码要看的模式。
#[derive(Clone, Copy, Debug, Default)]
pub(crate) struct KeyModes {
    pub(crate) kitty: u8,
    /// DECCKM：方向键用 SS3。
    pub(crate) cursor_app: bool,
    /// DECKPAM：小键盘用 SS3。
    pub(crate) keypad_app: bool,
    /// LNM：回车发 CR LF。
    pub(crate) newline: bool,
    pub(crate) modify_other_keys: u8,
}

const REPORT_EVENTS: u8 = 2;
const REPORT_ALTERNATES: u8 = 4;
const REPORT_ALL: u8 = 8;
const REPORT_TEXT: u8 = 16;

/// 非文本键在 CSI 序列里的写法：`CSI number ; mods final`。
#[derive(Clone, Copy, PartialEq, Eq)]
struct Functional {
    number: u32,
    final_byte: u8,
}

const fn f(number: u32, final_byte: u8) -> Functional {
    Functional { number, final_byte }
}

/// kitty 协议里的功能键编码。`final_byte` 不是 `u` 的，是沿用传统写法的键。
fn functional(key: NamedKey, location: KeyLocation) -> Option<Functional> {
    use NamedKey::*;
    if location == KeyLocation::Numpad {
        // 小键盘上的导航键和回车有自己的码（kitty 的 KP_* 键）。
        let kp = match key {
            Enter => 57414,
            ArrowLeft => 57417,
            ArrowRight => 57418,
            ArrowUp => 57419,
            ArrowDown => 57420,
            PageUp => 57421,
            PageDown => 57422,
            Home => 57423,
            End => 57424,
            Insert => 57425,
            Delete => 57426,
            _ => 0,
        };
        if kp != 0 {
            return Some(f(kp, b'u'));
        }
    }
    let left = location != KeyLocation::Right;
    Some(match key {
        Escape => f(27, b'u'),
        Enter => f(13, b'u'),
        Tab => f(9, b'u'),
        Backspace => f(127, b'u'),
        Insert => f(2, b'~'),
        Delete => f(3, b'~'),
        ArrowLeft => f(1, b'D'),
        ArrowRight => f(1, b'C'),
        ArrowUp => f(1, b'A'),
        ArrowDown => f(1, b'B'),
        PageUp => f(5, b'~'),
        PageDown => f(6, b'~'),
        Home => f(1, b'H'),
        End => f(1, b'F'),
        CapsLock => f(57358, b'u'),
        ScrollLock => f(57359, b'u'),
        NumLock => f(57360, b'u'),
        PrintScreen => f(57361, b'u'),
        Pause => f(57362, b'u'),
        ContextMenu => f(57363, b'u'),
        F(1) => f(1, b'P'),
        F(2) => f(1, b'Q'),
        F(3) => f(13, b'~'),
        F(4) => f(1, b'S'),
        F(5) => f(15, b'~'),
        F(6) => f(17, b'~'),
        F(7) => f(18, b'~'),
        F(8) => f(19, b'~'),
        F(9) => f(20, b'~'),
        F(10) => f(21, b'~'),
        F(11) => f(23, b'~'),
        F(12) => f(24, b'~'),
        F(n @ 13..=35) => f(57376 + n as u32 - 13, b'u'),
        F(_) => return None,
        Shift => f(if left { 57441 } else { 57447 }, b'u'),
        Control => f(if left { 57442 } else { 57448 }, b'u'),
        Alt => f(if left { 57443 } else { 57449 }, b'u'),
        Super => f(if left { 57444 } else { 57450 }, b'u'),
        Hyper => f(if left { 57445 } else { 57451 }, b'u'),
        Meta => f(if left { 57446 } else { 57452 }, b'u'),
        MediaPlayPause => f(57430, b'u'),
        MediaStop => f(57432, b'u'),
        MediaTrackNext => f(57435, b'u'),
        MediaTrackPrevious => f(57436, b'u'),
        AudioVolumeDown => f(57438, b'u'),
        AudioVolumeUp => f(57439, b'u'),
        AudioVolumeMute => f(57440, b'u'),
    })
}

/// 小键盘上产生字符的键的 kitty 码。
fn keypad_char(c: char) -> Option<u32> {
    Some(match c {
        '0'..='9' => 57399 + (c as u32 - '0' as u32),
        '.' => 57409,
        '/' => 57410,
        '*' => 57411,
        '-' => 57412,
        '+' => 57413,
        '=' => 57415,
        ',' => 57416,
        _ => return None,
    })
}

fn is_modifier_key(key: &Key) -> bool {
    matches!(
        key,
        Key::Named(
            NamedKey::Shift
                | NamedKey::Control
                | NamedKey::Alt
                | NamedKey::Super
                | NamedKey::Hyper
                | NamedKey::Meta
                | NamedKey::CapsLock
                | NamedKey::NumLock
                | NamedKey::ScrollLock
        )
    )
}

/// kitty 的修饰键位。
fn kitty_mods(m: Modifiers) -> u32 {
    let mut bits = 0;
    for (flag, bit) in [
        (Modifiers::SHIFT, 1),
        (Modifiers::ALT, 2),
        (Modifiers::CTRL, 4),
        (Modifiers::SUPER, 8),
        (Modifiers::HYPER, 16),
        (Modifiers::META, 32),
        (Modifiers::CAPS_LOCK, 64),
        (Modifiers::NUM_LOCK, 128),
    ] {
        if m.contains(flag) {
            bits |= bit;
        }
    }
    bits
}

/// xterm 的修饰键参数（1 + shift/alt/ctrl/meta 位），Super 当 Meta。
fn xterm_mods(m: Modifiers) -> u32 {
    let mut bits = 0;
    if m.contains(Modifiers::SHIFT) {
        bits |= 1;
    }
    if m.contains(Modifiers::ALT) {
        bits |= 2;
    }
    if m.contains(Modifiers::CTRL) {
        bits |= 4;
    }
    if m.intersects(Modifiers::SUPER | Modifiers::META) {
        bits |= 8;
    }
    bits + 1
}

/// 只看会改变按键含义的修饰键（不含锁定键）。
fn effective(m: Modifiers) -> Modifiers {
    m & (Modifiers::SHIFT
        | Modifiers::ALT
        | Modifiers::CTRL
        | Modifiers::SUPER
        | Modifiers::HYPER
        | Modifiers::META)
}

pub(crate) fn encode(ev: &KeyEvent, modes: &KeyModes, out: &mut Vec<u8>) -> bool {
    if modes.kitty != 0 {
        return encode_kitty(ev, modes, out);
    }
    if ev.state == KeyState::Release {
        return false;
    }
    encode_legacy(ev, modes, out)
}

// ---------------------------------------------------------------- kitty

fn encode_kitty(ev: &KeyEvent, modes: &KeyModes, out: &mut Vec<u8>) -> bool {
    let flags = modes.kitty;
    let all = flags & REPORT_ALL != 0;
    let events = flags & REPORT_EVENTS != 0;
    if ev.state == KeyState::Release && !events {
        return false;
    }
    let mods = effective(ev.mods);
    let text = ev
        .text
        .as_deref()
        .filter(|t| !t.is_empty() && !t.chars().any(char::is_control));

    // 修饰键本身只在"全部按键都报告"时才发。
    if is_modifier_key(&ev.logical) && !all {
        return false;
    }

    let func = match ev.logical {
        Key::Named(k) => functional(k, ev.location),
        _ => None,
    };
    let unshifted = match ev.unmodified {
        Key::Char(c) => Some(c),
        _ => None,
    };
    // Shift 改变了产生的文本（a → A）才算"用掉了"；Shift+空格、Shift+小键盘数字这种没用掉的，要转义。
    let shift_consumed = mods.contains(Modifiers::SHIFT)
        && matches!((text, unshifted), (Some(t), Some(u)) if !t.starts_with(u));
    let enter_tab_bs = ev.location != KeyLocation::Numpad
        && matches!(
            ev.logical,
            Key::Named(NamedKey::Enter | NamedKey::Tab | NamedKey::Backspace)
        );

    // 不需要转义的情况：沿用传统编码。
    if !all {
        if enter_tab_bs {
            // 回车、Tab、退格的 release 不报；没有修饰键时照旧发控制字符。
            if ev.state == KeyState::Release {
                return false;
            }
            if mods.is_empty() {
                out.push(match ev.logical {
                    Key::Named(NamedKey::Enter) => b'\r',
                    Key::Named(NamedKey::Tab) => b'\t',
                    _ => 0x7f,
                });
                return true;
            }
        } else if func.is_none()
            && let Some(t) = text
            && (mods - Modifiers::SHIFT).is_empty()
            && (!mods.contains(Modifiers::SHIFT) || shift_consumed)
        {
            // 产生文本、没有别的修饰键：直接发文本（打开事件报告时 release 照样用 CSI u 报）。
            if ev.state != KeyState::Release {
                out.extend_from_slice(t.as_bytes());
                return true;
            }
        }
    }

    let (code, final_byte) = match func {
        Some(fk) => (fk.number, fk.final_byte),
        None => {
            let base = match (ev.unmodified, ev.logical) {
                (Key::Char(c), _) | (_, Key::Char(c)) => c,
                _ => return false,
            };
            let base = base.to_lowercase().next().unwrap_or(base);
            let code = if ev.location == KeyLocation::Numpad {
                keypad_char(base).unwrap_or(base as u32)
            } else {
                base as u32
            };
            (code, b'u')
        }
    };

    let event_type = match ev.state {
        KeyState::Press => 1,
        KeyState::Repeat => 2,
        KeyState::Release => 3,
    };
    let mod_value = kitty_mods(mods | (ev.mods & (Modifiers::CAPS_LOCK | Modifiers::NUM_LOCK))) + 1;
    // 沿用传统写法、以字母结尾的功能键（方向键、Home、End、F1、F2、F4）：打开事件报告时
    // 连按下也写上事件类型（和 libghostty 一致）。
    let letter_final = final_byte != b'u' && final_byte != b'~';
    let report_event = events && (event_type != 1 || letter_final);

    let (mut shifted, mut base) = (None, None);
    if final_byte == b'u'
        && flags & REPORT_ALTERNATES != 0
        && func.is_none()
        && code >= 0x20
        && code != 0x7f
    {
        // 和 libghostty 的行为一致：base layout key 等于键码时省略。有文本时，Shift 按着、
        // 首字符又不等于键码就报 shifted key；文本只有一个字符、并且不等于 base 时才报 base。
        // 没有文本（例如松开）时只看 base。
        let b = ev.base_layout.map(|b| b as u32).filter(|&b| b != code);
        match text {
            Some(t) => {
                let mut chars = t.chars().map(|c| c as u32);
                let first = chars.next();
                if mods.contains(Modifiers::SHIFT) && first != Some(code) {
                    shifted = first;
                }
                if chars.next().is_none() && first != b {
                    base = b;
                }
            }
            None => base = b,
        }
    }
    let text_field = if all
        && flags & REPORT_TEXT != 0
        && ev.state != KeyState::Release
        && !mods.intersects(Modifiers::CTRL | Modifiers::ALT | Modifiers::SUPER)
    {
        text
    } else {
        None
    };
    let need_mods = mod_value != 1 || report_event || text_field.is_some();

    out.extend_from_slice(b"\x1b[");
    // 第一段：键码（功能键沿用传统写法时，号码为 1 且没有修饰键就省略；后面还有段时写 1）。
    if final_byte == b'u' || code != 1 {
        let _ = write!(out, "{code}");
    } else if need_mods {
        out.push(b'1');
    }
    if shifted.is_some() || base.is_some() {
        out.push(b':');
        if let Some(sh) = shifted {
            let _ = write!(out, "{sh}");
        }
        if let Some(b) = base {
            let _ = write!(out, ":{b}");
        }
    }
    if need_mods {
        out.push(b';');
        if mod_value != 1 || report_event {
            let _ = write!(out, "{mod_value}");
        }
        if report_event {
            let _ = write!(out, ":{event_type}");
        }
        if let Some(t) = text_field {
            out.push(b';');
            for (i, c) in t.chars().enumerate() {
                if i > 0 {
                    out.push(b':');
                }
                let _ = write!(out, "{}", c as u32);
            }
        }
    }
    out.push(final_byte);
    true
}

// ---------------------------------------------------------------- 传统编码

fn encode_legacy(ev: &KeyEvent, modes: &KeyModes, out: &mut Vec<u8>) -> bool {
    let mods = effective(ev.mods);
    let alt = mods.contains(Modifiers::ALT);
    let ctrl = mods.contains(Modifiers::CTRL);
    let has_mods = !mods.is_empty();
    let m = xterm_mods(mods);

    let csi_final = |out: &mut Vec<u8>, ss3_ok: bool, c: u8| {
        if has_mods {
            let _ = write!(out, "\x1b[1;{m}");
            out.push(c);
        } else if ss3_ok {
            out.extend_from_slice(b"\x1bO");
            out.push(c);
        } else {
            out.extend_from_slice(b"\x1b[");
            out.push(c);
        }
    };
    let tilde = |out: &mut Vec<u8>, n: u32| {
        if has_mods {
            let _ = write!(out, "\x1b[{n};{m}~");
        } else {
            let _ = write!(out, "\x1b[{n}~");
        }
    };

    if let Key::Named(k) = ev.logical {
        use NamedKey::*;
        // 回车、Tab、Esc 带修饰键：用 modifyOtherKeys 的写法 CSI 27;m;code ~，应用才分得清
        // Shift+Enter 之类（libghostty 不开 modifyOtherKeys 也这样发）。只按 Alt 时照旧加 ESC 前缀
        // （modifyOtherKeys 2 下除外），Shift+Tab 照旧是 CSI Z。
        let mok2 = modes.modify_other_keys == 2;
        if ev.location != KeyLocation::Numpad
            && let Some(code) = match k {
                Enter => Some(13),
                Tab => Some(9),
                Escape => Some(27),
                // Ctrl+退格照旧是 0x08。
                Backspace if mok2 && mods != Modifiers::CTRL => Some(127),
                _ => None,
            }
            && has_mods
            && (mok2 || (mods != Modifiers::ALT && !(k == Tab && mods == Modifiers::SHIFT)))
        {
            let _ = write!(out, "\x1b[27;{m};{code}~");
            return true;
        }
        // 小键盘的回车：应用模式下发 SS3 M（带修饰键时是 SS3 m M，xterm 的老写法）；
        // 否则就是回车，不看 Alt（和 libghostty 一致）。
        if ev.location == KeyLocation::Numpad && k == Enter {
            if modes.keypad_app {
                ss3(out, mods, b'M');
            } else {
                out.extend_from_slice(if modes.newline { b"\r\n" } else { b"\r" });
            }
            return true;
        }
        match k {
            ArrowUp => csi_final(out, modes.cursor_app, b'A'),
            ArrowDown => csi_final(out, modes.cursor_app, b'B'),
            ArrowRight => csi_final(out, modes.cursor_app, b'C'),
            ArrowLeft => csi_final(out, modes.cursor_app, b'D'),
            Home => csi_final(out, modes.cursor_app, b'H'),
            End => csi_final(out, modes.cursor_app, b'F'),
            F(1) => csi_final(out, true, b'P'),
            F(2) => csi_final(out, true, b'Q'),
            // 带修饰键的 F3 不能写成 CSI 1;m R：会和光标位置报告（CPR）混淆。
            F(3) if has_mods => tilde(out, 13),
            F(3) => csi_final(out, true, b'R'),
            F(4) => csi_final(out, true, b'S'),
            F(n @ 5..=20) => {
                const NUM: [u32; 16] = [
                    15, 17, 18, 19, 20, 21, 23, 24, 25, 26, 28, 29, 31, 32, 33, 34,
                ];
                tilde(out, NUM[n as usize - 5]);
            }
            Insert => tilde(out, 2),
            Delete => tilde(out, 3),
            PageUp => tilde(out, 5),
            PageDown => tilde(out, 6),
            Enter => {
                if alt {
                    out.push(0x1b);
                }
                out.extend_from_slice(if modes.newline { b"\r\n" } else { b"\r" });
            }
            Tab => {
                if mods.contains(Modifiers::SHIFT) {
                    out.extend_from_slice(b"\x1b[Z");
                } else {
                    if alt {
                        out.push(0x1b);
                    }
                    out.push(b'\t');
                }
            }
            Backspace => {
                if alt {
                    out.push(0x1b);
                }
                out.push(if ctrl { 0x08 } else { 0x7f });
            }
            Escape => {
                if alt {
                    out.push(0x1b);
                }
                out.push(0x1b);
            }
            _ => return false,
        }
        return true;
    }

    // 小键盘应用模式下的字符键。
    if ev.location == KeyLocation::Numpad
        && modes.keypad_app
        && let Key::Char(c) = ev.unmodified
    {
        let code = match c {
            '0'..='9' => Some(b'p' + (c as u8 - b'0')),
            '.' => Some(b'n'),
            '+' => Some(b'k'),
            '-' => Some(b'm'),
            '*' => Some(b'j'),
            '/' => Some(b'o'),
            '=' => Some(b'X'),
            ',' => Some(b'l'),
            _ => None,
        };
        if let Some(b) = code {
            ss3(out, mods, b);
            return true;
        }
    }

    let base = match (ev.unmodified, ev.logical) {
        (Key::Char(c), _) | (_, Key::Char(c)) => Some(c),
        _ => None,
    };

    // 小键盘（非应用模式）：只发字符，不看 Ctrl / Alt（和 libghostty 一致）。
    if ev.location == KeyLocation::Numpad
        && let Some(c) = base
    {
        out.extend_from_slice(c.encode_utf8(&mut [0; 4]).as_bytes());
        return true;
    }

    // modifyOtherKeys 2：带 Ctrl / Alt 的字符键，以及 Shift 加字母，用 CSI 27;m;code ~
    // （code 是产生的字符）。Shift 加标点照常发字符（和 libghostty 一致）。
    let shifted_letter = mods == Modifiers::SHIFT && base.is_some_and(|c| c.is_ascii_alphabetic());
    if modes.modify_other_keys == 2
        && (mods.intersects(Modifiers::CTRL | Modifiers::ALT) || shifted_letter)
        && let Some(c) = ev.logical_char().or(base)
    {
        let _ = write!(out, "\x1b[27;{m};{}~", c as u32);
        return true;
    }

    if ctrl && let Some(c) = base {
        // 非拉丁布局（俄语等）的字母键：只按着 Ctrl（Alt 另加 ESC 前缀）时，按物理键在 US 布局下
        // 的字母算控制字节，Ctrl+С 才是 ^C（和 libghostty 一致）。
        let c = match ev.base_layout {
            Some(us)
                if !c.is_ascii()
                    && us.is_ascii_alphabetic()
                    && mods - Modifiers::ALT == Modifiers::CTRL =>
            {
                us
            }
            _ => c,
        };
        // Ctrl+Shift+? 是 DEL（libghostty 和 xterm 都这样）。
        let produced = ev.logical_char().unwrap_or(c);
        if produced == '?' {
            if alt {
                out.push(0x1b);
            }
            out.push(0x7f);
            return true;
        }
        if let Some(b) = ctrl_byte(c) {
            if alt {
                out.push(0x1b);
            }
            out.push(b);
            return true;
        }
        // xterm 的 Ctrl 表里没有的组合（Ctrl+;、Ctrl+Shift+1……）：用 CSI code;m u 兜底，
        // 不再悄悄丢掉修饰键。code 是产生的字符，Shift 已经体现在字符里了就不再算进修饰键。
        if !produced.is_ascii_digit() {
            let m = xterm_mods(if produced != c {
                mods - Modifiers::SHIFT
            } else {
                mods
            });
            let _ = write!(out, "\x1b[{};{m}u", produced as u32);
            return true;
        }
    }

    let text = match ev.text.as_deref() {
        Some(t) if !t.is_empty() => t,
        _ => return false,
    };
    if alt {
        out.push(0x1b);
    }
    out.extend_from_slice(text.as_bytes());
    true
}

/// SS3 序列；带修饰键时是 xterm 的老写法 SS3 m X。
fn ss3(out: &mut Vec<u8>, mods: Modifiers, final_byte: u8) {
    out.extend_from_slice(b"\x1bO");
    if !mods.is_empty() {
        let _ = write!(out, "{}", xterm_mods(mods));
    }
    out.push(final_byte);
}

/// Ctrl 加一个键产生的控制字节（xterm 的传统映射）。
fn ctrl_byte(c: char) -> Option<u8> {
    Some(match c.to_ascii_lowercase() {
        c @ 'a'..='z' => c as u8 - b'a' + 1,
        '@' | ' ' | '2' => 0,
        '[' | '3' => 0x1b,
        '\\' | '4' => 0x1c,
        ']' | '5' => 0x1d,
        '^' | '6' | '~' => 0x1e,
        '_' | '7' | '/' | '-' => 0x1f,
        '8' | '?' => 0x7f,
        _ => return None,
    })
}

trait LogicalChar {
    fn logical_char(&self) -> Option<char>;
}

impl LogicalChar for KeyEvent {
    fn logical_char(&self) -> Option<char> {
        match self.logical {
            Key::Char(c) => Some(c),
            _ => None,
        }
    }
}
