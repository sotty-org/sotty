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
