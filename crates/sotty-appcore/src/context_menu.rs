//! 右键菜单的内容：tab 上的、tab 栏空白处的和终端区域的（`docs/design/sotty-shell.md` §10.6）。
//!
//! 和命令表分开：这里的命令作用在被点的那个 tab、被点的那个链接上，不是活动 tab，所以不进
//! 菜单栏、也没有自己的快捷键。和菜单栏行为完全一样的几项（New Tab、Copy、Paste、Select All）
//! 显示命令表里的快捷键。

use crate::chrome::TabPlacement;
use crate::commands::{self, Action};
use crate::groups::GroupBy;
use crate::pane_tree::SplitDir;
use crate::spec::{CommandId, MenuItemSpec};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Item {
    NewTab,
    DuplicateTab,
    RenameTab,
    CloseTab,
    CloseOtherTabs,
    /// Close Tabs to the Right；竖排时叫 Close Tabs Below。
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
    /// 把 pane 拆成新 tab，同菜单栏的 Move Pane to New Tab。
    MovePaneToNewTab,
    /// 分屏被点的 pane，同菜单栏的 Split Right、Split Down。
    SplitRight,
    SplitDown,
    /// 侧栏的分组方式，同 View 菜单的 Group Tabs（sidebar-groups.md §8）。
    GroupTabs(GroupBy),
    /// 指针下是认出来的路径时，代替 Open Link、Copy Link（`docs/design/url-detect.md`）。
    OpenFile,
    CopyPath,
}

/// 右键时指针下的链接是哪一种，决定菜单最前面的两项。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum LinkMenu {
    /// OSC 8 的链接，或者认出来的网址。
    Link,
    /// 认出来的路径。
    Path,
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
    Item::MovePaneToNewTab,
    Item::SplitRight,
    Item::SplitDown,
    Item::GroupTabs(GroupBy::None),
    Item::GroupTabs(GroupBy::Status),
    Item::GroupTabs(GroupBy::Folder),
    // 新的项接在后面，已有的编号不动。
    Item::OpenFile,
    Item::CopyPath,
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
        Item::NewTab => "New Tab",
        Item::DuplicateTab => "Duplicate Tab",
        Item::RenameTab => "Rename Tab",
        Item::CloseTab => "Close Tab",
        Item::CloseOtherTabs => "Close Other Tabs",
        Item::CloseTabsAfter if vertical => "Close Tabs Below",
        Item::CloseTabsAfter => "Close Tabs to the Right",
        Item::Copy => "Copy",
        Item::Paste => "Paste",
        Item::SelectAll => "Select All",
        Item::OpenLink => "Open Link",
        Item::CopyLink => "Copy Link",
        Item::MoveTabsTop => "Move Tabs to the Top",
        Item::MoveTabsLeft => "Move Tabs to the Left",
        Item::MoveTabsRight => "Move Tabs to the Right",
        Item::MovePaneToNewTab => "Move Pane to New Tab",
        Item::SplitRight => "Split Right",
        Item::SplitDown => "Split Down",
        Item::GroupTabs(GroupBy::None) => "None",
        Item::GroupTabs(GroupBy::Status) => "By Status",
        Item::GroupTabs(GroupBy::Folder) => "By Project",
        Item::OpenFile => "Open File",
        Item::CopyPath => "Copy Path",
    }
}

/// 分组方式的显示名，和 Group Tabs 菜单里的项同名（分组按钮的无障碍值）。
pub fn group_by_title(by: GroupBy) -> &'static str {
    title(Item::GroupTabs(by), false)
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

/// tab 栏右键菜单里的 Group Tabs 子菜单，单独一段，放在挪 tab 栏那一段前面。tab 在侧栏和上方时
/// 都有。
fn group_entries() -> [MenuItemSpec; 2] {
    let items = [GroupBy::None, GroupBy::Status, GroupBy::Folder]
        .into_iter()
        .map(|by| entry(Item::GroupTabs(by), true))
        .collect();
    [
        MenuItemSpec::Submenu {
            title: commands::GROUP_TABS.to_owned(),
            items,
        },
        MenuItemSpec::Separator,
    ]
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
        Item::MovePaneToNewTab => Some(Action::MovePaneToNewTab),
        Item::SplitRight => Some(Action::Split(SplitDir::Right)),
        Item::SplitDown => Some(Action::Split(SplitDir::Down)),
        _ => None,
    }
}

/// 右键菜单编号独立于菜单栏，先映射到 Action 再查有效快捷键。
pub fn apply_shortcuts(items: &mut [MenuItemSpec], snapshot: &crate::shortcuts::Snapshot) {
    for entry in items {
        match entry {
            MenuItemSpec::Command { id, shortcut, .. } => {
                *shortcut = item(*id)
                    .and_then(same_as)
                    .and_then(|action| snapshot.mac_shortcut(action));
            }
            MenuItemSpec::Submenu { items, .. } => apply_shortcuts(items, snapshot),
            _ => {}
        }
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
    items.extend(group_entries());
    items.extend(move_entries(current));
    items
}

/// 在 tab 栏的空白处右键：Group Tabs，再加挪 tab 栏的两项。
pub fn bar_menu(current: TabPlacement) -> Vec<MenuItemSpec> {
    let mut items: Vec<_> = group_entries().into();
    items.extend(move_entries(current));
    items
}

/// 侧栏顶上分组按钮弹的菜单：三种分组方式平铺，现在的打勾。
pub fn group_menu() -> Vec<MenuItemSpec> {
    [GroupBy::None, GroupBy::Status, GroupBy::Folder]
        .into_iter()
        .map(|by| entry(Item::GroupTabs(by), true))
        .collect()
}

/// 在终端区域右键。指针下有链接时，链接的两项放在最前面。
pub fn grid_menu(link: Option<LinkMenu>) -> Vec<MenuItemSpec> {
    let mut items = Vec::new();
    if let Some(link) = link {
        let (open, copy) = match link {
            LinkMenu::Link => (Item::OpenLink, Item::CopyLink),
            LinkMenu::Path => (Item::OpenFile, Item::CopyPath),
        };
        items.push(entry(open, false));
        items.push(entry(copy, false));
        items.push(MenuItemSpec::Separator);
    }
    items.extend(
        [Item::Copy, Item::Paste, Item::SelectAll]
            .into_iter()
            .map(|i| entry(i, false)),
    );
    items.push(MenuItemSpec::Separator);
    // 分屏两项和菜单栏一样不按放不放得下禁用（splits.md §1）。
    items.extend(
        [Item::SplitRight, Item::SplitDown, Item::MovePaneToNewTab]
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
    /// 终端区域所在的 tab 有两个以上 pane。
    pub splits: bool,
    /// 侧栏现在的分组方式（Group Tabs 勾这一项）。
    pub group_by: GroupBy,
}

pub fn enabled(item: Item, facts: Facts) -> bool {
    match item {
        Item::Copy => facts.has_selection,
        Item::CloseOtherTabs => facts.others,
        Item::CloseTabsAfter => facts.after,
        Item::MovePaneToNewTab => facts.splits,
        _ => true,
    }
}

/// 要不要打勾：Group Tabs 勾现在的分组方式。
pub fn checked(item: Item, facts: Facts) -> bool {
    matches!(item, Item::GroupTabs(by) if by == facts.group_by)
}

/// 选中的是分组方式时，换成哪一种。和被点的 tab 无关。
pub fn group_by(item: Item) -> Option<GroupBy> {
    match item {
        Item::GroupTabs(by) => Some(by),
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn titles(items: &[MenuItemSpec]) -> Vec<&str> {
        items
            .iter()
            .map(|i| match i {
                MenuItemSpec::Command { title, .. } | MenuItemSpec::TextEdit { title, .. } => {
                    title.as_str()
                }
                MenuItemSpec::Separator => "-",
                MenuItemSpec::Submenu { title, .. } => title.as_str(),
            })
            .collect()
    }

    /// 右键菜单项用 HIG 的 title-style（AGENTS.md），竖排 tab 栏的说法也算。
    #[test]
    fn titles_are_title_style() {
        for &i in ITEMS {
            for vertical in [false, true] {
                assert_eq!(crate::test_util::title_style(title(i, vertical)), Ok(()));
            }
        }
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
                "New Tab",
                "Duplicate Tab",
                "Rename Tab",
                "-",
                "Close Tab",
                "Close Other Tabs",
                "Close Tabs to the Right",
                "-",
                "Group Tabs",
                "-",
                "Move Tabs to the Left",
                "Move Tabs to the Right",
            ]
        );
        assert_eq!(titles(&tab_menu(TabPlacement::Left))[6], "Close Tabs Below");
        assert_eq!(
            titles(&tab_menu(TabPlacement::Right))[6],
            "Close Tabs Below"
        );
    }

    /// 挪 tab 栏的项只列另外两个位置，tab 上和 tab 栏空白处一样。
    #[test]
    fn the_move_items_follow_the_current_placement() {
        let cases = [
            (
                TabPlacement::Top,
                ["Move Tabs to the Left", "Move Tabs to the Right"],
            ),
            (
                TabPlacement::Left,
                ["Move Tabs to the Top", "Move Tabs to the Right"],
            ),
            (
                TabPlacement::Right,
                ["Move Tabs to the Top", "Move Tabs to the Left"],
            ),
        ];
        for (current, want) in cases {
            let bar = bar_menu(current);
            assert_eq!(titles(&bar)[bar.len() - 2..], want, "{current:?}");
            let tab = tab_menu(current);
            assert_eq!(titles(&tab)[tab.len() - 2..], want, "{current:?}");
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
        assert_eq!(
            titles(&grid_menu(None)),
            [
                "Copy",
                "Paste",
                "Select All",
                "-",
                "Split Right",
                "Split Down",
                "Move Pane to New Tab"
            ]
        );
        assert_eq!(
            titles(&grid_menu(Some(LinkMenu::Link))),
            [
                "Open Link",
                "Copy Link",
                "-",
                "Copy",
                "Paste",
                "Select All",
                "-",
                "Split Right",
                "Split Down",
                "Move Pane to New Tab"
            ]
        );
        assert_eq!(
            titles(&grid_menu(Some(LinkMenu::Path)))[..3],
            ["Open File", "Copy Path", "-"]
        );
    }

    #[test]
    fn only_items_that_match_the_menu_bar_show_its_shortcut() {
        let shortcut = |items: Vec<MenuItemSpec>, at: usize| match &items[at] {
            MenuItemSpec::Command { shortcut, .. } | MenuItemSpec::TextEdit { shortcut, .. } => {
                shortcut.as_ref().map(|k| k.key.clone())
            }
            MenuItemSpec::Separator | MenuItemSpec::Submenu { .. } => panic!("{:?}", items[at]),
        };
        assert_eq!(
            shortcut(tab_menu(TabPlacement::Top), 0).as_deref(),
            Some("t")
        );
        // Close Tab 关的是被点的 tab，不一定是 Cmd+W 关的活动 tab。
        assert_eq!(shortcut(tab_menu(TabPlacement::Top), 4), None);
        assert_eq!(shortcut(grid_menu(None), 0).as_deref(), Some("c"));
        assert_eq!(shortcut(grid_menu(None), 2).as_deref(), Some("a"));
        assert_eq!(shortcut(grid_menu(Some(LinkMenu::Link)), 0), None);
        // 分屏两项作用在被点的 pane 上，右键已经把焦点切过去了，和 ⌘D、⇧⌘D 一样。
        assert_eq!(shortcut(grid_menu(None), 4).as_deref(), Some("d"));
        assert_eq!(shortcut(grid_menu(None), 5).as_deref(), Some("D"));
    }

    #[test]
    fn what_is_greyed_out() {
        let none = Facts::default();
        assert!(!enabled(Item::Copy, none));
        assert!(!enabled(Item::CloseOtherTabs, none));
        assert!(!enabled(Item::CloseTabsAfter, none));
        assert!(enabled(Item::CloseTab, none));
        assert!(enabled(Item::Paste, none));
        assert!(!enabled(Item::MovePaneToNewTab, none));
        assert!(enabled(Item::SplitRight, none));
        assert!(enabled(Item::SplitDown, none));
        let all = Facts {
            has_selection: true,
            others: true,
            after: true,
            splits: true,
            group_by: GroupBy::None,
        };
        assert!(ITEMS.iter().all(|&i| enabled(i, all)));
    }

    /// tab 栏的右键菜单有 Group Tabs 子菜单，单独一段，在挪 tab 栏那一段前面；tab 在侧栏和上方时
    /// 都有。
    #[test]
    fn the_tab_bar_menus_offer_group_tabs() {
        let group_tabs = MenuItemSpec::Submenu {
            title: "Group Tabs".to_owned(),
            items: [GroupBy::None, GroupBy::Status, GroupBy::Folder]
                .into_iter()
                .map(|by| entry(Item::GroupTabs(by), true))
                .collect(),
        };
        let MenuItemSpec::Submenu { items, .. } = &group_tabs else {
            unreachable!()
        };
        assert_eq!(titles(items), ["None", "By Status", "By Project"]);
        for side in [TabPlacement::Left, TabPlacement::Right, TabPlacement::Top] {
            let bar = bar_menu(side);
            assert_eq!(bar[..2], [group_tabs.clone(), MenuItemSpec::Separator]);
            assert_eq!(titles(&bar).len(), 4, "{side:?}");
            let tab = tab_menu(side);
            assert_eq!(tab[8..10], [group_tabs.clone(), MenuItemSpec::Separator]);
            assert_eq!(titles(&tab)[7], "-", "{side:?}");
        }
    }

    /// 勾现在的分组方式；别的项不打勾。
    #[test]
    fn group_tabs_checks_the_current_mode() {
        for current in [GroupBy::None, GroupBy::Status, GroupBy::Folder] {
            let facts = Facts {
                group_by: current,
                ..Facts::default()
            };
            for &i in ITEMS {
                assert_eq!(
                    checked(i, facts),
                    i == Item::GroupTabs(current),
                    "{i:?} {current:?}"
                );
            }
        }
        assert_eq!(
            group_by(Item::GroupTabs(GroupBy::Folder)),
            Some(GroupBy::Folder)
        );
        assert_eq!(group_by(Item::CloseTab), None);
    }
}
