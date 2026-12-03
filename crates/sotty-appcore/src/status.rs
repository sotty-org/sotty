//! 网格区域左下角的状态条：鼠标悬停在超链接上时显示它真实指向的 URI，像浏览器那样。
//! 终端里链接显示的文字可以和真实地址完全不同，用户在点之前应该能看到真实地址。

use sotty_render::theme::UiColors;
use sotty_render::ui::{
    Border, Overflow, Rect, RectStyle, TextLayout, TextStyle, UiFont, UiList, Weight,
};

const MARGIN: f32 = 6.0;
const HEIGHT: f32 = 22.0;
const MAX_WIDTH: f32 = 560.0;
const PAD_X: f32 = 8.0;
const TEXT_PT: f32 = 11.0;

/// 状态条的位置（逻辑像素）：`area` 的左下角。`area` 是网格区域，竖排 tab 时状态条不能
/// 压在侧栏上。
pub fn rect(area: Rect) -> Rect {
    let w = (area.w - 2.0 * MARGIN).clamp(0.0, MAX_WIDTH);
    Rect::new(
        area.x + MARGIN,
        area.y + (area.h - MARGIN - HEIGHT).max(0.0),
        w,
        HEIGHT,
    )
}

/// 重建状态条。`text` 为 `None` 时清空（不画）。`text` 应该已经去掉了控制字符和 bidi 字符。
/// 颜色来自当前主题的 `UiColors`（overlay_*）。
///
/// 换屏（scale 变了）不用重建：app 缓存的 key 是文字、区域和颜色，全是逻辑坐标；这里也没用
/// `ui.text` 返回的测量结果，UiList 只记文字和排版要求，渲染端画的时候按当前 scale 排
/// （sotty-render 2b3ff187 有测试：2x 时建的列表换到 1x 画出来，和新建的逐像素相同）。
/// 以后如果要用测量出的宽度摆别的东西（比如 URL 右边放图标），就要把 scale 加进 app 里
/// `w.status` 的 key，或者在 ScaleFactorChanged 时清掉它，像 tab 栏那样（relayout 清
/// `tab_bar`）。
pub fn build(ui: &mut UiList, text: Option<&str>, area: Rect, colors: &UiColors) {
    ui.clear();
    let Some(text) = text else { return };
    let r = rect(area);
    ui.rect(
        r,
        RectStyle {
            fill: Some(colors.overlay_bg),
            border: Some(Border {
                width: 1.0,
                color: colors.overlay_border,
            }),
            radius: 5.0,
        },
    );
    ui.push_clip(r);
    let style = TextStyle {
        font: UiFont::System,
        size_pt: TEXT_PT,
        weight: Weight::Regular,
        color: colors.overlay_text,
    };
    let layout = TextLayout {
        max_width: Some(r.w - 2.0 * PAD_X),
        overflow: Overflow::Ellipsis,
    };
    ui.text(
        [r.x + PAD_X, r.y + HEIGHT / 2.0 + TEXT_PT * 0.36],
        text,
        &style,
        layout,
    );
    ui.pop_clip();
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sits_at_the_bottom_left_and_fits_small_windows() {
        let r = rect(Rect::new(0.0, 0.0, 1200.0, 800.0));
        assert_eq!(
            (r.x, r.y, r.w, r.h),
            (MARGIN, 800.0 - MARGIN - HEIGHT, MAX_WIDTH, HEIGHT)
        );
        let narrow = rect(Rect::new(0.0, 0.0, 200.0, 100.0));
        assert_eq!(narrow.w, 200.0 - 2.0 * MARGIN);
        // 左侧竖排 tab：网格从 x=180 开始，状态条跟着网格走，不压在侧栏上。
        let side = rect(Rect::new(180.0, 0.0, 1020.0, 800.0));
        assert_eq!((side.x, side.y), (180.0 + MARGIN, 800.0 - MARGIN - HEIGHT));
    }

    #[test]
    fn renders_offscreen_only_when_there_is_text() {
        crate::test_util::with_deadline(
            "renders_offscreen_only_when_there_is_text_body",
            crate::test_util::GPU_DEADLINE,
            renders_offscreen_only_when_there_is_text_body,
        );
    }

    fn renders_offscreen_only_when_there_is_text_body() {
        use std::sync::Arc;

        use sotty_render::{FrameOutcome, GpuContext, Renderer};

        let scale = 2.0;
        let window = Rect::new(0.0, 0.0, 400.0, 120.0);
        let mut renderer = Renderer::new_offscreen(
            GpuContext::new().unwrap(),
            ((window.w * scale) as u32, (window.h * scale) as u32),
            f64::from(scale),
            crate::setup::render_config(&crate::config::Config::default()),
            Arc::new(|| {}),
        )
        .unwrap();
        let mut ui = UiList::new(renderer.text_measurer());
        let r = rect(window);
        let mut sample = |ui: &mut UiList| {
            for _ in 0..200 {
                let mut frame = renderer.begin_frame();
                frame.ui(ui);
                if matches!(frame.present(), FrameOutcome::Presented(_)) {
                    break;
                }
                std::thread::sleep(std::time::Duration::from_millis(10));
            }
            let (pw, _, px) = renderer.read_offscreen().unwrap();
            // 状态条左边留白里、文字前面的一点。
            let (x, y) = (
                ((r.x + 3.0) * scale) as u32,
                ((r.y + HEIGHT / 2.0) * scale) as u32,
            );
            let i = ((y * pw + x) * 4) as usize;
            [px[i], px[i + 1], px[i + 2]]
        };

        let colors = sotty_render::theme::Theme::dark().ui;
        build(&mut ui, Some("https://evil.example/login"), window, &colors);
        let shown = sample(&mut ui);
        // 状态条底色是半透明的，叠在清屏色上，所以只要求它接近 overlay_bg。
        let close = |a: u8, b: u8| a.abs_diff(b) <= 12;
        assert!(
            close(shown[0], colors.overlay_bg.r)
                && close(shown[1], colors.overlay_bg.g)
                && close(shown[2], colors.overlay_bg.b),
            "{shown:?}"
        );

        build(&mut ui, None, window, &colors);
        assert_ne!(sample(&mut ui), shown, "cleared status bar is still drawn");
    }
}
