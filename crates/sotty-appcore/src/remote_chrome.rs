//! 不在本地控制时桌面上的遮罩：整个 Sotty 被控制时盖住每个窗口的终端区，按 pane 控制时只盖那个
//! pane。遮罩不透明，下面的终端不画，也不为它的输出要帧；中间写明谁在控制、手机在哪个终端，
//! 放一个 Take Back Control 按钮。

use std::time::Duration;

use crate::remote::Owner;
use sotty_render::theme::UiColors;
use sotty_render::ui::{
    Border, Icon, Overflow, Rect, RectStyle, Rgba, TextLayout, TextStyle, UiFont, UiList, Weight,
};

pub const TAKE_BACK: &str = "Take Back Control";

/// 按钮的大小。宽度固定，命中测试不用排版文字；测试检查标题放得下。区域太小时缩小。
const BUTTON_W: f32 = 160.0;
const BUTTON_H: f32 = 32.0;
const BUTTON_RADIUS: f32 = 8.0;
/// 手机图标和它后面的圆底。
const BADGE: f32 = 56.0;
const ICON: f32 = 26.0;
/// 每一行字占的高度和字号。
const TITLE_H: f32 = 22.0;
const TITLE_PT: f32 = 16.0;
const DETAIL_H: f32 = 18.0;
const DETAIL_PT: f32 = 13.0;
const WORKING_H: f32 = 18.0;
const WORKING_PT: f32 = 12.5;
const COMPACT_TITLE_H: f32 = 18.0;
const COMPACT_TITLE_PT: f32 = 13.0;
pub(crate) const LABEL_PT: f32 = 13.0;
/// 内容离区域边缘至少留这么多。
const PAD: f32 = 16.0;
/// 文字最宽这么多，宽窗口里不拉成一长条。
const MAX_TEXT_W: f32 = 520.0;
/// 按键被挡下时按钮闪一下的时长。
pub const FLASH: Duration = Duration::from_millis(450);

/// 闪烁在 `now` 还剩的强度：开始时 1，[`FLASH`] 以后是 0，中间先快后慢地退。
pub fn flash_level(start: std::time::Instant, now: std::time::Instant) -> f32 {
    let t = now.saturating_duration_since(start).as_secs_f32() / FLASH.as_secs_f32();
    if t >= 1.0 { 0.0 } else { (1.0 - t) * (1.0 - t) }
}

/// 遮罩上的标题和说明。标题是 title-style 的短语，说明是 sentence-style 的完整句子。
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Notice {
    pub title: String,
    pub detail: &'static str,
}

impl Notice {
    /// 整个 Sotty 被一台设备控制（实例租约）时。`Owner::Local` 没有遮罩。
    pub fn for_instance(owner: &Owner) -> Option<Notice> {
        Some(match owner {
            Owner::Local => return None,
            Owner::Remote {
                device,
                connected: true,
            } => Notice {
                title: format!("{device} is controlling Sotty"),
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
                title: "No device is controlling Sotty".into(),
                detail: "Typing on this Mac stays paused until you take back control.",
            },
        })
    }

    /// 只有一个终端被控制（按 pane 的租约）时，那个 pane 上的遮罩。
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
}

/// 一块遮罩上写什么。
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Mask {
    pub notice: Notice,
    /// 手机正在看的终端的标题（"Working in …" 那一行）。手机没在看任何终端时为 None。只有整个
    /// Sotty 的遮罩有这一行。
    pub working: Option<String>,
    /// 按 pane 控制的紧凑版：只放标题和按钮，放不下就只放按钮。
    pub compact: bool,
}

impl Mask {
    /// 整个 Sotty 的遮罩。
    pub fn full(notice: Notice, working: Option<String>) -> Mask {
        Mask {
            notice,
            working,
            compact: false,
        }
    }

    /// 一个 pane 上的遮罩。
    pub fn compact(notice: Notice) -> Mask {
        Mask {
            notice,
            working: None,
            compact: true,
        }
    }

    /// VoiceOver 读的说明：遮罩上的每一行连成句子。紧凑版画不下说明，这里照样读。
    pub fn spoken(&self) -> String {
        let mut s = format!("{}. {}", self.notice.title, self.notice.detail);
        if let Some(tab) = &self.working {
            s.push_str(&format!(" Working in {tab}."));
        }
        s
    }
}

/// 遮罩上的东西摆在哪：区域放得下多少就摆多少。文字是基线的 y，水平居中。
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Placed {
    /// 手机图标的圆底。
    pub badge: Option<Rect>,
    pub title: Option<f32>,
    pub detail: Option<f32>,
    pub working: Option<f32>,
    pub button: Rect,
}

/// 一行字的基线：行的顶边加上半行，再往下挪字号的约三分之一（大写字母的视觉中心）。
fn baseline(top: f32, line: f32, pt: f32) -> f32 {
    top + line / 2.0 + pt * 0.35
}

/// 按 `area` 的大小摆遮罩：整个 Sotty 的遮罩依次是图标、标题、说明、"Working in"（`working`）和
/// 按钮；放不下就退成标题加按钮，再放不下只剩按钮（居中，随区域缩小，始终在区域里）。紧凑版
/// 从标题加按钮开始。绘制、命中测试和无障碍共用这个结果。
pub fn place(area: Rect, compact: bool, working: bool) -> Placed {
    let wide = area.w >= BUTTON_W + 2.0 * PAD;
    let full_h = BADGE
        + 14.0
        + TITLE_H
        + 4.0
        + DETAIL_H
        + if working { 6.0 + WORKING_H } else { 0.0 }
        + 22.0
        + BUTTON_H;
    let compact_h = COMPACT_TITLE_H + 12.0 + BUTTON_H;
    let cx = area.x + area.w / 2.0;
    let button_at = |top: f32| Rect::new(cx - BUTTON_W / 2.0, top, BUTTON_W, BUTTON_H);
    // 整块略高于正中：视觉上更居中。
    let top_of = |h: f32| {
        let room = area.h - h;
        area.y + room / 2.0 - (room * 0.08).min(24.0)
    };
    if !compact && wide && area.h >= full_h + 2.0 * PAD {
        let mut y = top_of(full_h);
        let badge = Rect::new(cx - BADGE / 2.0, y, BADGE, BADGE);
        y += BADGE + 14.0;
        let title = baseline(y, TITLE_H, TITLE_PT);
        y += TITLE_H + 4.0;
        let detail = baseline(y, DETAIL_H, DETAIL_PT);
        y += DETAIL_H;
        let line = working.then(|| {
            y += 6.0;
            let at = baseline(y, WORKING_H, WORKING_PT);
            y += WORKING_H;
            at
        });
        y += 22.0;
        return Placed {
            badge: Some(badge),
            title: Some(title),
            detail: Some(detail),
            working: line,
            button: button_at(y),
        };
    }
    if wide && area.h >= compact_h + 2.0 * PAD {
        let y = top_of(compact_h);
        return Placed {
            badge: None,
            title: Some(baseline(y, COMPACT_TITLE_H, COMPACT_TITLE_PT)),
            detail: None,
            working: None,
            button: button_at(y + COMPACT_TITLE_H + 12.0),
        };
    }
    let w = (area.w - 16.0).clamp(0.0, BUTTON_W);
    let h = (area.h - 16.0).clamp(0.0, BUTTON_H);
    Placed {
        badge: None,
        title: None,
        detail: None,
        working: None,
        button: Rect::new(cx - w / 2.0, area.y + (area.h - h) / 2.0, w, h),
    }
}

/// `mask` 盖在 `area` 上时收回按钮的矩形。
pub fn button(area: Rect, mask: &Mask) -> Rect {
    place(area, mask.compact, mask.working.is_some()).button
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

/// 遮罩的底色：终端背景混一点强调色，不透明。
pub fn fill(bg: Rgba, colors: &UiColors) -> Rgba {
    alpha(mix(alpha(bg, 255), alpha(colors.accent, 255), 0.05), 255)
}

/// 在 `x` 居中画一行字，宽度超过 `max_w` 时末尾省略。
fn centered(ui: &mut UiList, x: f32, y: f32, text: &str, style: &TextStyle, max_w: f32) {
    let layout = TextLayout {
        max_width: Some(max_w),
        overflow: Overflow::Ellipsis,
    };
    let w = ui.measure(text, style, layout).width;
    ui.text([x - w / 2.0, y], text, style, layout);
}

fn style(pt: f32, weight: Weight, color: Rgba) -> TextStyle {
    TextStyle {
        font: UiFont::System,
        size_pt: pt,
        weight,
        color,
    }
}

/// 在 `area` 上画一块遮罩。`flash` 是闪烁还剩的强度（0 是不闪），`bg` 是终端的背景色。文字由
/// 宿主清理过，不接收协议原文。
pub fn append_mask(
    ui: &mut UiList,
    area: Rect,
    mask: &Mask,
    hot: bool,
    flash: f32,
    bg: Rgba,
    colors: &UiColors,
) {
    if area.w <= 0.0 || area.h <= 0.0 {
        return;
    }
    ui.push_clip(area);
    ui.rect(
        area,
        RectStyle {
            fill: Some(fill(bg, colors)),
            ..Default::default()
        },
    );
    let placed = place(area, mask.compact, mask.working.is_some());
    let cx = area.x + area.w / 2.0;
    let text_w = (area.w - 2.0 * PAD).clamp(0.0, MAX_TEXT_W);
    if let Some(badge) = placed.badge {
        ui.rect(
            badge,
            RectStyle {
                fill: Some(alpha(colors.accent, 34)),
                border: None,
                radius: BADGE / 2.0,
            },
        );
        let icon = Rect::new(
            badge.x + (BADGE - ICON) / 2.0,
            badge.y + (BADGE - ICON) / 2.0,
            ICON,
            ICON,
        );
        ui.icon(icon, Icon::Phone, colors.accent);
    }
    if let Some(y) = placed.title {
        let (pt, weight) = if mask.compact {
            (COMPACT_TITLE_PT, Weight::Semibold)
        } else {
            (TITLE_PT, Weight::Semibold)
        };
        let title = style(pt, weight, colors.text);
        centered(ui, cx, y, &mask.notice.title, &title, text_w);
    }
    if let Some(y) = placed.detail {
        let detail = style(DETAIL_PT, Weight::Regular, colors.text_dim);
        centered(ui, cx, y, mask.notice.detail, &detail, text_w);
    }
    if let (Some(y), Some(tab)) = (placed.working, &mask.working) {
        // "Working in" 用淡色，标题用正文色；太长时只省略标题。
        let lead = style(WORKING_PT, Weight::Regular, colors.text_dim);
        let name = style(WORKING_PT, Weight::Medium, colors.text);
        let prefix = "Working in ";
        let free = TextLayout::default();
        let lead_w = ui.measure(prefix, &lead, free).width;
        let layout = TextLayout {
            max_width: Some((text_w - lead_w).max(0.0)),
            overflow: Overflow::Ellipsis,
        };
        let name_w = ui.measure(tab, &name, layout).width;
        let x = cx - (lead_w + name_w) / 2.0;
        ui.text([x, y], prefix, &lead, free);
        ui.text([x + lead_w, y], tab, &name, layout);
    }
    let b = placed.button;
    if b.w > 0.0 && b.h > 0.0 {
        let flash = flash.clamp(0.0, 1.0);
        if flash > 0.0 {
            // 按键被挡下：按钮外面亮起一圈，再退掉。
            let grow = 3.0 + 3.0 * flash;
            ui.rect(
                Rect::new(b.x - grow, b.y - grow, b.w + 2.0 * grow, b.h + 2.0 * grow),
                RectStyle {
                    fill: None,
                    border: Some(Border {
                        width: 3.0,
                        color: alpha(colors.accent, (170.0 * flash).round() as u8),
                    }),
                    radius: BUTTON_RADIUS + grow,
                },
            );
        }
        let base = if hot {
            mix(colors.accent, colors.text, 0.18)
        } else {
            colors.accent
        };
        let fill = mix(base, on_accent(colors.accent), 0.25 * flash);
        ui.rect(
            b,
            RectStyle {
                fill: Some(alpha(fill, 255)),
                border: None,
                radius: BUTTON_RADIUS.min(b.h / 2.0),
            },
        );
        let label = style(LABEL_PT, Weight::Semibold, on_accent(colors.accent));
        ui.push_clip(b);
        centered(
            ui,
            b.x + b.w / 2.0,
            b.y + b.h / 2.0 + LABEL_PT * 0.35,
            TAKE_BACK,
            &label,
            (b.w - 16.0).max(0.0),
        );
        ui.pop_clip();
    }
    ui.pop_clip();
}

#[cfg(test)]
mod tests {
    use super::*;

    fn inside(inner: Rect, outer: Rect) -> bool {
        inner.x >= outer.x
            && inner.y >= outer.y
            && inner.x + inner.w <= outer.x + outer.w
            && inner.y + inner.h <= outer.y + outer.h
    }

    #[test]
    fn the_button_stays_inside_its_area() {
        for (w, h) in [
            (1000.0, 600.0),
            (700.0, 500.0),
            (300.0, 200.0),
            (200.0, 90.0),
            (120.0, 60.0),
            (18.0, 18.0),
            (0.0, 0.0),
        ] {
            let area = Rect::new(200.0, 80.0, w, h);
            for (compact, working) in [(false, true), (false, false), (true, false)] {
                let p = place(area, compact, working);
                assert!(inside(p.button, area), "{w}x{h}: {p:?}");
                if let Some(badge) = p.badge {
                    assert!(inside(badge, area), "{w}x{h}: {p:?}");
                }
                assert!(!contains(p.button, (area.x - 1.0, area.y)));
                // 按钮在所有的字下面。
                for y in [p.title, p.detail, p.working].into_iter().flatten() {
                    assert!(y < p.button.y, "{w}x{h}: {p:?}");
                    assert!(y > area.y);
                }
            }
        }
    }

    #[test]
    fn a_large_area_shows_everything_centered() {
        let area = Rect::new(240.0, 52.0, 760.0, 588.0);
        let p = place(area, false, true);
        assert!(p.badge.is_some() && p.title.is_some() && p.detail.is_some());
        assert!(p.working.is_some());
        assert_eq!(p.button.w, BUTTON_W);
        assert_eq!(p.button.h, BUTTON_H);
        let cx = area.x + area.w / 2.0;
        assert_eq!(p.button.x + p.button.w / 2.0, cx);
        assert_eq!(p.badge.unwrap().x + BADGE / 2.0, cx);
        // 上下的留白差不多：整块略高于正中。
        let above = p.badge.unwrap().y - area.y;
        let below = area.y + area.h - (p.button.y + p.button.h);
        assert!(above <= below && below - above < 60.0, "{above} {below}");
        // 没有手机在看的终端时没有那一行，按钮跟着往上收。
        let q = place(area, false, false);
        assert_eq!(q.working, None);
        assert!(q.title.is_some() && q.detail.is_some());
    }

    #[test]
    fn small_areas_fall_back_to_the_title_then_the_button() {
        // 一个矮 pane：紧凑版放得下标题和按钮。
        let pane = Rect::new(0.0, 0.0, 400.0, 120.0);
        let p = place(pane, true, false);
        assert!(p.badge.is_none() && p.detail.is_none() && p.working.is_none());
        assert!(p.title.is_some());
        // 整个 Sotty 的遮罩放不下全部时也退成标题加按钮。
        assert_eq!(place(pane, false, true), p);
        // 再矮只剩按钮，居中。
        let low = Rect::new(0.0, 0.0, 400.0, 50.0);
        let p = place(low, true, false);
        assert!(p.title.is_none());
        assert_eq!(p.button.y + p.button.h / 2.0, 25.0);
        // 太窄也只剩按钮。
        let narrow = Rect::new(0.0, 0.0, 150.0, 400.0);
        let p = place(narrow, false, true);
        assert!(p.title.is_none() && p.badge.is_none());
        assert!(p.button.w < BUTTON_W);
    }

    #[test]
    fn notices_read_as_sentences() {
        let remote = |connected| Owner::Remote {
            device: "Henry's iPhone".into(),
            connected,
        };
        let n = Notice::for_instance(&remote(true)).unwrap();
        assert_eq!(n.title, "Henry's iPhone is controlling Sotty");
        assert_eq!(n.detail, "Typing on this Mac is paused.");
        assert_eq!(
            Notice::for_instance(&remote(false)).unwrap().title,
            "Henry's iPhone disconnected"
        );
        assert_eq!(
            Notice::for_instance(&Owner::Unowned).unwrap().title,
            "No device is controlling Sotty"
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
                let full = Mask::full(n.clone(), Some("cargo test".into()));
                assert_eq!(
                    full.spoken(),
                    format!("{}. {} Working in cargo test.", n.title, n.detail)
                );
                let compact = Mask::compact(n.clone());
                assert_eq!(compact.spoken(), format!("{}. {}", n.title, n.detail));
            }
        }
    }

    #[test]
    fn the_fill_is_opaque_and_close_to_the_background() {
        let colors = sotty_render::theme::Theme::dark().ui;
        for bg in [Rgba::rgb(20, 20, 24), Rgba::new(250, 250, 250, 100)] {
            let f = fill(bg, &colors);
            assert_eq!(f.a, 255);
            for (a, b) in [(f.r, bg.r), (f.g, bg.g), (f.b, bg.b)] {
                assert!(a.abs_diff(b) <= 13, "{f:?} vs {bg:?}");
            }
        }
    }
}
