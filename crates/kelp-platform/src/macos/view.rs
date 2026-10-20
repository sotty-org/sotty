//! 给 winit 的 NSView 补上 Services 和最低限度的无障碍（UI 调研 §5.2、§6 第 1 项）。
//!
//! winit 的视图类（`WinitView`）实现了 `NSTextInputClient`，但没有 Services 发送选区，也没有
//! 无障碍。这里不改 winit 的类，而是在运行时给它建一个子类 `KelpWinitView`，只加方法，
//! 然后把这一个视图实例的类换成子类（`object_setClass`，KVO 用的就是这个办法）。
//! 子类继承 winit 的全部方法和实例变量布局，输入法相关的方法一个都不覆盖。

use std::cell::RefCell;
use std::collections::HashMap;
use std::ffi::c_void;
use std::ptr::NonNull;
use std::rc::Rc;
use std::sync::OnceLock;

use objc2::rc::Retained;
use objc2::runtime::{AnyClass, AnyObject, Bool, ClassBuilder, Sel};
use objc2::{MainThreadMarker, msg_send, sel};
use objc2_app_kit::{
    NSAccessibilityTextAreaRole, NSApplication, NSPasteboard, NSPasteboardType,
    NSPasteboardTypeString,
};
use objc2_foundation::{NSArray, NSString};

/// 视图要对外暴露的内容。由 app 实现，通常是锁内核读一下当前屏幕。
pub trait ViewContent {
    /// 视口里的可见文本，按行用 `\n` 连接。无障碍的 value 用它。
    fn visible_text(&self) -> String;
    /// 当前选区的文本。Services 发送选区和无障碍的 selected text 用它。
    fn selection_text(&self) -> Option<String>;
}

thread_local! {
    /// 视图指针 → 内容。只在主线程上访问。
    static CONTENT: RefCell<HashMap<usize, Rc<dyn ViewContent>>> = RefCell::new(HashMap::new());
}

/// 子类按 winit 的视图类缓存，同一个进程里只注册一次。
static SUBCLASS: OnceLock<(usize, &'static AnyClass)> = OnceLock::new();

/// 扩展一个 winit 视图。`ns_view` 来自 `raw-window-handle` 的 `AppKitWindowHandle::ns_view`。
///
/// 返回错误的情况：不在主线程上，或者视图的类和第一次扩展时不是同一个。
///
/// # Safety
///
/// `ns_view` 必须指向一个活着的 NSView，并且在视图销毁前调用 [`forget_view`]。
pub unsafe fn extend_view(
    ns_view: NonNull<c_void>,
    content: Rc<dyn ViewContent>,
) -> Result<(), String> {
    let mtm = MainThreadMarker::new().ok_or("extend_view must run on the main thread")?;
    // SAFETY: 调用方保证这是一个活着的 NSView。
    let view: &AnyObject = unsafe { ns_view.cast().as_ref() };
    let class = view.class();
    let subclass = subclass_for(class)?;
    if !std::ptr::eq(class, subclass) {
        // SAFETY: 子类只加方法、不加实例变量，实例大小和布局与原类相同。
        unsafe { AnyObject::set_class(view, subclass) };
    }
    CONTENT.with(|c| c.borrow_mut().insert(ns_view.as_ptr() as usize, content));

    // 告诉系统 Kelp 能发送纯文本，Services 菜单才会列出文本类服务。
    let app = NSApplication::sharedApplication(mtm);
    let send_types = NSArray::from_slice(&[unsafe { NSPasteboardTypeString }]);
    let return_types: Retained<NSArray<NSPasteboardType>> = NSArray::new();
    app.registerServicesMenuSendTypes_returnTypes(&send_types, &return_types);
    Ok(())
}

/// 视图销毁前调用，释放 [`extend_view`] 登记的内容。
pub fn forget_view(ns_view: NonNull<c_void>) {
    CONTENT.with(|c| c.borrow_mut().remove(&(ns_view.as_ptr() as usize)));
}

fn subclass_for(class: &'static AnyClass) -> Result<&'static AnyClass, String> {
    let (base, subclass) =
        *SUBCLASS.get_or_init(|| (class as *const _ as usize, register_subclass(class)));
    if std::ptr::eq(class, subclass) || base == class as *const _ as usize {
        Ok(subclass)
    } else {
        Err(format!(
            "view class {} differs from the one first extended",
            class.name().to_string_lossy()
        ))
    }
}

fn register_subclass(superclass: &'static AnyClass) -> &'static AnyClass {
    let mut builder =
        ClassBuilder::new(c"KelpWinitView", superclass).expect("KelpWinitView registered twice");
    // SAFETY: 每个函数的参数和返回类型都和对应 selector 的 Objective-C 签名一致；
    // 覆盖已有方法时 objc2 在 debug 构建下会校验编码。
    unsafe {
        builder.add_method(
            sel!(validRequestorForSendType:returnType:),
            valid_requestor as extern "C-unwind" fn(_, _, _, _) -> _,
        );
        builder.add_method(
            sel!(writeSelectionToPasteboard:types:),
            write_selection as extern "C-unwind" fn(_, _, _, _) -> _,
        );
        builder.add_method(
            sel!(isAccessibilityElement),
            is_element as extern "C-unwind" fn(_, _) -> _,
        );
        builder.add_method(
            sel!(accessibilityRole),
            role as extern "C-unwind" fn(_, _) -> _,
        );
        builder.add_method(
            sel!(accessibilityValue),
            value as extern "C-unwind" fn(_, _) -> _,
        );
        builder.add_method(
            sel!(accessibilitySelectedText),
            selected_text as extern "C-unwind" fn(_, _) -> _,
        );
    }
    builder.register()
}

fn with_content<R>(this: &AnyObject, f: impl FnOnce(&dyn ViewContent) -> R) -> Option<R> {
    let key = this as *const AnyObject as usize;
    let content = CONTENT.with(|c| c.borrow().get(&key).cloned())?;
    Some(f(&*content))
}

fn superclass() -> &'static AnyClass {
    let (_, subclass) = SUBCLASS.get().expect("subclass registered before use");
    subclass
        .superclass()
        .expect("KelpWinitView has a superclass")
}

/// 有选区并且要的是纯文本时，由视图自己当 Services 的发送方；否则交给父类（沿响应链往上）。
extern "C-unwind" fn valid_requestor(
    this: &AnyObject,
    _sel: Sel,
    send_type: Option<&NSString>,
    return_type: Option<&NSString>,
) -> *mut AnyObject {
    let wants_text = send_type.is_some_and(|t| t == unsafe { NSPasteboardTypeString });
    let has_selection = with_content(this, |c| c.selection_text().is_some()).unwrap_or(false);
    if wants_text && return_type.is_none() && has_selection {
        return this as *const AnyObject as *mut AnyObject;
    }
    unsafe {
        msg_send![super(this, superclass()), validRequestorForSendType: send_type, returnType: return_type]
    }
}

extern "C-unwind" fn write_selection(
    this: &AnyObject,
    _sel: Sel,
    pasteboard: &NSPasteboard,
    _types: &NSArray<NSPasteboardType>,
) -> Bool {
    let Some(Some(text)) = with_content(this, |c| c.selection_text()) else {
        return Bool::NO;
    };
    pasteboard.clearContents();
    let ok = pasteboard.setString_forType(&NSString::from_str(&text), unsafe {
        NSPasteboardTypeString
    });
    Bool::new(ok)
}

extern "C-unwind" fn is_element(_this: &AnyObject, _sel: Sel) -> Bool {
    Bool::YES
}

extern "C-unwind" fn role(_this: &AnyObject, _sel: Sel) -> *mut AnyObject {
    let role: &NSString = unsafe { NSAccessibilityTextAreaRole };
    role as *const NSString as *mut AnyObject
}

extern "C-unwind" fn value(this: &AnyObject, _sel: Sel) -> *mut AnyObject {
    let text = with_content(this, |c| c.visible_text()).unwrap_or_default();
    Retained::autorelease_return(NSString::from_str(&text)).cast()
}

extern "C-unwind" fn selected_text(this: &AnyObject, _sel: Sel) -> *mut AnyObject {
    match with_content(this, |c| c.selection_text()).flatten() {
        Some(text) => Retained::autorelease_return(NSString::from_str(&text)).cast(),
        None => std::ptr::null_mut(),
    }
}

/// 让系统输入法丢掉正在组的字（候选窗随之消失），不提交。winit 的 `set_ime_allowed(false)`
/// 只清掉它自己记录的 marked text，不通知输入法，组字还会在下一个按键时接着进行。
///
/// # Safety
///
/// `ns_view` 必须指向一个活着的 NSView。
pub unsafe fn discard_marked_text(ns_view: NonNull<c_void>) {
    if MainThreadMarker::new().is_none() {
        return;
    }
    // SAFETY: 调用方保证这是一个活着的 NSView。
    let view: &objc2_app_kit::NSView = unsafe { ns_view.cast().as_ref() };
    if let Some(context) = view.inputContext() {
        context.discardMarkedText();
    }
}

/// 设置（`Some`）或清掉（`None`）view 的原生 tooltip。app 在指针移到、移出 tab 栏上的
/// 标记时调用；AppKit 负责悬停延迟和显示位置。
///
/// # Safety
///
/// `ns_view` 必须指向一个活着的 NSView。
pub unsafe fn set_tooltip(ns_view: NonNull<c_void>, text: Option<&str>) {
    if MainThreadMarker::new().is_none() {
        return;
    }
    // SAFETY: 调用方保证这是一个活着的 NSView。
    let view: &objc2_app_kit::NSView = unsafe { ns_view.cast().as_ref() };
    let text = text.map(objc2_foundation::NSString::from_str);
    view.setToolTip(text.as_deref());
}
