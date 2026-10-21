//! 右键菜单的内容：tab 上的、tab 栏空白处的和终端区域的（`docs/design/kelp-shell.md` §10.6）。
//!
//! 和命令表分开：这里的命令作用在被点的那个 tab、被点的那个链接上，不是活动 tab，所以不进
//! 菜单栏、也没有自己的快捷键。和菜单栏行为完全一样的几项（New tab、Copy、Paste、Select all）
//! 显示命令表里的快捷键。

use crate::chrome::TabPlacement;
use crate::commands::{self, Action};
use crate::spec::{CommandId, MenuItemSpec};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Item {
    NewTab,
    DuplicateTab,
    RenameTab,
    CloseTab,
    CloseOtherTabs,
    /// Close tabs to the right；竖排时叫 Close tabs below。
    CloseTabsAfter,
    Copy,
    Paste,
    SelectAll,
    OpenLink,
    CopyLink,
    /// 把 tab 栏挪到别的位置，写进配置（`[window] tab_position`）。
    MoveTabsTop,
    MoveTabsLeft,
    MoveTabsRight,
}

/// 菜单项的编号就是这里的下标。
const ITEMS: &[Item] = &[
    Item::NewTab,
    Item::DuplicateTab,
    Item::RenameTab,
    Item::CloseTab,
    Item::CloseOtherTabs,
    Item::CloseTabsAfter,
    Item::Copy,
    Item::Paste,
    Item::SelectAll,
    Item::OpenLink,
    Item::CopyLink,
    Item::MoveTabsTop,
    Item::MoveTabsLeft,
    Item::MoveTabsRight,
];

pub fn item(id: CommandId) -> Option<Item> {
    ITEMS.get(id as usize).copied()
}

pub(crate) fn id(item: Item) -> CommandId {
    ITEMS
        .iter()
        .position(|&i| i == item)
        .expect("every item is listed") as CommandId
}

/// tab 竖排（侧栏）时 "to the right" 说成 "below"。
fn title(item: Item, vertical: bool) -> &'static str {
    match item {
        Item::NewTab => "New tab",
        Item::DuplicateTab => "Duplicate tab",
        Item::RenameTab => "Rename tab…",
        Item::CloseTab => "Close tab",
        Item::CloseOtherTabs => "Close other tabs",
        Item::CloseTabsAfter if vertical => "Close tabs below",
        Item::CloseTabsAfter => "Close tabs to the right",
        Item::Copy => "Copy",
        Item::Paste => "Paste",
        Item::SelectAll => "Select all",
        Item::OpenLink => "Open link",
        Item::CopyLink => "Copy link",
        Item::MoveTabsTop => "Move tabs to the top",
        Item::MoveTabsLeft => "Move tabs to the left",
        Item::MoveTabsRight => "Move tabs to the right",
    }
}

/// 挪 tab 栏的项要挪到哪里。
pub fn placement(item: Item) -> Option<TabPlacement> {
    match item {
        Item::MoveTabsTop => Some(TabPlacement::Top),
        Item::MoveTabsLeft => Some(TabPlacement::Left),
        Item::MoveTabsRight => Some(TabPlacement::Right),
        _ => None,
    }
}

/// 挪 tab 栏的两项：只列另外两个位置，不做子菜单、不打勾。
fn move_entries(current: TabPlacement) -> impl Iterator<Item = MenuItemSpec> {
    [Item::MoveTabsTop, Item::MoveTabsLeft, Item::MoveTabsRight]
        .into_iter()
        .filter(move |&i| placement(i) != Some(current))
        .map(|i| entry(i, false))
}

/// 和菜单栏上的命令做的事一样时，显示那条命令的快捷键。
fn same_as(item: Item) -> Option<Action> {
    match item {
        Item::NewTab => Some(Action::NewTab),
        Item::Copy => Some(Action::Copy),
        Item::Paste => Some(Action::Paste),
        Item::SelectAll => Some(Action::SelectAll),
        _ => None,
    }
}

fn entry(item: Item, vertical: bool) -> MenuItemSpec {
    MenuItemSpec::Command {
        id: id(item),
        title: title(item, vertical).to_owned(),
        shortcut: same_as(item).and_then(commands::mac_shortcut),
    }
}

/// 在 tab 上右键。`current` 是 tab 栏现在的位置。
pub fn tab_menu(current: TabPlacement) -> Vec<MenuItemSpec> {
    let vertical = current != TabPlacement::Top;
    let mut items: Vec<_> = [Item::NewTab, Item::DuplicateTab, Item::RenameTab]
        .into_iter()
        .map(|i| entry(i, vertical))
        .collect();
    items.push(MenuItemSpec::Separator);
    items.extend(
        [Item::CloseTab, Item::CloseOtherTabs, Item::CloseTabsAfter]
            .into_iter()
            .map(|i| entry(i, vertical)),
    );
    items.push(MenuItemSpec::Separator);
    items.extend(move_entries(current));
    items
}

/// 在 tab 栏的空白处右键：只有挪 tab 栏的两项。
pub fn bar_menu(current: TabPlacement) -> Vec<MenuItemSpec> {
    move_entries(current).collect()
}

/// 在终端区域右键。指针下有链接时，链接的两项放在最前面。
pub fn grid_menu(link: bool) -> Vec<MenuItemSpec> {
    let mut items = Vec::new();
    if link {
        items.push(entry(Item::OpenLink, false));
        items.push(entry(Item::CopyLink, false));
        items.push(MenuItemSpec::Separator);
    }
    items.extend(
        [Item::Copy, Item::Paste, Item::SelectAll]
            .into_iter()
            .map(|i| entry(i, false)),
    );
    items
}

/// 弹菜单那一刻的状态，决定哪些项变灰。
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Facts {
    pub has_selection: bool,
    /// 被点的 tab 以外还有 tab。
    pub others: bool,
    /// 被点的 tab 右边（下面）还有 tab。
    pub after: bool,
}

pub fn enabled(item: Item, facts: Facts) -> bool {
    match item {
        Item::Copy => facts.has_selection,
        Item::CloseOtherTabs => facts.others,
        Item::CloseTabsAfter => facts.after,
        _ => true,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn titles(items: &[MenuItemSpec]) -> Vec<&str> {
        items
            .iter()
            .map(|i| match i {
                MenuItemSpec::Command { title, .. } => title.as_str(),
                MenuItemSpec::Separator => "-",
            })
            .collect()
    }

    #[test]
    fn ids_map_back_to_items() {
        for &i in ITEMS {
            assert_eq!(item(id(i)), Some(i));
        }
        assert_eq!(item(ITEMS.len() as CommandId), None);
    }

    #[test]
    fn tab_menu_contents() {
        assert_eq!(
            titles(&tab_menu(TabPlacement::Top)),
            [
                "New tab",
                "Duplicate tab",
                "Rename tab…",
                "-",
                "Close tab",
                "Close other tabs",
                "Close tabs to the right",
                "-",
                "Move tabs to the left",
                "Move tabs to the right",
            ]
        );
        assert_eq!(titles(&tab_menu(TabPlacement::Left))[6], "Close tabs below");
        assert_eq!(
            titles(&tab_menu(TabPlacement::Right))[6],
            "Close tabs below"
        );
    }

    /// 挪 tab 栏的项只列另外两个位置，tab 上和 tab 栏空白处一样。
    #[test]
    fn the_move_items_follow_the_current_placement() {
        let cases = [
            (
                TabPlacement::Top,
                ["Move tabs to the left", "Move tabs to the right"],
            ),
            (
                TabPlacement::Left,
                ["Move tabs to the top", "Move tabs to the right"],
            ),
            (
                TabPlacement::Right,
                ["Move tabs to the top", "Move tabs to the left"],
            ),
        ];
        for (current, want) in cases {
            assert_eq!(titles(&bar_menu(current)), want, "{current:?}");
            assert_eq!(titles(&tab_menu(current))[8..], want, "{current:?}");
        }
        for (item, to) in [
            (Item::MoveTabsTop, TabPlacement::Top),
            (Item::MoveTabsLeft, TabPlacement::Left),
            (Item::MoveTabsRight, TabPlacement::Right),
        ] {
            assert_eq!(placement(item), Some(to));
        }
        assert_eq!(placement(Item::CloseTab), None);
    }

    #[test]
    fn grid_menu_contents() {
        assert_eq!(titles(&grid_menu(false)), ["Copy", "Paste", "Select all"]);
        assert_eq!(
            titles(&grid_menu(true)),
            ["Open link", "Copy link", "-", "Copy", "Paste", "Select all"]
        );
    }

    #[test]
    fn only_items_that_match_the_menu_bar_show_its_shortcut() {
        let shortcut = |items: Vec<MenuItemSpec>, at: usize| match &items[at] {
            MenuItemSpec::Command { shortcut, .. } => shortcut.as_ref().map(|k| k.key.clone()),
            MenuItemSpec::Separator => panic!("separator"),
        };
        assert_eq!(
            shortcut(tab_menu(TabPlacement::Top), 0).as_deref(),
            Some("t")
        );
        // Close tab 关的是被点的 tab，不一定是 Cmd+W 关的活动 tab。
        assert_eq!(shortcut(tab_menu(TabPlacement::Top), 4), None);
        assert_eq!(shortcut(grid_menu(false), 0).as_deref(), Some("c"));
        assert_eq!(shortcut(grid_menu(false), 2).as_deref(), Some("a"));
        assert_eq!(shortcut(grid_menu(true), 0), None);
    }

    #[test]
    fn what_is_greyed_out() {
        let none = Facts::default();
        assert!(!enabled(Item::Copy, none));
        assert!(!enabled(Item::CloseOtherTabs, none));
        assert!(!enabled(Item::CloseTabsAfter, none));
        assert!(enabled(Item::CloseTab, none));
        assert!(enabled(Item::Paste, none));
        let all = Facts {
            has_selection: true,
            others: true,
            after: true,
        };
        assert!(ITEMS.iter().all(|&i| enabled(i, all)));
    }

    #[test]
    fn titles_are_sentence_case() {
        for &i in ITEMS {
            for vertical in [false, true] {
                let t = title(i, vertical);
                assert!(!t.chars().skip(1).any(char::is_uppercase), "{t:?}");
                assert!(!t.ends_with('!'));
            }
        }
    }
}
