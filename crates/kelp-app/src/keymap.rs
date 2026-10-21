//! winit 按键 → appcore 的 [`KeyInput`]（设计草案 §3.1，macos-shell.md §3.4）。只做翻译，
//! 编码交给内核。

use kelp_appcore::input::{KeyInput, PhysicalKeyId};
use kelp_core::{Key, KeyEvent, KeyLocation, KeyState, Modifiers, NamedKey};
use winit::event::ElementState;
use winit::keyboard::{
    Key as WKey, KeyCode, KeyLocation as WLocation, ModifiersState, NamedKey as WNamed, PhysicalKey,
};

/// 一次 winit 按键交给 appcore 的样子。
pub fn input(event: &winit::event::KeyEvent, mods: &winit::event::Modifiers) -> KeyInput {
    KeyInput {
        event: from_winit(event, mods),
        mods: modifiers(mods.state()),
        physical: physical_id(event.physical_key),
        modifier_only: modifier_only(&event.logical_key),
    }
}

/// 物理键编号。macOS 上 `to_scancode` 给的就是原生 keyCode，和 Swift 外壳用的
/// `NSEvent.keyCode` 一样；winit 认不出的键用它带的原生码。别的情况（没有原生码）在高位
/// 打个标记，免得和真的 keyCode 撞上。只用来配对按下和松开。
pub fn physical_id(key: PhysicalKey) -> PhysicalKeyId {
    use winit::keyboard::NativeKeyCode;
    use winit::platform::scancode::PhysicalKeyExtScancode;

    if let Some(code) = key.to_scancode() {
        return PhysicalKeyId(code);
    }
    let native = match key {
        PhysicalKey::Unidentified(NativeKeyCode::MacOS(code)) => return PhysicalKeyId(code.into()),
        PhysicalKey::Unidentified(NativeKeyCode::Windows(code)) => u32::from(code),
        PhysicalKey::Unidentified(NativeKeyCode::Android(code) | NativeKeyCode::Xkb(code)) => code,
        _ => 0xffff,
    };
    PhysicalKeyId(0x8000_0000 | native)
}

/// 单按修饰键。winit 为它们也发 KeyboardInput；其中 Fn、FnLock、AltGraph、Symbol、
/// SymbolLock 在 kelp_core 里没有对应的键（是 `Key::Unidentified`，和死键一样），只能在这里
/// 按 winit 的键分辨。
pub fn modifier_only(key: &WKey) -> bool {
    matches!(
        key,
        WKey::Named(
            WNamed::Shift
                | WNamed::Control
                | WNamed::Alt
                | WNamed::AltGraph
                | WNamed::Super
                | WNamed::Meta
                | WNamed::Hyper
                | WNamed::Fn
                | WNamed::FnLock
                | WNamed::CapsLock
                | WNamed::NumLock
                | WNamed::ScrollLock
                | WNamed::Symbol
                | WNamed::SymbolLock
        )
    )
}

/// 从 winit 事件转换。`key_without_modifiers` 只在桌面平台的扩展 trait 里有。
pub fn from_winit(event: &winit::event::KeyEvent, mods: &winit::event::Modifiers) -> KeyEvent {
    use winit::keyboard::ModifiersKeyState::Pressed;
    use winit::platform::modifier_supplement::KeyEventExtModifierSupplement;

    let mods = text_option_removed(
        mods.state(),
        mods.lalt_state() == Pressed,
        mods.ralt_state() == Pressed,
        event.text.as_deref(),
    );

    convert(Parts {
        logical: &event.logical_key,
        unmodified: &event.key_without_modifiers(),
        physical: event.physical_key,
        location: event.location,
        state: event.state,
        repeat: event.repeat,
        mods,
        text: event.text.as_deref(),
    })
}

/// winit 的 `KeyEvent` 有私有字段，测试里构造不出来，所以转换逻辑拆成按字段传入。
pub struct Parts<'a> {
    pub logical: &'a WKey,
    pub unmodified: &'a WKey,
    pub physical: PhysicalKey,
    pub location: WLocation,
    pub state: ElementState,
    pub repeat: bool,
    pub mods: ModifiersState,
    pub text: Option<&'a str>,
}

pub fn convert(p: Parts<'_>) -> KeyEvent {
    KeyEvent {
        logical: key(p.logical),
        unmodified: key(p.unmodified),
        base_layout: match p.physical {
            PhysicalKey::Code(code) => us_layout_char(code),
            PhysicalKey::Unidentified(_) => None,
        },
        location: match p.location {
            WLocation::Standard => KeyLocation::Standard,
            WLocation::Left => KeyLocation::Left,
            WLocation::Right => KeyLocation::Right,
            WLocation::Numpad => KeyLocation::Numpad,
        },
        state: match (p.state, p.repeat) {
            (ElementState::Released, _) => KeyState::Release,
            (ElementState::Pressed, true) => KeyState::Repeat,
            (ElementState::Pressed, false) => KeyState::Press,
        },
        mods: modifiers(p.mods),
        text: p.text.map(str::to_owned),
    }
}

/// macOS 上左 Option 当 Alt（窗口设了 `OptionAsAlt::OnlyLeft`），右 Option 留给系统输入特殊字符。
/// 只按着右 Option 并且打出了可打印字符时，字符已经在 `text` 里了，ALT 要去掉，否则 legacy
/// 编码会多加一个 ESC 前缀。没打出字符的键（右Option+←、右Option+Backspace）保留 ALT，
/// 让 shell 照样收到 Alt 组合（review #6）。区分不了左右（`lalt` 和 `ralt` 都是 false）时也保留。
fn text_option_removed(
    mods: ModifiersState,
    lalt: bool,
    ralt: bool,
    text: Option<&str>,
) -> ModifiersState {
    let printable = text.is_some_and(|t| !t.is_empty() && !t.chars().any(char::is_control));
    if cfg!(target_os = "macos") && ralt && !lalt && printable {
        mods - ModifiersState::ALT
    } else {
        mods
    }
}

pub fn modifiers(mods: ModifiersState) -> Modifiers {
    let mut out = Modifiers::empty();
    out.set(Modifiers::SHIFT, mods.shift_key());
    out.set(Modifiers::CTRL, mods.control_key());
    out.set(Modifiers::ALT, mods.alt_key());
    out.set(Modifiers::SUPER, mods.super_key());
    out
}

pub fn key(key: &WKey) -> Key {
    match key {
        WKey::Character(s) => {
            let mut chars = s.chars();
            match (chars.next(), chars.next()) {
                (Some(c), None) => Key::Char(c),
                // 多个码点（比如某些布局一个键出两个字符）没法当成一个键码，交给 text。
                _ => Key::Unidentified,
            }
        }
        WKey::Named(WNamed::Space) => Key::Char(' '),
        WKey::Named(named) => named_key(*named).map_or(Key::Unidentified, Key::Named),
        WKey::Dead(_) | WKey::Unidentified(_) => Key::Unidentified,
    }
}

fn named_key(key: WNamed) -> Option<NamedKey> {
    use NamedKey as N;
    use WNamed as W;
    let f = |n: u8| Some(N::F(n));
    match key {
        W::Enter => Some(N::Enter),
        W::Tab => Some(N::Tab),
        W::Backspace => Some(N::Backspace),
        W::Escape => Some(N::Escape),
        W::Insert => Some(N::Insert),
        W::Delete => Some(N::Delete),
        W::Home => Some(N::Home),
        W::End => Some(N::End),
        W::PageUp => Some(N::PageUp),
        W::PageDown => Some(N::PageDown),
        W::ArrowUp => Some(N::ArrowUp),
        W::ArrowDown => Some(N::ArrowDown),
        W::ArrowLeft => Some(N::ArrowLeft),
        W::ArrowRight => Some(N::ArrowRight),
        W::CapsLock => Some(N::CapsLock),
        W::ScrollLock => Some(N::ScrollLock),
        W::NumLock => Some(N::NumLock),
        W::PrintScreen => Some(N::PrintScreen),
        W::Pause => Some(N::Pause),
        W::ContextMenu => Some(N::ContextMenu),
        W::Shift => Some(N::Shift),
        W::Control => Some(N::Control),
        W::Alt => Some(N::Alt),
        W::Super => Some(N::Super),
        W::Hyper => Some(N::Hyper),
        W::Meta => Some(N::Meta),
        W::MediaPlayPause => Some(N::MediaPlayPause),
        W::MediaStop => Some(N::MediaStop),
        W::MediaTrackNext => Some(N::MediaTrackNext),
        W::MediaTrackPrevious => Some(N::MediaTrackPrevious),
        W::AudioVolumeUp => Some(N::AudioVolumeUp),
        W::AudioVolumeDown => Some(N::AudioVolumeDown),
        W::AudioVolumeMute => Some(N::AudioVolumeMute),
        W::F1 => f(1),
        W::F2 => f(2),
        W::F3 => f(3),
        W::F4 => f(4),
        W::F5 => f(5),
        W::F6 => f(6),
        W::F7 => f(7),
        W::F8 => f(8),
        W::F9 => f(9),
        W::F10 => f(10),
        W::F11 => f(11),
        W::F12 => f(12),
        W::F13 => f(13),
        W::F14 => f(14),
        W::F15 => f(15),
        W::F16 => f(16),
        W::F17 => f(17),
        W::F18 => f(18),
        W::F19 => f(19),
        W::F20 => f(20),
        W::F21 => f(21),
        W::F22 => f(22),
        W::F23 => f(23),
        W::F24 => f(24),
        W::F25 => f(25),
        W::F26 => f(26),
        W::F27 => f(27),
        W::F28 => f(28),
        W::F29 => f(29),
        W::F30 => f(30),
        W::F31 => f(31),
        W::F32 => f(32),
        W::F33 => f(33),
        W::F34 => f(34),
        W::F35 => f(35),
        _ => None,
    }
}

/// 物理键在 US 布局下的字符，kitty 协议的 base layout key 用。
fn us_layout_char(code: KeyCode) -> Option<char> {
    use KeyCode as K;
    let c = match code {
        K::KeyA => 'a',
        K::KeyB => 'b',
        K::KeyC => 'c',
        K::KeyD => 'd',
        K::KeyE => 'e',
        K::KeyF => 'f',
        K::KeyG => 'g',
        K::KeyH => 'h',
        K::KeyI => 'i',
        K::KeyJ => 'j',
        K::KeyK => 'k',
        K::KeyL => 'l',
        K::KeyM => 'm',
        K::KeyN => 'n',
        K::KeyO => 'o',
        K::KeyP => 'p',
        K::KeyQ => 'q',
        K::KeyR => 'r',
        K::KeyS => 's',
        K::KeyT => 't',
        K::KeyU => 'u',
        K::KeyV => 'v',
        K::KeyW => 'w',
        K::KeyX => 'x',
        K::KeyY => 'y',
        K::KeyZ => 'z',
        K::Digit0 => '0',
        K::Digit1 => '1',
        K::Digit2 => '2',
        K::Digit3 => '3',
        K::Digit4 => '4',
        K::Digit5 => '5',
        K::Digit6 => '6',
        K::Digit7 => '7',
        K::Digit8 => '8',
        K::Digit9 => '9',
        K::Backquote => '`',
        K::Minus => '-',
        K::Equal => '=',
        K::BracketLeft => '[',
        K::BracketRight => ']',
        K::Backslash => '\\',
        K::Semicolon => ';',
        K::Quote => '\'',
        K::Comma => ',',
        K::Period => '.',
        K::Slash => '/',
        K::Space => ' ',
        _ => return None,
    };
    Some(c)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn parts<'a>(logical: &'a WKey, unmodified: &'a WKey, code: KeyCode) -> Parts<'a> {
        Parts {
            logical,
            unmodified,
            physical: PhysicalKey::Code(code),
            location: WLocation::Standard,
            state: ElementState::Pressed,
            repeat: false,
            mods: ModifiersState::empty(),
            text: None,
        }
    }

    #[test]
    fn shifted_letter_keeps_unmodified_and_base_layout() {
        let logical = WKey::Character("A".into());
        let unmodified = WKey::Character("a".into());
        let mut p = parts(&logical, &unmodified, KeyCode::KeyA);
        p.mods = ModifiersState::SHIFT;
        p.text = Some("A");
        let ev = convert(p);
        assert_eq!(ev.logical, Key::Char('A'));
        assert_eq!(ev.unmodified, Key::Char('a'));
        assert_eq!(ev.base_layout, Some('a'));
        assert_eq!(ev.mods, Modifiers::SHIFT);
        assert_eq!(ev.text.as_deref(), Some("A"));
    }

    /// Ctrl+[：翻译出来的事件经内核编码，传统模式下是 ESC（0x1b），kitty 键盘协议开着时按协议
    /// 编码。macOS 上按住 Ctrl 时 winit 的 logical key 可能是 "[" 也可能是控制字符本身，两种都测。
    #[test]
    fn ctrl_bracket_is_escape_through_kelp_vt() {
        use kelp_core::{GridSize, Identity, Palette, TermConfig, TerminalCore};
        let term = || {
            kelp_vt::Terminal::new(TermConfig {
                size: GridSize {
                    cols: 20,
                    rows: 5,
                    cell_width_px: 9,
                    cell_height_px: 18,
                },
                scrollback_bytes: 1 << 20,
                palette: Palette::xterm(),
                identity: Identity {
                    name: "Kelp".into(),
                    version: "0.1.0".into(),
                },
                clipboard: Default::default(),
                sync_timeout: std::time::Duration::from_secs(1),
            })
        };
        let bracket = WKey::Character("[".into());
        let esc_char = WKey::Character("\u{1b}".into());
        for logical in [&bracket, &esc_char] {
            let mut p = parts(logical, &bracket, KeyCode::BracketLeft);
            p.mods = ModifiersState::CONTROL;
            let ev = convert(p);

            let mut out = Vec::new();
            assert!(term().encode_key(&ev, &mut out), "{logical:?}");
            assert_eq!(out, b"\x1b", "legacy, {logical:?}");

            // kitty 键盘协议：disambiguate（flags 1）。
            let mut kitty = term();
            kitty.advance(b"\x1b[>1u", std::time::Instant::now());
            let mut out = Vec::new();
            assert!(kitty.encode_key(&ev, &mut out));
            assert_eq!(out, b"\x1b[91;5u", "kitty, {logical:?}");
        }
    }

    #[test]
    fn non_us_layout_reports_us_base_key() {
        // 俄文布局按物理 A 键得到 ф，kitty 需要知道它在 US 布局下是 a。
        let logical = WKey::Character("ф".into());
        let ev = convert(parts(&logical, &logical, KeyCode::KeyA));
        assert_eq!(ev.logical, Key::Char('ф'));
        assert_eq!(ev.base_layout, Some('a'));
    }

    #[test]
    fn named_keys_and_space() {
        let enter = WKey::Named(WNamed::Enter);
        assert_eq!(
            convert(parts(&enter, &enter, KeyCode::Enter)).logical,
            Key::Named(NamedKey::Enter)
        );
        let f13 = WKey::Named(WNamed::F13);
        assert_eq!(
            convert(parts(&f13, &f13, KeyCode::F13)).logical,
            Key::Named(NamedKey::F(13))
        );
        let space = WKey::Named(WNamed::Space);
        let ev = convert(parts(&space, &space, KeyCode::Space));
        assert_eq!(ev.logical, Key::Char(' '));
        assert_eq!(ev.base_layout, Some(' '));
    }

    #[test]
    fn state_location_and_modifiers() {
        let k = WKey::Character("1".into());
        let mut p = parts(&k, &k, KeyCode::Numpad1);
        p.location = WLocation::Numpad;
        p.repeat = true;
        p.mods = ModifiersState::CONTROL | ModifiersState::ALT | ModifiersState::SUPER;
        let ev = convert(p);
        assert_eq!(ev.location, KeyLocation::Numpad);
        assert_eq!(ev.state, KeyState::Repeat);
        assert_eq!(ev.mods, Modifiers::CTRL | Modifiers::ALT | Modifiers::SUPER);
        assert_eq!(ev.base_layout, None);

        let mut p = parts(&k, &k, KeyCode::Digit1);
        p.state = ElementState::Released;
        p.repeat = true;
        assert_eq!(convert(p).state, KeyState::Release);
    }

    #[test]
    #[cfg(target_os = "macos")]
    fn right_option_is_text_left_option_is_alt() {
        let alt = ModifiersState::ALT;
        let text = Some("å");
        assert_eq!(
            text_option_removed(alt, false, true, text),
            ModifiersState::empty()
        );
        assert_eq!(text_option_removed(alt, true, false, text), alt);
        assert_eq!(text_option_removed(alt, true, true, text), alt);
        assert_eq!(text_option_removed(alt, false, false, text), alt);
        let ctrl_alt = alt | ModifiersState::CONTROL;
        assert_eq!(
            text_option_removed(ctrl_alt, false, true, text),
            ModifiersState::CONTROL
        );
    }

    #[test]
    #[cfg(target_os = "macos")]
    fn right_option_keeps_alt_when_no_text_is_typed() {
        let alt = ModifiersState::ALT;
        // 右Option+←：没有 text。右Option+Backspace：text 是控制字符 DEL。
        assert_eq!(text_option_removed(alt, false, true, None), alt);
        assert_eq!(text_option_removed(alt, false, true, Some("\u{7f}")), alt);
        assert_eq!(text_option_removed(alt, false, true, Some("")), alt);
    }

    #[test]
    fn dead_and_multi_char_keys_are_unidentified() {
        let dead = WKey::Dead(Some('´'));
        let unmodified = WKey::Character("e".into());
        let ev = convert(parts(&dead, &unmodified, KeyCode::KeyE));
        assert_eq!(ev.logical, Key::Unidentified);
        assert_eq!(ev.unmodified, Key::Char('e'));
        let multi = WKey::Character("ab".into());
        assert_eq!(
            convert(parts(&multi, &multi, KeyCode::KeyA)).logical,
            Key::Unidentified
        );
    }

    /// 单按 Fn 不关退出的 pane，死键关：两者在 kelp_core 里都是 Unidentified，靠
    /// `modifier_only` 分开（现有行为，第 7 步换中立类型时锁住）。
    #[test]
    fn exited_pane_closes_on_dead_keys_but_not_on_modifiers_alone() {
        use kelp_appcore::input::closes_exited_pane;

        let input = |logical: &WKey, mods: ModifiersState| {
            let mut p = parts(logical, logical, KeyCode::KeyE);
            p.mods = mods;
            KeyInput {
                event: convert(p),
                mods: modifiers(mods),
                physical: PhysicalKeyId(0),
                modifier_only: modifier_only(logical),
            }
        };
        let none = ModifiersState::empty();
        let dead = WKey::Dead(Some('´'));
        assert_eq!(key(&dead), Key::Unidentified);
        assert!(closes_exited_pane(&input(&dead, none)));
        assert!(closes_exited_pane(&input(
            &WKey::Character("a".into()),
            none
        )));
        assert!(closes_exited_pane(&input(
            &WKey::Named(WNamed::Enter),
            none
        )));
        for named in [
            WNamed::Fn,
            WNamed::FnLock,
            WNamed::Super,
            WNamed::Shift,
            WNamed::Control,
            WNamed::Alt,
            WNamed::AltGraph,
            WNamed::CapsLock,
            WNamed::Symbol,
        ] {
            assert!(
                !closes_exited_pane(&input(&WKey::Named(named), none)),
                "{named:?}"
            );
        }
        // Cmd+T（新 tab 由命令表处理）、Cmd+Tab（切应用）。
        assert!(!closes_exited_pane(&input(
            &WKey::Character("t".into()),
            ModifiersState::SUPER
        )));
        assert!(!closes_exited_pane(&input(
            &WKey::Named(WNamed::Tab),
            ModifiersState::SUPER
        )));
    }

    /// macOS 上编号就是原生 keyCode（kVK_ANSI_A = 0x00，kVK_Return = 0x24），和 Swift 外壳
    /// 一致；认不出的键用它带的原生码。
    #[cfg(target_os = "macos")]
    #[test]
    fn physical_ids_are_macos_key_codes() {
        use winit::keyboard::NativeKeyCode;

        assert_eq!(
            physical_id(PhysicalKey::Code(KeyCode::KeyA)),
            PhysicalKeyId(0x00)
        );
        assert_eq!(
            physical_id(PhysicalKey::Code(KeyCode::Enter)),
            PhysicalKeyId(0x24)
        );
        assert_eq!(
            physical_id(PhysicalKey::Unidentified(NativeKeyCode::MacOS(0x7f))),
            PhysicalKeyId(0x7f)
        );
    }
}
