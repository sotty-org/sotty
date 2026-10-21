//! 设置窗口：界面用 SwiftUI 写（`swift/Settings.swift`），这里是 Rust 一侧的接口。
//!
//! 两边只交换 JSON 字符串，走手写的 C ABI（Swift 的 `@_cdecl`），不用生成绑定的工具：
//! - Rust → Swift：[`open`] 和 [`update`] 把整窗的状态编成 JSON 交过去，界面只负责画；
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
        fn kelp_settings_update(json: *const c_char);
        #[cfg(kelp_settings_test_hooks)]
        fn kelp_settings_test_perform(
            action: *const c_char,
            arg: *const c_char,
            width: *mut f64,
            height: *mut f64,
        ) -> bool;
        #[cfg(kelp_settings_test_hooks)]
        fn kelp_settings_test_state(
            what: *const c_char,
            buffer: *mut c_char,
            capacity: isize,
        ) -> isize;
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
            // 处理上一个事件时 Swift 又同步发来一个（比如处理函数里的 update 让控件发了事件）。
            log::warn!("settings window: dropped an event sent while another was handled: {json}");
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

    pub fn update(json: &str) {
        // SAFETY: 没有参数，只读线程状态。
        assert!(
            unsafe { pthread_main_np() } != 0,
            "the settings window must be updated on the main thread"
        );
        let Ok(json) = CString::new(json) else {
            return;
        };
        // SAFETY: 在主线程上；json 在调用期间有效，Swift 在返回前拷走。
        unsafe { kelp_settings_update(json.as_ptr()) };
    }

    #[cfg(kelp_settings_test_hooks)]
    pub fn perform_for_test(action: &str, arg: &str) -> Option<(f64, f64)> {
        let (action, arg) = (CString::new(action).ok()?, CString::new(arg).ok()?);
        let (mut width, mut height) = (0.0, 0.0);
        // SAFETY: 窗口只能经 `open` 在主线程上建，没建时 Swift 返回 false；指针在调用期间有效。
        let done = unsafe {
            kelp_settings_test_perform(action.as_ptr(), arg.as_ptr(), &mut width, &mut height)
        };
        done.then_some((width, height))
    }

    /// `what` 是 "state" 或 "ui"，见 Swift 一侧的 `kelp_settings_test_state`。
    #[cfg(kelp_settings_test_hooks)]
    pub fn state_for_test(what: &str) -> String {
        let what = CString::new(what).expect("no NUL");
        let mut buffer = vec![0u8; 1 << 18];
        // SAFETY: 字符串和缓冲区在调用期间有效，Swift 只在放得下时写（含 NUL）。
        let len = unsafe {
            kelp_settings_test_state(
                what.as_ptr(),
                buffer.as_mut_ptr().cast(),
                buffer.len() as isize,
            )
        };
        assert!(
            (len as usize) < buffer.len(),
            "state of {len} bytes does not fit"
        );
        buffer.truncate(len as usize);
        String::from_utf8(buffer).expect("UTF-8")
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

/// 换成新的整窗状态（处理完界面发来的事件之后调）。窗口还没建时什么也不做。必须在主线程上调。
pub fn update(json: &str) {
    #[cfg(target_os = "macos")]
    macos::update(json);
    #[cfg(not(target_os = "macos"))]
    let _ = json;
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

/// 测试用：调控件背后的方法（SwiftUI 的控件在进程内按不到，见 Swift 一侧的说明），再排好窗口的
/// 内容。`action` 是 "select"（`arg` 是序号）、"choose_file"（`arg` 是路径）、"import"、
/// "open_settings_file"、"refresh"、"page"（`arg` 是页 id）、"search"（`arg` 是搜索词）、
/// "jump"（`arg` 是搜索结果的 id）、"set"（`arg` 是 `{"key", "value"}`），别的值只排版。窗口还没
/// 建时返回 None，否则返回内容的大小（点）。
///
/// 只在非 release 构建里有（build.rs 设 `kelp_settings_test_hooks`），发布的 app 不带这个入口。
#[doc(hidden)]
#[cfg(kelp_settings_test_hooks)]
pub fn perform_for_test(action: &str, arg: &str) -> Option<(f64, f64)> {
    #[cfg(target_os = "macos")]
    {
        macos::perform_for_test(action, arg)
    }
    #[cfg(not(target_os = "macos"))]
    {
        let _ = (action, arg);
        None
    }
}

/// 测试用：Swift 解码出来的整窗状态，再编回 JSON（字段 snake_case，空的字段省略）。用来确认
/// 两边对 JSON 的理解一致。
#[doc(hidden)]
#[cfg(all(target_os = "macos", kelp_settings_test_hooks))]
pub fn state_for_test() -> String {
    macos::state_for_test("state")
}

/// 测试用：Swift 自己的状态，`{"page", "highlight", "results"}`（选中的页、高亮的行、搜索结果的
/// id）。
#[doc(hidden)]
#[cfg(all(target_os = "macos", kelp_settings_test_hooks))]
pub fn ui_for_test() -> String {
    macos::state_for_test("ui")
}
