//! 非本地控制的 pane：遮住不同尺寸的终端网格，明确显示控制者和收回入口。

use kelp_render::theme::UiColors;
use kelp_render::ui::{
    Border, Overflow, Rect, RectStyle, TextLayout, TextStyle, UiFont, UiList, Weight,
};

pub const TAKE_BACK: &str = "Take Back Control";

/// 即使 pane 很小，按钮也只占它自己的区域。绘制和命中共用这个矩形。
pub fn button(area: Rect) -> Rect {
    let w = (area.w - 16.0).clamp(0.0, 160.0);
    let h = (area.h - 16.0).clamp(0.0, 32.0);
    Rect::new(
        area.x + (area.w - w) / 2.0,
        area.y + (area.h - h) / 2.0 + (area.h / 4.0).min(20.0).min((area.h - h) / 2.0),
        w,
        h,
    )
}

pub fn contains(rect: Rect, at: (f32, f32)) -> bool {
    at.0 >= rect.x && at.0 < rect.x + rect.w && at.1 >= rect.y && at.1 < rect.y + rect.h
}

/// 向一份列表追加一个 pane；调用方每帧只清空一次。文字经过宿主清理，不接收协议原文。
pub fn append(ui: &mut UiList, area: Rect, label: &str, hot: bool, colors: &UiColors) {
    ui.push_clip(area);
    let mut fill = colors.overlay_bg;
    fill.a = 255;
    ui.rect(
        area,
        RectStyle {
            fill: Some(fill),
            border: None,
            radius: 0.0,
        },
    );
    let b = button(area);
    ui.rect(
        b,
        RectStyle {
            fill: Some(if hot {
                colors.tab_hover_bg
            } else {
                colors.tab_active_bg
            }),
            border: Some(Border {
                width: 1.0,
                color: colors.overlay_border,
            }),
            radius: 6.0,
        },
    );
    let style = TextStyle {
        font: UiFont::System,
        size_pt: 12.0,
        weight: Weight::Regular,
        color: colors.overlay_text,
    };
    ui.text(
        [area.x + 8.0, b.y - 12.0],
        label,
        &style,
        TextLayout {
            max_width: Some((area.w - 16.0).max(0.0)),
            overflow: Overflow::Ellipsis,
        },
    );
    ui.push_clip(b);
    ui.text(
        [b.x + 12.0, b.y + b.h / 2.0 + 4.0],
        TAKE_BACK,
        &style,
        TextLayout {
            max_width: Some((b.w - 24.0).max(0.0)),
            overflow: Overflow::Ellipsis,
        },
    );
    ui.pop_clip();
    ui.pop_clip();
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reclaim_target_stays_inside_its_pane() {
        for (w, h) in [(700.0, 500.0), (120.0, 60.0), (18.0, 18.0), (0.0, 0.0)] {
            let pane = Rect::new(200.0, 80.0, w, h);
            let b = button(pane);
            assert!(b.x >= pane.x && b.y >= pane.y);
            assert!(b.x + b.w <= pane.x + w);
            assert!(b.y + b.h <= pane.y + h);
            assert!(!contains(b, (pane.x - 1.0, pane.y)));
        }
    }
}
