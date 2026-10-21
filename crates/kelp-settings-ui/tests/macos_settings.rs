//! 在进程内建设置窗口（不显示），调按钮背后的方法，检查事件经回调回到 Rust。
//!
//! 约束（和 kelp-platform 的 AppKit 测试相同）：拿到 NSApplication 后立刻把 activationPolicy
//! 设成 Prohibited；绝不显示窗口，并断言所有窗口始终不可见。不往系统里发事件。AppKit 要在主线程上用，所以自己写 main（harness = false）。
//!
//! 顺便打印第一次建窗口的耗时和内存增量（`--nocapture` 时可见），给选型文档用。

// 测试用的入口只在非 release 构建里有（build.rs 设 `kelp_settings_test_hooks`）。
#[cfg(all(target_os = "macos", kelp_settings_test_hooks))]
fn main() {
    macos::run();
}

#[cfg(not(all(target_os = "macos", kelp_settings_test_hooks)))]
fn main() {}

#[cfg(all(target_os = "macos", kelp_settings_test_hooks))]
mod macos {
    use std::cell::RefCell;
    use std::rc::Rc;
    use std::time::Instant;

    use objc2::MainThreadMarker;
    use objc2_app_kit::{NSApplication, NSApplicationActivationPolicy};

    /// 进程现在占的物理内存（phys_footprint，和活动监视器的"内存"一致）。
    fn footprint() -> u64 {
        let mut info: libc::rusage_info_v4 = unsafe { std::mem::zeroed() };
        // SAFETY: 缓冲区是 V4 的结构体，proc_pid_rusage 只写它。
        let rc = unsafe {
            libc::proc_pid_rusage(
                std::process::id() as i32,
                libc::RUSAGE_INFO_V4,
                (&raw mut info).cast(),
            )
        };
        assert_eq!(rc, 0);
        info.ri_phys_footprint
    }

    pub fn run() {
        let mtm = MainThreadMarker::new().expect("main thread");
        let app = NSApplication::sharedApplication(mtm);
        app.setActivationPolicy(NSApplicationActivationPolicy::Prohibited);
        let all_hidden = || app.windows().iter().all(|w| !w.isVisible());

        // 窗口还没建。
        assert!(kelp_settings_ui::open_settings_file_for_test().is_none());
        let events = Rc::new(RefCell::new(Vec::<String>::new()));
        let sink = events.clone();
        let before = footprint();
        let start = Instant::now();
        assert!(kelp_settings_ui::prepare_hidden(
            r#"{"title":"Settings","example_setting":true}"#,
            move |json| sink.borrow_mut().push(json.to_owned()),
        ));
        let built = start.elapsed();
        let (width, height) =
            kelp_settings_ui::open_settings_file_for_test().expect("window was built");
        let laid_out = start.elapsed();
        let after = footprint();
        eprintln!(
            "first window: built {built:?}, laid out and clicked {laid_out:?}, footprint +{:.1} MB, content {width}x{height}",
            (after.saturating_sub(before)) as f64 / 1e6
        );
        assert!(all_hidden(), "a window became visible");
        assert!(width >= 400.0 && height > 0.0, "{width}x{height}");
        assert_eq!(
            *events.borrow(),
            [r#"{"action":"open_settings_file","example_setting":true}"#]
        );

        // 再开一次：用已有的窗口，处理函数换成新的，参数也用新的。
        let second = Rc::new(RefCell::new(Vec::<String>::new()));
        let sink = second.clone();
        let start = Instant::now();
        assert!(kelp_settings_ui::prepare_hidden(
            r#"{"example_setting":false}"#,
            move |json| sink.borrow_mut().push(json.to_owned()),
        ));
        assert!(kelp_settings_ui::open_settings_file_for_test().is_some());
        eprintln!("second open and click: {:?}", start.elapsed());
        assert_eq!(
            *second.borrow(),
            [r#"{"action":"open_settings_file","example_setting":false}"#]
        );
        assert_eq!(events.borrow().len(), 1);
        assert!(all_hidden(), "a window became visible");
        eprintln!("macos_settings: ok");
    }
}
