//! pane 的抓手（macos-shell.md 4a-6）：分屏时指针靠近 pane 的顶边，顶边中间出现一个横向的小
//! 胶囊，按住它能拖 pane：窗口里由 Rust 处理（同一个 tab 里重排、拖到 tab 条上拆成新 tab，见
//! `session/dragdrop.rs` 的 `PaneDrag`），拖出窗口才交给前端的拖动会话（kelp.h 的
//! BEGIN_PANE_DRAG）。在终端区按下拖动本来是选文字，所以要另一个起点；修饰键拖看不出来，
//! ⌥ 拖又已经是矩形选择。
//!
//! 只在看得到两个以上 pane 时显示（放大时只看得到一个，没有别的 pane 可拆），拖着的时候不显示。胶囊整个在 pane 的 6 pt 边距里，不压文字。这里只有纯计算和绘制命令，app 负责接线。

use kelp_render::theme::UiColors;
use kelp_render::ui::{Rect, RectStyle, Rgba, UiList};

/// 画出来的胶囊（逻辑 pt），离 pane 顶边往下 1 pt，水平居中。
const WIDTH: f32 = 36.0;
const HEIGHT: f32 = 4.0;
const TOP: f32 = 1.0;
/// 命中区：40 pt 宽，竖直方向从顶边往上 3 pt 到往下 6 pt。往上那 3 pt 和分隔线的命中范围
/// （`pane_tree::DIVIDER_HIT`）重叠，这一小段里抓手优先，40 pt 以外分隔线照常能拖。
const HIT_WIDTH: f32 = 40.0;
const HIT_ABOVE: f32 = 3.0;
const HIT_BELOW: f32 = 6.0;
/// 指针离顶边多近时显示（照 Ghostty 1.3.1：靠近才出现）。
const SHOW_WITHIN: f32 = 24.0;

/// `pane`（整个 pane 的矩形，含边距）的胶囊画在哪里。
pub fn capsule(pane: Rect) -> Rect {
    Rect::new(pane.x + (pane.w - WIDTH) / 2.0, pane.y + TOP, WIDTH, HEIGHT)
}

/// 指针（逻辑 pt）靠近 `pane` 的顶边，要显示它的抓手。往上包括命中区伸出去的 3 pt，指针在
/// 那里时抓手不会消失、按得到。
pub fn shows(pane: Rect, x: f32, y: f32) -> bool {
    x >= pane.x && x < pane.x + pane.w && y >= pane.y - HIT_ABOVE && y < pane.y + SHOW_WITHIN
}

/// 按在 `pane` 的抓手上（抓手显示着时才算）。
pub fn hit(pane: Rect, x: f32, y: f32) -> bool {
    let left = pane.x + (pane.w - HIT_WIDTH) / 2.0;
    x >= left && x < left + HIT_WIDTH && y >= pane.y - HIT_ABOVE && y < pane.y + HIT_BELOW
}

/// 画抓手；`pane` 为 None 时不画。`hot` 时指针在命中区里，颜色深一点。
pub fn build(ui: &mut UiList, pane: Option<Rect>, hot: bool, colors: &UiColors) {
    ui.clear();
    let Some(pane) = pane else { return };
    let c = colors.text_dim;
    ui.rect(
        capsule(pane),
        RectStyle {
            fill: Some(Rgba::new(c.r, c.g, c.b, if hot { 0xb0 } else { 0x70 })),
            border: None,
            radius: HEIGHT / 2.0,
        },
    );
}

#[cfg(test)]
mod tests {
    use super::*;

    const PANE: Rect = Rect {
        x: 100.0,
        y: 50.0,
        w: 400.0,
        h: 300.0,
    };

    /// 胶囊在边距里：6 pt 的 padding（kelp-render `DEFAULT_PADDING`）放得下，不压第一行字。
    #[test]
    fn the_capsule_sits_in_the_padding() {
        let c = capsule(PANE);
        assert_eq!((c.x, c.y, c.w, c.h), (282.0, 51.0, 36.0, 4.0));
        assert!(c.y + c.h <= PANE.y + kelp_render::DEFAULT_PADDING);
    }

    #[test]
    fn it_shows_near_the_top_edge() {
        assert!(shows(PANE, 101.0, 50.0));
        assert!(shows(PANE, 499.0, 73.9));
        assert!(shows(PANE, 300.0, 47.0), "the hit area above the edge");
        assert!(!shows(PANE, 300.0, 46.9));
        assert!(!shows(PANE, 300.0, 74.0));
        assert!(!shows(PANE, 99.9, 60.0));
        assert!(!shows(PANE, 500.0, 60.0));
    }

    /// 命中区比胶囊宽一点、往上伸到分隔线里，往下到边距底。
    #[test]
    fn the_hit_area_is_forty_points_wide() {
        assert!(hit(PANE, 280.0, 47.0));
        assert!(hit(PANE, 319.9, 55.9));
        assert!(!hit(PANE, 279.9, 50.0));
        assert!(!hit(PANE, 320.0, 50.0));
        assert!(!hit(PANE, 300.0, 46.9));
        assert!(!hit(PANE, 300.0, 56.0));
    }
}
