//! 系统发起的退出：Dock 的 Quit、关机、注销、别的程序发来的 quit Apple event。这些都走
//! `-[NSApplication terminate:]`，不经过 Kelp 的菜单命令，所以要在这里问一下 app
//! （`docs/design/kelp-shell.md` §7）。
//!
//! winit 的 application delegate 没有实现 `applicationShouldTerminate:`，系统退出时直接退出，
//! 不会问。这里给 delegate 的类补上这个方法，不换掉 delegate 本身。方法返回
//! `NSTerminateLater`：AppKit 等 [`reply_to_terminate`] 的答复，等的时候 run loop 照常处理
//! 事件，app 可以在自己的事件处理里弹确认框。答复是退出时，AppKit 发出
//! `applicationWillTerminate:`（winit 由此调 `exiting`），然后直接结束进程，`run_app` 不会返回。

use std::cell::{Cell, RefCell};
use std::ffi::CString;
use std::rc::Rc;

use objc2::encode::{Encode, Encoding};
use objc2::runtime::{AnyClass, AnyObject, Imp, Sel};
use objc2::{MainThreadMarker, sel};
use objc2_app_kit::{NSApplication, NSApplicationTerminateReply};
use objc2_foundation::NSUInteger;

thread_local! {
    static ON_REQUEST: RefCell<Option<Rc<dyn Fn()>>> = RefCell::new(None);
    /// 返回过 `NSTerminateLater`、还没答复。
    static PENDING: Cell<bool> = const { Cell::new(false) };
    /// 已经补上方法的类。
    static HOOKED: Cell<*const AnyClass> = const { Cell::new(std::ptr::null()) };
}

/// 接管系统发起的退出。之后每次系统要退出，都会调一次 `on_request`，app 在里面安排确认
/// （通常是给自己的事件循环发一个事件），确认完调 [`reply_to_terminate`]。还没答复时
/// 再来一次退出请求，不会重复调 `on_request`。
///
/// 要在 winit 设好 application delegate 之后调用（`EventLoop` 建好之后）。再调一次会换掉
/// `on_request`。delegate 的类自己已经实现了 `applicationShouldTerminate:` 时返回 Err，
/// 不覆盖它。
pub fn handle_terminate_requests(on_request: impl Fn() + 'static) -> Result<(), String> {
    let mtm =
        MainThreadMarker::new().ok_or("handle_terminate_requests must run on the main thread")?;
    let app = NSApplication::sharedApplication(mtm);
    let delegate = app.delegate().ok_or("the application has no delegate")?;
    let object: &AnyObject = delegate.as_ref();
    let class: &AnyClass = object.class();
    let sel = sel!(applicationShouldTerminate:);
    match class.instance_method(sel) {
        Some(_) if std::ptr::eq(HOOKED.get(), class) => {}
        Some(_) => {
            return Err(format!(
                "{} already implements applicationShouldTerminate:",
                class.name().to_string_lossy()
            ));
        }
        None => {
            // `- (NSApplicationTerminateReply)applicationShouldTerminate:(NSApplication *)sender`
            let types = CString::new(format!(
                "{}{}{}{}",
                NSUInteger::ENCODING,
                Encoding::Object,
                Encoding::Sel,
                Encoding::Object
            ))
            .expect("type encodings have no NUL");
            // SAFETY: 签名和 `should_terminate` 一致，类型编码按它写。
            let added = unsafe {
                objc2::ffi::class_addMethod(
                    std::ptr::from_ref(class).cast_mut(),
                    sel,
                    should_terminate_imp(),
                    types.as_ptr(),
                )
            };
            if !added.as_bool() {
                return Err("could not add applicationShouldTerminate:".into());
            }
            // 重新设一次同一个 delegate：AppKit 可能在 setDelegate: 时缓存了 delegate 实现了
            // 哪些方法，加了方法之后让它重新看一遍。
            app.setDelegate(Some(&delegate));
            HOOKED.set(class);
        }
    }
    ON_REQUEST.with_borrow_mut(|f| *f = Some(Rc::new(on_request)));
    Ok(())
}

/// 答复系统的退出请求：`quit` 为 true 时 AppKit 接着退出进程，false 时取消（关机、注销也
/// 一起取消）。没有在等答复时什么都不做，返回 false。
pub fn reply_to_terminate(quit: bool) -> bool {
    let Some(mtm) = MainThreadMarker::new() else {
        return false;
    };
    if !PENDING.replace(false) {
        return false;
    }
    NSApplication::sharedApplication(mtm).replyToApplicationShouldTerminate(quit);
    true
}

/// 是否有系统的退出请求在等答复。
pub fn terminate_pending() -> bool {
    PENDING.get()
}

fn should_terminate_imp() -> Imp {
    // SAFETY: 函数指针之间的 transmute 是 objc2 文档里给 Imp 的用法；签名是
    // `- (NSApplicationTerminateReply)applicationShouldTerminate:(id)sender`。
    unsafe {
        std::mem::transmute::<
            extern "C-unwind" fn(&AnyObject, Sel, *mut AnyObject) -> NSUInteger,
            Imp,
        >(should_terminate)
    }
}

extern "C-unwind" fn should_terminate(
    _this: &AnyObject,
    _sel: Sel,
    _sender: *mut AnyObject,
) -> NSUInteger {
    let Some(on_request) = ON_REQUEST.with_borrow(Clone::clone) else {
        return NSApplicationTerminateReply::TerminateNow.0;
    };
    if !PENDING.replace(true) {
        on_request();
    }
    NSApplicationTerminateReply::TerminateLater.0
}
