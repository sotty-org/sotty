//! Dock 角标能设上、能去掉。activationPolicy 设成 Prohibited：Dock 上没有这个进程的图标，
//! 用户看不到任何变化。不调 `request_attention`（它不返回可查的结果）。

#[cfg(target_os = "macos")]
fn main() {
    use objc2::MainThreadMarker;
    use objc2_app_kit::{NSApplication, NSApplicationActivationPolicy};

    let mtm = MainThreadMarker::new().expect("main thread");
    let app = NSApplication::sharedApplication(mtm);
    app.setActivationPolicy(NSApplicationActivationPolicy::Prohibited);

    assert_eq!(kelp_platform::dock_badge(), None);
    kelp_platform::set_dock_badge(Some("3"));
    assert_eq!(kelp_platform::dock_badge().as_deref(), Some("3"));
    kelp_platform::set_dock_badge(None);
    assert_eq!(kelp_platform::dock_badge(), None);
    assert!(!kelp_platform::app_is_active());
    println!("macos_dock: ok");
}

#[cfg(not(target_os = "macos"))]
fn main() {}
