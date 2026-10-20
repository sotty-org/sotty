//! 命令表：菜单栏、快捷键（以后还有右键菜单和命令面板）共用的一份定义（设计草案 §3.1，
//! UI 决定见 `docs/design/kelp-core.md` 末尾）。命中快捷键的按键不再交给内核编码。
//!
//! v1 写死，不做配置。macOS 用 Cmd，其他平台用 Ctrl+Shift，切 tab 用 Alt+数字。

use kelp_platform::{CommandId, KeyEquivalent, MenuBarSpec, MenuItemSpec, MenuRole, MenuSpec};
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

/// 命令出现在哪个顶层菜单里。Quit 由平台放进应用菜单，所以是 `None`。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum MenuSlot {
    Shell,
    Edit,
    View,
    Window,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ChordKey {
    Char(&'static str),
    Named(NamedKey),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Chord {
    pub key: ChordKey,
    pub mods: ModifiersState,
}

pub struct Command {
    pub action: Action,
    /// 菜单里显示的标题（英文，sentence case）。
    pub title: &'static str,
    pub menu: Option<MenuSlot>,
    /// 菜单前面要不要加一条分隔线。
    pub separator_before: bool,
    /// 第一个是菜单上显示的那个，其余是同一命令的别名。
    pub mac: &'static [Chord],
    pub other: &'static [Chord],
}

const CMD: ModifiersState = ModifiersState::SUPER;
const CMD_SHIFT: ModifiersState = ModifiersState::SUPER.union(ModifiersState::SHIFT);
const CTRL: ModifiersState = ModifiersState::CONTROL;
const CTRL_SHIFT: ModifiersState = ModifiersState::CONTROL.union(ModifiersState::SHIFT);
const ALT: ModifiersState = ModifiersState::ALT;
const SHIFT: ModifiersState = ModifiersState::SHIFT;

const fn ch(key: &'static str, mods: ModifiersState) -> Chord {
    Chord {
        key: ChordKey::Char(key),
        mods,
    }
}

const fn named(key: NamedKey, mods: ModifiersState) -> Chord {
    Chord {
        key: ChordKey::Named(key),
        mods,
    }
}

const fn cmd(
    action: Action,
    title: &'static str,
    menu: Option<MenuSlot>,
    mac: &'static [Chord],
    other: &'static [Chord],
) -> Command {
    Command {
        action,
        title,
        menu,
        separator_before: false,
        mac,
        other,
    }
}

const fn after_separator(command: Command) -> Command {
    Command {
        separator_before: true,
        ..command
    }
}

use Action as A;
use MenuSlot as M;

pub static COMMANDS: &[Command] = &[
    cmd(
        A::NewTab,
        "New tab",
        Some(M::Shell),
        &[ch("t", CMD)],
        &[ch("t", CTRL_SHIFT)],
    ),
    cmd(
        A::CloseTab,
        "Close tab",
        Some(M::Shell),
        &[ch("w", CMD)],
        &[ch("w", CTRL_SHIFT)],
    ),
    cmd(
        A::Copy,
        "Copy",
        Some(M::Edit),
        &[ch("c", CMD)],
        &[ch("c", CTRL_SHIFT)],
    ),
    cmd(
        A::Paste,
        "Paste",
        Some(M::Edit),
        &[ch("v", CMD)],
        &[ch("v", CTRL_SHIFT)],
    ),
    cmd(
        A::ScrollPageUp,
        "Scroll up one page",
        Some(M::View),
        &[named(NamedKey::PageUp, SHIFT)],
        &[named(NamedKey::PageUp, SHIFT)],
    ),
    cmd(
        A::ScrollPageDown,
        "Scroll down one page",
        Some(M::View),
        &[named(NamedKey::PageDown, SHIFT)],
        &[named(NamedKey::PageDown, SHIFT)],
    ),
    cmd(
        A::ScrollToTop,
        "Scroll to top",
        Some(M::View),
        &[named(NamedKey::ArrowUp, CMD)],
        &[],
    ),
    cmd(
        A::ScrollToBottom,
        "Scroll to bottom",
        Some(M::View),
        &[named(NamedKey::ArrowDown, CMD)],
        &[],
    ),
    // 按住 Shift 时 logical key 可能已经是 `{` / `}`，两种都认；菜单上用带 Shift 的那个。
    cmd(
        A::PrevTab,
        "Show previous tab",
        Some(M::Window),
        &[ch("{", CMD_SHIFT), ch("[", CMD_SHIFT)],
        &[named(NamedKey::Tab, CTRL_SHIFT)],
    ),
    cmd(
        A::NextTab,
        "Show next tab",
        Some(M::Window),
        &[ch("}", CMD_SHIFT), ch("]", CMD_SHIFT)],
        &[named(NamedKey::Tab, CTRL)],
    ),
    after_separator(cmd(
        A::SelectTab(0),
        "Select tab 1",
        Some(M::Window),
        &[ch("1", CMD)],
        &[ch("1", ALT)],
    )),
    cmd(
        A::SelectTab(1),
        "Select tab 2",
        Some(M::Window),
        &[ch("2", CMD)],
        &[ch("2", ALT)],
    ),
    cmd(
        A::SelectTab(2),
        "Select tab 3",
        Some(M::Window),
        &[ch("3", CMD)],
        &[ch("3", ALT)],
    ),
    cmd(
        A::SelectTab(3),
        "Select tab 4",
        Some(M::Window),
        &[ch("4", CMD)],
        &[ch("4", ALT)],
    ),
    cmd(
        A::SelectTab(4),
        "Select tab 5",
        Some(M::Window),
        &[ch("5", CMD)],
        &[ch("5", ALT)],
    ),
    cmd(
        A::SelectTab(5),
        "Select tab 6",
        Some(M::Window),
        &[ch("6", CMD)],
        &[ch("6", ALT)],
    ),
    cmd(
        A::SelectTab(6),
        "Select tab 7",
        Some(M::Window),
        &[ch("7", CMD)],
        &[ch("7", ALT)],
    ),
    cmd(
        A::SelectTab(7),
        "Select tab 8",
        Some(M::Window),
        &[ch("8", CMD)],
        &[ch("8", ALT)],
    ),
    cmd(
        A::SelectLastTab,
        "Select last tab",
        Some(M::Window),
        &[ch("9", CMD)],
        &[ch("9", ALT)],
    ),
    cmd(A::Quit, "Quit", None, &[ch("q", CMD)], &[]),
];

/// 按住快捷键不放产生的自动重复要不要执行：只有切 tab 和翻页会重复，新建、关闭、退出都
/// 不重复，否则按住 Cmd+W 会把 tab 一个个全关掉。键盘和菜单两条路径都用它。
pub fn runs_on(action: Action, repeat: bool) -> bool {
    !repeat
        || matches!(
            action,
            Action::NextTab | Action::PrevTab | Action::ScrollPageUp | Action::ScrollPageDown
        )
}

/// 菜单回调传回来的编号就是命令在表里的下标。
pub fn action(id: CommandId) -> Option<Action> {
    COMMANDS.get(id as usize).map(|c| c.action)
}

pub fn lookup(platform: Platform, key: &Key, mods: ModifiersState) -> Option<Action> {
    COMMANDS
        .iter()
        .find(|c| {
            chords(c, platform)
                .iter()
                .any(|chord| matches(chord, key, mods))
        })
        .map(|c| c.action)
}

fn chords(command: &Command, platform: Platform) -> &'static [Chord] {
    match platform {
        Platform::Mac => command.mac,
        Platform::Other => command.other,
    }
}

fn matches(chord: &Chord, key: &Key, mods: ModifiersState) -> bool {
    // 多按一个修饰键（比如 Cmd+Option+T）不算命中，留给内核。
    if chord.mods != mods {
        return false;
    }
    match (chord.key, key) {
        (ChordKey::Char(want), Key::Character(got)) => want.eq_ignore_ascii_case(got),
        (ChordKey::Named(want), Key::Named(got)) => want == *got,
        _ => false,
    }
}

/// 从命令表生成 macOS 菜单栏。
pub fn menu_bar() -> MenuBarSpec {
    let slots = [
        (M::Shell, "Shell", MenuRole::Normal),
        (M::Edit, "Edit", MenuRole::Normal),
        (M::View, "View", MenuRole::Normal),
        (M::Window, "Window", MenuRole::Window),
    ];
    let menus = slots
        .into_iter()
        .map(|(slot, title, role)| {
            let mut items = Vec::new();
            for (id, command) in COMMANDS
                .iter()
                .enumerate()
                .filter(|(_, c)| c.menu == Some(slot))
            {
                if command.separator_before && !items.is_empty() {
                    items.push(MenuItemSpec::Separator);
                }
                items.push(MenuItemSpec::Command {
                    id: id as CommandId,
                    title: command.title.to_owned(),
                    shortcut: command.mac.first().and_then(key_equivalent),
                });
            }
            MenuSpec {
                title: title.to_owned(),
                role,
                items,
            }
        })
        .collect();
    let (quit_id, quit) = COMMANDS
        .iter()
        .enumerate()
        .find(|(_, c)| c.action == A::Quit)
        .expect("command table has Quit");
    MenuBarSpec {
        app_name: "Kelp".to_owned(),
        quit: (
            quit_id as CommandId,
            quit.mac.first().and_then(key_equivalent),
        ),
        menus,
    }
}

fn key_equivalent(chord: &Chord) -> Option<KeyEquivalent> {
    let key = match chord.key {
        ChordKey::Char(c) => c.to_owned(),
        // AppKit 的功能键码位（NSPageUpFunctionKey 等）。
        ChordKey::Named(NamedKey::PageUp) => "\u{F72C}".to_owned(),
        ChordKey::Named(NamedKey::PageDown) => "\u{F72D}".to_owned(),
        ChordKey::Named(NamedKey::ArrowUp) => "\u{F700}".to_owned(),
        ChordKey::Named(NamedKey::ArrowDown) => "\u{F701}".to_owned(),
        ChordKey::Named(NamedKey::Tab) => "\t".to_owned(),
        ChordKey::Named(_) => return None,
    };
    Some(KeyEquivalent {
        key,
        command: chord.mods.super_key(),
        shift: chord.mods.shift_key(),
        option: chord.mods.alt_key(),
        control: chord.mods.control_key(),
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn ch(s: &str) -> Key {
        Key::Character(s.into())
    }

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
        assert_eq!(
            lookup(Platform::Mac, &ch("{"), CMD_SHIFT),
            Some(Action::PrevTab)
        );
        assert_eq!(
            lookup(Platform::Mac, &ch("]"), CMD_SHIFT),
            Some(Action::NextTab)
        );
    }

    #[test]
    fn mac_plain_keys_pass_through() {
        // Ctrl+C 必须交给内核变成 ^C，不能被当成复制。
        assert_eq!(lookup(Platform::Mac, &ch("c"), CTRL), None);
        assert_eq!(
            lookup(Platform::Mac, &ch("t"), ModifiersState::empty()),
            None
        );
        // 多按了 Option 也不算命中，留给内核。
        assert_eq!(lookup(Platform::Mac, &ch("t"), CMD | ALT), None);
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
        assert_eq!(lookup(Platform::Other, &ch("c"), CTRL), None);
        assert_eq!(
            lookup(Platform::Other, &ch("2"), ALT),
            Some(Action::SelectTab(1))
        );
        let tab = Key::Named(NamedKey::Tab);
        assert_eq!(lookup(Platform::Other, &tab, CTRL), Some(Action::NextTab));
        assert_eq!(
            lookup(Platform::Other, &tab, CTRL_SHIFT),
            Some(Action::PrevTab)
        );
    }

    #[test]
    fn shift_page_scrolls_on_all_platforms() {
        let up = Key::Named(NamedKey::PageUp);
        for p in [Platform::Mac, Platform::Other] {
            assert_eq!(lookup(p, &up, SHIFT), Some(Action::ScrollPageUp));
            assert_eq!(lookup(p, &up, ModifiersState::empty()), None);
        }
    }

    #[test]
    fn no_two_commands_share_a_chord() {
        for platform in [Platform::Mac, Platform::Other] {
            let all: Vec<_> = COMMANDS.iter().flat_map(|c| chords(c, platform)).collect();
            for (i, a) in all.iter().enumerate() {
                assert!(
                    !all[i + 1..].contains(a),
                    "{platform:?} chord {a:?} is bound twice"
                );
            }
        }
    }

    #[test]
    fn menu_ids_map_back_to_actions() {
        let spec = menu_bar();
        assert_eq!(action(spec.quit.0), Some(Action::Quit));
        let titles: Vec<_> = spec.menus.iter().map(|m| m.title.as_str()).collect();
        assert_eq!(titles, ["Shell", "Edit", "View", "Window"]);
        for menu in &spec.menus {
            for item in &menu.items {
                if let MenuItemSpec::Command { id, title, .. } = item {
                    let command = &COMMANDS[*id as usize];
                    assert_eq!(command.title, title);
                    assert_eq!(action(*id), Some(command.action));
                }
            }
        }
        let new_tab = &spec.menus[0].items[0];
        let MenuItemSpec::Command {
            shortcut: Some(key),
            ..
        } = new_tab
        else {
            panic!("New tab has no shortcut: {new_tab:?}");
        };
        assert_eq!(
            (key.key.as_str(), key.command, key.shift),
            ("t", true, false)
        );
    }

    #[test]
    fn auto_repeat_never_opens_closes_or_quits() {
        for action in [
            Action::NewTab,
            Action::CloseTab,
            Action::Quit,
            Action::Paste,
        ] {
            assert!(runs_on(action, false));
            assert!(!runs_on(action, true), "{action:?} must not repeat");
        }
        for action in [Action::NextTab, Action::PrevTab, Action::ScrollPageUp] {
            assert!(runs_on(action, true), "{action:?} should repeat");
        }
    }

    #[test]
    fn titles_are_sentence_case() {
        for command in COMMANDS {
            let rest: String = command.title.chars().skip(1).collect();
            assert!(
                rest.chars().all(|c| !c.is_uppercase()),
                "{:?} is not sentence case",
                command.title
            );
            assert!(!command.title.ends_with('!'));
        }
    }
}
