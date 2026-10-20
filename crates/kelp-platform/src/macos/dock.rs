//! Dock 图标：角标和"跳一下"。

use objc2::MainThreadMarker;
use objc2_app_kit::{NSApplication, NSRequestUserAttentionType};
use objc2_foundation::NSString;

/// 设置 Dock 图标的角标，None 时去掉。不在主线程上时什么也不做。
pub fn set_dock_badge(label: Option<&str>) {
    let Some(mtm) = MainThreadMarker::new() else {
        return;
    };
    let tile = NSApplication::sharedApplication(mtm).dockTile();
    tile.setBadgeLabel(label.map(NSString::from_str).as_deref());
}

/// 现在的角标（测试用）。
pub fn dock_badge() -> Option<String> {
    let mtm = MainThreadMarker::new()?;
    let tile = NSApplication::sharedApplication(mtm).dockTile();
    tile.badgeLabel().map(|s| s.to_string())
}

/// 让 Dock 图标跳一次（informational：只跳一次，不一直跳）。app 在前台时系统什么也不做。
pub fn request_attention() {
    if let Some(mtm) = MainThreadMarker::new() {
        NSApplication::sharedApplication(mtm)
            .requestUserAttention(NSRequestUserAttentionType::InformationalRequest);
    }
}

/// Kelp 是不是前台 app。窗口没焦点不一定是 Kelp 在后台（比如面板拿了焦点）。
pub fn app_is_active() -> bool {
    MainThreadMarker::new().is_some_and(|mtm| NSApplication::sharedApplication(mtm).isActive())
}
