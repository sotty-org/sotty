//! 原生菜单栏：从 [`MenuBarSpec`] 生成 NSMenu，菜单项触发时调用 app 给的回调。
//!
//! 菜单项的 target 是一个自定义的 `KelpMenuTarget` 对象，命令编号放在 item 的 tag 里。
//! NSMenuItem 对 target 是弱引用，所以 [`MenuBar`] 要一直持有它。
//!
//! 菜单项是否可用由 target 的 `validateMenuItem:` 问 app。注意：变灰的菜单项照样会吃掉
//! 它的 key equivalent（按键不会再到视图的 keyDown，`tests/macos_menu.rs` 有回归测试），
//! 所以"不可用时把按键交给终端"的命令不能装 key equivalent（`docs/design/kelp-shell.md` §10.3）。
//!
//! 正在输入框里打字时（比如 Rename tab 的 sheet），Cmd+C/V/X/A 要作用在输入框上，不能变成
//! 终端的复制粘贴：这时这几个快捷键改发标准的 `copy:` 等给 first responder（见
//! [`text_editing_action`]）。

use objc2::ClassType;
use objc2::rc::Retained;
use objc2::runtime::{NSObject, Sel};
use objc2::{DefinedClass, MainThreadMarker, MainThreadOnly, define_class, msg_send, sel};
use objc2_app_kit::{NSApplication, NSEventModifierFlags, NSEventType, NSMenu, NSMenuItem, NSText};
use objc2_foundation::{NSObjectProtocol, NSString};

use crate::menu::{CommandId, KeyEquivalent, MenuBarSpec, MenuItemSpec, MenuRole};

pub(super) struct TargetIvars {
    on_command: Box<dyn Fn(CommandId, bool)>,
    is_enabled: Box<dyn Fn(CommandId) -> bool>,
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

        /// AppKit 打开菜单、匹配 key equivalent 之前都会问；只问 target 是自己的那些项。
        #[unsafe(method(validateMenuItem:))]
        fn validate_menu_item(&self, item: &NSMenuItem) -> bool {
            text_editing_action(self.mtm(), item).is_some()
                || (self.ivars().is_enabled)(item.tag() as CommandId)
        }
    }
);

impl MenuTarget {
    pub(super) fn new(
        mtm: MainThreadMarker,
        on_command: Box<dyn Fn(CommandId, bool)>,
        is_enabled: Box<dyn Fn(CommandId) -> bool>,
    ) -> Retained<Self> {
        let this = Self::alloc(mtm).set_ivars(TargetIvars {
            on_command,
            is_enabled,
        });
        unsafe { msg_send![super(this), init] }
    }
}

/// 已安装的菜单栏。drop 之后菜单项还在，但点击不再有反应，所以 app 要一直持有它。
pub struct MenuBar {
    _target: Retained<MenuTarget>,
    _menu: Retained<NSMenu>,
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
    /// 要在 NSApplication 完成启动之后调用（winit 里就是 `resumed`），并且事件循环要关掉
    /// winit 自带的默认菜单（`with_default_menu(false)`），否则会被它覆盖。
    pub fn install(
        spec: &MenuBarSpec,
        on_command: impl Fn(CommandId, bool) + 'static,
        is_enabled: impl Fn(CommandId) -> bool + 'static,
    ) -> Option<Self> {
        let mtm = MainThreadMarker::new()?;
        let target = MenuTarget::new(mtm, Box::new(on_command), Box::new(is_enabled));
        let app = NSApplication::sharedApplication(mtm);

        let menubar = NSMenu::new(mtm);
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
                    "Bring all to front",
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

/// key 窗口里正在编辑文字（first responder 是 field editor 之类的 NSText）时，菜单项的快捷键
/// 如果是标准的编辑快捷键，返回该发给输入框的方法；否则 None，照常走 app 的命令。
fn text_editing_action(mtm: MainThreadMarker, item: &NSMenuItem) -> Option<Sel> {
    let action = standard_edit_action(
        &item.keyEquivalent().to_string(),
        item.keyEquivalentModifierMask(),
    )?;
    let responder = NSApplication::sharedApplication(mtm)
        .keyWindow()?
        .firstResponder()?;
    responder.isKindOfClass(NSText::class()).then_some(action)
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
        "Hide others",
        Some(sel!(hideOtherApplications:)),
        "h",
        others,
    ));
    menu.addItem(&item(
        mtm,
        "Show all",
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
