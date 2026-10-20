//! app 级快捷键（设计草案 §3.1）。命中的按键不再交给内核编码。
//!
//! v1 写死，不做配置。macOS 用 Cmd，其他平台用 Ctrl+Shift，切 tab 用 Alt+数字。

use winit::keyboard::{Key, ModifiersState, NamedKey};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Action {
    NewTab,
    CloseTab,
    /// 0 起的位置；`SelectLastTab` 对应 Cmd+9。
    SelectTab(usize),
    SelectLastTab,
    NextTab,
    PrevTab,
    Copy,
    Paste,
    ScrollPageUp,
    ScrollPageDown,
    ScrollToTop,
    ScrollToBottom,
    Quit,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Platform {
    Mac,
    Other,
}

impl Platform {
    pub const fn current() -> Self {
        if cfg!(target_os = "macos") {
            Platform::Mac
        } else {
            Platform::Other
        }
    }
}

pub fn lookup(platform: Platform, key: &Key, mods: ModifiersState) -> Option<Action> {
    match platform {
        Platform::Mac => lookup_mac(key, mods),
        Platform::Other => lookup_other(key, mods),
    }
}

fn lookup_mac(key: &Key, mods: ModifiersState) -> Option<Action> {
    let cmd = ModifiersState::SUPER;
    let cmd_shift = ModifiersState::SUPER | ModifiersState::SHIFT;

    if let Some(action) = page_scroll(key, mods) {
        return Some(action);
    }
    match key {
        Key::Named(NamedKey::ArrowUp) if mods == cmd => Some(Action::ScrollToTop),
        Key::Named(NamedKey::ArrowDown) if mods == cmd => Some(Action::ScrollToBottom),
        Key::Character(c) => {
            let c = c.as_str();
            if mods == cmd {
                match c {
                    "t" => Some(Action::NewTab),
                    "w" => Some(Action::CloseTab),
                    "c" => Some(Action::Copy),
                    "v" => Some(Action::Paste),
                    "q" => Some(Action::Quit),
                    _ => digit(c),
                }
            } else if mods == cmd_shift {
                // 按住 Shift 时 logical key 可能已经是 `{` / `}`，两种都认。
                match c {
                    "[" | "{" => Some(Action::PrevTab),
                    "]" | "}" => Some(Action::NextTab),
                    _ => None,
                }
            } else {
                None
            }
        }
        _ => None,
    }
}

fn lookup_other(key: &Key, mods: ModifiersState) -> Option<Action> {
    let ctrl = ModifiersState::CONTROL;
    let ctrl_shift = ModifiersState::CONTROL | ModifiersState::SHIFT;
    let alt = ModifiersState::ALT;

    if let Some(action) = page_scroll(key, mods) {
        return Some(action);
    }
    match key {
        Key::Named(NamedKey::Tab) if mods == ctrl => Some(Action::NextTab),
        Key::Named(NamedKey::Tab) if mods == ctrl_shift => Some(Action::PrevTab),
        Key::Character(c) if mods == ctrl_shift => match c.to_ascii_lowercase().as_str() {
            "t" => Some(Action::NewTab),
            "w" => Some(Action::CloseTab),
            "c" => Some(Action::Copy),
            "v" => Some(Action::Paste),
            _ => None,
        },
        Key::Character(c) if mods == alt => digit(c.as_str()),
        _ => None,
    }
}

fn page_scroll(key: &Key, mods: ModifiersState) -> Option<Action> {
    if mods != ModifiersState::SHIFT {
        return None;
    }
    match key {
        Key::Named(NamedKey::PageUp) => Some(Action::ScrollPageUp),
        Key::Named(NamedKey::PageDown) => Some(Action::ScrollPageDown),
        _ => None,
    }
}

fn digit(c: &str) -> Option<Action> {
    match c {
        "9" => Some(Action::SelectLastTab),
        "1" | "2" | "3" | "4" | "5" | "6" | "7" | "8" => {
            Some(Action::SelectTab(c.as_bytes()[0] as usize - b'1' as usize))
        }
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn ch(s: &str) -> Key {
        Key::Character(s.into())
    }

    const CMD: ModifiersState = ModifiersState::SUPER;
    const CTRL_SHIFT: ModifiersState = ModifiersState::CONTROL.union(ModifiersState::SHIFT);

    #[test]
    fn mac_tab_shortcuts() {
        assert_eq!(lookup(Platform::Mac, &ch("t"), CMD), Some(Action::NewTab));
        assert_eq!(
            lookup(Platform::Mac, &ch("1"), CMD),
            Some(Action::SelectTab(0))
        );
        assert_eq!(
            lookup(Platform::Mac, &ch("8"), CMD),
            Some(Action::SelectTab(7))
        );
        assert_eq!(
            lookup(Platform::Mac, &ch("9"), CMD),
            Some(Action::SelectLastTab)
        );
        let cmd_shift = CMD | ModifiersState::SHIFT;
        assert_eq!(
            lookup(Platform::Mac, &ch("{"), cmd_shift),
            Some(Action::PrevTab)
        );
        assert_eq!(
            lookup(Platform::Mac, &ch("]"), cmd_shift),
            Some(Action::NextTab)
        );
    }

    #[test]
    fn mac_plain_keys_pass_through() {
        // Ctrl+C 必须交给内核变成 ^C，不能被当成复制。
        assert_eq!(
            lookup(Platform::Mac, &ch("c"), ModifiersState::CONTROL),
            None
        );
        assert_eq!(
            lookup(Platform::Mac, &ch("t"), ModifiersState::empty()),
            None
        );
        // 多按了 Option 也不算命中，留给内核。
        assert_eq!(
            lookup(Platform::Mac, &ch("t"), CMD | ModifiersState::ALT),
            None
        );
    }

    #[test]
    fn other_platform_shortcuts() {
        assert_eq!(
            lookup(Platform::Other, &ch("T"), CTRL_SHIFT),
            Some(Action::NewTab)
        );
        assert_eq!(
            lookup(Platform::Other, &ch("V"), CTRL_SHIFT),
            Some(Action::Paste)
        );
        assert_eq!(
            lookup(Platform::Other, &ch("c"), ModifiersState::CONTROL),
            None
        );
        assert_eq!(
            lookup(Platform::Other, &ch("2"), ModifiersState::ALT),
            Some(Action::SelectTab(1))
        );
        let tab = Key::Named(NamedKey::Tab);
        assert_eq!(
            lookup(Platform::Other, &tab, ModifiersState::CONTROL),
            Some(Action::NextTab)
        );
        assert_eq!(
            lookup(Platform::Other, &tab, CTRL_SHIFT),
            Some(Action::PrevTab)
        );
    }

    #[test]
    fn shift_page_scrolls_on_all_platforms() {
        let up = Key::Named(NamedKey::PageUp);
        for p in [Platform::Mac, Platform::Other] {
            assert_eq!(
                lookup(p, &up, ModifiersState::SHIFT),
                Some(Action::ScrollPageUp)
            );
            assert_eq!(lookup(p, &up, ModifiersState::empty()), None);
        }
    }
}
