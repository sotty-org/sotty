//! 右键菜单：在 view 上弹出一个 NSMenu。
//!
//! 弹出菜单会转一个嵌套的 run loop，直到用户选完。所以不在调用方（winit 的事件回调）里同步
//! 弹，而是推到这一轮事件处理之后：`performSelector:withObject:afterDelay:0` 在下一次 run loop
//! 迭代时调用。菜单项触发时照常调 `on_command`，app 在回调里只发一个事件给自己，不在回调里
//! 直接改状态（`docs/design/kelp-shell.md` §6 的 run loop 规则：弹菜单时不能持有内核锁）。

use std::cell::RefCell;
use std::ffi::c_void;
use std::ptr::NonNull;

use objc2::rc::Retained;
use objc2::runtime::NSObject;
use objc2::{DefinedClass, MainThreadMarker, MainThreadOnly, define_class, msg_send, sel};
use objc2_app_kit::{NSMenu, NSView};
use objc2_foundation::{NSObjectNSDelayedPerforming, NSPoint, NSString};

use super::menu::{MenuTarget, entry_item};
use crate::{CommandId, MenuItemSpec};

struct DeferredIvars {
    run: RefCell<Option<Box<dyn FnOnce()>>>,
}

define_class!(
    // SAFETY: NSObject 没有子类化要求；Deferred 不实现 Drop。
    #[unsafe(super(NSObject))]
    #[thread_kind = MainThreadOnly]
    #[name = "KelpDeferred"]
    #[ivars = DeferredIvars]
    struct Deferred;

    impl Deferred {
        #[unsafe(method(runKelpDeferred))]
        fn run_kelp_deferred(&self) {
            if let Some(f) = self.ivars().run.borrow_mut().take() {
                f();
            }
        }
    }
);

/// 下一次 run loop 迭代时在主线程上调用 `f`（default mode）。
fn later(mtm: MainThreadMarker, f: impl FnOnce() + 'static) {
    let this = Deferred::alloc(mtm).set_ivars(DeferredIvars {
        run: RefCell::new(Some(Box::new(f))),
    });
    let this: Retained<Deferred> = unsafe { msg_send![super(this), init] };
    // SAFETY: selector 是 Deferred 自己实现的、不带参数的方法；performSelector 持有接收者直到调用。
    unsafe { this.performSelector_withObject_afterDelay(sel!(runKelpDeferred), None, 0.0) };
}

thread_local! {
    /// 最近一次弹出的菜单和它的 target。NSMenuItem 对 target 是弱引用，菜单项的动作可能在
    /// 菜单关掉之后才发出，所以留到下一次弹出时再放掉。
    static LAST: RefCell<Option<(Retained<MenuTarget>, Retained<NSMenu>)>> =
        const { RefCell::new(None) };
}

/// 在 view 的 `(x, y)`（逻辑 pt，左上角为原点、y 向下）弹出右键菜单，推到这一轮事件处理之后
/// 再弹。`items` 里的命令触发时调用 `on_command`；`is_enabled` 决定哪些项变灰。不在主线程上
/// 时什么也不做。
///
/// # Safety
///
/// `ns_view` 必须指向一个活着的 NSView，并且在这一轮事件处理结束时仍然活着。
pub unsafe fn pop_up_menu(
    ns_view: NonNull<c_void>,
    items: &[MenuItemSpec],
    at: (f64, f64),
    on_command: impl Fn(CommandId) + 'static,
    is_enabled: impl Fn(CommandId) -> bool + 'static,
) {
    let Some(mtm) = MainThreadMarker::new() else {
        return;
    };
    // SAFETY: 调用方保证这是一个活着的 NSView。
    let view: Retained<NSView> =
        unsafe { Retained::retain(ns_view.cast::<NSView>().as_ptr()) }.expect("non-null view");
    let target = MenuTarget::new(
        mtm,
        Box::new(move |id, _repeat| on_command(id)),
        Box::new(is_enabled),
        // 右键菜单每次现建，标题建的时候就是当前的。
        Box::new(|_| None),
    );
    let menu = NSMenu::initWithTitle(mtm.alloc(), &NSString::from_str(""));
    for item in items {
        menu.addItem(&entry_item(mtm, &target, item));
    }
    later(mtm, move || {
        if view.window().is_none() {
            return;
        }
        let y = if view.isFlipped() {
            at.1
        } else {
            view.bounds().size.height - at.1
        };
        LAST.with(|last| *last.borrow_mut() = Some((target, menu.clone())));
        menu.popUpMenuPositioningItem_atLocation_inView(None, NSPoint::new(at.0, y), Some(&view));
    });
}
