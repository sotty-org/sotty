use crate::spec::KeyEquivalent;
use sotty_core::{Key, Modifiers as M, NamedKey as N};

/// 归一化后的逻辑键。字段私有，用户绑定只能由经过输入保护检查的 parse 构造。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Stroke {
    key: Key,
    mods: M,
}

impl Stroke {
    pub fn parse(text: &str) -> Result<Self, &'static str> {
        if text.len() > 128 {
            return Err("The key combination is too long.");
        }
        let mut parts: Vec<_> = text.trim().split('+').map(str::trim).collect();
        let name = parts
            .pop()
            .ok_or("A key is required.")?
            .to_ascii_lowercase();
        let mut mods = M::empty();
        for part in parts {
            let modifier = match part.to_ascii_lowercase().as_str() {
                "cmd" | "command" | "super" | "⌘" => M::SUPER,
                "ctrl" | "control" | "⌃" => M::CTRL,
                "alt" | "option" | "opt" | "⌥" => M::ALT,
                "shift" | "⇧" => M::SHIFT,
                _ => return Err("Unknown modifier. Use cmd, ctrl, alt, or shift."),
            };
            if mods.contains(modifier) {
                return Err("A modifier is repeated.");
            }
            mods |= modifier;
        }
        let key = match name.as_str() {
            "enter" | "return" => Key::Named(N::Enter),
            "tab" => Key::Named(N::Tab),
            "escape" | "esc" => Key::Named(N::Escape),
            "backspace" => Key::Named(N::Backspace),
            "delete" => Key::Named(N::Delete),
            "insert" => Key::Named(N::Insert),
            "home" => Key::Named(N::Home),
            "end" => Key::Named(N::End),
            "pageup" => Key::Named(N::PageUp),
            "pagedown" => Key::Named(N::PageDown),
            "up" => Key::Named(N::ArrowUp),
            "down" => Key::Named(N::ArrowDown),
            "left" => Key::Named(N::ArrowLeft),
            "right" => Key::Named(N::ArrowRight),
            "space" => Key::Char(' '),
            "plus" => Key::Char('+'),
            _ => {
                if let Some(number) = name
                    .strip_prefix('f')
                    .and_then(|n| n.parse::<u8>().ok())
                    .filter(|n| (1..=35).contains(n))
                {
                    Key::Named(N::F(number))
                } else {
                    let mut chars = name.chars();
                    match (chars.next(), chars.next()) {
                        (Some(c), None)
                            if !c.is_control()
                                && !c.is_whitespace()
                                && !('\u{f700}'..='\u{f8ff}').contains(&c) =>
                        {
                            Key::Char(c)
                        }
                        _ => return Err("Unknown key. Use one character or a named key."),
                    }
                }
            }
        };
        if matches!(key, Key::Char(_)) && !mods.intersects(M::SUPER | M::CTRL | M::ALT) {
            return Err("Character shortcuts need Command, Control, or Option.");
        }
        if matches!(key, Key::Named(N::Tab | N::Escape)) && (mods - M::SHIFT).is_empty() {
            return Err("Tab and Escape are reserved for navigation without a modifier.");
        }
        Ok(Self::from_event(key, mods))
    }

    /// 录制与配置解析走同一套验证，禁止以事件编码绕过字符输入保护。
    pub fn record(key: Key, mods: M) -> Result<Self, &'static str> {
        if !(mods - M::CAPS_LOCK - M::NUM_LOCK - M::SUPER - M::CTRL - M::ALT - M::SHIFT).is_empty()
        {
            return Err("Unsupported shortcut modifier.");
        }
        Self::parse(&Self::from_event(key, mods).text())
    }

    pub(super) fn from_event(key: Key, mods: M) -> Self {
        // 只忽略锁定状态；Hyper / Meta 不能误触发一个更短的组合。
        let mods = mods - M::CAPS_LOCK - M::NUM_LOCK;
        let key = match key {
            Key::Char(c) => {
                let mut c = c.to_ascii_lowercase();
                if mods.contains(M::SHIFT) {
                    c = unshift(c);
                }
                Key::Char(c)
            }
            key => key,
        };
        Self { key, mods }
    }

    /// 配置的稳定写法，不能用于直接设置 NSMenuItem.keyEquivalent。
    pub fn text(&self) -> String {
        let mut parts = Vec::new();
        for (flag, text) in [
            (M::CTRL, "ctrl"),
            (M::ALT, "alt"),
            (M::SHIFT, "shift"),
            (M::SUPER, "cmd"),
        ] {
            if self.mods.contains(flag) {
                parts.push(text.to_owned());
            }
        }
        parts.push(match self.key {
            Key::Char(' ') => "space".into(),
            Key::Char('+') => "plus".into(),
            Key::Char(c) => c.to_string(),
            Key::Named(N::F(n)) => format!("f{n}"),
            Key::Named(key) => match key {
                N::Enter => "enter",
                N::Tab => "tab",
                N::Escape => "escape",
                N::Backspace => "backspace",
                N::Delete => "delete",
                N::Insert => "insert",
                N::Home => "home",
                N::End => "end",
                N::PageUp => "pageup",
                N::PageDown => "pagedown",
                N::ArrowUp => "up",
                N::ArrowDown => "down",
                N::ArrowLeft => "left",
                N::ArrowRight => "right",
                _ => "unidentified",
            }
            .into(),
            Key::Unidentified => "unidentified".into(),
        });
        parts.join("+")
    }

    /// 设置页的可读标注；配置持久化使用 text。
    pub fn display(&self) -> String {
        let mut out = String::new();
        for (flag, symbol) in [
            (M::CTRL, "⌃"),
            (M::ALT, "⌥"),
            (M::SHIFT, "⇧"),
            (M::SUPER, "⌘"),
        ] {
            if self.mods.contains(flag) {
                out.push_str(symbol);
            }
        }
        let key = match self.key {
            Key::Char(' ') => "Space".into(),
            Key::Char(c) => c.to_ascii_uppercase().to_string(),
            Key::Named(N::Enter) => "↩".into(),
            Key::Named(N::Tab) => "⇥".into(),
            Key::Named(N::Escape) => "⎋".into(),
            Key::Named(N::Backspace) => "⌫".into(),
            Key::Named(N::Delete) => "⌦".into(),
            Key::Named(N::Home) => "↖".into(),
            Key::Named(N::End) => "↘".into(),
            Key::Named(N::PageUp) => "⇞".into(),
            Key::Named(N::PageDown) => "⇟".into(),
            Key::Named(N::ArrowUp) => "↑".into(),
            Key::Named(N::ArrowDown) => "↓".into(),
            Key::Named(N::ArrowLeft) => "←".into(),
            Key::Named(N::ArrowRight) => "→".into(),
            Key::Named(N::F(n)) => format!("F{n}"),
            Key::Named(N::Insert) => "Insert".into(),
            _ => "Unknown".into(),
        };
        out.push_str(&key);
        out
    }

    pub fn key_equivalent(&self) -> Option<KeyEquivalent> {
        if !self.mods.contains(M::SUPER) {
            return None;
        }
        let shift = self.mods.contains(M::SHIFT);
        let key = match self.key {
            Key::Char(c) => {
                if shift {
                    shifted(c)
                } else {
                    c
                }
            }
            Key::Named(key) => match key {
                N::Enter => '\r',
                N::Tab => '\t',
                N::Escape => '\u{1b}',
                N::Backspace => '\u{7f}',
                N::Delete => '\u{f728}',
                N::Insert => '\u{f727}',
                N::Home => '\u{f729}',
                N::End => '\u{f72b}',
                N::PageUp => '\u{f72c}',
                N::PageDown => '\u{f72d}',
                N::ArrowUp => '\u{f700}',
                N::ArrowDown => '\u{f701}',
                N::ArrowLeft => '\u{f702}',
                N::ArrowRight => '\u{f703}',
                N::F(n) if (1..=35).contains(&n) => char::from_u32(0xf704 + n as u32 - 1)?,
                _ => return None,
            },
            Key::Unidentified => return None,
        };
        Some(KeyEquivalent {
            key: key.to_string(),
            command: true,
            shift,
            option: self.mods.contains(M::ALT),
            control: self.mods.contains(M::CTRL),
        })
    }
}

// 配置使用基础符号 + Shift，与带 Shift 的逻辑字符视作同一组合，不解释扫描码。
const SYMBOLS: &[(char, char)] = &[
    ('1', '!'),
    ('2', '@'),
    ('3', '#'),
    ('4', '$'),
    ('5', '%'),
    ('6', '^'),
    ('7', '&'),
    ('8', '*'),
    ('9', '('),
    ('0', ')'),
    ('-', '_'),
    ('=', '+'),
    ('[', '{'),
    (']', '}'),
    (';', ':'),
    ('\'', '"'),
    (',', '<'),
    ('.', '>'),
    ('/', '?'),
    ('`', '~'),
    ('\\', '|'),
];
fn unshift(c: char) -> char {
    SYMBOLS
        .iter()
        .find(|(_, shifted)| *shifted == c)
        .map_or(c, |(base, _)| *base)
}
fn shifted(c: char) -> char {
    SYMBOLS
        .iter()
        .find(|(base, _)| *base == c)
        .map_or(c.to_ascii_uppercase(), |(_, shifted)| *shifted)
}

#[cfg(test)]
mod recording_tests {
    use super::*;

    #[test]
    fn recording_rejects_unknown_navigation_and_bare_characters() {
        for key in [
            Key::Unidentified,
            Key::Named(N::Shift),
            Key::Named(N::F(36)),
        ] {
            assert!(Stroke::record(key, M::SUPER).is_err());
        }
        for key in [Key::Char('a'), Key::Named(N::Tab), Key::Named(N::Escape)] {
            for mods in [M::empty(), M::SHIFT] {
                assert!(Stroke::record(key, mods).is_err());
            }
        }
        assert!(Stroke::record(Key::Char('a'), M::HYPER).is_err());
    }

    #[test]
    fn recording_normalizes_named_keys_lock_flags_and_shifted_symbols() {
        for (key, mods, expected) in [
            (Key::Named(N::F(5)), M::empty(), "f5"),
            (Key::Named(N::Tab), M::SUPER, "cmd+tab"),
            (Key::Named(N::Escape), M::CTRL, "ctrl+escape"),
            (Key::Char('T'), M::SUPER | M::CAPS_LOCK, "cmd+t"),
            (Key::Char('+'), M::SUPER | M::SHIFT, "shift+cmd+="),
        ] {
            assert_eq!(
                Stroke::record(key, mods).unwrap(),
                Stroke::parse(expected).unwrap()
            );
        }
    }
}
