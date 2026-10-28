//! 不在本地控制时桌面上的标记：网格区（或那个 pane）顶部一条控制条，写明谁在控制、怎么收回；
//! 终端照常画，手机改过尺寸的终端用虚线框标出手机看到的范围，框外的部分调暗；整个网格区外圈
//! 一道描边。控制条占自己的一条高度，不盖住终端的第一行。

use std::time::Duration;

use crate::remote::Owner;
use kelp_render::theme::UiColors;
use kelp_render::ui::{
    Border, Icon, Overflow, Rect, RectStyle, Rgba, TextLayout, TextStyle, UiFont, UiList, Weight,
};

pub const TAKE_BACK: &str = "Take Back Control";

/// 控制条的高度（逻辑 pt）：标题、说明两行字加上下留白。
pub const BAR_HEIGHT: f32 = 44.0;
/// 按钮的大小。宽度固定，命中测试不用排版文字；测试检查标题放得下。
const BUTTON_W: f32 = 132.0;
const BUTTON_H: f32 = 26.0;
const BUTTON_RADIUS: f32 = 7.0;
const PAD_X: f32 = 12.0;
const ICON: f32 = 16.0;
/// 按键被挡下时控制条闪一下的时长。
pub const FLASH: Duration = Duration::from_millis(450);

/// 闪烁在 `now` 还剩的强度：开始时 1，[`FLASH`] 以后是 0，中间先快后慢地退。
pub fn flash_level(start: std::time::Instant, now: std::time::Instant) -> f32 {
    let t = now.saturating_duration_since(start).as_secs_f32() / FLASH.as_secs_f32();
    if t >= 1.0 { 0.0 } else { (1.0 - t) * (1.0 - t) }
}

/// 控制条上的两行字。标题是 title-style 的短语，说明是 sentence-style 的完整句子。
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Notice {
    pub title: String,
    pub detail: &'static str,
}

impl Notice {
    /// 整个 Kelp 被一台设备控制（实例租约）时。`Owner::Local` 没有控制条。
    pub fn for_instance(owner: &Owner) -> Option<Notice> {
        Some(match owner {
            Owner::Local => return None,
            Owner::Remote {
                device,
                connected: true,
            } => Notice {
                title: format!("{device} is controlling Kelp"),
                detail: "Typing on this Mac is paused.",
            },
            Owner::Remote {
                device,
                connected: false,
            } => Notice {
                title: format!("{device} disconnected"),
                detail: "Typing on this Mac stays paused until you take back control.",
            },
            Owner::Unowned => Notice {
                title: "No device is controlling Kelp".into(),
                detail: "Typing on this Mac stays paused until you take back control.",
            },
        })
    }

    /// 只有一个终端被控制（按 pane 的租约）时，那个 pane 顶部的控制条。
    pub fn for_terminal(owner: &Owner) -> Option<Notice> {
        Some(match owner {
            Owner::Local => return None,
            Owner::Remote {
                device,
                connected: true,
            } => Notice {
                title: format!("{device} is controlling this terminal"),
                detail: "Typing in this terminal is paused.",
            },
            Owner::Remote {
                device,
                connected: false,
            } => Notice {
                title: format!("{device} disconnected"),
                detail: "Typing in this terminal stays paused until you take back control.",
            },
            Owner::Unowned => Notice {
                title: "No device is controlling this terminal".into(),
                detail: "Typing in this terminal stays paused until you take back control.",
            },
        })
    }

    /// VoiceOver 读的说明：标题和说明连成一句。
    pub fn spoken(&self) -> String {
        format!("{}. {}", self.title, self.detail)
    }
}

/// `area` 顶部的控制条。区域比控制条矮时就是整个区域。
pub fn bar(area: Rect) -> Rect {
    Rect::new(
        area.x,
        area.y,
        area.w.max(0.0),
        BAR_HEIGHT.min(area.h).max(0.0),
    )
}

/// `area` 去掉顶部控制条以后剩下的部分：终端画在这里。
pub fn below_bar(area: Rect) -> Rect {
    let h = bar(area).h;
    Rect::new(area.x, area.y + h, area.w.max(0.0), (area.h - h).max(0.0))
}

/// 控制条右边的按钮，垂直居中。控制条很窄、很矮时缩小，始终在控制条里面。绘制、命中测试和
/// 无障碍共用这个矩形。
pub fn button(bar: Rect) -> Rect {
    let w = (bar.w - 2.0 * PAD_X).clamp(0.0, BUTTON_W);
    let h = (bar.h - 8.0).clamp(0.0, BUTTON_H);
    let right = (bar.w - w).clamp(0.0, PAD_X);
    Rect::new(bar.x + bar.w - w - right, bar.y + (bar.h - h) / 2.0, w, h)
}

pub fn contains(rect: Rect, at: (f32, f32)) -> bool {
    at.0 >= rect.x && at.0 < rect.x + rect.w && at.1 >= rect.y && at.1 < rect.y + rect.h
}

/// `color` 换成 `a` 的不透明度。
fn alpha(color: Rgba, a: u8) -> Rgba {
    Rgba { a, ..color }
}

/// `a` 按 `t` 混到 `b`（每个通道直接插值）。
fn mix(a: Rgba, b: Rgba, t: f32) -> Rgba {
    let c = |x: u8, y: u8| (f32::from(x) + (f32::from(y) - f32::from(x)) * t).round() as u8;
    Rgba::new(c(a.r, b.r), c(a.g, b.g), c(a.b, b.b), c(a.a, b.a))
}

/// 强调色底上的字：底亮用近黑，底暗用白。
fn on_accent(accent: Rgba) -> Rgba {
    let luma =
        0.299 * f32::from(accent.r) + 0.587 * f32::from(accent.g) + 0.114 * f32::from(accent.b);
    if luma > 150.0 {
        Rgba::rgb(10, 22, 14)
    } else {
        Rgba::rgb(255, 255, 255)
    }
}

/// 控制条的淡强调色底的不透明度；`flash`（1 到 0）叠上去的最多加这么多。
const TINT: u8 = 30;
const FLASH_TINT: f32 = 70.0;

/// 画一条控制条。`flash` 是闪烁还剩的强度（0 是不闪）。文字由宿主清理过，不接收协议原文。
pub fn append_bar(
    ui: &mut UiList,
    bar: Rect,
    notice: &Notice,
    hot: bool,
    flash: f32,
    colors: &UiColors,
) {
    if bar.w <= 0.0 || bar.h <= 0.0 {
        return;
    }
    ui.push_clip(bar);
    ui.rect(
        bar,
        RectStyle {
            fill: Some(alpha(colors.tab_bar_bg, 255)),
            ..Default::default()
        },
    );
    let tint = f32::from(TINT) + FLASH_TINT * flash.clamp(0.0, 1.0);
    ui.rect(
        bar,
        RectStyle {
            fill: Some(alpha(colors.accent, tint.round() as u8)),
            ..Default::default()
        },
    );
    ui.rect(
        Rect::new(bar.x, bar.y + bar.h - 1.0, bar.w, 1.0),
        RectStyle {
            fill: Some(alpha(colors.accent, 110)),
            ..Default::default()
        },
    );
    let icon = Rect::new(bar.x + PAD_X, bar.y + (bar.h - ICON) / 2.0, ICON, ICON);
    ui.icon(icon, Icon::Phone, colors.accent);
    let b = button(bar);
    let text_x = icon.x + ICON + 10.0;
    let text_w = (b.x - 12.0 - text_x).max(0.0);
    let layout = TextLayout {
        max_width: Some(text_w),
        overflow: Overflow::Ellipsis,
    };
    let title = TextStyle {
        font: UiFont::System,
        size_pt: 12.5,
        weight: Weight::Semibold,
        color: colors.text,
    };
    let detail = TextStyle {
        font: UiFont::System,
        size_pt: 11.0,
        weight: Weight::Regular,
        color: colors.text_dim,
    };
    let mid = bar.y + bar.h / 2.0;
    ui.text([text_x, mid - 2.5], &notice.title, &title, layout);
    ui.text([text_x, mid + 12.0], notice.detail, &detail, layout);
    if b.w > 0.0 && b.h > 0.0 {
        let fill = if hot {
            mix(colors.accent, colors.text, 0.18)
        } else {
            colors.accent
        };
        ui.rect(
            b,
            RectStyle {
                fill: Some(alpha(fill, 255)),
                border: None,
                radius: BUTTON_RADIUS,
            },
        );
        let label = TextStyle {
            font: UiFont::System,
            size_pt: 11.5,
            weight: Weight::Semibold,
            color: on_accent(colors.accent),
        };
        let layout = TextLayout {
            max_width: Some((b.w - 16.0).max(0.0)),
            overflow: Overflow::Ellipsis,
        };
        let width = ui.measure(TAKE_BACK, &label, layout).width;
        ui.push_clip(b);
        ui.text(
            [b.x + (b.w - width) / 2.0, b.y + b.h / 2.0 + 4.0],
            TAKE_BACK,
            &label,
            layout,
        );
        ui.pop_clip();
    }
    ui.pop_clip();
}

/// 手机看到的范围：`grid` 是手机尺寸的网格画出来的那一块，`pane` 是整个 pane（去掉控制条）。
/// 框外的部分调暗，框用强调色的虚线，右下角标上设备名和列×行。
pub fn append_phone_frame(ui: &mut UiList, pane: Rect, grid: Rect, label: &str, colors: &UiColors) {
    if pane.w <= 0.0 || pane.h <= 0.0 {
        return;
    }
    ui.push_clip(pane);
    let right = (grid.x + grid.w).min(pane.x + pane.w);
    let bottom = (grid.y + grid.h).min(pane.y + pane.h);
    let dim = RectStyle {
        fill: Some(alpha(colors.text, 14)),
        ..Default::default()
    };
    // 右边一整条，下边一条（只到网格的右边，和右边那条不重叠）。
    if pane.x + pane.w > right {
        ui.rect(
            Rect::new(right, pane.y, pane.x + pane.w - right, pane.h),
            dim,
        );
    }
    if pane.y + pane.h > bottom {
        ui.rect(
            Rect::new(pane.x, bottom, right - pane.x, pane.y + pane.h - bottom),
            dim,
        );
    }
    // 框比网格大一圈，夹在 pane 里面。
    let x0 = (grid.x - 3.0).max(pane.x + 1.0);
    let y0 = (grid.y - 3.0).max(pane.y + 1.0);
    let x1 = (right + 3.0).min(pane.x + pane.w - 1.0);
    let y1 = (bottom + 3.0).min(pane.y + pane.h - 1.0);
    if x1 > x0 && y1 > y0 {
        let frame = Rect::new(x0, y0, x1 - x0, y1 - y0);
        crate::tabbar::dashed_outline(ui, frame, 6.0, alpha(colors.accent, 160));
        let style = TextStyle {
            font: UiFont::System,
            size_pt: 10.0,
            weight: Weight::Medium,
            color: colors.accent,
        };
        let layout = TextLayout {
            max_width: Some((frame.w - 16.0).max(0.0)),
            overflow: Overflow::Ellipsis,
        };
        let w = ui.measure(label, &style, layout).width;
        let chip_h = 16.0;
        // 框下面放得下就放在框外，否则放在框里的右下角。
        let y = if y1 + 3.0 + chip_h <= pane.y + pane.h {
            y1 + 3.0
        } else {
            y1 - chip_h - 3.0
        };
        let chip = Rect::new(x1 - w - 8.0 - 4.0, y, w + 8.0, chip_h);
        ui.rect(
            chip,
            RectStyle {
                fill: Some(alpha(colors.tab_bar_bg, 235)),
                border: None,
                radius: 4.0,
            },
        );
        ui.text(
            [chip.x + 4.0, chip.y + chip_h / 2.0 + 3.5],
            label,
            &style,
            layout,
        );
    }
    ui.pop_clip();
}

/// 被控制期间网格区外圈的描边：切回 Kelp 时一眼看出来。画在网格区的留白上。
pub fn append_ring(ui: &mut UiList, area: Rect, colors: &UiColors) {
    if area.w <= 0.0 || area.h <= 0.0 {
        return;
    }
    ui.rect(
        area,
        RectStyle {
            fill: None,
            border: Some(Border {
                width: 2.0,
                color: alpha(colors.accent, 150),
            }),
            radius: 0.0,
        },
    );
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reclaim_target_stays_inside_its_bar() {
        for (w, h) in [(700.0, 500.0), (120.0, 60.0), (18.0, 18.0), (0.0, 0.0)] {
            let pane = Rect::new(200.0, 80.0, w, h);
            let top = bar(pane);
            let b = button(top);
            assert!(b.x >= top.x && b.y >= top.y, "{w}x{h}: {b:?}");
            assert!(b.x + b.w <= top.x + top.w);
            assert!(b.y + b.h <= top.y + top.h);
            assert!(top.h <= BAR_HEIGHT);
            assert!(!contains(b, (pane.x - 1.0, pane.y)));
        }
    }

    #[test]
    fn the_bar_takes_its_own_strip() {
        let area = Rect::new(10.0, 20.0, 600.0, 400.0);
        let top = bar(area);
        let rest = below_bar(area);
        assert_eq!(top, Rect::new(10.0, 20.0, 600.0, BAR_HEIGHT));
        assert_eq!(rest.y, top.y + top.h);
        assert_eq!(rest.h + top.h, area.h);
    }

    #[test]
    fn notices_read_as_sentences() {
        let remote = |connected| Owner::Remote {
            device: "Henry's iPhone".into(),
            connected,
        };
        let n = Notice::for_instance(&remote(true)).unwrap();
        assert_eq!(n.title, "Henry's iPhone is controlling Kelp");
        assert_eq!(n.detail, "Typing on this Mac is paused.");
        assert_eq!(
            Notice::for_instance(&remote(false)).unwrap().title,
            "Henry's iPhone disconnected"
        );
        assert_eq!(
            Notice::for_instance(&Owner::Unowned).unwrap().title,
            "No device is controlling Kelp"
        );
        assert_eq!(Notice::for_instance(&Owner::Local), None);
        assert_eq!(Notice::for_terminal(&Owner::Local), None);
        assert_eq!(
            Notice::for_terminal(&remote(true)).unwrap().title,
            "Henry's iPhone is controlling this terminal"
        );
        for owner in [remote(true), remote(false), Owner::Unowned] {
            for n in [Notice::for_instance(&owner), Notice::for_terminal(&owner)] {
                let n = n.unwrap();
                assert!(!n.title.contains('!') && !n.detail.contains('!'));
                assert!(n.detail.ends_with('.'));
                assert!(n.spoken().starts_with(&n.title));
            }
        }
    }
}
