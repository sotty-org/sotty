//! 设置窗口：界面用 SwiftUI 写（`swift/Settings.swift`），这里是 Rust 一侧的接口。
//!
//! 两边只交换 JSON 字符串，走手写的 C ABI（Swift 的 `@_cdecl`），不用生成绑定的工具：
//! - Rust → Swift：[`open`] 把参数编成 JSON 交过去；
//! - Swift → Rust：按钮之类的事件编成 JSON，经回调交给 [`open`] 时给的 `on_event`。
//!
//! 字符串都由调用方拥有，只在那一次调用里有效，对方要用就自己拷一份，谁也不释放对方的内存。
//! 全部在主线程上调（AppKit 的要求）。不是 macOS 时 [`open`] 什么都不做，返回 false。

#[cfg(target_os = "macos")]
mod macos {
    use std::cell::RefCell;
    use std::ffi::{CStr, CString, c_char, c_int};

    type Callback = extern "C" fn(json: *const c_char);
    type Handler = Box<dyn FnMut(&str)>;

    unsafe extern "C" {
        fn kelp_settings_open(json: *const c_char, callback: Callback, show: bool);
        #[cfg(kelp_settings_test_hooks)]
        fn kelp_settings_test_open_settings_file(width: *mut f64, height: *mut f64) -> bool;
        fn pthread_main_np() -> c_int;
    }

    thread_local! {
        /// 窗口事件交给谁。窗口一直在（关了只是隐藏），每次 `open` 换成新的。
        static HANDLER: RefCell<Option<Handler>> = const { RefCell::new(None) };
    }

    /// Swift 调进来。`json` 只在这次调用里有效，交给处理函数的是借来的 &str。
    extern "C" fn on_event(json: *const c_char) {
        // SAFETY: Swift 给的是 withCString 的指针，NUL 结尾，回调期间有效。
        let json = unsafe { CStr::from_ptr(json) }.to_string_lossy();
        // 先取出来再调：处理函数里再调 `open` 时不会重复借用。
        let Some(mut handler) = HANDLER.with(|h| h.borrow_mut().take()) else {
            return;
        };
        handler(&json);
        HANDLER.with(|h| {
            h.borrow_mut().get_or_insert(handler);
        });
    }

    pub fn open(json: &str, show: bool, handler: Handler) -> bool {
        // SAFETY: 没有参数，只读线程状态。
        assert!(
            unsafe { pthread_main_np() } != 0,
            "the settings window must be opened on the main thread"
        );
        let Ok(json) = CString::new(json) else {
            return false;
        };
        HANDLER.with(|h| *h.borrow_mut() = Some(handler));
        // SAFETY: 在主线程上；json 在调用期间有效，Swift 在返回前拷走。
        unsafe { kelp_settings_open(json.as_ptr(), on_event, show) };
        true
    }

    #[cfg(kelp_settings_test_hooks)]
    pub fn open_settings_file_for_test() -> Option<(f64, f64)> {
        let (mut width, mut height) = (0.0, 0.0);
        // SAFETY: 窗口只能经 `open` 在主线程上建，没建时 Swift 返回 false；指针在调用期间有效。
        let done = unsafe { kelp_settings_test_open_settings_file(&mut width, &mut height) };
        done.then_some((width, height))
    }
}

/// 打开设置窗口（已经开着时带到前面）。`json` 是给界面的参数，`on_event` 收界面发回的
/// 事件（JSON）。必须在主线程上调。不是 macOS 时什么都不做，返回 false。
pub fn open(json: &str, on_event: impl FnMut(&str) + 'static) -> bool {
    #[cfg(target_os = "macos")]
    {
        macos::open(json, true, Box::new(on_event))
    }
    #[cfg(not(target_os = "macos"))]
    {
        let _ = (json, on_event);
        false
    }
}

/// 测试和测量用：同 [`open`]，但只建好窗口、不显示，不抢焦点。
#[doc(hidden)]
pub fn prepare_hidden(json: &str, on_event: impl FnMut(&str) + 'static) -> bool {
    #[cfg(target_os = "macos")]
    {
        macos::open(json, false, Box::new(on_event))
    }
    #[cfg(not(target_os = "macos"))]
    {
        let _ = (json, on_event);
        false
    }
}

/// 测试用：排好窗口的内容，调 "Open settings file" 按钮背后的方法（SwiftUI 的按钮在进程内
/// 按不到，见 Swift 一侧的说明）。窗口还没建时返回 None，否则返回内容的大小（点）。
///
/// 只在非 release 构建里有（build.rs 设 `kelp_settings_test_hooks`），发布的 app 不带这个入口。
#[doc(hidden)]
#[cfg(kelp_settings_test_hooks)]
pub fn open_settings_file_for_test() -> Option<(f64, f64)> {
    #[cfg(target_os = "macos")]
    {
        macos::open_settings_file_for_test()
    }
    #[cfg(not(target_os = "macos"))]
    {
        None
    }
}
