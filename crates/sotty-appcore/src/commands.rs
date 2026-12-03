//! 命令表：菜单栏、快捷键（以后还有右键菜单和命令面板）共用的一份定义（设计草案 §3.1，
//! UI 决定见 `docs/design/sotty-core.md` 末尾）。命中快捷键的按键不再交给内核编码。
//!
//! v1 写死，不能改键。只有 macOS 的文字编辑键（[`TextEdit`]）能用 `[keyboard]
//! macos_text_editing` 整组关掉。macOS 用 Cmd，其他平台用 Ctrl+Shift，切 tab 用 Alt+数字。
//! 启用条件、分发顺序见 `docs/design/sotty-shell.md` §10。

use sotty_core::{Key, Modifiers, NamedKey};

use crate::groups::GroupBy;
use crate::pane_tree::{Direction, SplitDir};
use crate::spec::{
    CommandId, KeyEquivalent, MenuBarSpec, MenuItemSpec, MenuRole, MenuSpec, TextAction,
};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Action {
    /// ⌘N：开一个新窗口，第一个 tab 的工作目录取自发命令的窗口。
    NewWindow,
    NewTab,
    /// ⌘W：关焦点 pane，tab 只剩这一个 pane 时关 tab（splits.md §1）。
    Close,
    CloseTab,
    /// 把焦点 pane 一分为二，新 pane 在这一边。
    Split(SplitDir),
    /// ⌘[ ⌘]：按树的顺序切换焦点 pane，首尾相接。
    PrevPane,
    NextPane,
    /// ⌘⌥方向键：按方向切换焦点 pane。
    FocusPane(Direction),
    /// ⌘⌃方向键：把焦点 pane 在这个方向上最近的分隔线挪一格。
    MoveDivider(Direction),
    /// ⌘⌃=：等分整棵 pane 树。
    EqualizePanes,
    /// ⌘⇧↩：放大焦点 pane / 还原。
    ZoomPane,
    /// 把焦点 pane 拆出来，成为当前 tab 后面的新 tab（macos-shell.md 4a-6）。
    MovePaneToNewTab,
    /// 0 起的位置；`SelectLastTab` 对应 Cmd+9。
    SelectTab(usize),
    SelectLastTab,
    NextTab,
    PrevTab,
    Copy,
    Paste,
    SelectAll,
    /// ⌘F：打开查找栏（开着时重新聚焦输入框）。
    Find,
    /// ⌘G、⇧⌘G：下一个、上一个匹配；查找栏关着时用记着的查询串打开再跳。
    FindNext,
    FindPrevious,
    /// ⌘E：选区的第一行设成查询串。
    UseSelectionForFind,
    /// 清掉提示符以上的内容（scrollback 和屏幕上提示符之前的行），sotty-core 的 `clear_to_start`。
    ClearToStart,
    ScrollPageUp,
    ScrollPageDown,
    ScrollToTop,
    ScrollToBottom,
    IncreaseFontSize,
    DecreaseFontSize,
    ResetFontSize,
    OpenSettings,
    ReloadConfiguration,
    ToggleFullScreen,
    /// 折叠、展开侧栏；tab 在上方时什么也不做。
    ToggleSidebar,
    /// 侧栏按什么分组（View 菜单的 Group Tabs 子菜单），全 app 一个。
    GroupTabs(GroupBy),
    Quit,
    /// 退出再打开 Sotty（应用菜单的 Restart Sotty，和角落的重启按钮一样）。
    Restart,
    /// 打开 Share to iPhone 面板（应用菜单，docs/design/remote-qr-pairing.md）。
    ShareToIPhone,
    /// 从控制着的设备手里收回控制（和遮罩上的按钮一样）：整个 Sotty 被控制时收回全部，否则
    /// 收回活动 tab 里被控制的 pane。
    TakeBackControl,
    /// ⌘← ⌘→ ⌘⌫ ⌥← ⌥→：给焦点 pane 发 shell 认得的按键（[`TextEdit::bytes`]），不进菜单。
    TextEdit(TextEdit),
}

/// macOS 上移动光标、删除的习惯键，在终端里换成 shell（readline、zle）默认就认的控制字符。
/// 按 xterm 编码的话 ⌘← 是 `CSI 1;9D`，zsh 不认，会把 ";9D" 当成字打出来。
///
/// 键和字节取自 Ghostty 765ea37a `src/config/Config.zig` 的 macOS 默认绑定（"natural text
/// editing"）。和 Ghostty 一样，开着 kitty 键盘协议时也发这些，不按协议编码。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TextEdit {
    /// ⌘←：^A。
    LineStart,
    /// ⌘→：^E。
    LineEnd,
    /// ⌘⌫：^U。
    DeleteToLineStart,
    /// ⌥←：ESC b。
    WordBack,
    /// ⌥→：ESC f。
    WordForward,
}

impl TextEdit {
    pub fn bytes(self) -> &'static str {
        match self {
            TextEdit::LineStart => "\x01",
            TextEdit::LineEnd => "\x05",
            TextEdit::DeleteToLineStart => "\x15",
            TextEdit::WordBack => "\x1bb",
            TextEdit::WordForward => "\x1bf",
        }
    }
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
    /// 应用菜单（"Sotty"）里 About 下面那一组。
    App,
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
    pub mods: Modifiers,
}

/// 命令什么时候可用。菜单项据此变灰；不可用时快捷键照样被吃掉，不交给终端
/// （§10.3：变灰的菜单项也会吃掉 key equivalent，两条路径保持一致）。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum When {
    Always,
    HasSelection,
    HasTab,
    MultipleTabs,
    /// 第 n 个（0 起）tab 存在。
    TabExists(usize),
    /// tab 在左边或右边的侧栏里（上方布局没有侧栏可折叠）。
    TabsOnSide,
    /// 前端能开新窗口（Swift 外壳能，winit 前端不能）。
    CanOpenWindows,
    /// 命令落在一个窗口上（菜单命令是窗口接住的）。
    HasWindow,
    /// New Tab：在窗口里开 tab；一个终端窗口都没有时开新窗口（[`CommandState::can_open_tab`]）。
    CanOpenTab,
    /// 活动 tab 里有两个以上 pane。
    MultiplePanes,
    /// 活动 pane 能查找（内核支持搜索）。
    CanSearch,
    /// 窗口里有被别的设备控制的地方（[`CommandState::controlled`]）。
    Controlled,
}

/// 判断启用条件要用的状态。选区要锁内核才知道，所以做成按需查询。
pub trait CommandState {
    fn tab_count(&self) -> usize;
    /// 看得到的 tab 数（⌘ 数字按看到的数）：侧栏分组时收起的组里藏起来的不算。
    fn shown_tab_count(&self) -> usize {
        self.tab_count()
    }
    fn has_selection(&self) -> bool;
    /// tab 在侧栏里（`tab_position` 是 left 或 right）。
    fn tabs_on_side(&self) -> bool;
    /// 侧栏展开着（没折叠）。tab 在上方时也照折叠状态回答。
    fn sidebar_shown(&self) -> bool;
    /// 窗口在原生全屏里。
    fn is_full_screen(&self) -> bool;
    /// 前端能开新窗口。
    fn can_open_windows(&self) -> bool;
    /// 命令落在一个窗口上。
    fn has_window(&self) -> bool;
    /// New Tab 有地方开：命令落在窗口上，或者一个终端窗口都没有、前端能开新窗口。
    fn can_open_tab(&self) -> bool;
    /// 活动 tab 里的 pane 数，没有 tab 时是 0。
    fn pane_count(&self) -> usize;
    /// `[keyboard] macos_text_editing`：关掉时 [`TextEdit`] 的键不算快捷键，交给内核编码。
    fn text_editing_keys(&self) -> bool {
        true
    }
    /// 侧栏现在的分组方式（Group Tabs 的三项勾这个）。
    fn group_by(&self) -> GroupBy {
        GroupBy::None
    }

    /// 活动 pane 能查找。
    fn can_search(&self) -> bool {
        false
    }
    /// 整个 Sotty、或者窗口活动 tab 里的某个 pane 正被别的设备控制。
    fn controlled(&self) -> bool {
        false
    }
}

impl When {
    pub fn holds(self, state: &dyn CommandState) -> bool {
        match self {
            When::Always => true,
            When::HasSelection => state.has_selection(),
            When::HasTab => state.tab_count() > 0,
            When::MultipleTabs => state.tab_count() > 1,
            When::TabExists(i) => i < state.shown_tab_count(),
            When::TabsOnSide => state.has_window() && state.tabs_on_side(),
            When::CanOpenWindows => state.can_open_windows(),
            When::HasWindow => state.has_window(),
            When::CanOpenTab => state.can_open_tab(),
            When::MultiplePanes => state.pane_count() > 1,
            When::CanSearch => state.can_search(),
            When::Controlled => state.controlled(),
        }
    }
}

pub struct Command {
    pub action: Action,
    /// 稳定的名字，给以后的配置文件改快捷键、命令面板和日志用；表里的下标会随增删变化。
    pub id: &'static str,
    /// 菜单里显示的标题（英文，HIG 的 title-style，见 AGENTS.md）。
    pub title: &'static str,
    pub menu: Option<MenuSlot>,
    /// 菜单前面要不要加一条分隔线。
    pub separator_before: bool,
    /// 放在这个标题的子菜单里（只有一层）。同一个菜单里挨着的、子菜单标题相同的命令放进同一个
    /// 子菜单。
    pub submenu: Option<&'static str>,
    /// 第一个是菜单上显示的那个，其余是同一命令的别名。
    pub mac: &'static [Chord],
    pub other: &'static [Chord],
    pub when: When,
    /// 按住不放产生的自动重复要不要执行。
    pub repeat: bool,
}

const CMD: Modifiers = Modifiers::SUPER;
const CMD_SHIFT: Modifiers = Modifiers::SUPER.union(Modifiers::SHIFT);
const CTRL: Modifiers = Modifiers::CTRL;
const CTRL_SHIFT: Modifiers = Modifiers::CTRL.union(Modifiers::SHIFT);
const CMD_ALT: Modifiers = Modifiers::SUPER.union(Modifiers::ALT);
const CMD_CTRL: Modifiers = Modifiers::SUPER.union(Modifiers::CTRL);
const ALT: Modifiers = Modifiers::ALT;
const SHIFT: Modifiers = Modifiers::SHIFT;

/// 匹配快捷键时看的修饰键。Caps Lock、Num Lock 这类锁定状态不算：开着大写锁时快捷键照样要能用。
const CHORD_MODS: Modifiers = SHIFT.union(ALT).union(CTRL).union(CMD);

const fn ch(key: &'static str, mods: Modifiers) -> Chord {
    Chord {
        key: ChordKey::Char(key),
        mods,
    }
}

const fn named(key: NamedKey, mods: Modifiers) -> Chord {
    Chord {
        key: ChordKey::Named(key),
        mods,
    }
}

const fn cmd(
    action: Action,
    id: &'static str,
    title: &'static str,
    menu: Option<MenuSlot>,
    mac: &'static [Chord],
    other: &'static [Chord],
) -> Command {
    Command {
        action,
        id,
        title,
        menu,
        separator_before: false,
        submenu: None,
        mac,
        other,
        when: When::Always,
        repeat: false,
    }
}

const fn after_separator(command: Command) -> Command {
    Command {
        separator_before: true,
        ..command
    }
}

const fn in_submenu(title: &'static str, command: Command) -> Command {
    Command {
        submenu: Some(title),
        ..command
    }
}

const fn when(when: When, command: Command) -> Command {
    Command { when, ..command }
}

/// 切 tab、翻页、调字号：按住不放时跟着重复。新建、关闭、退出不重复，否则按住 Cmd+W
/// 会把 tab 一个个全关掉。
const fn repeats(command: Command) -> Command {
    Command {
        repeat: true,
        ..command
    }
}

use Action as A;
use MenuSlot as M;

/// 分组方式的子菜单（View 菜单和侧栏的右键菜单）。
pub const GROUP_TABS: &str = "Group Tabs";

/// Edit 菜单里查找的子菜单（macOS 的惯例：Edit > Find）。
pub const FIND: &str = "Find";

pub static COMMANDS: &[Command] = &[
    // macOS 的惯例：应用菜单里的 Settings…，Cmd+,。打开配置文件，没有时先写一份模板。
    cmd(
        A::OpenSettings,
        "open_settings",
        "Settings…",
        Some(M::App),
        &[ch(",", CMD)],
        &[],
    ),
    // 菜单上要写成 Shift 之后的字符 "<"：AppKit 拿 charactersIgnoringModifiers（不忽略
    // Shift）去比，写 "," 加 Shift 匹配不上（tests/macos_menu.rs）。键盘路径两种都认。
    cmd(
        A::ReloadConfiguration,
        "reload_configuration",
        "Reload Configuration",
        Some(M::App),
        &[ch("<", CMD_SHIFT), ch(",", CMD_SHIFT)],
        &[ch("<", CTRL_SHIFT), ch(",", CTRL_SHIFT)],
    ),
    when(
        When::CanOpenWindows,
        cmd(
            A::NewWindow,
            "new_window",
            "New Window",
            Some(M::Shell),
            &[ch("n", CMD)],
            &[ch("n", CTRL_SHIFT)],
        ),
    ),
    when(
        When::CanOpenTab,
        cmd(
            A::NewTab,
            "new_tab",
            "New Tab",
            Some(M::Shell),
            &[ch("t", CMD)],
            &[ch("t", CTRL_SHIFT)],
        ),
    ),
    // 分屏（splits.md §2）。split left、up 只放菜单。其他平台的键做 Windows/Linux 时再定。
    // 菜单项不按放不放得下禁用（§1），放不下时什么都不做。
    after_separator(when(
        When::HasTab,
        cmd(
            A::Split(SplitDir::Right),
            "split_right",
            "Split Right",
            Some(M::Shell),
            &[ch("d", CMD)],
            &[],
        ),
    )),
    // 菜单上写大写的 "D"。AppKit 拿 charactersIgnoringModifiers 去比，它不忽略 Shift，按 ⇧⌘D 时
    // 是 "D"；比的时候也不检查事件少了 Shift。所以写成 "d" 加 Shift 的话（合成 NSEvent 实测）：
    // 按 ⇧⌘D 匹配不上（和 "<"、"{" 一样），按 ⌘D 反而会触发它（sotty-e2 实测）。键盘路径不分
    // 大小写。
    when(
        When::HasTab,
        cmd(
            A::Split(SplitDir::Down),
            "split_down",
            "Split Down",
            Some(M::Shell),
            &[ch("D", CMD_SHIFT)],
            &[],
        ),
    ),
    when(
        When::HasTab,
        cmd(
            A::Split(SplitDir::Left),
            "split_left",
            "Split Left",
            Some(M::Shell),
            &[],
            &[],
        ),
    ),
    when(
        When::HasTab,
        cmd(
            A::Split(SplitDir::Up),
            "split_up",
            "Split Up",
            Some(M::Shell),
            &[],
            &[],
        ),
    ),
    // 只有一个 pane 时就是这个 tab 自己，没有可拆的，变灰。
    when(
        When::MultiplePanes,
        cmd(
            A::MovePaneToNewTab,
            "move_pane_to_new_tab",
            "Move Pane to New Tab",
            Some(M::Shell),
            &[],
            &[],
        ),
    ),
    // ⌘W 先关 pane，最后一个 pane 关掉时关 tab。Close Tab 不管有几个 pane 都关整个 tab。
    after_separator(when(
        When::HasTab,
        cmd(
            A::Close,
            "close",
            "Close",
            Some(M::Shell),
            &[ch("w", CMD)],
            &[ch("w", CTRL_SHIFT)],
        ),
    )),
    when(
        When::HasTab,
        cmd(
            A::CloseTab,
            "close_tab",
            "Close Tab",
            Some(M::Shell),
            &[],
            &[],
        ),
    ),
    when(
        When::HasSelection,
        cmd(
            A::Copy,
            "copy",
            "Copy",
            Some(M::Edit),
            &[ch("c", CMD)],
            &[ch("c", CTRL_SHIFT)],
        ),
    ),
    when(
        When::HasTab,
        cmd(
            A::Paste,
            "paste",
            "Paste",
            Some(M::Edit),
            &[ch("v", CMD)],
            &[ch("v", CTRL_SHIFT)],
        ),
    ),
    // 选中屏幕和全部 scrollback。macOS 上 Cmd+A 不会发给终端；其他平台的 Ctrl+A 是行首，
    // 所以和复制粘贴一样加 Shift。
    when(
        When::HasTab,
        cmd(
            A::SelectAll,
            "select_all",
            "Select All",
            Some(M::Edit),
            &[ch("a", CMD)],
            &[ch("a", CTRL_SHIFT)],
        ),
    ),
    // 查找（S1）。菜单写成 Shift 之后的大写 "G"，理由同 Split Down。其他平台的键以后再定。
    after_separator(when(
        When::CanSearch,
        in_submenu(
            FIND,
            cmd(
                A::Find,
                "find",
                "Find…",
                Some(M::Edit),
                &[ch("f", CMD)],
                &[],
            ),
        ),
    )),
    repeats(when(
        When::CanSearch,
        in_submenu(
            FIND,
            cmd(
                A::FindNext,
                "find_next",
                "Find Next",
                Some(M::Edit),
                &[ch("g", CMD)],
                &[],
            ),
        ),
    )),
    repeats(when(
        When::CanSearch,
        in_submenu(
            FIND,
            cmd(
                A::FindPrevious,
                "find_previous",
                "Find Previous",
                Some(M::Edit),
                &[ch("G", CMD_SHIFT)],
                &[],
            ),
        ),
    )),
    when(
        When::HasSelection,
        in_submenu(
            FIND,
            cmd(
                A::UseSelectionForFind,
                "use_selection_for_find",
                "Use Selection for Find",
                Some(M::Edit),
                &[ch("e", CMD)],
                &[],
            ),
        ),
    ),
    // Cmd+K 是 macOS 终端的惯例。其他平台的 Ctrl+K 是删到行尾，和复制粘贴一样加 Shift。
    // 怎么清、alt 屏上什么时候把按键交还给程序，见 App::perform 和 handle_key 的 key_command。
    // 跟着自动重复：清屏重复做结果一样；不重复的话，其他平台在 alt 屏上按住 Ctrl+Shift+K，
    // 重复的那些键会被吃掉，到不了程序。
    after_separator(repeats(when(
        When::HasTab,
        cmd(
            A::ClearToStart,
            "clear_to_start",
            "Clear to Start",
            Some(M::Edit),
            &[ch("k", CMD)],
            &[ch("k", CTRL_SHIFT)],
        ),
    ))),
    repeats(when(
        When::HasTab,
        cmd(
            A::ScrollPageUp,
            "scroll_page_up",
            "Scroll Up One Page",
            Some(M::View),
            &[named(NamedKey::PageUp, SHIFT)],
            &[named(NamedKey::PageUp, SHIFT)],
        ),
    )),
    repeats(when(
        When::HasTab,
        cmd(
            A::ScrollPageDown,
            "scroll_page_down",
            "Scroll Down One Page",
            Some(M::View),
            &[named(NamedKey::PageDown, SHIFT)],
            &[named(NamedKey::PageDown, SHIFT)],
        ),
    )),
    when(
        When::HasTab,
        cmd(
            A::ScrollToTop,
            "scroll_to_top",
            "Scroll to Top",
            Some(M::View),
            &[named(NamedKey::ArrowUp, CMD)],
            &[],
        ),
    ),
    when(
        When::HasTab,
        cmd(
            A::ScrollToBottom,
            "scroll_to_bottom",
            "Scroll to Bottom",
            Some(M::View),
            &[named(NamedKey::ArrowDown, CMD)],
            &[],
        ),
    ),
    // 按住 Shift 时 logical key 是 `+`：Cmd+Shift+= 不匹配菜单上的 "="，会走到键盘路径，
    // 所以把 `+` 列成别名。其他平台先不给字号快捷键：Ctrl+- 是终端里的 ^_。
    repeats(after_separator(cmd(
        A::IncreaseFontSize,
        "increase_font_size",
        "Increase Font Size",
        Some(M::View),
        &[ch("=", CMD), ch("+", CMD), ch("+", CMD_SHIFT)],
        &[],
    ))),
    repeats(cmd(
        A::DecreaseFontSize,
        "decrease_font_size",
        "Decrease Font Size",
        Some(M::View),
        &[ch("-", CMD)],
        &[],
    )),
    cmd(
        A::ResetFontSize,
        "reset_font_size",
        "Reset Font Size",
        Some(M::View),
        &[ch("0", CMD)],
        &[],
    ),
    // 系统的原生全屏（winit 的 Borderless 在 macOS 上就是 toggleFullScreen:）。Ctrl+Cmd+F 是
    // macOS 的惯例；其他平台以后再定。
    after_separator(when(
        When::HasWindow,
        cmd(
            A::ToggleFullScreen,
            "toggle_full_screen",
            "Toggle Full Screen",
            Some(M::View),
            &[ch("f", CMD.union(CTRL))],
            &[],
        ),
    )),
    // 侧栏的开关按钮做同一件事（tooltip 里写着这个快捷键）。tab 在上方时变灰，按键照样吃掉
    // （sotty-f6 2026-10-21 定：和其他命令一致；Ctrl+Cmd 组合交给终端也发不出什么）。
    when(
        When::TabsOnSide,
        cmd(
            A::ToggleSidebar,
            "toggle_sidebar",
            "Toggle Sidebar",
            Some(M::View),
            &[ch("s", CMD.union(CTRL))],
            &[],
        ),
    ),
    // 分组方式（sidebar-groups.md §8）：全 app 一个，Settings 在前面时也能改；tab 在侧栏和上方时
    // 都能用。没有快捷键。
    in_submenu(
        GROUP_TABS,
        cmd(
            A::GroupTabs(GroupBy::None),
            "group_tabs_none",
            "None",
            Some(M::View),
            &[],
            &[],
        ),
    ),
    in_submenu(
        GROUP_TABS,
        cmd(
            A::GroupTabs(GroupBy::Status),
            "group_tabs_by_status",
            "By Status",
            Some(M::View),
            &[],
            &[],
        ),
    ),
    in_submenu(
        GROUP_TABS,
        cmd(
            A::GroupTabs(GroupBy::Folder),
            "group_tabs_by_folder",
            "By Project",
            Some(M::View),
            &[],
            &[],
        ),
    ),
    // 按住 Shift 时 logical key 可能已经是 `{` / `}`，两种都认；菜单上用带 Shift 的那个。
    repeats(when(
        When::MultipleTabs,
        cmd(
            A::PrevTab,
            "previous_tab",
            "Show Previous Tab",
            Some(M::Window),
            &[ch("{", CMD_SHIFT), ch("[", CMD_SHIFT)],
            &[named(NamedKey::Tab, CTRL_SHIFT)],
        ),
    )),
    repeats(when(
        When::MultipleTabs,
        cmd(
            A::NextTab,
            "next_tab",
            "Show Next Tab",
            Some(M::Window),
            &[ch("}", CMD_SHIFT), ch("]", CMD_SHIFT)],
            &[named(NamedKey::Tab, CTRL)],
        ),
    )),
    repeats(when(
        When::HasTab,
        after_separator(cmd(
            A::PrevPane,
            "previous_pane",
            "Select Previous Pane",
            Some(M::Window),
            &[ch("[", CMD)],
            &[],
        )),
    )),
    repeats(when(
        When::HasTab,
        cmd(
            A::NextPane,
            "next_pane",
            "Select Next Pane",
            Some(M::Window),
            &[ch("]", CMD)],
            &[],
        ),
    )),
    repeats(when(
        When::HasTab,
        cmd(
            A::FocusPane(Direction::Left),
            "select_pane_left",
            "Select Pane on the Left",
            Some(M::Window),
            &[named(NamedKey::ArrowLeft, CMD_ALT)],
            &[],
        ),
    )),
    repeats(when(
        When::HasTab,
        cmd(
            A::FocusPane(Direction::Right),
            "select_pane_right",
            "Select Pane on the Right",
            Some(M::Window),
            &[named(NamedKey::ArrowRight, CMD_ALT)],
            &[],
        ),
    )),
    repeats(when(
        When::HasTab,
        cmd(
            A::FocusPane(Direction::Up),
            "select_pane_above",
            "Select Pane Above",
            Some(M::Window),
            &[named(NamedKey::ArrowUp, CMD_ALT)],
            &[],
        ),
    )),
    repeats(when(
        When::HasTab,
        cmd(
            A::FocusPane(Direction::Down),
            "select_pane_below",
            "Select Pane Below",
            Some(M::Window),
            &[named(NamedKey::ArrowDown, CMD_ALT)],
            &[],
        ),
    )),
    // 一次一格，按住时跟着重复。
    repeats(when(
        When::HasTab,
        after_separator(cmd(
            A::MoveDivider(Direction::Left),
            "move_divider_left",
            "Move Divider Left",
            Some(M::Window),
            &[named(NamedKey::ArrowLeft, CMD_CTRL)],
            &[],
        )),
    )),
    repeats(when(
        When::HasTab,
        cmd(
            A::MoveDivider(Direction::Right),
            "move_divider_right",
            "Move Divider Right",
            Some(M::Window),
            &[named(NamedKey::ArrowRight, CMD_CTRL)],
            &[],
        ),
    )),
    repeats(when(
        When::HasTab,
        cmd(
            A::MoveDivider(Direction::Up),
            "move_divider_up",
            "Move Divider Up",
            Some(M::Window),
            &[named(NamedKey::ArrowUp, CMD_CTRL)],
            &[],
        ),
    )),
    repeats(when(
        When::HasTab,
        cmd(
            A::MoveDivider(Direction::Down),
            "move_divider_down",
            "Move Divider Down",
            Some(M::Window),
            &[named(NamedKey::ArrowDown, CMD_CTRL)],
            &[],
        ),
    )),
    when(
        When::HasTab,
        cmd(
            A::EqualizePanes,
            "equalize_panes",
            "Equalize Panes",
            Some(M::Window),
            &[ch("=", CMD_CTRL)],
            &[],
        ),
    ),
    when(
        When::HasTab,
        cmd(
            A::ZoomPane,
            "zoom_pane",
            "Zoom Pane",
            Some(M::Window),
            &[named(NamedKey::Enter, CMD_SHIFT)],
            &[],
        ),
    ),
    when(
        When::TabExists(0),
        after_separator(cmd(
            A::SelectTab(0),
            "select_tab_1",
            "Select Tab 1",
            Some(M::Window),
            &[ch("1", CMD)],
            &[ch("1", ALT)],
        )),
    ),
    when(
        When::TabExists(1),
        cmd(
            A::SelectTab(1),
            "select_tab_2",
            "Select Tab 2",
            Some(M::Window),
            &[ch("2", CMD)],
            &[ch("2", ALT)],
        ),
    ),
    when(
        When::TabExists(2),
        cmd(
            A::SelectTab(2),
            "select_tab_3",
            "Select Tab 3",
            Some(M::Window),
            &[ch("3", CMD)],
            &[ch("3", ALT)],
        ),
    ),
    when(
        When::TabExists(3),
        cmd(
            A::SelectTab(3),
            "select_tab_4",
            "Select Tab 4",
            Some(M::Window),
            &[ch("4", CMD)],
            &[ch("4", ALT)],
        ),
    ),
    when(
        When::TabExists(4),
        cmd(
            A::SelectTab(4),
            "select_tab_5",
            "Select Tab 5",
            Some(M::Window),
            &[ch("5", CMD)],
            &[ch("5", ALT)],
        ),
    ),
    when(
        When::TabExists(5),
        cmd(
            A::SelectTab(5),
            "select_tab_6",
            "Select Tab 6",
            Some(M::Window),
            &[ch("6", CMD)],
            &[ch("6", ALT)],
        ),
    ),
    when(
        When::TabExists(6),
        cmd(
            A::SelectTab(6),
            "select_tab_7",
            "Select Tab 7",
            Some(M::Window),
            &[ch("7", CMD)],
            &[ch("7", ALT)],
        ),
    ),
    when(
        When::TabExists(7),
        cmd(
            A::SelectTab(7),
            "select_tab_8",
            "Select Tab 8",
            Some(M::Window),
            &[ch("8", CMD)],
            &[ch("8", ALT)],
        ),
    ),
    when(
        When::HasTab,
        cmd(
            A::SelectLastTab,
            "select_last_tab",
            "Select Last Tab",
            Some(M::Window),
            &[ch("9", CMD)],
            &[ch("9", ALT)],
        ),
    ),
    cmd(A::Quit, "quit", "Quit", None, &[ch("q", CMD)], &[]),
    // 应用菜单里 Quit 上面那一项，由外壳按 MenuBarSpec::restart 加，标题拼成 "Restart Sotty"。
    cmd(A::Restart, "restart", "Restart", None, &[], &[]),
    // macOS 的文字编辑键（[`TextEdit`]）。不进菜单：菜单项的 key equivalent 在设置窗口这类别的
    // 窗口里也会截走这些键。只绑单个修饰键，⌘⌥←（Select Pane on the Left）、⌘⌃←（挪分隔线）
    // 这些多一个修饰键的不受影响。按住时跟着重复。
    repeats(when(
        When::HasWindow,
        cmd(
            A::TextEdit(TextEdit::LineStart),
            "move_to_line_start",
            "Move to Beginning of Line",
            None,
            &[named(NamedKey::ArrowLeft, CMD)],
            &[],
        ),
    )),
    repeats(when(
        When::HasWindow,
        cmd(
            A::TextEdit(TextEdit::LineEnd),
            "move_to_line_end",
            "Move to End of Line",
            None,
            &[named(NamedKey::ArrowRight, CMD)],
            &[],
        ),
    )),
    repeats(when(
        When::HasWindow,
        cmd(
            A::TextEdit(TextEdit::DeleteToLineStart),
            "delete_to_line_start",
            "Delete to Beginning of Line",
            None,
            &[named(NamedKey::Backspace, CMD)],
            &[],
        ),
    )),
    repeats(when(
        When::HasWindow,
        cmd(
            A::TextEdit(TextEdit::WordBack),
            "move_word_backward",
            "Move Word Backward",
            None,
            &[named(NamedKey::ArrowLeft, ALT)],
            &[],
        ),
    )),
    repeats(when(
        When::HasWindow,
        cmd(
            A::TextEdit(TextEdit::WordForward),
            "move_word_forward",
            "Move Word Forward",
            None,
            &[named(NamedKey::ArrowRight, ALT)],
            &[],
        ),
    )),
    // 应用菜单里 Settings 那一组后面，自成一组。放在表的最后：命令号是表的下标，加在中间会让
    // 后面的号都变。没有快捷键。
    after_separator(cmd(
        A::ShareToIPhone,
        "share_to_iphone",
        "Share to iPhone…",
        Some(M::App),
        &[],
        &[],
    )),
    // 紧跟在 Share to iPhone… 后面，同一组。只在被控制时可用；没有默认快捷键，Settings 里可以绑。
    when(
        When::Controlled,
        cmd(
            A::TakeBackControl,
            "take_back_control",
            "Take Back Control",
            Some(M::App),
            &[],
            &[],
        ),
    ),
];

fn command(action: Action) -> Option<&'static Command> {
    COMMANDS.iter().find(|c| c.action == action)
}

/// 命令的字符串 id，日志里用它，比 `Action` 的 Debug 输出稳定。
pub fn id(action: Action) -> &'static str {
    command(action).map_or("unknown", |c| c.id)
}

/// 菜单上显示的 macOS 快捷键（右键菜单里和菜单栏做同一件事的项也显示它）。
pub fn mac_shortcut(action: Action) -> Option<KeyEquivalent> {
    command(action)?.mac.first().and_then(key_equivalent)
}

/// 按住快捷键不放产生的自动重复要不要执行（看表里的 `repeat`）。键盘和菜单两条路径都用它。
pub fn runs_on(action: Action, repeat: bool) -> bool {
    !repeat || command(action).is_some_and(|c| c.repeat)
}

/// 命令现在可不可用。菜单项的启用状态、键盘和菜单触发时都用它。
pub fn available(action: Action, state: &dyn CommandState) -> bool {
    command(action).is_some_and(|c| c.when.holds(state))
}

/// 菜单回调传回来的编号就是命令在表里的下标。
pub fn action(id: CommandId) -> Option<Action> {
    COMMANDS.get(id as usize).map(|c| c.action)
}

/// key window 不是终端窗口（比如设置窗口在前面）时，菜单命令怎么处理。菜单项的 target 是
/// app 自己，不管哪个窗口在前面都会派发过来，不拦下的话 ⌘W 会关掉终端的 tab。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Elsewhere {
    /// 和窗口无关的命令，照常执行。
    Run,
    /// 关掉 key window（⌘W 关的是在前面的那个窗口）。
    CloseKeyWindow,
    /// 作用在终端上的命令：不执行，菜单项变灰。
    Ignore,
}

pub fn elsewhere(action: Action) -> Elsewhere {
    match action {
        // New Tab：一个终端窗口都没有时开新窗口，有窗口时变灰（`When::CanOpenTab`）。
        action if is_app(action) || action == Action::NewTab => Elsewhere::Run,
        Action::Close => Elsewhere::CloseKeyWindow,
        _ => Elsewhere::Ignore,
    }
}

/// 和窗口无关的命令：作用在整个 app 上（字号也是整个 app 一个）。key window 不是终端窗口、
/// 或者没有窗口时照常执行；Session 也按这份名单把它们交给 `perform_app`。只有这一份。
pub fn is_app(action: Action) -> bool {
    matches!(
        action,
        Action::NewWindow
            | Action::OpenSettings
            | Action::ReloadConfiguration
            | Action::Quit
            | Action::Restart
            | Action::ShareToIPhone
            | Action::IncreaseFontSize
            | Action::DecreaseFontSize
            | Action::ResetFontSize
            | Action::GroupTabs(_)
    )
}

/// 菜单项现在是否可用（AppKit 的 validateMenuItem 问的就是这个）。`key_window_elsewhere`：
/// key window 不是终端窗口（见 [`Elsewhere`]）。
pub fn menu_item_enabled(
    id: CommandId,
    state: &dyn CommandState,
    key_window_elsewhere: bool,
) -> bool {
    let Some(command) = COMMANDS.get(id as usize) else {
        return false;
    };
    match key_window_elsewhere.then(|| elsewhere(command.action)) {
        None | Some(Elsewhere::Run) => command.when.holds(state),
        Some(Elsewhere::CloseKeyWindow) => true,
        Some(Elsewhere::Ignore) => false,
    }
}

/// 随状态变的菜单标题，`None` 就用 [`Command::title`]。和 Finder、macOS 自己的全屏项一样
/// 写出按下去会怎样，而不是 "Toggle …"。和表里的标题一样按 Apple HIG 写成 title-style
/// （AGENTS.md），由 `titles_are_title_style` 检查。
pub fn menu_item_title(id: CommandId, state: &dyn CommandState) -> Option<&'static str> {
    match action(id)? {
        Action::ToggleSidebar if state.sidebar_shown() => Some("Hide Sidebar"),
        Action::ToggleSidebar => Some("Show Sidebar"),
        Action::ToggleFullScreen if state.is_full_screen() => Some("Exit Full Screen"),
        Action::ToggleFullScreen => Some("Enter Full Screen"),
        _ => None,
    }
}

/// 菜单项要不要打勾（AppKit 的 item.state）。现在只有 Group Tabs 的三项勾当前的分组方式；
/// 不认识的 id 是 false。
pub fn menu_item_checked(id: CommandId, state: &dyn CommandState) -> bool {
    matches!(action(id), Some(Action::GroupTabs(by)) if by == state.group_by())
}

pub fn lookup(platform: Platform, key: &Key, mods: Modifiers) -> Option<Action> {
    COMMANDS
        .iter()
        .find(|c| {
            chords(c, platform)
                .iter()
                .any(|chord| matches(chord, key, mods))
        })
        .map(|c| c.action)
}

/// 一次按下（或菜单触发）该怎么处理。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Dispatch {
    Run(Action),
    /// 是快捷键，但现在不执行（不可用，或者是不该重复的自动重复）：按键吃掉，不交给终端。
    Swallow,
    /// 不是快捷键，交给终端编码。
    Unbound,
}

/// 键盘路径的分发规则（§10.3）。组字中的按下到不了这里（sotty-ffi 的 `reaches_session` 交给了
/// 输入法），带 Cmd 的
/// 快捷键大多也到不了（菜单先拿到），所以这里只需要看表、看可用性和自动重复。
pub fn dispatch(
    platform: Platform,
    key: &Key,
    mods: Modifiers,
    repeat: bool,
    state: &dyn CommandState,
) -> Dispatch {
    match lookup(platform, key, mods) {
        None => Dispatch::Unbound,
        // 关掉以后按 xterm 编码（`CSI 1;9D` 这些），和没有这几条绑定时一样。
        Some(Action::TextEdit(_)) if !state.text_editing_keys() => Dispatch::Unbound,
        Some(action) => decide(action, repeat, state),
    }
}

/// 菜单路径：菜单项已经匹配上了，只看可用性和自动重复。
pub fn dispatch_menu(id: CommandId, repeat: bool, state: &dyn CommandState) -> Dispatch {
    match action(id) {
        None => Dispatch::Swallow,
        Some(action) => decide(action, repeat, state),
    }
}

fn decide(action: Action, repeat: bool, state: &dyn CommandState) -> Dispatch {
    if runs_on(action, repeat) && available(action, state) {
        Dispatch::Run(action)
    } else {
        Dispatch::Swallow
    }
}

fn chords(command: &Command, platform: Platform) -> &'static [Chord] {
    match platform {
        Platform::Mac => command.mac,
        Platform::Other => command.other,
    }
}

fn matches(chord: &Chord, key: &Key, mods: Modifiers) -> bool {
    // 多按一个修饰键（比如 Cmd+Option+T）不算命中，留给内核。
    if chord.mods != mods & CHORD_MODS {
        return false;
    }
    match (chord.key, key) {
        (ChordKey::Char(want), Key::Char(got)) => {
            want.eq_ignore_ascii_case(got.encode_utf8(&mut [0; 4]))
        }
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
            if slot == M::Edit {
                items.extend(text_edit_items());
                items.push(MenuItemSpec::Separator);
            }
            for (id, command) in COMMANDS
                .iter()
                .enumerate()
                .filter(|(_, c)| c.menu == Some(slot))
            {
                if command.separator_before && !items.is_empty() {
                    items.push(MenuItemSpec::Separator);
                }
                let item = MenuItemSpec::Command {
                    id: id as CommandId,
                    title: command.title.to_owned(),
                    shortcut: command.mac.first().and_then(key_equivalent),
                };
                let Some(submenu) = command.submenu else {
                    items.push(item);
                    continue;
                };
                match items.last_mut() {
                    Some(MenuItemSpec::Submenu { title, items }) if title == submenu => {
                        items.push(item)
                    }
                    _ => items.push(MenuItemSpec::Submenu {
                        title: submenu.to_owned(),
                        items: vec![item],
                    }),
                }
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
    let restart = COMMANDS
        .iter()
        .position(|c| c.action == A::Restart)
        .expect("command table has Restart");
    let mut app_items = Vec::new();
    for (id, c) in COMMANDS
        .iter()
        .enumerate()
        .filter(|(_, c)| c.menu == Some(M::App))
    {
        if c.separator_before && !app_items.is_empty() {
            app_items.push(MenuItemSpec::Separator);
        }
        app_items.push(MenuItemSpec::Command {
            id: id as CommandId,
            title: c.title.to_owned(),
            shortcut: c.mac.first().and_then(key_equivalent),
        });
    }
    MenuBarSpec {
        app_name: "Sotty".to_owned(),
        app_items,
        quit: (
            quit_id as CommandId,
            quit.mac.first().and_then(key_equivalent),
        ),
        restart: (restart as CommandId, None),
        menus,
    }
}

/// Edit 菜单开头的 Undo、Redo：只给正在编辑的输入框（就地改名）用，不在命令表里。
fn text_edit_items() -> [MenuItemSpec; 2] {
    let item = |title: &str, action, key: &str, shift| MenuItemSpec::TextEdit {
        title: title.to_owned(),
        action,
        shortcut: Some(KeyEquivalent {
            key: key.to_owned(),
            command: true,
            shift,
            option: false,
            control: false,
        }),
    };
    [
        item("Undo", TextAction::Undo, "z", false),
        item("Redo", TextAction::Redo, "Z", true),
    ]
}

fn key_equivalent(chord: &Chord) -> Option<KeyEquivalent> {
    let key = match chord.key {
        ChordKey::Char(c) => c.to_owned(),
        // AppKit 的功能键码位（NSPageUpFunctionKey 等）。
        ChordKey::Named(NamedKey::PageUp) => "\u{F72C}".to_owned(),
        ChordKey::Named(NamedKey::PageDown) => "\u{F72D}".to_owned(),
        ChordKey::Named(NamedKey::ArrowUp) => "\u{F700}".to_owned(),
        ChordKey::Named(NamedKey::ArrowDown) => "\u{F701}".to_owned(),
        ChordKey::Named(NamedKey::ArrowLeft) => "\u{F702}".to_owned(),
        ChordKey::Named(NamedKey::ArrowRight) => "\u{F703}".to_owned(),
        ChordKey::Named(NamedKey::Enter) => "\r".to_owned(),
        ChordKey::Named(NamedKey::Tab) => "\t".to_owned(),
        ChordKey::Named(_) => return None,
    };
    Some(KeyEquivalent {
        key,
        command: chord.mods.contains(Modifiers::SUPER),
        shift: chord.mods.contains(Modifiers::SHIFT),
        option: chord.mods.contains(Modifiers::ALT),
        control: chord.mods.contains(Modifiers::CTRL),
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn ch(s: &str) -> Key {
        let mut chars = s.chars();
        let (Some(c), None) = (chars.next(), chars.next()) else {
            panic!("one character: {s:?}");
        };
        Key::Char(c)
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
    fn select_all_shortcuts() {
        assert_eq!(
            lookup(Platform::Mac, &ch("a"), CMD),
            Some(Action::SelectAll)
        );
        assert_eq!(
            lookup(Platform::Other, &ch("A"), CTRL_SHIFT),
            Some(Action::SelectAll)
        );
        // Ctrl+A 是行首，留给终端。
        assert_eq!(lookup(Platform::Mac, &ch("a"), CTRL), None);
        assert_eq!(lookup(Platform::Other, &ch("a"), CTRL), None);
        let edit: Vec<_> = menu_bar().menus[1]
            .items
            .iter()
            .filter_map(|item| match item {
                MenuItemSpec::Command { id, .. } => action(*id),
                MenuItemSpec::Separator
                | MenuItemSpec::TextEdit { .. }
                | MenuItemSpec::Submenu { .. } => None,
            })
            .collect();
        assert_eq!(&edit[..3], [Action::Copy, Action::Paste, Action::SelectAll]);
    }

    /// Clear to Start：Cmd+K / Ctrl+Shift+K，在 Edit 菜单里 Select All 后面，中间隔一条分隔线。
    #[test]
    fn clear_to_start_shortcuts_and_menu() {
        assert_eq!(
            lookup(Platform::Mac, &ch("k"), CMD),
            Some(Action::ClearToStart)
        );
        assert_eq!(
            lookup(Platform::Other, &ch("K"), CTRL_SHIFT),
            Some(Action::ClearToStart)
        );
        // Ctrl+K 是删到行尾，留给终端。
        assert_eq!(lookup(Platform::Mac, &ch("k"), CTRL), None);
        assert_eq!(lookup(Platform::Other, &ch("k"), CTRL), None);
        // 没有 tab 时菜单项变灰，快捷键吃掉。
        assert_eq!(command(Action::ClearToStart).unwrap().when, When::HasTab);
        let edit: Vec<_> = menu_bar().menus[1]
            .items
            .iter()
            .map(|item| match item {
                MenuItemSpec::Command { id, .. } => action(*id),
                MenuItemSpec::Separator
                | MenuItemSpec::TextEdit { .. }
                | MenuItemSpec::Submenu { .. } => None,
            })
            .collect();
        assert_eq!(
            edit[3..],
            [
                Some(Action::Copy),
                Some(Action::Paste),
                Some(Action::SelectAll),
                None,
                None,
                None,
                Some(Action::ClearToStart)
            ]
        );
    }

    /// 查找：⌘F、⌘G、⇧⌘G（键盘路径大小写都认）、⌘E。前三个要活动 pane 能查找，⌘E 要有选区；
    /// 下一个、上一个跟着自动重复。其他平台先不给键。
    #[test]
    fn find_shortcuts_and_conditions() {
        let mac = Platform::Mac;
        assert_eq!(lookup(mac, &ch("f"), CMD), Some(Action::Find));
        assert_eq!(lookup(mac, &ch("g"), CMD), Some(Action::FindNext));
        for key in ["G", "g"] {
            assert_eq!(lookup(mac, &ch(key), CMD_SHIFT), Some(Action::FindPrevious));
        }
        assert_eq!(
            lookup(mac, &ch("e"), CMD),
            Some(Action::UseSelectionForFind)
        );
        assert_eq!(lookup(Platform::Other, &ch("f"), CTRL_SHIFT), None);
        for action in [Action::Find, Action::FindNext, Action::FindPrevious] {
            assert_eq!(command(action).unwrap().when, When::CanSearch);
        }
        assert_eq!(
            command(Action::UseSelectionForFind).unwrap().when,
            When::HasSelection
        );
        assert!(runs_on(Action::FindNext, true) && runs_on(Action::FindPrevious, true));
        assert!(!runs_on(Action::Find, true));
        // 没说能查找的状态（默认）不能查找。
        assert!(!When::CanSearch.holds(&State(1, false)));
    }

    /// Edit 菜单里 Select All 后面隔一条分隔线是 Find 子菜单：四项依次是 Find…、Find Next、
    /// Find Previous、Use Selection for Find，快捷键显示在子菜单的项上。
    #[test]
    fn find_is_an_edit_submenu() {
        let spec = menu_bar();
        let edit = spec.menus.iter().find(|m| m.title == "Edit").unwrap();
        let at = edit
            .items
            .iter()
            .position(|i| matches!(i, MenuItemSpec::Submenu { title, .. } if title == FIND))
            .expect("Edit menu has Find");
        assert!(matches!(edit.items[at - 1], MenuItemSpec::Separator));
        assert!(matches!(
            &edit.items[at - 2],
            MenuItemSpec::Command { id, .. } if action(*id) == Some(Action::SelectAll)
        ));
        let MenuItemSpec::Submenu { items, .. } = &edit.items[at] else {
            unreachable!()
        };
        let got: Vec<_> = items
            .iter()
            .map(|i| match i {
                MenuItemSpec::Command {
                    id,
                    title,
                    shortcut,
                } => (action(*id), title.as_str(), shortcut.is_some()),
                other => panic!("{other:?}"),
            })
            .collect();
        assert_eq!(
            got,
            [
                (Some(Action::Find), "Find…", true),
                (Some(Action::FindNext), "Find Next", true),
                (Some(Action::FindPrevious), "Find Previous", true),
                (
                    Some(Action::UseSelectionForFind),
                    "Use Selection for Find",
                    true
                ),
            ]
        );
    }

    #[test]
    fn mac_plain_keys_pass_through() {
        // Ctrl+C 必须交给内核变成 ^C，不能被当成复制。
        assert_eq!(lookup(Platform::Mac, &ch("c"), CTRL), None);
        assert_eq!(lookup(Platform::Mac, &ch("t"), Modifiers::empty()), None);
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

    /// 前端给的 mods 可能带锁定状态（Swift 外壳从 NSEvent 取），不影响匹配。
    #[test]
    fn lock_states_do_not_affect_matching() {
        for lock in [Modifiers::CAPS_LOCK, Modifiers::NUM_LOCK] {
            assert_eq!(
                lookup(Platform::Mac, &ch("t"), CMD | lock),
                Some(Action::NewTab)
            );
            assert_eq!(
                lookup(Platform::Other, &ch("T"), CTRL_SHIFT | lock),
                Some(Action::NewTab)
            );
            assert_eq!(
                lookup(Platform::Mac, &Key::Named(NamedKey::PageUp), SHIFT | lock),
                Some(Action::ScrollPageUp)
            );
            // 只有锁定状态、没有别的修饰键时，仍然是普通按键。
            assert_eq!(lookup(Platform::Mac, &ch("t"), lock), None);
        }
    }

    #[test]
    fn shift_page_scrolls_on_all_platforms() {
        let up = Key::Named(NamedKey::PageUp);
        for p in [Platform::Mac, Platform::Other] {
            assert_eq!(lookup(p, &up, SHIFT), Some(Action::ScrollPageUp));
            assert_eq!(lookup(p, &up, Modifiers::empty()), None);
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

    /// 菜单栏上（包括应用菜单和 Edit 里的 Undo、Redo）没有两项用同一个快捷键。
    #[test]
    fn no_two_menu_items_share_a_key_equivalent() {
        let spec = menu_bar();
        let keys: Vec<_> = spec
            .menus
            .iter()
            .flat_map(|m| &m.items)
            .chain(&spec.app_items)
            .flat_map(|item| match item {
                MenuItemSpec::Submenu { items, .. } => items.iter().collect(),
                item => vec![item],
            })
            .filter_map(|item| match item {
                MenuItemSpec::Command { shortcut, .. }
                | MenuItemSpec::TextEdit { shortcut, .. } => shortcut.as_ref(),
                MenuItemSpec::Separator | MenuItemSpec::Submenu { .. } => None,
            })
            .chain(spec.quit.1.as_ref())
            .collect();
        for (i, a) in keys.iter().enumerate() {
            assert!(!keys[i + 1..].contains(a), "{a:?} is used twice");
        }
    }

    /// Edit 菜单开头是 Undo（⌘Z）、Redo（⇧⌘Z），然后一条分隔线。
    #[test]
    fn edit_menu_starts_with_undo_and_redo() {
        let spec = menu_bar();
        let edit = &spec.menus[1].items;
        let head: Vec<_> = edit[..2]
            .iter()
            .map(|item| match item {
                MenuItemSpec::TextEdit {
                    action,
                    shortcut: Some(k),
                    ..
                } => (*action, k.key.as_str(), k.command, k.shift),
                other => panic!("unexpected Edit menu item: {other:?}"),
            })
            .collect();
        assert_eq!(
            head,
            [
                (TextAction::Undo, "z", true, false),
                (TextAction::Redo, "Z", true, true),
            ]
        );
        assert_eq!(edit[2], MenuItemSpec::Separator);
    }

    #[test]
    fn menu_ids_map_back_to_actions() {
        let spec = menu_bar();
        assert_eq!(action(spec.quit.0), Some(Action::Quit));
        let titles: Vec<_> = spec.menus.iter().map(|m| m.title.as_str()).collect();
        assert_eq!(titles, ["Shell", "Edit", "View", "Window"]);
        let app_menu = MenuSpec {
            title: "Sotty".into(),
            role: MenuRole::Normal,
            items: spec.app_items.clone(),
        };
        for menu in std::iter::once(&app_menu).chain(&spec.menus) {
            for item in &menu.items {
                if let MenuItemSpec::Command { id, title, .. } = item {
                    let command = &COMMANDS[*id as usize];
                    assert_eq!(command.title, title);
                    assert_eq!(action(*id), Some(command.action));
                }
            }
        }
        // 应用菜单：Settings…（Cmd+,）在前，Reload Configuration（Cmd+Shift+,）在后；分隔线以后
        // 是 Share to iPhone… 和 Take Back Control，都没有快捷键。
        let app_items: Vec<_> = spec
            .app_items
            .iter()
            .map(|item| match item {
                MenuItemSpec::Command { id, shortcut, .. } => Some((
                    action(*id),
                    shortcut.as_ref().map(|k| (k.key.as_str(), k.shift)),
                )),
                MenuItemSpec::Separator => None,
                other => panic!("unexpected app menu item: {other:?}"),
            })
            .collect();
        assert_eq!(
            app_items,
            [
                Some((Some(Action::OpenSettings), Some((",", false)))),
                Some((Some(Action::ReloadConfiguration), Some(("<", true)))),
                None,
                Some((Some(Action::ShareToIPhone), None)),
                Some((Some(Action::TakeBackControl), None)),
            ]
        );
        for (i, title, letter) in [(0, "New Window", "n"), (1, "New Tab", "t")] {
            let item = &spec.menus[0].items[i];
            let MenuItemSpec::Command {
                title: got,
                shortcut: Some(key),
                ..
            } = item
            else {
                panic!("{title} has no shortcut: {item:?}");
            };
            assert_eq!(got, title);
            assert_eq!(
                (key.key.as_str(), key.command, key.shift),
                (letter, true, false)
            );
        }
    }

    #[test]
    fn auto_repeat_never_opens_closes_or_quits() {
        for action in [
            Action::NewTab,
            Action::Close,
            Action::CloseTab,
            Action::Split(SplitDir::Right),
            Action::ZoomPane,
            Action::Quit,
            Action::Paste,
        ] {
            assert!(runs_on(action, false));
            assert!(!runs_on(action, true), "{action:?} must not repeat");
        }
        for action in [
            Action::NextTab,
            Action::PrevTab,
            Action::ScrollPageUp,
            Action::ClearToStart,
        ] {
            assert!(runs_on(action, true), "{action:?} should repeat");
        }
    }

    /// 测试用的状态：tab 数和有没有选区。tab 总在侧栏里（`TabsOnSide` 另用 [`Side`] 测）。
    struct State(usize, bool);

    impl CommandState for State {
        fn tab_count(&self) -> usize {
            self.0
        }
        fn has_selection(&self) -> bool {
            self.1
        }
        fn tabs_on_side(&self) -> bool {
            true
        }
        fn sidebar_shown(&self) -> bool {
            true
        }
        fn is_full_screen(&self) -> bool {
            false
        }
        fn can_open_windows(&self) -> bool {
            false
        }
        fn has_window(&self) -> bool {
            true
        }
        fn can_open_tab(&self) -> bool {
            true
        }
        /// pane 数和 tab 数用同一个数：没有 tab 时也没有 pane。
        fn pane_count(&self) -> usize {
            self.0
        }
    }

    /// tab 在不在侧栏里。
    struct Side(bool);

    impl CommandState for Side {
        fn tab_count(&self) -> usize {
            1
        }
        fn has_selection(&self) -> bool {
            false
        }
        fn tabs_on_side(&self) -> bool {
            self.0
        }
        fn sidebar_shown(&self) -> bool {
            true
        }
        fn is_full_screen(&self) -> bool {
            false
        }
        fn can_open_windows(&self) -> bool {
            false
        }
        fn has_window(&self) -> bool {
            true
        }
        fn can_open_tab(&self) -> bool {
            true
        }
        fn pane_count(&self) -> usize {
            1
        }
    }

    /// 侧栏展开没有、窗口全屏没有。
    struct Look {
        sidebar: bool,
        full_screen: bool,
    }

    impl CommandState for Look {
        fn tab_count(&self) -> usize {
            1
        }
        fn has_selection(&self) -> bool {
            false
        }
        fn tabs_on_side(&self) -> bool {
            true
        }
        fn sidebar_shown(&self) -> bool {
            self.sidebar
        }
        fn is_full_screen(&self) -> bool {
            self.full_screen
        }
        fn can_open_windows(&self) -> bool {
            false
        }
        fn has_window(&self) -> bool {
            true
        }
        fn can_open_tab(&self) -> bool {
            true
        }
        fn pane_count(&self) -> usize {
            1
        }
    }

    #[test]
    fn ids_are_unique_snake_case() {
        for (i, a) in COMMANDS.iter().enumerate() {
            assert!(
                !a.id.is_empty()
                    && a.id.starts_with(|c: char| c.is_ascii_lowercase())
                    && a.id
                        .chars()
                        .all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == '_')
                    && !a.id.contains("__")
                    && !a.id.ends_with('_'),
                "{:?} is not snake_case",
                a.id
            );
            assert!(
                COMMANDS[i + 1..].iter().all(|b| b.id != a.id),
                "{:?} is used twice",
                a.id
            );
            assert_eq!(id(a.action), a.id);
        }
    }

    #[test]
    fn when_at_the_edges() {
        let none = State(0, false);
        let one = State(1, false);
        let two = State(2, true);
        let many = State(30, false);
        assert!(When::Always.holds(&none));
        assert!(!When::HasTab.holds(&none) && When::HasTab.holds(&one));
        assert!(!When::MultipleTabs.holds(&one) && When::MultipleTabs.holds(&two));
        assert!(!When::HasSelection.holds(&one) && When::HasSelection.holds(&two));
        assert!(!When::TabExists(0).holds(&none) && When::TabExists(0).holds(&one));
        assert!(!When::TabExists(1).holds(&one) && When::TabExists(1).holds(&two));
        assert!(When::TabExists(7).holds(&many));
        assert!(!When::TabExists(8).holds(&State(8, false)));
    }

    #[test]
    fn select_last_tab_needs_a_tab_only() {
        // Cmd+9 只要有 tab 就能用，哪怕只有一个
        assert!(available(Action::SelectLastTab, &State(1, false)));
        assert!(!available(Action::SelectLastTab, &State(0, false)));
        assert!(
            !available(Action::SelectTab(8), &State(30, false)),
            "not in the table"
        );
    }

    /// macOS 的文字编辑键：5 个单修饰键的组合各发自己的字节（Ghostty 的默认值），其他平台没有。
    /// 多一个修饰键的照旧是原来的命令，或者交给内核。
    #[test]
    fn text_editing_keys_on_mac() {
        use NamedKey::{ArrowLeft, ArrowRight, Backspace};
        let key = Key::Named;
        for (k, mods, edit, bytes) in [
            (ArrowLeft, CMD, TextEdit::LineStart, "\x01"),
            (ArrowRight, CMD, TextEdit::LineEnd, "\x05"),
            (Backspace, CMD, TextEdit::DeleteToLineStart, "\x15"),
            (ArrowLeft, ALT, TextEdit::WordBack, "\x1bb"),
            (ArrowRight, ALT, TextEdit::WordForward, "\x1bf"),
        ] {
            assert_eq!(
                lookup(Platform::Mac, &key(k), mods),
                Some(Action::TextEdit(edit)),
                "{k:?} {mods:?}"
            );
            assert_eq!(edit.bytes(), bytes, "{edit:?}");
            assert_eq!(lookup(Platform::Other, &key(k), mods), None, "{k:?}");
            assert!(runs_on(Action::TextEdit(edit), true), "{edit:?} repeats");
        }
        assert_eq!(
            lookup(Platform::Mac, &key(ArrowLeft), CMD_ALT),
            Some(Action::FocusPane(Direction::Left))
        );
        assert_eq!(
            lookup(Platform::Mac, &key(ArrowRight), CMD_CTRL),
            Some(Action::MoveDivider(Direction::Right))
        );
        for mods in [CMD_SHIFT, ALT | SHIFT, CTRL, Modifiers::empty()] {
            assert_eq!(
                lookup(Platform::Mac, &key(ArrowLeft), mods),
                None,
                "{mods:?}"
            );
        }
        assert_eq!(lookup(Platform::Mac, &key(Backspace), ALT), None);
        // 不进菜单
        let bar = menu_bar();
        let in_menus = bar
            .menus
            .iter()
            .flat_map(|m| &m.items)
            .chain(&bar.app_items)
            .filter_map(|item| match item {
                MenuItemSpec::Command { id, .. } => action(*id),
                _ => None,
            });
        for found in in_menus {
            assert!(
                !matches!(found, Action::TextEdit(_)),
                "{found:?} is in a menu"
            );
        }
    }

    /// `[keyboard] macos_text_editing = false`：这几个键不算快捷键，交给内核编码。别的快捷键不受影响。
    #[test]
    fn text_editing_keys_can_be_turned_off() {
        struct Off;
        impl CommandState for Off {
            fn tab_count(&self) -> usize {
                1
            }
            fn has_selection(&self) -> bool {
                false
            }
            fn tabs_on_side(&self) -> bool {
                false
            }
            fn sidebar_shown(&self) -> bool {
                true
            }
            fn is_full_screen(&self) -> bool {
                false
            }
            fn can_open_windows(&self) -> bool {
                true
            }
            fn has_window(&self) -> bool {
                true
            }
            fn can_open_tab(&self) -> bool {
                true
            }
            fn pane_count(&self) -> usize {
                2
            }
            fn text_editing_keys(&self) -> bool {
                false
            }
        }
        let mac = Platform::Mac;
        let left = Key::Named(NamedKey::ArrowLeft);
        let on = State(1, false);
        assert_eq!(
            dispatch(mac, &left, CMD, false, &on),
            Dispatch::Run(Action::TextEdit(TextEdit::LineStart))
        );
        assert_eq!(
            dispatch(mac, &left, ALT, true, &on),
            Dispatch::Run(Action::TextEdit(TextEdit::WordBack))
        );
        for (key, mods) in [
            (left, CMD),
            (left, ALT),
            (Key::Named(NamedKey::ArrowRight), CMD),
            (Key::Named(NamedKey::ArrowRight), ALT),
            (Key::Named(NamedKey::Backspace), CMD),
        ] {
            assert_eq!(
                dispatch(mac, &key, mods, false, &Off),
                Dispatch::Unbound,
                "{key:?} {mods:?}"
            );
        }
        assert_eq!(
            dispatch(mac, &left, CMD_ALT, false, &Off),
            Dispatch::Run(Action::FocusPane(Direction::Left))
        );
        assert_eq!(
            dispatch(mac, &ch("t"), CMD, false, &Off),
            Dispatch::Run(Action::NewTab)
        );
    }

    #[test]
    fn dispatch_rules() {
        let mac = Platform::Mac;
        let state = State(1, false);
        // 不是快捷键：交给终端
        assert_eq!(
            dispatch(mac, &ch("c"), CTRL, false, &state),
            Dispatch::Unbound
        );
        // 可用就执行
        assert_eq!(
            dispatch(mac, &ch("t"), CMD, false, &state),
            Dispatch::Run(Action::NewTab)
        );
        // 不可用：吃掉，不交给终端（没有选区时 Cmd+C 不发给程序）
        assert_eq!(
            dispatch(mac, &ch("c"), CMD, false, &state),
            Dispatch::Swallow
        );
        assert_eq!(
            dispatch(mac, &ch("c"), CMD, false, &State(1, true)),
            Dispatch::Run(Action::Copy)
        );
        // 只有一个 tab 时切换无事可做，也吃掉
        assert_eq!(
            dispatch(mac, &ch("]"), CMD_SHIFT, false, &state),
            Dispatch::Swallow
        );
        // 不重复的命令在自动重复时吃掉；会重复的照常执行
        assert_eq!(
            dispatch(mac, &ch("w"), CMD, true, &state),
            Dispatch::Swallow
        );
        assert_eq!(
            dispatch(mac, &ch("="), CMD, true, &state),
            Dispatch::Run(Action::IncreaseFontSize)
        );
        // 多按一个修饰键不算命中
        assert_eq!(
            dispatch(mac, &ch("t"), CMD | ALT, false, &state),
            Dispatch::Unbound
        );
    }

    #[test]
    fn menu_dispatch_matches_the_keyboard() {
        let spec = menu_bar();
        let state = State(1, false);
        for menu in &spec.menus {
            for item in &menu.items {
                let MenuItemSpec::Command { id: menu_id, .. } = item else {
                    continue;
                };
                let command = &COMMANDS[*menu_id as usize];
                for repeat in [false, true] {
                    let want = decide(command.action, repeat, &state);
                    assert_eq!(dispatch_menu(*menu_id, repeat, &state), want);
                }
                assert_eq!(
                    menu_item_enabled(*menu_id, &state, false),
                    command.when.holds(&state)
                );
            }
        }
        // 认不出的编号：吃掉，菜单项也不可用
        assert_eq!(dispatch_menu(9999, false, &state), Dispatch::Swallow);
        assert!(!menu_item_enabled(9999, &state, false));
    }

    /// 设置窗口在前面：⌘W 关它，作用在终端上的命令变灰，和窗口无关的照常可用。
    #[test]
    fn menu_items_while_another_window_is_key() {
        let state = State(2, true);
        let id =
            |action: Action| COMMANDS.iter().position(|c| c.action == action).unwrap() as CommandId;
        for action in [
            Action::OpenSettings,
            Action::ReloadConfiguration,
            Action::Quit,
            Action::IncreaseFontSize,
            Action::DecreaseFontSize,
            Action::ResetFontSize,
        ] {
            assert_eq!(elsewhere(action), Elsewhere::Run);
            assert!(menu_item_enabled(id(action), &state, true));
        }
        // 这两项照常执行，能不能用看状态：State 开不了窗口（winit），开得了 tab。
        assert_eq!(elsewhere(Action::NewWindow), Elsewhere::Run);
        assert!(!menu_item_enabled(id(Action::NewWindow), &state, true));
        assert_eq!(elsewhere(Action::NewTab), Elsewhere::Run);
        assert!(menu_item_enabled(id(Action::NewTab), &state, true));
        assert_eq!(elsewhere(Action::Close), Elsewhere::CloseKeyWindow);
        assert!(menu_item_enabled(id(Action::Close), &state, true));
        for action in [
            Action::CloseTab,
            Action::Split(SplitDir::Right),
            Action::NextPane,
            Action::ZoomPane,
            Action::ClearToStart,
            Action::Copy,
            Action::Paste,
            Action::ToggleFullScreen,
            Action::ToggleSidebar,
        ] {
            assert_eq!(elsewhere(action), Elsewhere::Ignore, "{action:?}");
            assert!(menu_item_enabled(id(action), &state, false), "{action:?}");
            assert!(!menu_item_enabled(id(action), &state, true), "{action:?}");
        }
    }

    #[test]
    fn font_size_shortcuts() {
        let mac = Platform::Mac;
        assert_eq!(lookup(mac, &ch("="), CMD), Some(Action::IncreaseFontSize));
        // 美式键盘上按 Cmd+Shift+= 得到的是 `+`
        assert_eq!(
            lookup(mac, &ch("+"), CMD_SHIFT),
            Some(Action::IncreaseFontSize)
        );
        assert_eq!(lookup(mac, &ch("-"), CMD), Some(Action::DecreaseFontSize));
        assert_eq!(lookup(mac, &ch("0"), CMD), Some(Action::ResetFontSize));
        for key in ["<", ","] {
            assert_eq!(
                lookup(mac, &ch(key), CMD_SHIFT),
                Some(Action::ReloadConfiguration)
            );
        }
        // 其他平台不占：Ctrl+- 是终端里的 ^_
        assert_eq!(lookup(Platform::Other, &ch("-"), CTRL), None);
        assert!(!runs_on(Action::ResetFontSize, true));
    }

    #[test]
    fn full_screen_uses_control_command_f() {
        let mods = CMD.union(CTRL);
        assert_eq!(
            lookup(Platform::Mac, &ch("f"), mods),
            Some(Action::ToggleFullScreen)
        );
        // Cmd+F 是查找。
        assert_eq!(lookup(Platform::Mac, &ch("f"), CMD), Some(Action::Find));
        let spec = menu_bar();
        let view = spec.menus.iter().find(|m| m.title == "View").unwrap();
        let key = view
            .items
            .iter()
            .find_map(|item| match item {
                MenuItemSpec::Command {
                    id,
                    shortcut: Some(key),
                    ..
                } if action(*id) == Some(Action::ToggleFullScreen) => Some(key),
                _ => None,
            })
            .expect("View menu has Toggle Full Screen");
        assert_eq!(
            (key.key.as_str(), key.command, key.control, key.shift),
            ("f", true, true, false)
        );
        assert!(!runs_on(Action::ToggleFullScreen, true));
    }

    /// 分屏的快捷键（splits.md §2）。⌘W 关 pane，Close Tab 不再占 ⌘W。
    #[test]
    fn split_shortcuts() {
        let mac = Platform::Mac;
        let arrow = |key| Key::Named(key);
        assert_eq!(
            lookup(mac, &ch("d"), CMD),
            Some(Action::Split(SplitDir::Right))
        );
        // 按住 Shift 时 logical key 可能是大写，也可能不是
        for d in ["d", "D"] {
            assert_eq!(
                lookup(mac, &ch(d), CMD_SHIFT),
                Some(Action::Split(SplitDir::Down))
            );
        }
        assert_eq!(mac_shortcut(Action::Split(SplitDir::Left)), None);
        assert_eq!(mac_shortcut(Action::Split(SplitDir::Up)), None);
        assert_eq!(lookup(mac, &ch("w"), CMD), Some(Action::Close));
        assert_eq!(mac_shortcut(Action::CloseTab), None);
        assert_eq!(lookup(mac, &ch("["), CMD), Some(Action::PrevPane));
        assert_eq!(lookup(mac, &ch("]"), CMD), Some(Action::NextPane));
        // ⌘⇧[ 还是切 tab
        assert_eq!(lookup(mac, &ch("["), CMD_SHIFT), Some(Action::PrevTab));
        for (key, dir) in [
            (NamedKey::ArrowLeft, Direction::Left),
            (NamedKey::ArrowRight, Direction::Right),
            (NamedKey::ArrowUp, Direction::Up),
            (NamedKey::ArrowDown, Direction::Down),
        ] {
            assert_eq!(
                lookup(mac, &arrow(key), CMD_ALT),
                Some(Action::FocusPane(dir))
            );
            assert_eq!(
                lookup(mac, &arrow(key), CMD_CTRL),
                Some(Action::MoveDivider(dir))
            );
            assert!(
                runs_on(Action::MoveDivider(dir), true),
                "one cell per repeat"
            );
        }
        // ⌘↑ 还是滚到顶
        assert_eq!(
            lookup(mac, &arrow(NamedKey::ArrowUp), CMD),
            Some(Action::ScrollToTop)
        );
        assert_eq!(lookup(mac, &ch("="), CMD_CTRL), Some(Action::EqualizePanes));
        assert_eq!(
            lookup(mac, &arrow(NamedKey::Enter), CMD_SHIFT),
            Some(Action::ZoomPane)
        );
        // 菜单上的 key equivalent：方向键、回车用 AppKit 的码位
        let key = |action| mac_shortcut(action).map(|k| k.key);
        assert_eq!(
            key(Action::FocusPane(Direction::Left)).as_deref(),
            Some("\u{F702}")
        );
        assert_eq!(
            key(Action::MoveDivider(Direction::Right)).as_deref(),
            Some("\u{F703}")
        );
        let down = mac_shortcut(Action::Split(SplitDir::Down)).unwrap();
        assert_eq!(
            (down.key.as_str(), down.command, down.shift),
            ("D", true, true)
        );
        // ⌘⇧↩ 也装到菜单上。AppKit 不比 Shift，⌘↩ 不被它吃掉靠 Swift 外壳的
        // SottyMainMenu 严格比较（MenuBar.swift、MenuBarTests.swift）。
        let zoom = mac_shortcut(Action::ZoomPane).unwrap();
        assert_eq!(
            (
                zoom.key.as_str(),
                zoom.command,
                zoom.shift,
                zoom.option,
                zoom.control
            ),
            ("\r", true, true, false, false)
        );
    }

    /// ⌃⌘S，在 View 菜单里紧跟 Toggle Full Screen；按住不重复（不然会一直开开关关）。
    #[test]
    fn toggle_sidebar_uses_control_command_s() {
        let mods = CMD.union(CTRL);
        assert_eq!(
            lookup(Platform::Mac, &ch("s"), mods),
            Some(Action::ToggleSidebar)
        );
        assert_eq!(lookup(Platform::Mac, &ch("s"), CMD), None);
        assert_eq!(lookup(Platform::Mac, &ch("s"), CTRL), None);
        let spec = menu_bar();
        let view = spec.menus.iter().find(|m| m.title == "View").unwrap();
        let actions: Vec<_> = view
            .items
            .iter()
            .filter_map(|item| match item {
                MenuItemSpec::Command { id, shortcut, .. } => Some((action(*id), shortcut)),
                MenuItemSpec::Separator
                | MenuItemSpec::TextEdit { .. }
                | MenuItemSpec::Submenu { .. } => None,
            })
            .collect();
        let at = actions
            .iter()
            .position(|(a, _)| *a == Some(Action::ToggleSidebar))
            .expect("View menu has Toggle Sidebar");
        assert_eq!(actions[at - 1].0, Some(Action::ToggleFullScreen));
        let key = actions[at].1.as_ref().unwrap();
        assert_eq!(
            (key.key.as_str(), key.command, key.control, key.shift),
            ("s", true, true, false)
        );
        assert!(!runs_on(Action::ToggleSidebar, true));
        // tab 在上方时：菜单项变灰，按键吃掉，不交给终端（菜单的 key equivalent 本来也会吃掉）
        let id = COMMANDS
            .iter()
            .position(|c| c.action == Action::ToggleSidebar)
            .unwrap() as CommandId;
        assert!(!menu_item_enabled(id, &Side(false), false));
        assert!(menu_item_enabled(id, &Side(true), false));
        assert_eq!(
            dispatch(Platform::Mac, &ch("s"), mods, false, &Side(false)),
            Dispatch::Swallow
        );
        assert_eq!(
            dispatch(Platform::Mac, &ch("s"), mods, false, &Side(true)),
            Dispatch::Run(Action::ToggleSidebar)
        );
    }

    /// 侧栏和全屏的菜单项写出按下去会怎样；其他项用表里的固定标题。
    #[test]
    fn sidebar_and_full_screen_titles_follow_the_state() {
        let id = |a| COMMANDS.iter().position(|c| c.action == a).unwrap() as CommandId;
        let title = |a, sidebar, full_screen| {
            menu_item_title(
                id(a),
                &Look {
                    sidebar,
                    full_screen,
                },
            )
        };
        assert_eq!(
            title(Action::ToggleSidebar, true, false),
            Some("Hide Sidebar")
        );
        assert_eq!(
            title(Action::ToggleSidebar, false, true),
            Some("Show Sidebar")
        );
        assert_eq!(
            title(Action::ToggleFullScreen, false, true),
            Some("Exit Full Screen")
        );
        assert_eq!(
            title(Action::ToggleFullScreen, true, false),
            Some("Enter Full Screen")
        );
        assert_eq!(title(Action::NewTab, true, true), None);
        assert_eq!(menu_item_title(CommandId::MAX, &Side(true)), None);
    }

    /// Mac 上带 Shift 的字母写成大写并且带上 SHIFT 位，反过来大写字母也一定带 SHIFT。AppKit 只认
    /// Shift 之后的字符（Cmd+Shift+D 的字符是 "D"），菜单匹配又不看 Shift：写成 "d" 加 Shift，
    /// 菜单项会被 Cmd+D 触发；写成 "D" 不带 Shift，Cmd+Shift+D 又会被 SottyMainMenu 当成只差
    /// Shift 藏起来（sotty-shell.md §10.3），快捷键都会悄悄失效。
    fn shifted_letter_is_consistent(key: &str, shift: bool) -> bool {
        let mut chars = key.chars();
        match (chars.next(), chars.next()) {
            (Some(c), None) if c.is_ascii_alphabetic() => c.is_ascii_uppercase() == shift,
            _ => true,
        }
    }

    #[test]
    fn mac_shifted_letters_are_uppercase_with_shift() {
        assert!(shifted_letter_is_consistent("D", true));
        assert!(shifted_letter_is_consistent("d", false));
        assert!(!shifted_letter_is_consistent("d", true));
        assert!(!shifted_letter_is_consistent("D", false));
        assert!(shifted_letter_is_consistent("{", true));
        assert!(shifted_letter_is_consistent("\r", true));
        for command in COMMANDS {
            for chord in command.mac {
                if let ChordKey::Char(key) = chord.key {
                    assert!(
                        shifted_letter_is_consistent(key, chord.mods.contains(Modifiers::SHIFT)),
                        "{:?}: {key:?} {:?}",
                        command.action,
                        chord.mods
                    );
                }
            }
        }
        let spec = menu_bar();
        let items = spec
            .menus
            .iter()
            .flat_map(|m| &m.items)
            .chain(&spec.app_items);
        for item in items {
            if let MenuItemSpec::Command {
                title,
                shortcut: Some(k),
                ..
            }
            | MenuItemSpec::TextEdit {
                title,
                shortcut: Some(k),
                ..
            } = item
            {
                assert!(
                    shifted_letter_is_consistent(&k.key, k.shift),
                    "{title}: {k:?}"
                );
            }
        }
    }

    /// 菜单项用 HIG 的 title-style（AGENTS.md），随状态变的标题也一样。
    #[test]
    fn titles_are_title_style() {
        for command in COMMANDS {
            assert_eq!(crate::test_util::title_style(command.title), Ok(()));
        }
        for id in 0..COMMANDS.len() as CommandId {
            for (sidebar, full_screen) in [(false, false), (true, true)] {
                let look = Look {
                    sidebar,
                    full_screen,
                };
                if let Some(title) = menu_item_title(id, &look) {
                    assert_eq!(crate::test_util::title_style(title), Ok(()));
                }
            }
        }
        for item in menu_bar().menus.iter().flat_map(|m| &m.items) {
            if let MenuItemSpec::TextEdit { title, .. } | MenuItemSpec::Submenu { title, .. } = item
            {
                assert_eq!(crate::test_util::title_style(title), Ok(()));
            }
        }
    }

    /// 菜单栏里每个子菜单只出现一次，命令表里归它的命令都在里面：中间夹着 separator_before
    /// 之类的项会把它拆成两个同名的子菜单。
    #[test]
    fn each_submenu_holds_all_its_commands() {
        let spec = menu_bar();
        let mut seen = Vec::new();
        for menu in &spec.menus {
            for item in &menu.items {
                let MenuItemSpec::Submenu { title, items } = item else {
                    continue;
                };
                assert!(!seen.contains(title), "{title} appears twice");
                seen.push(title.clone());
                let mut got: Vec<_> = items
                    .iter()
                    .map(|i| match i {
                        MenuItemSpec::Command { id, .. } => *id,
                        other => panic!("{title} holds {other:?}"),
                    })
                    .collect();
                got.sort_unstable();
                let want: Vec<_> = COMMANDS
                    .iter()
                    .enumerate()
                    .filter(|(_, c)| c.submenu == Some(title.as_str()))
                    .map(|(id, _)| id as CommandId)
                    .collect();
                assert_eq!(got, want, "{title}");
            }
        }
        assert!(seen.iter().any(|t| t == GROUP_TABS));
    }

    /// View 菜单里 Toggle Sidebar 后面是 Group Tabs 子菜单：三项，没有快捷键，子菜单只有一层。
    #[test]
    fn group_tabs_is_a_view_submenu() {
        let spec = menu_bar();
        let view = spec.menus.iter().find(|m| m.title == "View").unwrap();
        let at = view
            .items
            .iter()
            .position(|i| matches!(i, MenuItemSpec::Submenu { .. }))
            .expect("View menu has a submenu");
        assert!(matches!(
            &view.items[at - 1],
            MenuItemSpec::Command { id, .. } if action(*id) == Some(Action::ToggleSidebar)
        ));
        let MenuItemSpec::Submenu { title, items } = &view.items[at] else {
            unreachable!()
        };
        assert_eq!(title, GROUP_TABS);
        let got: Vec<_> = items
            .iter()
            .map(|i| match i {
                MenuItemSpec::Command {
                    id,
                    title,
                    shortcut: None,
                } => (action(*id), title.as_str()),
                other => panic!("{other:?}"),
            })
            .collect();
        assert_eq!(
            got,
            [
                (Some(Action::GroupTabs(GroupBy::None)), "None"),
                (Some(Action::GroupTabs(GroupBy::Status)), "By Status"),
                (Some(Action::GroupTabs(GroupBy::Folder)), "By Project"),
            ]
        );
        for by in [GroupBy::None, GroupBy::Status, GroupBy::Folder] {
            assert!(is_app(Action::GroupTabs(by)));
            assert_eq!(elsewhere(Action::GroupTabs(by)), Elsewhere::Run);
        }
    }
}
