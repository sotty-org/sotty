//! 分屏的 chrome（`docs/design/splits.md` §1、§3）：分隔线、失焦变暗和焦点框，画在所有 pane
//! 之上的一个 `UiList` 里。
//!
//! - 变暗：没有焦点的 pane 上盖一层它自己默认背景色的半透明矩形，alpha = 1 − opacity，
//!   文字和图片朝背景色褪（和 Ghostty 的 `unfocused-split-opacity` 一样）。
//! - 焦点框：默认不画；只有 opacity = 1（不变暗）时，在焦点 pane 四周画 1 pt 的强调色边框，
//!   否则就没有别的提示了。
//! - 只有一个 pane（或者放大）时什么都不画。

use kelp_core::Rgb;
use kelp_render::theme::UiColors;
use kelp_render::ui::{Border, Rect, RectStyle, Rgba, UiList};

use crate::pane_tree::{Layout, PaneId};

/// `window.unfocused_split_opacity` 的默认值和范围（1 表示不变暗）
pub const DEFAULT_UNFOCUSED_OPACITY: f32 = 0.8;
pub const MIN_UNFOCUSED_OPACITY: f32 = 0.15;

/// 焦点框的粗细（逻辑像素）
const FOCUS_BORDER: f32 = 1.0;

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Shape {
    pub rect: Rect,
    pub style: RectStyle,
}

/// 要画的矩形，按绘制顺序：变暗层、分隔线、焦点框。`bg` 给出每个 pane 的默认背景色（快照的
/// 调色板，程序可能用 OSC 11 改过）。`opacity` 超出范围时夹到 0.15–1，不是数时用默认值
pub fn shapes(
    layout: &Layout,
    focused: PaneId,
    bg: impl Fn(PaneId) -> Rgb,
    opacity: f32,
    colors: &UiColors,
) -> Vec<Shape> {
    let mut out = Vec::new();
    if layout.panes.len() <= 1 {
        return out;
    }
    let opacity = if opacity.is_nan() {
        DEFAULT_UNFOCUSED_OPACITY
    } else {
        opacity.clamp(MIN_UNFOCUSED_OPACITY, 1.0)
    };
    let alpha = ((1.0 - opacity) * 255.0).round() as u8;
    if alpha > 0 {
        for &(id, rect) in layout.panes.iter().filter(|(id, _)| *id != focused) {
            let c = bg(id);
            out.push(Shape {
                rect,
                style: RectStyle {
                    fill: Some(Rgba::new(c.r, c.g, c.b, alpha)),
                    ..Default::default()
                },
            });
        }
    }
    for d in &layout.dividers {
        out.push(Shape {
            rect: d.rect,
            style: RectStyle {
                fill: Some(colors.separator),
                ..Default::default()
            },
        });
    }
    if alpha == 0
        && let Some(rect) = layout.rect_of(focused)
    {
        out.push(Shape {
            rect,
            style: RectStyle {
                border: Some(Border {
                    width: FOCUS_BORDER,
                    color: colors.accent,
                }),
                ..Default::default()
            },
        });
    }
    out
}

/// 重建分屏 chrome 的 `UiList`，参数同 [`shapes`]
pub fn build(
    ui: &mut UiList,
    layout: &Layout,
    focused: PaneId,
    bg: impl Fn(PaneId) -> Rgb,
    opacity: f32,
    colors: &UiColors,
) {
    ui.clear();
    for s in shapes(layout, focused, bg, opacity, colors) {
        ui.rect(s.rect, s.style);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::pane_tree::{LayoutParams, PaneIds, PaneTree, SplitDir};
    use kelp_render::theme::Theme;

    fn colors() -> UiColors {
        Theme::dark().ui
    }

    /// 左右两个 pane，焦点在右边的 b
    fn two() -> (Layout, PaneId, PaneId) {
        let p = LayoutParams {
            area: Rect::new(0.0, 0.0, 800.0, 600.0),
            scale: 2.0,
            divider: 1.0,
            min: (90.0, 60.0),
        };
        let mut ids = PaneIds::default();
        let (a, b) = (ids.alloc(), ids.alloc());
        let mut t = PaneTree::new(a);
        assert!(t.split(a, SplitDir::Right, b, &p));
        let mut l = Layout::default();
        t.layout(&p, &mut l);
        (l, a, b)
    }

    const BG: Rgb = Rgb {
        r: 10,
        g: 20,
        b: 30,
    };

    #[test]
    fn dims_unfocused_panes_with_their_own_background() {
        let (l, a, b) = two();
        let s = shapes(&l, b, |_| BG, 0.8, &colors());
        assert_eq!(s.len(), 2, "{s:?}");
        assert_eq!(s[0].rect, l.rect_of(a).unwrap());
        assert_eq!(s[0].style.fill, Some(Rgba::new(10, 20, 30, 51)));
        assert_eq!(s[0].style.border, None);
        assert_eq!(s[1].rect, l.dividers[0].rect);
        assert_eq!(s[1].style.fill, Some(colors().separator));
    }

    #[test]
    fn opacity_one_draws_a_focus_border_instead_of_dimming() {
        let (l, _, b) = two();
        let s = shapes(&l, b, |_| BG, 1.0, &colors());
        assert_eq!(s.len(), 2, "{s:?}");
        assert_eq!(s[0].rect, l.dividers[0].rect);
        assert_eq!(s[1].rect, l.rect_of(b).unwrap());
        assert_eq!(s[1].style.fill, None);
        assert_eq!(
            s[1].style.border,
            Some(Border {
                width: 1.0,
                color: colors().accent
            })
        );
    }

    #[test]
    fn opacity_is_clamped_and_nan_uses_the_default() {
        let (l, _, b) = two();
        let alpha = |o: f32| shapes(&l, b, |_| BG, o, &colors())[0].style.fill.unwrap().a;
        assert_eq!(alpha(0.0), 217, "夹到 0.15");
        assert_eq!(alpha(f32::NAN), 51, "默认 0.8");
        // 大于 1 夹到 1：不变暗，第一个是分隔线
        let s = shapes(&l, b, |_| BG, 3.0, &colors());
        assert_eq!(s[0].rect, l.dividers[0].rect);
    }

    #[test]
    fn one_pane_draws_nothing() {
        let mut ids = PaneIds::default();
        let a = ids.alloc();
        let l = Layout {
            panes: vec![(a, Rect::new(0.0, 0.0, 800.0, 600.0))],
            dividers: Vec::new(),
        };
        assert!(shapes(&l, a, |_| BG, 0.8, &colors()).is_empty());
        assert!(shapes(&l, a, |_| BG, 1.0, &colors()).is_empty());
    }

    #[test]
    fn each_pane_is_dimmed_with_its_own_color() {
        let (l, a, b) = two();
        let red = Rgb { r: 200, g: 0, b: 0 };
        let s = shapes(&l, a, |id| if id == b { red } else { BG }, 0.6, &colors());
        assert_eq!(s[0].rect, l.rect_of(b).unwrap());
        assert_eq!(s[0].style.fill, Some(Rgba::new(200, 0, 0, 102)));
    }
}
