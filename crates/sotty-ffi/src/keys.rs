//! `sotty_key_s` → appcore 的 [`KeyInput`]（`docs/design/macos-shell.md` §3.4）。
//!
//! 结果要和 winit 前端（sotty-app 的 `keymap.rs`）对同一次按键给的一样，所以照 winit 0.30.13
//! 在 macOS 上的做法（`platform_impl/macos/event.rs` 的 `create_key_event`）：方向键、回车这类
//! 键按 keyCode 认，字符键的 logical key 用 Swift 按规则给的 text，unmodified 用
//! `unshifted_codepoint`。keyCode 的表按 HIToolbox `Events.h` 的 `kVK_*` 常量手写。

use sotty_appcore::input::{KeyInput, PhysicalKeyId};
use sotty_core::{Key, KeyEvent, KeyLocation, KeyState, Modifiers, NamedKey};

use crate::abi;

/// 一次按键里 Rust 要用的部分（`sotty_key_s` 去掉组字标志，text 已经转成 `&str`）。
#[derive(Clone, Copy, Debug, Default)]
pub struct Parts<'a> {
    pub action: u8,
    pub mods: u32,
    pub consumed_mods: u32,
    pub keycode: u16,
    pub text: Option<&'a str>,
    pub unshifted_codepoint: u32,
}

/// 按 keyCode 认出来的键。
#[derive(Clone, Copy, Debug, PartialEq)]
enum Kind {
    /// 方向键、回车、F 键、修饰键等：logical 和 unmodified 都是它，不看 text。
    Named(NamedKey),
    /// 空格：winit 当成命名键，sotty-app 再换成字符 ' '，text 总是 " "。
    Space,
    /// 字符键（包括小键盘上出字符的键），按 text 和 unshifted_codepoint 认。
    Char,
    /// 单按的修饰键里 sotty_core 没有对应的（Fn）。
    Unidentified,
}

#[derive(Clone, Copy, Debug)]
struct Info {
    kind: Kind,
    location: KeyLocation,
    /// 物理键在 US 布局下的字符（kitty 的 base layout key）。
    us: Option<char>,
    /// 单按修饰键（flagsChanged）。
    modifier: bool,
}

/// 无效的 action 返回 None（调用方丢掉这次按键）。
pub fn key_input(p: &Parts<'_>) -> Option<KeyInput> {
    let state = match p.action {
        abi::ACTION_RELEASE => KeyState::Release,
        abi::ACTION_PRESS => KeyState::Press,
        abi::ACTION_REPEAT => KeyState::Repeat,
        _ => return None,
    };
    let info = info(p.keycode);
    let text = p.text.filter(|t| !t.is_empty());
    let (logical, unmodified, text) = match info.kind {
        Kind::Named(k) => (Key::Named(k), Key::Named(k), named_text(k)),
        Kind::Space => (Key::Char(' '), Key::Char(' '), Some(" ")),
        Kind::Char => (single_char(text), codepoint(p.unshifted_codepoint), text),
        Kind::Unidentified => (Key::Unidentified, Key::Unidentified, None),
    };
    // winit 只在按下（含重复）时给 text。
    let text = if state == KeyState::Release {
        None
    } else {
        text
    };
    let mods = modifiers(p.mods);
    Some(KeyInput {
        event: KeyEvent {
            logical,
            unmodified,
            base_layout: info.us,
            location: info.location,
            state,
            mods: option_removed(mods, p.consumed_mods, text),
            text: text.map(str::to_owned),
        },
        mods,
        physical: PhysicalKeyId(p.keycode.into()),
        modifier_only: info.modifier,
    })
}

/// 这次按键要不要交给 Session。组字期间的按下交给输入法，不给终端，也不查快捷键：拼音候选窗
/// 开着时按 ⌥← 不能发 ESC b。松开照常（Session 只给发过按下的键发松开）。
pub fn reaches_session(action: u8, composing: bool) -> bool {
    !composing || action == abi::ACTION_RELEASE
}

pub fn modifiers(bits: u32) -> Modifiers {
    let mut out = Modifiers::empty();
    out.set(Modifiers::SHIFT, bits & abi::MOD_SHIFT != 0);
    out.set(Modifiers::CTRL, bits & abi::MOD_CTRL != 0);
    out.set(Modifiers::ALT, bits & abi::MOD_ALT != 0);
    out.set(Modifiers::SUPER, bits & abi::MOD_SUPER != 0);
    out
}

/// 右 Option 打出了可打印字符（Swift 在 consumed_mods 里带上 ALT）：字符已经是 Option 组合
/// 出来的，交给内核编码的修饰键去掉 ALT，否则 legacy 编码会多加一个 ESC。和 sotty-app 的
/// `text_option_removed` 同一条规则，那边用左右 Option 的状态判断。
fn option_removed(mods: Modifiers, consumed: u32, text: Option<&str>) -> Modifiers {
    let printable = text.is_some_and(|t| !t.chars().any(char::is_control));
    if consumed & abi::MOD_ALT != 0 && printable {
        mods - Modifiers::ALT
    } else {
        mods
    }
}

/// winit 的 `NamedKey::to_text`。
fn named_text(key: NamedKey) -> Option<&'static str> {
    match key {
        NamedKey::Enter => Some("\r"),
        NamedKey::Backspace => Some("\x08"),
        NamedKey::Tab => Some("\t"),
        NamedKey::Escape => Some("\x1b"),
        _ => None,
    }
}

/// 一个字符就是这个字符；没有、多个码点（某些布局一个键出两个字符）、死键都认不出。
fn single_char(text: Option<&str>) -> Key {
    let mut chars = text.unwrap_or("").chars();
    match (chars.next(), chars.next()) {
        (Some(c), None) => Key::Char(c),
        _ => Key::Unidentified,
    }
}

fn codepoint(c: u32) -> Key {
    match char::from_u32(c) {
        Some(c) if c != '\0' => Key::Char(c),
        _ => Key::Unidentified,
    }
}

fn info(keycode: u16) -> Info {
    use KeyLocation::{Left, Numpad, Right, Standard};
    use NamedKey as N;

    let plain = |kind, us| Info {
        kind,
        location: Standard,
        us,
        modifier: false,
    };
    let named = |k| plain(Kind::Named(k), None);
    let us = |c| plain(Kind::Char, Some(c));
    let pad = |kind| Info {
        kind,
        location: Numpad,
        us: None,
        modifier: false,
    };
    let modifier = |kind, location| Info {
        kind,
        location,
        us: None,
        modifier: true,
    };
    match keycode {
        0x00 => us('a'),
        0x01 => us('s'),
        0x02 => us('d'),
        0x03 => us('f'),
        0x04 => us('h'),
        0x05 => us('g'),
        0x06 => us('z'),
        0x07 => us('x'),
        0x08 => us('c'),
        0x09 => us('v'),
        // kVK_ISO_Section。winit 当成 Backquote（德语布局的 ^ 在这个位置），照它。
        0x0a => us('`'),
        0x0b => us('b'),
        0x0c => us('q'),
        0x0d => us('w'),
        0x0e => us('e'),
        0x0f => us('r'),
        0x10 => us('y'),
        0x11 => us('t'),
        0x12 => us('1'),
        0x13 => us('2'),
        0x14 => us('3'),
        0x15 => us('4'),
        0x16 => us('6'),
        0x17 => us('5'),
        0x18 => us('='),
        0x19 => us('9'),
        0x1a => us('7'),
        0x1b => us('-'),
        0x1c => us('8'),
        0x1d => us('0'),
        0x1e => us(']'),
        0x1f => us('o'),
        0x20 => us('u'),
        0x21 => us('['),
        0x22 => us('i'),
        0x23 => us('p'),
        0x24 => named(N::Enter),
        0x25 => us('l'),
        0x26 => us('j'),
        0x27 => us('\''),
        0x28 => us('k'),
        0x29 => us(';'),
        0x2a => us('\\'),
        0x2b => us(','),
        0x2c => us('/'),
        0x2d => us('n'),
        0x2e => us('m'),
        0x2f => us('.'),
        0x30 => named(N::Tab),
        0x31 => plain(Kind::Space, Some(' ')),
        0x32 => us('`'),
        0x33 => named(N::Backspace),
        0x35 => named(N::Escape),
        0x36 => modifier(Kind::Named(N::Super), Right),
        0x37 => modifier(Kind::Named(N::Super), Left),
        0x38 => modifier(Kind::Named(N::Shift), Left),
        0x39 => modifier(Kind::Named(N::CapsLock), Standard),
        0x3a => modifier(Kind::Named(N::Alt), Left),
        0x3b => modifier(Kind::Named(N::Control), Left),
        0x3c => modifier(Kind::Named(N::Shift), Right),
        0x3d => modifier(Kind::Named(N::Alt), Right),
        0x3e => modifier(Kind::Named(N::Control), Right),
        0x3f => modifier(Kind::Unidentified, Standard),
        0x40 => named(N::F(17)),
        0x41 | 0x43 | 0x45 | 0x4b | 0x4e | 0x51 | 0x52..=0x59 | 0x5b | 0x5c => pad(Kind::Char),
        // kVK_ANSI_KeypadClear：winit 当成 NumLock。
        0x47 => pad(Kind::Named(N::NumLock)),
        // Events.h 是 0x48 VolumeUp、0x49 VolumeDown、0x4A Mute；winit 0.30.13 错开了一位
        // （0x49 Up、0x4A Down）。按 Events.h。这几个键一般经系统处理，到不了应用。
        0x48 => named(N::AudioVolumeUp),
        0x49 => named(N::AudioVolumeDown),
        0x4a => named(N::AudioVolumeMute),
        0x4c => pad(Kind::Named(N::Enter)),
        0x4f => named(N::F(18)),
        0x50 => named(N::F(19)),
        0x5a => named(N::F(20)),
        0x60 => named(N::F(5)),
        0x61 => named(N::F(6)),
        0x62 => named(N::F(7)),
        0x63 => named(N::F(3)),
        0x64 => named(N::F(8)),
        0x65 => named(N::F(9)),
        0x67 => named(N::F(11)),
        0x69 => named(N::F(13)),
        0x6a => named(N::F(16)),
        0x6b => named(N::F(14)),
        0x6d => named(N::F(10)),
        0x6f => named(N::F(12)),
        0x71 => named(N::F(15)),
        // kVK_Help，在 Insert 的位置。
        0x72 => named(N::Insert),
        0x73 => named(N::Home),
        0x74 => named(N::PageUp),
        0x75 => named(N::Delete),
        0x76 => named(N::F(4)),
        0x77 => named(N::End),
        0x78 => named(N::F(2)),
        0x79 => named(N::PageDown),
        0x7a => named(N::F(1)),
        0x7b => named(N::ArrowLeft),
        0x7c => named(N::ArrowRight),
        0x7d => named(N::ArrowDown),
        0x7e => named(N::ArrowUp),
        // JIS 的键、没有分配的码：按 text 认，没有 US 布局的字符。
        _ => plain(Kind::Char, None),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn press<'a>(keycode: u16, text: &'a str, unshifted: char) -> Parts<'a> {
        Parts {
            action: abi::ACTION_PRESS,
            keycode,
            text: Some(text),
            unshifted_codepoint: unshifted.into(),
            ..Parts::default()
        }
    }

    /// macOS 的文字编辑键：Swift 交来的 keyCode 和修饰键查得到命令表里的那一行。
    #[test]
    fn text_editing_keys_reach_their_commands() {
        use sotty_appcore::commands::{self, Action, Platform, TextEdit};
        for (keycode, mods, edit) in [
            (0x7b, abi::MOD_SUPER, TextEdit::LineStart),
            (0x7c, abi::MOD_SUPER, TextEdit::LineEnd),
            (0x33, abi::MOD_SUPER, TextEdit::DeleteToLineStart),
            (0x7b, abi::MOD_ALT, TextEdit::WordBack),
            (0x7c, abi::MOD_ALT, TextEdit::WordForward),
        ] {
            let input = key_input(&Parts {
                action: abi::ACTION_PRESS,
                mods,
                keycode,
                ..Parts::default()
            })
            .unwrap();
            assert_eq!(
                commands::lookup(Platform::Mac, &input.event.logical, input.mods),
                Some(Action::TextEdit(edit)),
                "{keycode:#x}"
            );
        }
    }

    /// 组字中的按下、重复不交给 Session（不查快捷键、不给终端），松开照常。
    #[test]
    fn keys_while_composing_stay_with_the_input_method() {
        for action in [abi::ACTION_PRESS, abi::ACTION_REPEAT] {
            assert!(!reaches_session(action, true), "{action}");
            assert!(reaches_session(action, false), "{action}");
        }
        assert!(reaches_session(abi::ACTION_RELEASE, true));
    }

    #[test]
    fn a_letter_is_its_character() {
        let input = key_input(&press(0x00, "a", 'a')).unwrap();
        assert_eq!(input.event.logical, Key::Char('a'));
        assert_eq!(input.event.unmodified, Key::Char('a'));
        assert_eq!(input.event.base_layout, Some('a'));
        assert_eq!(input.event.text.as_deref(), Some("a"));
        assert_eq!(input.event.state, KeyState::Press);
        assert_eq!(input.physical, PhysicalKeyId(0));
        assert!(!input.modifier_only);
    }

    /// 按着 Ctrl 时 Swift 给 charactersIgnoringModifiers（只算 Shift）：Ctrl+Shift+/ 的 logical
    /// 是 '?'，内核据此发 DEL；text 也是它（winit 的 text 来自 logical）。
    #[test]
    fn control_combinations_keep_the_shifted_character() {
        let mut p = press(0x2c, "?", '/');
        p.mods = abi::MOD_CTRL | abi::MOD_SHIFT;
        let input = key_input(&p).unwrap();
        assert_eq!(input.event.logical, Key::Char('?'));
        assert_eq!(input.event.unmodified, Key::Char('/'));
        assert_eq!(input.event.text.as_deref(), Some("?"));
        assert_eq!(input.event.mods, Modifiers::CTRL | Modifiers::SHIFT);
    }

    /// 非拉丁布局：字符按布局，base layout 按物理键在 US 布局下的字母。
    #[test]
    fn the_us_layout_key_comes_from_the_key_code() {
        let input = key_input(&press(0x08, "с", 'с')).unwrap();
        assert_eq!(input.event.logical, Key::Char('с'));
        assert_eq!(input.event.base_layout, Some('c'));
    }

    #[test]
    fn right_option_characters_drop_alt_for_the_encoder_only() {
        let mut p = press(0x00, "å", 'a');
        p.mods = abi::MOD_ALT;
        p.consumed_mods = abi::MOD_ALT;
        let input = key_input(&p).unwrap();
        assert_eq!(input.event.mods, Modifiers::empty());
        // 查快捷键用的是用户实际按着的。
        assert_eq!(input.mods, Modifiers::ALT);
        assert_eq!(input.event.logical, Key::Char('å'));
    }

    /// 左 Option 当 Alt：text 是去掉 Option 的字符，ALT 留给内核加 ESC。右 Option+← 这类没打出
    /// 字符的键也留着 ALT。
    #[test]
    fn alt_stays_when_option_did_not_make_the_character() {
        let mut p = press(0x00, "a", 'a');
        p.mods = abi::MOD_ALT;
        assert_eq!(key_input(&p).unwrap().event.mods, Modifiers::ALT);

        let mut p = press(0x7b, "", '\0');
        p.text = None;
        p.mods = abi::MOD_ALT;
        p.consumed_mods = abi::MOD_ALT;
        assert_eq!(key_input(&p).unwrap().event.mods, Modifiers::ALT);
    }

    /// 方向键、回车这类按 keyCode 认，不看 Swift 给的 text（私用区字符、"\x7f"）。
    #[test]
    fn named_keys_come_from_the_key_code() {
        let arrow = key_input(&press(0x7e, "\u{f700}", '\u{f700}')).unwrap();
        assert_eq!(arrow.event.logical, Key::Named(NamedKey::ArrowUp));
        assert_eq!(arrow.event.unmodified, Key::Named(NamedKey::ArrowUp));
        assert_eq!(arrow.event.text, None);

        let backspace = key_input(&press(0x33, "\x7f", '\x7f')).unwrap();
        assert_eq!(backspace.event.logical, Key::Named(NamedKey::Backspace));
        assert_eq!(backspace.event.text.as_deref(), Some("\x08"));

        let enter = key_input(&press(0x4c, "\x03", '\x03')).unwrap();
        assert_eq!(enter.event.logical, Key::Named(NamedKey::Enter));
        assert_eq!(enter.event.location, KeyLocation::Numpad);
        assert_eq!(enter.event.text.as_deref(), Some("\r"));

        let f5 = key_input(&press(0x60, "\u{f708}", '\u{f708}')).unwrap();
        assert_eq!(f5.event.logical, Key::Named(NamedKey::F(5)));
    }

    #[test]
    fn space_is_a_space_even_with_right_option() {
        let mut p = press(0x31, "\u{a0}", ' ');
        p.mods = abi::MOD_ALT;
        p.consumed_mods = abi::MOD_ALT;
        let input = key_input(&p).unwrap();
        assert_eq!(input.event.logical, Key::Char(' '));
        assert_eq!(input.event.text.as_deref(), Some(" "));
        assert_eq!(input.event.base_layout, Some(' '));
    }

    #[test]
    fn keypad_digits_are_characters_on_the_numpad() {
        let input = key_input(&press(0x53, "1", '1')).unwrap();
        assert_eq!(input.event.logical, Key::Char('1'));
        assert_eq!(input.event.location, KeyLocation::Numpad);
        assert_eq!(input.event.base_layout, None);
    }

    #[test]
    fn modifier_keys_are_modifier_only_with_their_side() {
        let mut p = press(0x3c, "", '\0');
        p.text = None;
        p.mods = abi::MOD_SHIFT;
        let input = key_input(&p).unwrap();
        assert!(input.modifier_only);
        assert_eq!(input.event.logical, Key::Named(NamedKey::Shift));
        assert_eq!(input.event.location, KeyLocation::Right);
        assert_eq!(input.event.text, None);

        p.keycode = 0x3f;
        let fn_key = key_input(&p).unwrap();
        assert!(fn_key.modifier_only);
        assert_eq!(fn_key.event.logical, Key::Unidentified);
    }

    #[test]
    fn releases_carry_no_text() {
        let mut p = press(0x00, "a", 'a');
        p.action = abi::ACTION_RELEASE;
        let input = key_input(&p).unwrap();
        assert_eq!(input.event.state, KeyState::Release);
        assert_eq!(input.event.text, None);
        assert_eq!(input.event.logical, Key::Char('a'));

        p.action = abi::ACTION_REPEAT;
        assert_eq!(key_input(&p).unwrap().event.state, KeyState::Repeat);
        p.action = 9;
        assert!(key_input(&p).is_none());
    }

    /// 死键（characters 为空）和一个键出两个字符：logical 认不出，text 照给（winit 的 text 是
    /// 整串）。
    #[test]
    fn dead_keys_and_multi_character_text_are_unidentified() {
        let mut dead = press(0x0e, "", 'e');
        dead.mods = abi::MOD_ALT;
        let input = key_input(&dead).unwrap();
        assert_eq!(input.event.logical, Key::Unidentified);
        assert_eq!(input.event.text, None);

        let two = key_input(&press(0x00, "ab", 'a')).unwrap();
        assert_eq!(two.event.logical, Key::Unidentified);
        assert_eq!(two.event.text.as_deref(), Some("ab"));
    }

    #[test]
    fn modifiers_map_bit_by_bit() {
        assert_eq!(modifiers(0), Modifiers::empty());
        assert_eq!(
            modifiers(abi::MOD_SHIFT | abi::MOD_SUPER),
            Modifiers::SHIFT | Modifiers::SUPER
        );
        assert_eq!(
            modifiers(abi::MOD_CTRL | abi::MOD_ALT),
            Modifiers::CTRL | Modifiers::ALT
        );
    }
}
