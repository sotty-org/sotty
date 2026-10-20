//! 自绘 tab 栏（设计草案 §5、§6.4；UI 决定见 `docs/design/kelp-core.md` 末尾）。
//!
//! 横排在窗口顶部，和透明标题栏同一行（`docs/design/kelp-shell.md` §2–§4）：栏的矩形和
//! 给红绿灯让出的起点由 [`crate::chrome`] 给出，栏高等于系统标题栏的高度。布局和命中测试
//! 是纯函数，画图只往 `UiList` 里写命令；只有模型或布局变化时才重建。
//!
//! tab 宽度按可用宽度均分再夹在上下限之间，不依赖 `measure_text` 的结果（它目前量出的
//! 宽度和实际画出的对不上）；标题超长时交给渲染器用省略号截断。

use kelp_render::theme::UiColors;
use kelp_render::ui::{
    Icon, Overflow, Rect, RectStyle, TextLayout, TextStyle, UiFont, UiList, Weight,
};

const PLUS_WIDTH: f32 = 34.0;
const MAX_TAB_WIDTH: f32 = 240.0;
/// 再窄就放不下状态图标、标题和关闭按钮了；tab 太多时超出的部分被裁掉。
const MIN_TAB_WIDTH: f32 = 72.0;
const TAB_INSET_Y: f32 = 4.0;
const PAD_X: f32 = 10.0;
const ICON: f32 = 12.0;
const CLOSE: f32 = 16.0;
const GAP: f32 = 6.0;
const TITLE_PT: f32 = 12.0;

/// agent 带着绕过权限确认的参数时，标题右边的标记。
/// 开着锁扣的挂锁：权限确认关掉了。
const BYPASS_ICON: Icon = Icon::Unlocked;
/// 悬停在 bypass 标记上时的原生 tooltip。
pub const BYPASS_TOOLTIP: &str = "Permissions bypassed";

/// tab 上显示的 agent 状态（设计草案 §6.4）。idle 和已读的 done 不显示。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum TabStatus {
    Working,
    /// 等权限、等输入、等登录；Codex 的 blocked 不带原因，也算这一种。
    Blocked,
    /// 完成了但用户还没看。
    Done,
    Error,
}

#[derive(Clone, Debug, PartialEq)]
pub struct TabItem {
    pub title: String,
    pub status: Option<TabStatus>,
    pub exited: bool,
    /// 前台的 agent 带着绕过权限确认的参数启动。
    pub bypass: bool,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Hit {
    Tab(usize),
    Close(usize),
    Plus,
}

#[derive(Clone, Debug, PartialEq)]
pub struct TabBarModel {
    pub tabs: Vec<TabItem>,
    pub active: usize,
    pub hovered: Option<Hit>,
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct TabRects {
    pub tab: Rect,
    pub icon: Rect,
    /// 标题区，tab 有 bypass 标记时右边要让给它（见 [`TabRects::title_for`]）。
    pub title: Rect,
    /// bypass 标记，在关闭按钮左边；位置固定，关闭按钮出现、消失时不跳。
    pub badge: Rect,
    pub close: Rect,
}

impl TabRects {
    pub fn title_for(&self, bypass: bool) -> Rect {
        if bypass {
            Rect::new(
                self.title.x,
                self.title.y,
                (self.badge.x - GAP - self.title.x).max(0.0),
                self.title.h,
            )
        } else {
            self.title
        }
    }
}

#[derive(Clone, Debug, PartialEq)]
pub struct Layout {
    pub bar: Rect,
    /// 第一个 tab 的左边界：左边让给红绿灯，这一段只是栏的底色和拖动区。
    pub start: f32,
    pub tabs: Vec<TabRects>,
    pub plus: Rect,
}

/// `bar` 是整条 tab 栏（逻辑 pt），`start` 是 tab 可以开始的 x（`Chrome::reserve_x`），
/// `active` 是活动 tab 的位置。tab 太多放不下时，整排向左平移，保证活动 tab 完整露出来；
/// 平移出 `start` 左边的部分被裁掉，不会画到红绿灯下面。
pub fn layout(bar: Rect, start: f32, count: usize, active: usize) -> Layout {
    let height = bar.h;
    let start = bar.x + start.clamp(0.0, bar.w);
    let avail = (bar.x + bar.w - PLUS_WIDTH - start).max(0.0);
    let tab_w = if count == 0 {
        0.0
    } else {
        (avail / count as f32).clamp(MIN_TAB_WIDTH, MAX_TAB_WIDTH)
    };
    let total = count as f32 * tab_w;
    let active_right = (active.min(count.saturating_sub(1)) + 1) as f32 * tab_w;
    let offset = (active_right - avail).clamp(0.0, (total - avail).max(0.0));
    let tabs = (0..count)
        .map(|i| {
            let x = start + i as f32 * tab_w - offset;
            let tab = Rect::new(x, bar.y, tab_w, height);
            let mid = bar.y + height / 2.0;
            let icon = Rect::new(x + PAD_X, mid - ICON / 2.0, ICON, ICON);
            let close = Rect::new(
                x + tab_w - PAD_X - CLOSE + 4.0,
                mid - CLOSE / 2.0,
                CLOSE,
                CLOSE,
            );
            let title_x = icon.x + ICON + GAP;
            let title = Rect::new(title_x, bar.y, (close.x - GAP - title_x).max(0.0), height);
            let badge = Rect::new(close.x - GAP - ICON, mid - ICON / 2.0, ICON, ICON);
            TabRects {
                tab,
                icon,
                title,
                badge,
                close,
            }
        })
        .collect();
    // 加号跟在最后一个 tab 后面，tab 太多时贴着右边。窗口窄到 `start` 右边放不下加号时
    // 宽度为 0：不画、点不到，也不伸出 tab 栏右边或者退到红绿灯下面。
    let plus_x = start + total.min(avail);
    let plus_w = if bar.x + bar.w - start >= PLUS_WIDTH {
        PLUS_WIDTH
    } else {
        0.0
    };
    let plus = Rect::new(plus_x, bar.y, plus_w, height);
    Layout {
        bar,
        start,
        tabs,
        plus,
    }
}

fn contains(r: Rect, x: f32, y: f32) -> bool {
    x >= r.x && x < r.x + r.w && y >= r.y && y < r.y + r.h
}

/// tab 实际露出来的区域：从 `start` 到加号。平移出去、被裁掉的部分点不到。
fn tab_area(layout: &Layout) -> Rect {
    Rect::new(
        layout.start,
        layout.bar.y,
        (layout.plus.x - layout.start).max(0.0),
        layout.bar.h,
    )
}

/// 逻辑像素坐标落在 tab 栏的哪里。加号优先：tab 太多时它盖在最后几个 tab 上面。
/// 栏里返回 None 的地方（空白、红绿灯让出的那一段）是拖动窗口的区域。
pub fn hit(layout: &Layout, x: f32, y: f32) -> Option<Hit> {
    if !contains(layout.bar, x, y) {
        return None;
    }
    if contains(layout.plus, x, y) {
        return Some(Hit::Plus);
    }
    if !contains(tab_area(layout), x, y) {
        return None;
    }
    let (i, rects) = layout
        .tabs
        .iter()
        .enumerate()
        .find(|(_, r)| contains(r.tab, x, y))?;
    Some(if contains(rects.close, x, y) {
        Hit::Close(i)
    } else {
        Hit::Tab(i)
    })
}

/// 指针（逻辑像素）下面要显示的 tooltip：只有落在某个有 bypass 标记的 tab 的标记图标上才有。
/// `bypass[i]` 是第 i 个 tab 有没有标记。被加号盖住的部分不算。
pub fn tooltip_at(
    layout: &Layout,
    bypass: &[bool],
    pointer: Option<(f32, f32)>,
) -> Option<&'static str> {
    let (x, y) = pointer?;
    if !contains(tab_area(layout), x, y) {
        return None;
    }
    layout
        .tabs
        .iter()
        .zip(bypass)
        .any(|(rects, &on)| on && contains(rects.badge, x, y))
        .then_some(BYPASS_TOOLTIP)
}

/// agent 把状态放进标题里（工作中是盲文 spinner，空闲是 ✳），tab 上已经有状态图标了，去掉它们。
/// 标题最多保留这么多个字符，再长 tab 和窗口标题都放不下。
pub const MAX_TITLE_CHARS: usize = 256;

/// 用 [`crate::sanitize::clean`] 去掉看不见的字符（它们能让标题倒着显示、伪装成别的内容），
/// 再去掉 agent 放在开头的状态字形，最多保留 [`MAX_TITLE_CHARS`] 个字符。
pub fn display_title(raw: &str) -> String {
    let clean = crate::sanitize::clean(raw, usize::MAX);
    clean
        .trim_start_matches(|c: char| {
            ('\u{2800}'..='\u{28FF}').contains(&c) || c == '✳' || c.is_whitespace()
        })
        .trim_end()
        .chars()
        .take(MAX_TITLE_CHARS)
        .collect()
}

/// 按模型重建 tab 栏的绘制命令。
/// 颜色来自当前主题的 `UiColors`（`renderer.theme().ui`）。
pub fn build(ui: &mut UiList, model: &TabBarModel, layout: &Layout, colors: &UiColors) {
    ui.clear();
    ui.rect(
        layout.bar,
        RectStyle {
            fill: Some(colors.tab_bar_bg),
            ..Default::default()
        },
    );
    let bar = layout.bar;
    ui.hairline(
        Rect::new(bar.x, bar.y + bar.h - 1.0, bar.w, 1.0),
        colors.separator,
    );

    ui.push_clip(tab_area(layout));
    for (i, (item, rects)) in model.tabs.iter().zip(&layout.tabs).enumerate() {
        let active = i == model.active;
        let hovered = matches!(model.hovered, Some(Hit::Tab(h) | Hit::Close(h)) if h == i);
        let bg = Rect::new(
            rects.tab.x + 2.0,
            bar.y + TAB_INSET_Y,
            rects.tab.w - 4.0,
            bar.h - 2.0 * TAB_INSET_Y,
        );
        if active || hovered {
            let fill = if active {
                colors.tab_active_bg
            } else {
                colors.tab_hover_bg
            };
            ui.rect(
                bg,
                RectStyle {
                    fill: Some(fill),
                    border: None,
                    radius: 6.0,
                },
            );
        }
        // 相邻两个都不是活动 tab 时，中间画一条竖线隔开。
        let next_active = i + 1 == model.active;
        if !active && !next_active && i + 1 < model.tabs.len() {
            let x = rects.tab.x + rects.tab.w;
            ui.hairline(
                Rect::new(x, bar.y + 10.0, 1.0, bar.h - 20.0),
                colors.separator,
            );
        }

        match item.status {
            Some(TabStatus::Working) => {
                ui.animated()
                    .icon(rects.icon, Icon::Spinner, colors.text_dim)
            }
            Some(TabStatus::Blocked) => ui.icon(rects.icon, Icon::Dot, colors.status_blocked),
            Some(TabStatus::Done) => ui.icon(rects.icon, Icon::Dot, colors.status_done),
            Some(TabStatus::Error) => ui.icon(rects.icon, Icon::Warning, colors.status_error),
            None => {}
        }
        // 进程退出后 agent 也不在了，不画。
        let bypass = item.bypass && !item.exited;
        if bypass {
            ui.icon(rects.badge, BYPASS_ICON, colors.text_dim);
        }
        let title_rect = rects.title_for(bypass);

        let style = TextStyle {
            font: UiFont::System,
            size_pt: TITLE_PT,
            weight: if active {
                Weight::Medium
            } else {
                Weight::Regular
            },
            color: if active && !item.exited {
                colors.text
            } else {
                colors.text_dim
            },
        };
        // 基线大致在垂直居中偏下，不依赖 measure_text 的 ascent。
        let baseline = bar.y + bar.h / 2.0 + TITLE_PT * 0.36;
        let title = if item.exited {
            "Process exited"
        } else {
            &item.title
        };
        let layout = TextLayout {
            max_width: Some(title_rect.w),
            overflow: Overflow::Ellipsis,
        };
        // 截断量得不准时也不会画到 bypass 标记、× 和相邻的 tab 上。
        ui.push_clip(title_rect);
        ui.text([title_rect.x, baseline], title, &style, layout);
        ui.pop_clip();

        if active || hovered {
            if model.hovered == Some(Hit::Close(i)) {
                ui.rect(
                    rects.close,
                    RectStyle {
                        fill: Some(colors.close_hover_bg),
                        border: None,
                        radius: 4.0,
                    },
                );
            }
            let inner = Rect::new(
                rects.close.x + 4.0,
                rects.close.y + 4.0,
                CLOSE - 8.0,
                CLOSE - 8.0,
            );
            ui.icon(inner, Icon::Close, colors.text_dim);
        }
    }
    ui.pop_clip();

    if layout.plus.w == 0.0 {
        return;
    }
    if model.hovered == Some(Hit::Plus) {
        let bg = Rect::new(
            layout.plus.x + 4.0,
            bar.y + TAB_INSET_Y,
            PLUS_WIDTH - 8.0,
            bar.h - 2.0 * TAB_INSET_Y,
        );
        ui.rect(
            bg,
            RectStyle {
                fill: Some(colors.tab_hover_bg),
                border: None,
                radius: 6.0,
            },
        );
    }
    let plus = Rect::new(
        layout.plus.x + (PLUS_WIDTH - ICON) / 2.0,
        bar.y + (bar.h - ICON) / 2.0,
        ICON,
        ICON,
    );
    ui.icon(plus, Icon::Plus, colors.text_dim);
}

#[cfg(test)]
mod tests {
    use kelp_render::ui::Rgba;

    use super::*;

    /// macOS 27 的透明标题栏高 32 pt（设计文档 §2.2）。
    const H: f32 = 32.0;

    /// 没有红绿灯让位的横排 tab 栏。
    fn layout(count: usize, width: f32, active: usize) -> Layout {
        super::layout(Rect::new(0.0, 0.0, width, H), 0.0, count, active)
    }

    #[test]
    fn tabs_share_width_within_bounds() {
        let l = layout(3, 900.0, 0);
        let widths: Vec<f32> = l.tabs.iter().map(|t| t.tab.w).collect();
        assert!(widths.iter().all(|w| *w == MAX_TAB_WIDTH), "{widths:?}");
        assert_eq!(l.plus.x, 3.0 * MAX_TAB_WIDTH);

        let l = layout(5, 600.0, 0);
        let w = l.tabs[0].tab.w;
        assert!((w - (600.0 - PLUS_WIDTH) / 5.0).abs() < 0.01);
        assert_eq!(l.tabs[4].tab.x + w, l.plus.x);
    }

    #[test]
    fn plus_stays_inside_a_narrow_bar() {
        let reserve = 77.0;
        for width in [
            0.0,
            50.0,
            reserve,
            reserve + PLUS_WIDTH - 1.0,
            reserve + PLUS_WIDTH,
        ] {
            for count in [0, 1, 3] {
                let bar = Rect::new(0.0, 0.0, width, H);
                let l = super::layout(bar, reserve, count, 0);
                let p = l.plus;
                assert!(p.x + p.w <= width + 0.01, "{width} {count}: {p:?}");
                assert!(p.w == 0.0 || p.x >= reserve, "{width} {count}: {p:?}");
                if p.w == 0.0 {
                    assert_ne!(hit(&l, p.x, H / 2.0), Some(Hit::Plus));
                }
            }
        }
        // 刚好放得下时照常显示
        let l = super::layout(Rect::new(0.0, 0.0, reserve + PLUS_WIDTH, H), reserve, 0, 0);
        assert_eq!(l.plus.w, PLUS_WIDTH);
    }

    #[test]
    fn many_tabs_keep_a_minimum_width_and_the_plus_stays_visible() {
        let l = layout(20, 600.0, 0);
        assert!(l.tabs.iter().all(|t| t.tab.w == MIN_TAB_WIDTH));
        assert!(
            l.plus.x + l.plus.w <= 600.0 + 0.01,
            "plus must stay inside the bar"
        );
    }

    #[test]
    fn active_tab_scrolls_into_view_when_tabs_overflow() {
        let (n, w) = (20, 600.0);
        for active in [0, 7, 19] {
            let l = layout(n, w, active);
            let t = l.tabs[active].tab;
            assert!(
                t.x >= 0.0 && t.x + t.w <= l.plus.x + 0.01,
                "active {active} at {t:?}"
            );
            assert_eq!(hit(&l, t.x + 1.0, H / 2.0), Some(Hit::Tab(active)));
        }
        // 放得下时不平移。
        assert_eq!(layout(3, 900.0, 2).tabs[0].tab.x, 0.0);
        // 最后一个 tab 活动时，它的右边正好贴着加号。
        let l = layout(n, w, n - 1);
        let last = l.tabs[n - 1].tab;
        assert!((last.x + last.w - l.plus.x).abs() < 0.01);
    }

    #[test]
    fn rects_inside_a_tab_do_not_overlap() {
        for t in layout(3, 700.0, 0).tabs {
            assert!(t.icon.x >= t.tab.x);
            assert!(t.title.x >= t.icon.x + t.icon.w);
            // 有 bypass 标记时标题让出位置，标记在 × 左边。
            let shrunk = t.title_for(true);
            assert!(shrunk.x + shrunk.w <= t.badge.x);
            assert!(t.badge.x + t.badge.w <= t.close.x);
            assert!(t.badge.x >= t.tab.x);
            assert!(t.title.x + t.title.w <= t.close.x);
            assert!(t.close.x + t.close.w <= t.tab.x + t.tab.w);
        }
    }

    /// tooltip 只在 bypass 标记的图标上出现；tab 关掉、切换（布局变了）之后按新的布局算，
    /// 不残留。
    #[test]
    fn bypass_tooltip_only_over_the_badge() {
        let l = layout(3, 900.0, 0);
        let bypass = [false, true, false];
        let center = |r: Rect| Some((r.x + r.w / 2.0, r.y + r.h / 2.0));
        assert_eq!(
            tooltip_at(&l, &bypass, center(l.tabs[1].badge)),
            Some(BYPASS_TOOLTIP)
        );
        // 别的 tab 的同一位置、同一 tab 的标题和图标、指针不在窗口里：都没有。
        assert_eq!(tooltip_at(&l, &bypass, center(l.tabs[0].badge)), None);
        assert_eq!(tooltip_at(&l, &bypass, center(l.tabs[1].title)), None);
        assert_eq!(tooltip_at(&l, &bypass, center(l.tabs[1].icon)), None);
        assert_eq!(tooltip_at(&l, &bypass, None), None);
        // 那个 tab 关掉了：剩下的两个都没有标记，同一个指针位置不再有 tooltip。
        let after_close = layout(2, 900.0, 0);
        assert_eq!(
            tooltip_at(&after_close, &[false, false], center(l.tabs[1].badge)),
            None
        );
        // tab 很多、切到最后一个，整排左移：按新位置算。
        let many = layout(30, 900.0, 0);
        let mut flags = vec![false; 30];
        flags[29] = true;
        let scrolled = layout(30, 900.0, 29);
        let badge = center(scrolled.tabs[29].badge);
        assert_eq!(tooltip_at(&scrolled, &flags, badge), Some(BYPASS_TOOLTIP));
        assert_eq!(tooltip_at(&many, &flags, badge), None);
    }

    /// 左边让给红绿灯（设计文档 §2.3）：tab 从 `start` 开始，那一段点下去是拖动区（None）；
    /// tab 多到要平移时，移出 `start` 左边的部分点不到，也不显示 tooltip。
    #[test]
    fn tabs_start_after_the_traffic_lights() {
        let bar = Rect::new(0.0, 0.0, 900.0, H);
        let start = 77.0;
        let l = super::layout(bar, start, 3, 0);
        assert_eq!(l.start, start);
        assert_eq!(l.tabs[0].tab.x, start);
        assert_eq!(
            hit(&l, 30.0, H / 2.0),
            None,
            "traffic light area is for dragging"
        );
        assert_eq!(hit(&l, start + 5.0, H / 2.0), Some(Hit::Tab(0)));
        assert_eq!(l.plus.x, start + 3.0 * MAX_TAB_WIDTH);

        let n = 30;
        let scrolled = super::layout(bar, start, n, n - 1);
        let last = scrolled.tabs[n - 1].tab;
        assert!(last.x >= start && (last.x + last.w - scrolled.plus.x).abs() < 0.01);
        assert!(
            scrolled.tabs[0].tab.x < start,
            "first tabs are scrolled out"
        );
        assert_eq!(hit(&scrolled, start - 1.0, H / 2.0), None);
        let mut flags = vec![false; n];
        flags[0] = true;
        let badge = scrolled.tabs[0].badge;
        assert!(badge.x + badge.w < start);
        assert_eq!(
            tooltip_at(&scrolled, &flags, Some((badge.x + 1.0, badge.y + 1.0))),
            None
        );
    }

    #[test]
    fn hit_testing() {
        let l = layout(2, 800.0, 0);
        let mid = H / 2.0;
        assert_eq!(hit(&l, 30.0, mid), Some(Hit::Tab(0)));
        assert_eq!(hit(&l, MAX_TAB_WIDTH + 30.0, mid), Some(Hit::Tab(1)));
        let c = l.tabs[1].close;
        assert_eq!(
            hit(&l, c.x + c.w / 2.0, c.y + c.h / 2.0),
            Some(Hit::Close(1))
        );
        assert_eq!(hit(&l, l.plus.x + 5.0, mid), Some(Hit::Plus));
        // 空白处、tab 栏下方都不算。
        assert_eq!(hit(&l, 700.0, mid), None);
        assert_eq!(hit(&l, 30.0, H + 1.0), None);
    }

    /// 离屏画一次 tab 栏（不开窗口），检查活动 tab 的底色、栏的底色，以及状态图标真的画出来了。
    #[test]
    fn tab_bar_renders_offscreen() {
        use std::sync::Arc;

        use kelp_render::{FrameOutcome, GpuContext, Renderer};

        let scale = 2.0;
        let (w, h) = (640.0_f32, 120.0_f32);
        let mut renderer = Renderer::new_offscreen(
            GpuContext::new().unwrap(),
            ((w * scale) as u32, (h * scale) as u32),
            f64::from(scale),
            crate::app::render_config(&crate::config::Config::default()),
            Arc::new(|| {}),
        )
        .unwrap();
        let item = |title: &str, status| TabItem {
            title: title.into(),
            status,
            exited: false,
            bypass: false,
        };
        let model = TabBarModel {
            tabs: vec![
                item("~/src/kelp", None),
                TabItem {
                    bypass: true,
                    ..item("claude", Some(TabStatus::Blocked))
                },
                item("build", Some(TabStatus::Error)),
                item("codex", Some(TabStatus::Working)),
                item("done", Some(TabStatus::Done)),
            ],
            active: 0,
            hovered: Some(Hit::Close(0)),
        };
        let l = layout(model.tabs.len(), w, model.active);
        let colors = kelp_render::theme::Theme::dark().ui;
        let mut ui = UiList::new(renderer.text_measurer());
        build(&mut ui, &model, &l, &colors);

        let mut outcome = FrameOutcome::Skipped(kelp_render::SkipReason::Timeout);
        for _ in 0..200 {
            let mut frame = renderer.begin_frame();
            frame.ui(&mut ui);
            outcome = frame.present();
            if !matches!(outcome, FrameOutcome::NeedsRedraw(_)) {
                break;
            }
            std::thread::sleep(std::time::Duration::from_millis(10));
        }
        assert!(matches!(outcome, FrameOutcome::Presented(_)), "{outcome:?}");

        let (pw, _, px) = renderer.read_offscreen().unwrap();
        // read_offscreen 返回 RGBA8；坐标是逻辑像素，乘 scale 换成物理像素。
        let at = |x: f32, y: f32| {
            let i = (((y * scale) as u32 * pw + (x * scale) as u32) * 4) as usize;
            Rgba::rgb(px[i], px[i + 1], px[i + 2])
        };
        // 活动 tab 圆角底色里、文字上方的一点。
        assert_eq!(
            at(l.tabs[0].tab.x + 20.0, TAB_INSET_Y + 2.0),
            colors.tab_active_bg
        );
        // 加号右边的空白是栏的底色。
        assert_eq!(at(w - 4.0, 2.0), colors.tab_bar_bg);
        // blocked 的圆点和 error 的三角在图标格子中心附近。
        let center = |r: Rect| at(r.x + r.w / 2.0, r.y + r.h / 2.0);
        assert_eq!(center(l.tabs[1].icon), colors.status_blocked);
        // 三角是空心的，中心可能正好是底色，所以数图标格子里有多少像素不是底色。
        let inked = |r: Rect| {
            let (x0, y0) = (r.x as u32, r.y as u32);
            (0..(r.h as u32 * 2))
                .flat_map(|dy| (0..(r.w as u32 * 2)).map(move |dx| (dx, dy)))
                .filter(|&(dx, dy)| {
                    at(x0 as f32 + dx as f32 / scale, y0 as f32 + dy as f32 / scale)
                        != colors.tab_bar_bg
                })
                .count()
        };
        assert!(inked(l.tabs[2].icon) > 10, "warning icon not drawn");
        assert!(inked(l.tabs[1].badge) > 10, "bypass badge not drawn");
        assert_eq!(inked(l.tabs[2].badge), 0, "no badge without bypass");
        assert_eq!(center(l.tabs[4].icon), colors.status_done);
    }

    /// 后台 tab 处于 working 时，按 app 的等待策略跑几秒，spinner 要一直往前转。模拟真实
    /// 循环里 present 之后过一会儿才在 about_to_wait 读 `next_wakeup`：那时动画的时间点
    /// 可能已经过去了。
    #[test]
    fn working_spinner_keeps_advancing_for_seconds() {
        use std::sync::Arc;
        use std::time::{Duration, Instant};

        use kelp_render::{GpuContext, Renderer};

        let scale = 2.0;
        let w = 400.0_f32;
        let mut renderer = Renderer::new_offscreen(
            GpuContext::new().unwrap(),
            ((w * scale) as u32, (H * scale) as u32),
            f64::from(scale),
            crate::app::render_config(&crate::config::Config::default()),
            Arc::new(|| {}),
        )
        .unwrap();
        let model = TabBarModel {
            tabs: vec![
                TabItem {
                    title: "shell".into(),
                    status: None,
                    exited: false,
                    bypass: false,
                },
                TabItem {
                    title: "claude".into(),
                    status: Some(TabStatus::Working),
                    exited: false,
                    bypass: false,
                },
            ],
            active: 0,
            hovered: None,
        };
        let l = layout(model.tabs.len(), w, model.active);
        let colors = kelp_render::theme::Theme::dark().ui;
        let mut ui = UiList::new(renderer.text_measurer());
        build(&mut ui, &model, &l, &colors);

        let icon = l.tabs[1].icon;
        let spinner_pixels = |renderer: &Renderer| -> Vec<u8> {
            let (pw, _, px) = renderer.read_offscreen().unwrap();
            let mut out = Vec::new();
            for y in (icon.y * scale) as u32..((icon.y + icon.h) * scale) as u32 {
                for x in (icon.x * scale) as u32..((icon.x + icon.w) * scale) as u32 {
                    let i = ((y * pw + x) * 4) as usize;
                    out.extend_from_slice(&px[i..i + 3]);
                }
            }
            out
        };

        let started = Instant::now();
        let mut frames = 0;
        let mut distinct = std::collections::HashSet::new();
        while started.elapsed() < Duration::from_secs(2) {
            let mut frame = renderer.begin_frame();
            frame.ui(&mut ui);
            frame.present();
            frames += 1;
            distinct.insert(spinner_pixels(&renderer));
            // 真实循环里 present 和 about_to_wait 之间还要处理别的事件。故意等过一格（1/8 s），
            // 让读到的动画时间点一定已经过去：这正是 spinner 停住的情况。
            std::thread::sleep(Duration::from_millis(130));
            match crate::app::wake_plan(false, renderer.next_wakeup(), None, Instant::now()) {
                crate::app::Wake::At(t) => {
                    std::thread::sleep(t.saturating_duration_since(Instant::now()))
                }
                crate::app::Wake::Now => {}
                crate::app::Wake::Wait => panic!("spinner stopped after {frames} frames"),
            }
        }
        // 8 fps 跑 2 s 大约 16 帧；只要求它没停、画面确实在变。
        assert!(frames >= 10, "only {frames} frames");
        assert!(
            distinct.len() >= 4,
            "spinner did not move: {} distinct images",
            distinct.len()
        );
    }

    #[test]
    fn agent_status_glyphs_are_stripped_from_titles() {
        assert_eq!(display_title("⠋ fix the parser"), "fix the parser");
        assert_eq!(display_title("✳ Claude Code"), "Claude Code");
        assert_eq!(display_title("~/src/kelp"), "~/src/kelp");
        assert_eq!(display_title("  "), "");
        // 控制字符、bidi 控制符去掉，长度有上限。
        assert_eq!(display_title("a\u{202E}b\u{7}c\u{2066}"), "abc");
        assert_eq!(
            display_title(&"x".repeat(1000)).chars().count(),
            MAX_TITLE_CHARS
        );
    }
}
