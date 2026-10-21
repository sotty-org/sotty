//! 窗口外观的平台无关部分：标题栏几何和双击标题栏的动作（`docs/design/kelp-shell.md` §2、§6）。

pub use kelp_appcore::window::{Rect, TitlebarMetrics};

/// 双击标题栏时系统设置要求的动作。Fill 的取值还没查到（设计文档 §2.4），先按 Zoom 处理。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum DoubleClickAction {
    Zoom,
    Minimize,
    None,
}

/// 解析 macOS 全局设置 `AppleActionOnDoubleClick` 的值。`legacy_minimize` 是旧键
/// `AppleMiniaturizeOnDoubleClick`，只在新键不存在时起作用。
///
/// 键不存在、或者值认不出来时都按 Zoom：Fill 很可能就是认不出来的值，Zoom 比不动作更接近它。
pub fn parse_double_click_action(value: Option<&str>, legacy_minimize: bool) -> DoubleClickAction {
    match value {
        Some("Minimize") => DoubleClickAction::Minimize,
        Some("None" | "Do Nothing") => DoubleClickAction::None,
        Some(_) => DoubleClickAction::Zoom,
        None if legacy_minimize => DoubleClickAction::Minimize,
        None => DoubleClickAction::Zoom,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn double_click_setting() {
        use DoubleClickAction::*;
        assert_eq!(parse_double_click_action(Some("Maximize"), false), Zoom);
        assert_eq!(parse_double_click_action(Some("Minimize"), false), Minimize);
        assert_eq!(parse_double_click_action(Some("None"), false), None);
        assert_eq!(parse_double_click_action(Some("Do Nothing"), false), None);
        // 新键优先于旧键
        assert_eq!(parse_double_click_action(Some("Maximize"), true), Zoom);
        assert_eq!(parse_double_click_action(Option::None, false), Zoom);
        assert_eq!(parse_double_click_action(Option::None, true), Minimize);
        // 认不出来的值（比如还没查到的 Fill）按 Zoom
        assert_eq!(parse_double_click_action(Some("Fill"), false), Zoom);
        assert_eq!(parse_double_click_action(Some(""), false), Zoom);
    }
}
