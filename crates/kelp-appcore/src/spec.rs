//! 平台无关的菜单栏描述。

/// 命令表里的命令编号，菜单项触发时原样交回给 app。
pub type CommandId = u32;

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct MenuBarSpec {
    /// 应用菜单里 "About …"、"Hide …"、"Quit …" 用到的名字。
    pub app_name: String,
    /// 应用菜单的 "Quit" 项。退出走 app 自己的命令，这样能先清理 pane。
    pub quit: (CommandId, Option<KeyEquivalent>),
    /// 应用菜单的 "Restart …" 项，在 Quit 上面。
    pub restart: (CommandId, Option<KeyEquivalent>),
    /// 应用菜单里 "About …" 下面的项（比如 Reload Configuration），空就不加这一组。
    pub app_items: Vec<MenuItemSpec>,
    /// 应用菜单之后的各个菜单，按顺序排列。
    pub menus: Vec<MenuSpec>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct MenuSpec {
    pub title: String,
    pub role: MenuRole,
    pub items: Vec<MenuItemSpec>,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum MenuRole {
    #[default]
    Normal,
    /// 系统的 Window 菜单：平台会在前后补上最小化、缩放、"全部置于顶层"和窗口列表。
    Window,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum MenuItemSpec {
    Command {
        id: CommandId,
        title: String,
        shortcut: Option<KeyEquivalent>,
    },
    Separator,
    /// 标准的文字编辑项（Undo、Redo），发给正在编辑文字的输入框（比如就地改名），不经过命令表，
    /// 不占 `CommandId`。没在编辑文字时变灰，快捷键也不吃掉，照常落到终端（Swift 外壳的
    /// `MenuBar.swift`）。
    TextEdit {
        title: String,
        action: TextAction,
        shortcut: Option<KeyEquivalent>,
    },
    /// 子菜单，只有一层：`items` 里只有 `Command` 和 `Separator`。
    Submenu {
        title: String,
        items: Vec<MenuItemSpec>,
    },
}

/// [`MenuItemSpec::TextEdit`] 做什么。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum TextAction {
    Undo,
    Redo,
}

/// 菜单项上显示、并由系统直接匹配的快捷键。
///
/// macOS 上只有 `command` 为 true 的组合会装到菜单上，其余的忽略，由 app 自己匹配，
/// 因为 AppKit 匹配不带 Command 的功能键时不看 Shift（见 Swift 外壳的 `MenuBarTests.swift`）。
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct KeyEquivalent {
    /// 一个字符。方向键、翻页键等用 AppKit 的功能键码位（如 U+F72C 是 Page Up）。
    pub key: String,
    pub command: bool,
    pub shift: bool,
    pub option: bool,
    pub control: bool,
}
