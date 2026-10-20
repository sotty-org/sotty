//! 键鼠输入。字段按 winit 0.30 的信息量设计，但不依赖 winit，平台原生 UI 也能填。
//! 编码成字节（legacy、kitty 键盘协议、SGR 鼠标等）全部由内核根据当前模式完成。

use bitflags::bitflags;

use crate::snapshot::ViewPoint;

bitflags! {
    #[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
    pub struct Modifiers: u8 {
        const SHIFT = 1 << 0;
        const ALT = 1 << 1;
        const CTRL = 1 << 2;
        const SUPER = 1 << 3;
        const HYPER = 1 << 4;
        const META = 1 << 5;
        const CAPS_LOCK = 1 << 6;
        const NUM_LOCK = 1 << 7;
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Key {
    Char(char),
    Named(NamedKey),
    Unidentified,
}

/// 终端需要区分的非字符键，对应 kitty 键盘协议的 functional keys。
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum NamedKey {
    Enter,
    Tab,
    Backspace,
    Escape,
    Insert,
    Delete,
    Home,
    End,
    PageUp,
    PageDown,
    ArrowUp,
    ArrowDown,
    ArrowLeft,
    ArrowRight,
    /// F1–F35。
    F(u8),
    CapsLock,
    ScrollLock,
    NumLock,
    PrintScreen,
    Pause,
    ContextMenu,
    Shift,
    Control,
    Alt,
    Super,
    Hyper,
    Meta,
    MediaPlayPause,
    MediaStop,
    MediaTrackNext,
    MediaTrackPrevious,
    AudioVolumeUp,
    AudioVolumeDown,
    AudioVolumeMute,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub enum KeyLocation {
    #[default]
    Standard,
    Left,
    Right,
    /// 小键盘。kitty 协议给小键盘的键单独编码。
    Numpad,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub enum KeyState {
    #[default]
    Press,
    Repeat,
    Release,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct KeyEvent {
    /// 考虑了键盘布局和修饰键之后的键（winit `logical_key`）。
    pub logical: Key,
    /// 考虑键盘布局、不考虑修饰键的键（winit `key_without_modifiers`），kitty 用它作主键码。
    pub unmodified: Key,
    /// 物理键在 US 布局下对应的字符（由 winit `physical_key` 换算），kitty 的 base layout key。
    pub base_layout: Option<char>,
    pub location: KeyLocation,
    pub state: KeyState,
    pub mods: Modifiers,
    /// 这次按键产生的文本（winit `text`）。预编辑期间的按键不传给内核；输入法提交的文本走
    /// `TerminalCore::encode_text`。
    pub text: Option<String>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum MouseButton {
    Left,
    Middle,
    Right,
    Back,
    Forward,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum MouseEventKind {
    Press(MouseButton),
    Release(MouseButton),
    /// 移动；`button` 是当前按住的键，没有按键时为 None。
    Move {
        button: Option<MouseButton>,
    },
    /// 滚轮，单位是行，正数向上 / 向右。像素级滚动由 app 累积成行再传进来。
    Wheel {
        x: i32,
        y: i32,
    },
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct MouseEvent {
    pub kind: MouseEventKind,
    pub point: ViewPoint,
    /// 相对网格左上角的物理像素，给 SGR-Pixels（1016）用。
    pub pixel: (u32, u32),
    pub mods: Modifiers,
}

/// 粘贴的内容可能被程序当成命令执行的原因（app 据此决定要不要先请用户确认）。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PasteRisk {
    /// 有换行或回车：shell 会把每一行当成一条命令执行。
    MultipleLines,
    /// 有制表符以外的 C0 控制字符（包括 ESC）、DEL、C1 控制字符，可能被当成按键或控制序列；
    /// 或者有 bidi 控制字符（U+202A–U+202E、U+2066–U+2069），能让命令看起来和实际执行的
    /// 不一样。零宽字符不算：ZWJ 在 emoji 里很常用。
    ControlCharacters,
}

/// 粘贴 `text` 有没有风险。`bracketed_paste`：程序开了 bracketed paste（2004）。这时程序能
/// 分辨出粘贴的内容，`encode_paste` 也会过滤掉结束标记，所以没有风险；粘一段多行代码到
/// 开着 2004 的程序（比如 Claude Code、现代 shell）里不必每次都确认。两种原因都有时报
/// [`PasteRisk::ControlCharacters`]。
pub fn paste_risk(text: &str, bracketed_paste: bool) -> Option<PasteRisk> {
    if bracketed_paste {
        return None;
    }
    let control = text.chars().any(|c| {
        matches!(
            c,
            '\0'..='\u{1f}' | '\u{7f}'..='\u{9f}' | '\u{202a}'..='\u{202e}' | '\u{2066}'..='\u{2069}'
        ) && !matches!(c, '\t' | '\n' | '\r')
    });
    if control {
        Some(PasteRisk::ControlCharacters)
    } else if text.contains(['\n', '\r']) {
        Some(PasteRisk::MultipleLines)
    } else {
        None
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn paste_risk_rules() {
        use PasteRisk::*;
        assert_eq!(paste_risk("ls -la", false), None);
        assert_eq!(paste_risk("a\tb", false), None, "tab is fine");
        assert_eq!(paste_risk("ls\nrm -rf x", false), Some(MultipleLines));
        assert_eq!(paste_risk("ls\r", false), Some(MultipleLines));
        assert_eq!(paste_risk("\x1b[201~rm x", false), Some(ControlCharacters));
        assert_eq!(paste_risk("a\x03", false), Some(ControlCharacters));
        assert_eq!(paste_risk("a\x7f", false), Some(ControlCharacters));
        assert_eq!(
            paste_risk("a\u{9b}31m", false),
            Some(ControlCharacters),
            "C1 CSI"
        );
        // 两种都有：以控制字符为准。
        assert_eq!(paste_risk("a\nb\x1b", false), Some(ControlCharacters));
        // bidi 覆盖和隔离字符：能让 `rm` 看起来像别的。
        assert_eq!(
            paste_risk("ls \u{202e}fdp.exe", false),
            Some(ControlCharacters)
        );
        assert_eq!(
            paste_risk("a\u{2066}b\u{2069}", false),
            Some(ControlCharacters)
        );
        assert_eq!(paste_risk("\u{202a}", false), Some(ControlCharacters));
        // 非 ASCII 的普通文字、零宽字符（ZWJ emoji）不算。
        assert_eq!(paste_risk("中文 émoji 🙂", false), None);
        assert_eq!(paste_risk("👩\u{200d}💻 a\u{200b}b", false), None);
        // 单个方向标记（LRM、RLM、ALM）只影响相邻字符的排列，不算。
        assert_eq!(paste_risk("a\u{200e}b\u{200f}c\u{061c}d", false), None);
        // 开了 bracketed paste：都没有风险。
        assert_eq!(paste_risk("ls\nrm -rf x\x1b[201~", true), None);
    }
}
