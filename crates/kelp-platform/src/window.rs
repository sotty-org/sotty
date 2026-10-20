//! 窗口外观的平台无关部分：标题栏几何和双击标题栏的动作（`docs/design/kelp-shell.md` §2、§6）。

/// 矩形，逻辑 pt，原点在内容视图左上角，y 向下。kelp-platform 不依赖 kelp-render，
/// 由 app 换成渲染端的类型。
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Rect {
    pub x: f64,
    pub y: f64,
    pub w: f64,
    pub h: f64,
}

/// 标题栏压在内容视图上的那一部分。
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct TitlebarMetrics {
    /// 内容视图顶部被标题栏盖住的高度。全屏或者标题栏不和内容重叠时为 0。
    pub height: f64,
    /// 红绿灯三个按钮的并集。全屏、按钮隐藏或者不在内容视图里时为 None。
    pub buttons: Option<Rect>,
    /// 窗口在原生全屏里。这时 `height` 是系统另建的标题栏窗口盖住的高度，不是给我们画
    /// tab 栏的地方（设计文档 §2.5）。
    pub fullscreen: bool,
}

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
