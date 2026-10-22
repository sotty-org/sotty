//! 原生菜单栏：从 [`MenuBarSpec`] 生成 NSMenu，菜单项触发时调用 app 给的回调。
//!
//! 菜单项的 target 是一个自定义的 `KelpMenuTarget` 对象，命令编号放在 item 的 tag 里。
//! NSMenuItem 对 target 是弱引用，所以 [`MenuBar`] 要一直持有它。
//!
//! 菜单项是否可用由 target 的 `validateMenuItem:` 问 app，随状态变的标题（Hide/Show Sidebar）
//! 也在那里问、在那里换。注意：变灰的菜单项照样会吃掉
//! 它的 key equivalent（按键不会再到视图的 keyDown，`tests/macos_menu.rs` 有回归测试），
//! 所以"不可用时把按键交给终端"的命令不能装 key equivalent（`docs/design/kelp-shell.md` §10.3）。
//!
//! AppKit 匹配 key equivalent 时不看 Shift：菜单里装了 Cmd+Shift+Return，按 Cmd+Return 也会触发，
//! 而且排在前面的这一项会抢在正好是 Cmd+Return 的项前面。字母和符号靠字符本身区分（Cmd+Shift+T
//! 的字符是 "T"），出问题的是 Return、空格这些按不按 Shift 字符都一样的键。事件带 Function 位时
//! （方向键、PageUp）实测 AppKit 会比 Shift，但这里不依赖这一点。所以主菜单是 `KelpMainMenu`，
//! 匹配前把只差 Shift 的项暂时藏起来（见 [`shift_only_mismatch`]）。
//!
//! 正在输入框里打字时（比如就地改名），Cmd+C/V/X/A 要作用在输入框上，不能变成
//! 终端的复制粘贴：这时这几个快捷键改发标准的 `copy:` 等给 first responder（见
//! [`text_editing_action`]）。Undo、Redo（[`MenuItemSpec::TextEdit`]）只给输入框用：没在编辑
//! 文字时变灰，`KelpMainMenu` 匹配前把它们的 key equivalent 也藏起来，Cmd+Z 照常落到终端。
//! 反过来，编辑文字时 Command 加方向键（⌘↑ 移到开头等）是输入框自己的，菜单里的 Scroll to Top
//! 之类先藏起来（见 [`text_navigation_key`]）。

use objc2::ClassType;
use objc2::rc::Retained;
use objc2::runtime::{NSObject, Sel};
use objc2::{DefinedClass, MainThreadMarker, MainThreadOnly, define_class, msg_send, sel};
use objc2_app_kit::{
    NSApplication, NSEvent, NSEventModifierFlags, NSEventType, NSMenu, NSMenuItem, NSResponder,
    NSText,
};
use objc2_foundation::{NSObjectProtocol, NSString};

use crate::{CommandId, KeyEquivalent, MenuBarSpec, MenuItemSpec, MenuRole, TextAction};

pub(super) struct TargetIvars {
    on_command: Box<dyn Fn(CommandId, bool)>,
    is_enabled: Box<dyn Fn(CommandId) -> bool>,
    title: Box<dyn Fn(CommandId) -> Option<&'static str>>,
}

define_class!(
    // SAFETY: NSObject 没有子类化要求；MenuTarget 不实现 Drop。
    #[unsafe(super(NSObject))]
    #[thread_kind = MainThreadOnly]
    #[name = "KelpMenuTarget"]
    #[ivars = TargetIvars]
    pub(super) struct MenuTarget;

    impl MenuTarget {
        #[unsafe(method(performKelpCommand:))]
        fn perform_kelp_command(&self, sender: &NSMenuItem) {
            if let Some(action) = text_editing_action(self.mtm(), sender) {
                // SAFETY: action 是 NSText 实现的标准编辑方法，to 为空表示交给响应链。
                unsafe {
                    NSApplication::sharedApplication(self.mtm()).sendAction_to_from(
                        action,
                        None,
                        Some(sender),
                    )
                };
                return;
            }
            (self.ivars().on_command)(sender.tag() as CommandId, current_key_is_repeat(self.mtm()));
        }

        /// Undo、Redo：发给正在编辑文字的输入框。
        #[unsafe(method(performTextEdit:))]
        fn perform_text_edit(&self, sender: &NSMenuItem) {
            if let Some(responder) = editing_responder(self.mtm(), None) {
                // undo:、redo: 不是输入框（NSTextView）实现的，是响应链上面的窗口经 undo manager
                // 实现的（实测直接发给输入框会抛 unrecognized selector），所以从输入框开始沿响应链找。
                // SAFETY: 两个都是标准的 action 方法，参数是发起的菜单项。
                unsafe {
                    responder.tryToPerform_with(text_action_selector(sender.tag()), Some(sender))
                };
            }
        }

        /// AppKit 打开菜单、匹配 key equivalent 之前都会问；只问 target 是自己的那些项。
        /// 标题随状态变的项在这里换标题，菜单打开时显示的总是当前的。
        #[unsafe(method(validateMenuItem:))]
        fn validate_menu_item(&self, item: &NSMenuItem) -> bool {
            // 宏把方法体的值转成 BOOL，提前 return 的 bool 转不了，所以写成一个表达式。
            if item.action() == Some(sel!(performTextEdit:)) {
                text_edit_enabled(self.mtm(), item.tag())
            } else if text_editing_action(self.mtm(), item).is_some() {
                true
            } else {
                let id = item.tag() as CommandId;
                if let Some(title) = (self.ivars().title)(id)
                    && item.title().to_string() != title
                {
                    item.setTitle(&NSString::from_str(title));
                }
                (self.ivars().is_enabled)(id)
            }
        }
    }
);

define_class!(
    // SAFETY: NSMenu 允许子类化；只重写 performKeyEquivalent:，最后还是交给 super。
    // KelpMainMenu 不实现 Drop。
    #[unsafe(super(NSMenu))]
    #[thread_kind = MainThreadOnly]
    #[name = "KelpMainMenu"]
    struct MainMenu;

    impl MainMenu {
        /// NSApp 把带 Command 的按键交给主菜单时调用。只差 Shift 的项，以及没在编辑文字时的
        /// Undo、Redo，先去掉 key equivalent，super 匹配完再装回去：它们既不会触发，也不会
        /// 抢在严格匹配的项前面，变灰的 Undo 也不会吃掉 Cmd+Z。
        ///
        /// 菜单回调在 super 里面同步执行，所以回调里不能同步开模态（`runModal` 之类）：模态期间
        /// 藏起来的 key equivalent 一直装不回去，没在编辑文字时开的模态里，Undo、Redo 的快捷键
        /// 也就一直用不了。Kelp 的对话框都是不阻塞的 sheet。
        #[unsafe(method(performKeyEquivalent:))]
        fn perform_key_equivalent(&self, event: &NSEvent) -> bool {
            let _restore = hide_key_equivalents(self, event);
            // SAFETY: 调 NSMenu 自己的实现，参数原样传过去。
            let handled: bool = unsafe { msg_send![super(self), performKeyEquivalent: event] };
            handled
        }
    }
);

impl MainMenu {
    fn new(mtm: MainThreadMarker) -> Retained<Self> {
        let this = Self::alloc(mtm).set_ivars(());
        unsafe { msg_send![super(this), init] }
    }
}

/// 暂时清掉的 key equivalent，drop 时原样装回。super 里抛了 ObjC 异常时也会装回：方法是
/// `extern "C-unwind"`，异常穿过这一帧时照样 drop；AppKit 记下异常接着跑，快捷键不会一直丢着。
/// 修饰键没动过，只装回 key。
struct HiddenKeys(Vec<(Retained<NSMenuItem>, Retained<NSString>)>);

impl Drop for HiddenKeys {
    fn drop(&mut self) {
        for (item, key) in &self.0 {
            item.setKeyEquivalent(key);
        }
    }
}

/// 把各个菜单里这次不该匹配的项的 key equivalent 清掉：和 `event` 只差 Shift 的项；没在编辑
/// 文字时的 Undo、Redo；正在编辑文字时 Command 加方向键的项（[`text_navigation_key`]）。子菜单里的子菜单（Services）不是 Kelp 建的，不动。
fn hide_key_equivalents(menubar: &NSMenu, event: &NSEvent) -> HiddenKeys {
    let mut hidden = HiddenKeys(Vec::new());
    // 菜单里装的项都带 Command（见 `entry_item`），不带 Command 的按键（平时打字）不用看。
    let flags = event.modifierFlags();
    if event.r#type() != NSEventType::KeyDown || !flags.contains(NSEventModifierFlags::Command) {
        return hidden;
    }
    let Some(key) = event.charactersIgnoringModifiers() else {
        return hidden;
    };
    let key = key.to_string();
    let mtm = MainThreadMarker::from(menubar);
    let mut editing = None;
    let mut is_editing =
        || *editing.get_or_insert_with(|| editing_responder(mtm, Some(event)).is_some());
    for menu in menubar.itemArray().iter().filter_map(|top| top.submenu()) {
        for item in menu.itemArray().iter() {
            let item_key = item.keyEquivalent();
            if item.hasSubmenu() || item_key.length() == 0 {
                continue;
            }
            let hide = if item.action() == Some(sel!(performTextEdit:)) {
                !is_editing()
            } else if text_navigation_key(&item_key.to_string(), item.keyEquivalentModifierMask()) {
                is_editing()
            } else {
                shift_only_mismatch(
                    &item_key.to_string(),
                    item.keyEquivalentModifierMask(),
                    &key,
                    flags,
                )
            };
            if hide {
                item.setKeyEquivalent(&NSString::from_str(""));
                hidden.0.push((item, item_key));
            }
        }
    }
    hidden
}

/// 输入框自己用的 Command 加方向键（按 Shift 是连带选中）：⌘↑、⌘↓ 移到开头、结尾，⌘←、⌘→
/// 移到行首、行尾（NSStandardKeyBindingResponding）。正在编辑文字时这些项先藏起来，按键落到
/// 输入框，不会变成 Scroll to Top 之类、顺带提交改名。带 Option、Control 的（⌥⌘、⌃⌘ 方向键）
/// 输入框不用，照常执行命令（执行命令会提交改名）。
fn text_navigation_key(item_key: &str, item_mask: NSEventModifierFlags) -> bool {
    let arrow = matches!(item_key, "\u{F700}" | "\u{F701}" | "\u{F702}" | "\u{F703}");
    arrow
        && item_mask.contains(NSEventModifierFlags::Command)
        && !item_mask.intersects(NSEventModifierFlags::Option | NSEventModifierFlags::Control)
}

/// 菜单项的 key equivalent 和按键是不是只差 Shift：AppKit 会把这种当成匹配，Kelp 不要。
/// 键要逐字相等（AppKit 本来就这样比），Command、Option、Control 要相同；事件里的
/// Caps Lock、数字键盘、功能键这些位不算。
fn shift_only_mismatch(
    item_key: &str,
    item_mask: NSEventModifierFlags,
    event_key: &str,
    event_flags: NSEventModifierFlags,
) -> bool {
    let relevant = NSEventModifierFlags::Command
        | NSEventModifierFlags::Shift
        | NSEventModifierFlags::Option
        | NSEventModifierFlags::Control;
    !item_key.is_empty()
        && item_key == event_key
        && (item_mask & relevant) ^ (event_flags & relevant) == NSEventModifierFlags::Shift
}

impl MenuTarget {
    pub(super) fn new(
        mtm: MainThreadMarker,
        on_command: Box<dyn Fn(CommandId, bool)>,
        is_enabled: Box<dyn Fn(CommandId) -> bool>,
        title: Box<dyn Fn(CommandId) -> Option<&'static str>>,
    ) -> Retained<Self> {
        let this = Self::alloc(mtm).set_ivars(TargetIvars {
            on_command,
            is_enabled,
            title,
        });
        unsafe { msg_send![super(this), init] }
    }
}

/// 已安装的菜单栏。drop 之后菜单项还在，但点击不再有反应，所以 app 要一直持有它。
pub struct MenuBar {
    _target: Retained<MenuTarget>,
    _menu: Retained<MainMenu>,
}

impl MenuBar {
    /// 生成菜单并设为 `NSApp.mainMenu`。不在主线程上时返回 `None`。
    ///
    /// 回调的第二个参数表示触发它的是不是按住不放产生的自动重复。菜单的快捷键在自动重复时
    /// 也会触发，app 要按命令自己决定是否响应（按住 Cmd+W 不能把 tab 一个个全关掉）。
    ///
    /// `is_enabled` 回答某个命令现在可不可用，不可用的项变灰。AppKit 在主线程上同步调用它，
    /// 要快，不能阻塞。
    ///
    /// `title` 回答随状态变的标题（比如 Hide/Show Sidebar），`None` 就用 spec 里的标题。和
    /// `is_enabled` 一样在 `validateMenuItem:` 里同步调用。
    ///
    /// 要在 NSApplication 完成启动之后调用（winit 里就是 `resumed`），并且事件循环要关掉
    /// winit 自带的默认菜单（`with_default_menu(false)`），否则会被它覆盖。
    pub fn install(
        spec: &MenuBarSpec,
        on_command: impl Fn(CommandId, bool) + 'static,
        is_enabled: impl Fn(CommandId) -> bool + 'static,
        title: impl Fn(CommandId) -> Option<&'static str> + 'static,
    ) -> Option<Self> {
        let mtm = MainThreadMarker::new()?;
        let target = MenuTarget::new(
            mtm,
            Box::new(on_command),
            Box::new(is_enabled),
            Box::new(title),
        );
        let app = NSApplication::sharedApplication(mtm);

        let menubar = MainMenu::new(mtm);
        menubar.addItem(&submenu_item(mtm, &app_menu(mtm, &app, &target, spec)));
        for menu in &spec.menus {
            let ns_menu = NSMenu::initWithTitle(mtm.alloc(), &NSString::from_str(&menu.title));
            if menu.role == MenuRole::Window {
                ns_menu.addItem(&item(
                    mtm,
                    "Minimize",
                    Some(sel!(performMiniaturize:)),
                    "m",
                    cmd(),
                ));
                ns_menu.addItem(&item(mtm, "Zoom", Some(sel!(performZoom:)), "", empty()));
                ns_menu.addItem(&NSMenuItem::separatorItem(mtm));
            }
            for entry in &menu.items {
                ns_menu.addItem(&entry_item(mtm, &target, entry));
            }
            if menu.role == MenuRole::Window {
                ns_menu.addItem(&NSMenuItem::separatorItem(mtm));
                ns_menu.addItem(&item(
                    mtm,
                    "Bring All to Front",
                    Some(sel!(arrangeInFront:)),
                    "",
                    empty(),
                ));
                // 系统会在这个菜单末尾维护窗口列表。
                app.setWindowsMenu(Some(&ns_menu));
            }
            menubar.addItem(&submenu_item(mtm, &ns_menu));
        }

        app.setMainMenu(Some(&menubar));
        Some(Self {
            _target: target,
            _menu: menubar,
        })
    }
}

/// 正在编辑文字时（first responder 是 field editor 之类的 NSText），菜单项的快捷键如果是标准的
/// 编辑快捷键，返回该发给输入框的方法；否则 None，照常走 app 的命令。
fn text_editing_action(mtm: MainThreadMarker, item: &NSMenuItem) -> Option<Sel> {
    let action = standard_edit_action(
        &item.keyEquivalent().to_string(),
        item.keyEquivalentModifierMask(),
    )?;
    editing_responder(mtm, None).map(|_| action)
}

/// 正在编辑文字的输入框（first responder 是 NSText 时）。窗口取按键所在的窗口：`event`，没有就
/// 取 NSApp 正在派发的事件，再没有（用鼠标打开菜单时）就取 key 窗口。真实按键所在的就是 key
/// 窗口；按事件取，进程内测试用不显示的窗口也能走到。
fn editing_responder(
    mtm: MainThreadMarker,
    event: Option<&NSEvent>,
) -> Option<Retained<NSResponder>> {
    let app = NSApplication::sharedApplication(mtm);
    let window = event
        .and_then(|e| e.window(mtm))
        .or_else(|| app.currentEvent().and_then(|e| e.window(mtm)))
        .or_else(|| app.keyWindow())?;
    let responder = window.firstResponder()?;
    responder
        .isKindOfClass(NSText::class())
        .then_some(responder)
}

/// Undo、Redo 项现在能不能用：正在编辑文字，并且有可撤销（可重做）的操作。
fn text_edit_enabled(mtm: MainThreadMarker, tag: isize) -> bool {
    editing_responder(mtm, None)
        .and_then(|responder| responder.undoManager())
        .is_some_and(|undo| {
            if text_action_selector(tag) == sel!(redo:) {
                undo.canRedo()
            } else {
                undo.canUndo()
            }
        })
}

/// TextEdit 项的 tag 存的是 [`TextAction`]。
fn text_action_tag(action: TextAction) -> isize {
    match action {
        TextAction::Undo => 0,
        TextAction::Redo => 1,
    }
}

fn text_action_selector(tag: isize) -> Sel {
    if tag == text_action_tag(TextAction::Redo) {
        sel!(redo:)
    } else {
        sel!(undo:)
    }
}

/// Cmd+C/V/X/A 对应的标准编辑方法。只认只按了 Cmd 的。
fn standard_edit_action(key: &str, mask: NSEventModifierFlags) -> Option<Sel> {
    if mask != NSEventModifierFlags::Command {
        return None;
    }
    Some(match key {
        "c" => sel!(copy:),
        "v" => sel!(paste:),
        "x" => sel!(cut:),
        "a" => sel!(selectAll:),
        _ => return None,
    })
}

/// 正在派发的事件是不是按键的自动重复。用鼠标点菜单时当前事件不是按键，`isARepeat`
/// 只能对按键事件调用（否则 AppKit 抛异常），所以先看类型。
fn current_key_is_repeat(mtm: MainThreadMarker) -> bool {
    NSApplication::sharedApplication(mtm)
        .currentEvent()
        .is_some_and(|event| event.r#type() == NSEventType::KeyDown && event.isARepeat())
}

fn app_menu(
    mtm: MainThreadMarker,
    app: &NSApplication,
    target: &MenuTarget,
    spec: &MenuBarSpec,
) -> Retained<NSMenu> {
    let name = &spec.app_name;
    let menu = NSMenu::initWithTitle(mtm.alloc(), &NSString::from_str(name));
    let about = format!("About {name}");
    menu.addItem(&item(
        mtm,
        &about,
        Some(sel!(orderFrontStandardAboutPanel:)),
        "",
        empty(),
    ));
    menu.addItem(&NSMenuItem::separatorItem(mtm));
    if !spec.app_items.is_empty() {
        for entry in &spec.app_items {
            menu.addItem(&entry_item(mtm, target, entry));
        }
        menu.addItem(&NSMenuItem::separatorItem(mtm));
    }

    let services = NSMenu::initWithTitle(mtm.alloc(), &NSString::from_str("Services"));
    let services_item = item(mtm, "Services", None, "", empty());
    services_item.setSubmenu(Some(&services));
    app.setServicesMenu(Some(&services));
    menu.addItem(&services_item);
    menu.addItem(&NSMenuItem::separatorItem(mtm));

    let hide = format!("Hide {name}");
    menu.addItem(&item(mtm, &hide, Some(sel!(hide:)), "h", cmd()));
    let others = NSEventModifierFlags::Command | NSEventModifierFlags::Option;
    menu.addItem(&item(
        mtm,
        "Hide Others",
        Some(sel!(hideOtherApplications:)),
        "h",
        others,
    ));
    menu.addItem(&item(
        mtm,
        "Show All",
        Some(sel!(unhideAllApplications:)),
        "",
        empty(),
    ));
    menu.addItem(&NSMenuItem::separatorItem(mtm));

    let (quit_id, quit_key) = &spec.quit;
    let quit = MenuItemSpec::Command {
        id: *quit_id,
        title: format!("Quit {name}"),
        shortcut: quit_key.clone(),
    };
    menu.addItem(&entry_item(mtm, target, &quit));
    menu
}

pub(super) fn entry_item(
    mtm: MainThreadMarker,
    target: &MenuTarget,
    entry: &MenuItemSpec,
) -> Retained<NSMenuItem> {
    match entry {
        MenuItemSpec::Separator => NSMenuItem::separatorItem(mtm),
        MenuItemSpec::Command {
            id,
            title,
            shortcut,
        } => {
            // 只把带 Command 的组合交给系统匹配。实测给 Shift+PageUp 设了 key equivalent 之后，
            // 不带 Shift 的 PageUp 也会被菜单吃掉，终端里的 less、vim 就收不到翻页键了
            // （tests/macos_menu.rs）。不带 Command 的快捷键由 app 自己在按键处理里匹配。
            let (key, mask) = match shortcut {
                Some(k) if k.command => (k.key.as_str(), modifier_mask(k)),
                _ => ("", empty()),
            };
            let ns_item = item(mtm, title, Some(sel!(performKelpCommand:)), key, mask);
            ns_item.setTag(*id as isize);
            // SAFETY: target 由 MenuBar 持有，活得比菜单项的使用期长。
            unsafe { ns_item.setTarget(Some(target)) };
            ns_item
        }
        MenuItemSpec::TextEdit {
            title,
            action,
            shortcut,
        } => {
            let (key, mask) = match shortcut {
                Some(k) if k.command => (k.key.as_str(), modifier_mask(k)),
                _ => ("", empty()),
            };
            let ns_item = item(mtm, title, Some(sel!(performTextEdit:)), key, mask);
            ns_item.setTag(text_action_tag(*action));
            // SAFETY: 同上。
            unsafe { ns_item.setTarget(Some(target)) };
            ns_item
        }
    }
}

fn item(
    mtm: MainThreadMarker,
    title: &str,
    action: Option<Sel>,
    key: &str,
    mask: NSEventModifierFlags,
) -> Retained<NSMenuItem> {
    // SAFETY: action 要么为空，要么是响应链上（NSApp、窗口或 MenuTarget）存在的方法。
    let ns_item = unsafe {
        NSMenuItem::initWithTitle_action_keyEquivalent(
            mtm.alloc(),
            &NSString::from_str(title),
            action,
            &NSString::from_str(key),
        )
    };
    if !key.is_empty() {
        ns_item.setKeyEquivalentModifierMask(mask);
    }
    ns_item
}

fn submenu_item(mtm: MainThreadMarker, menu: &NSMenu) -> Retained<NSMenuItem> {
    let ns_item = item(mtm, "", None, "", empty());
    ns_item.setSubmenu(Some(menu));
    ns_item
}

fn modifier_mask(key: &KeyEquivalent) -> NSEventModifierFlags {
    let mut mask = empty();
    if key.command {
        mask |= NSEventModifierFlags::Command;
    }
    if key.shift {
        mask |= NSEventModifierFlags::Shift;
    }
    if key.option {
        mask |= NSEventModifierFlags::Option;
    }
    if key.control {
        mask |= NSEventModifierFlags::Control;
    }
    mask
}

fn cmd() -> NSEventModifierFlags {
    NSEventModifierFlags::Command
}

fn empty() -> NSEventModifierFlags {
    NSEventModifierFlags::empty()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn command_arrows_belong_to_text_fields() {
        let cmd = NSEventModifierFlags::Command;
        let up = "\u{F700}";
        assert!(text_navigation_key(up, cmd));
        assert!(text_navigation_key(
            "\u{F703}",
            cmd | NSEventModifierFlags::Shift
        ));
        assert!(!text_navigation_key(up, cmd | NSEventModifierFlags::Option));
        assert!(!text_navigation_key(
            up,
            cmd | NSEventModifierFlags::Control
        ));
        assert!(!text_navigation_key(up, NSEventModifierFlags::Shift));
        assert!(!text_navigation_key("\t", cmd));
    }

    #[test]
    fn only_a_shift_difference_is_a_mismatch() {
        let cmd = NSEventModifierFlags::Command;
        let shift = NSEventModifierFlags::Shift;
        let ret = "\r";
        assert!(shift_only_mismatch(ret, cmd | shift, ret, cmd));
        assert!(shift_only_mismatch(ret, cmd, ret, cmd | shift));
        assert!(!shift_only_mismatch(ret, cmd | shift, ret, cmd | shift));
        // 方向键的事件带 NumericPad 和 Function 位，Caps Lock 也可能开着，这些不算。
        let pad = NSEventModifierFlags::NumericPad
            | NSEventModifierFlags::Function
            | NSEventModifierFlags::CapsLock;
        assert!(!shift_only_mismatch("\u{F702}", cmd, "\u{F702}", cmd | pad));
        assert!(shift_only_mismatch(
            "\u{F702}",
            cmd | shift,
            "\u{F702}",
            cmd | pad
        ));
        // 差的不只是 Shift，或者键不同，都轮不到这里管（AppKit 自己就不会匹配）。
        let opt = NSEventModifierFlags::Option;
        assert!(!shift_only_mismatch("k", cmd | opt | shift, "k", cmd));
        assert!(!shift_only_mismatch("D", cmd | shift, "d", cmd));
        assert!(!shift_only_mismatch("", cmd | shift, "", cmd));
    }

    #[test]
    fn standard_edit_shortcuts() {
        let cmd = NSEventModifierFlags::Command;
        assert_eq!(standard_edit_action("v", cmd), Some(sel!(paste:)));
        assert_eq!(standard_edit_action("a", cmd), Some(sel!(selectAll:)));
        assert_eq!(standard_edit_action("t", cmd), None);
        // Cmd+Shift+V 之类不是标准编辑快捷键。
        assert_eq!(
            standard_edit_action("v", cmd | NSEventModifierFlags::Shift),
            None
        );
    }
}
