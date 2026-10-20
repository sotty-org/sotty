//! 窗口左下角的状态条：鼠标悬停在超链接上时显示它真实指向的 URI，像浏览器那样。
//! 终端里链接显示的文字可以和真实地址完全不同，用户在点之前应该能看到真实地址。

use kelp_render::ui::{
    Border, Overflow, Rect, RectStyle, Rgba, TextLayout, TextStyle, UiFont, UiList, Weight,
};

const MARGIN: f32 = 6.0;
const HEIGHT: f32 = 22.0;
const MAX_WIDTH: f32 = 560.0;
const PAD_X: f32 = 8.0;
const TEXT_PT: f32 = 11.0;

pub const BG: Rgba = Rgba::new(28, 28, 32, 240);
const BORDER: Rgba = Rgba::rgb(70, 70, 80);
const TEXT: Rgba = Rgba::rgb(220, 220, 228);

/// 状态条在窗口里的位置（逻辑像素）。
pub fn rect(window: Rect) -> Rect {
    let w = (window.w - 2.0 * MARGIN).clamp(0.0, MAX_WIDTH);
    Rect::new(MARGIN, (window.h - MARGIN - HEIGHT).max(0.0), w, HEIGHT)
}

/// 重建状态条。`text` 为 `None` 时清空（不画）。`text` 应该已经去掉了控制字符和 bidi 字符。
pub fn build(ui: &mut UiList, text: Option<&str>, window: Rect) {
    ui.clear();
    let Some(text) = text else { return };
    let r = rect(window);
    ui.rect(
        r,
        RectStyle {
            fill: Some(BG),
            border: Some(Border {
                width: 1.0,
                color: BORDER,
            }),
            radius: 5.0,
        },
    );
    ui.push_clip(r);
    let style = TextStyle {
        font: UiFont::System,
        size_pt: TEXT_PT,
        weight: Weight::Regular,
        color: TEXT,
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
    }

    #[test]
    fn renders_offscreen_only_when_there_is_text() {
        use std::sync::Arc;

        use kelp_render::{FrameOutcome, GpuContext, Renderer};

        let scale = 2.0;
        let window = Rect::new(0.0, 0.0, 400.0, 120.0);
        let mut renderer = Renderer::new_offscreen(
            GpuContext::new().unwrap(),
            ((window.w * scale) as u32, (window.h * scale) as u32),
            f64::from(scale),
            crate::app::render_config(),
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

        build(&mut ui, Some("https://evil.example/login"), window);
        let shown = sample(&mut ui);
        // 状态条底色是半透明的，叠在清屏色上，所以只要求它接近 BG。
        let close = |a: u8, b: u8| a.abs_diff(b) <= 12;
        assert!(
            close(shown[0], BG.r) && close(shown[1], BG.g) && close(shown[2], BG.b),
            "{shown:?}"
        );

        build(&mut ui, None, window);
        assert_ne!(sample(&mut ui), shown, "cleared status bar is still drawn");
    }
}
