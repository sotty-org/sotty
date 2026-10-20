//! 已安装的字体。

use objc2::MainThreadMarker;
use objc2_app_kit::NSFontManager;

/// 已安装字体的族名（英文名，不是本地化的显示名）。不在主线程上时返回空列表。
pub fn font_families() -> Vec<String> {
    let Some(mtm) = MainThreadMarker::new() else {
        return Vec::new();
    };
    NSFontManager::sharedFontManager(mtm)
        .availableFontFamilies()
        .iter()
        .map(|s| s.to_string())
        .collect()
}
