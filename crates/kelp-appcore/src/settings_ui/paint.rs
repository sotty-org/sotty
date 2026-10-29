use super::*;
use kelp_render::{
    theme::{Theme, UiColors},
    ui::{Border, Icon, RectStyle, Rgba, TextLayout, TextStyle, UiList},
};

fn box_fill(list: &mut UiList, r: Rect, color: Rgba, radius: f32) {
    list.rect(
        r,
        RectStyle {
            fill: Some(color),
            radius,
            ..Default::default()
        },
    );
}
fn stroke(list: &mut UiList, r: Rect, color: Rgba, width: f32) {
    list.rect(
        r,
        RectStyle {
            border: Some(Border { width, color }),
            radius: 6.0,
            ..Default::default()
        },
    );
}
fn words(list: &mut UiList, s: &str, r: Rect, size: f32, color: Rgba, bold: bool) {
    list.text(
        [r.x, r.y + size],
        s,
        &TextStyle {
            font: UiFont::System,
            size_pt: size,
            weight: if bold { Weight::Bold } else { Weight::Regular },
            color,
        },
        TextLayout {
            max_width: Some(r.w.max(1.0)),
            ..Default::default()
        },
    );
}
pub(super) fn utf16_prefix(s: &str, n: usize) -> &str {
    let mut count = 0;
    for (i, c) in s.char_indices() {
        if count + c.len_utf16() > n {
            return &s[..i];
        }
        count += c.len_utf16();
    }
    s
}
impl SettingsPage {
    pub fn paint(&mut self, list: &mut UiList, dark: bool) {
        self.dark = dark;
        self.layout(self.width, self.height);
        list.clear();
        let theme = if dark { Theme::dark() } else { Theme::light() };
        let ui = &theme.ui;
        box_fill(
            list,
            Rect::new(0.0, 0.0, self.width, self.height),
            ui.tab_bar_bg,
            0.0,
        );
        box_fill(
            list,
            Rect::new(
                self.sidebar(),
                TITLE,
                self.width - self.sidebar(),
                self.height - TITLE,
            ),
            ui.tab_active_bg,
            0.0,
        );
        list.hairline(
            Rect::new(self.sidebar(), TITLE, 0.0, self.height - TITLE),
            ui.separator,
        );
        list.hairline(Rect::new(0.0, TITLE, self.width, 0.0), ui.separator);
        list.hairline(
            Rect::new(self.sidebar(), BODY_TOP, self.width - self.sidebar(), 0.0),
            ui.separator,
        );
        for region in [Region::Chrome, Region::Content, Region::Popup] {
            if region == Region::Popup {
                if self.picker.is_none() {
                    continue;
                }
                let r = self.popup_rect();
                // 设置弹层不带系统模糊，底色必须不透明，避免底层表单文字穿透。
                box_fill(
                    list,
                    r,
                    Rgba {
                        a: 255,
                        ..ui.overlay_bg
                    },
                    6.0,
                );
                stroke(list, r, ui.overlay_border, 1.0);
            }
            let clip = match region {
                Region::Content => self.viewport(),
                Region::Popup => self.popup_rect(),
                Region::Chrome => Rect::new(0.0, 0.0, self.width, self.height),
            };
            list.push_clip(clip);
            if region == Region::Content {
                for y in &self.separators {
                    list.hairline(
                        Rect::new(
                            self.sidebar() + 24.0,
                            *y,
                            self.width - self.sidebar() - 48.0,
                            0.0,
                        ),
                        ui.separator,
                    );
                }
                if let Some(r) = self.preview {
                    self.paint_preview(list, r, &theme, dark);
                }
                if let Some(target) = &self.highlight
                    && let Some((_, r)) = self.targets.iter().find(|(id, _)| id == target)
                {
                    stroke(list, *r, ui.accent, 1.0);
                }
            }
            for l in self.labels.iter().filter(|l| l.region == region) {
                words(
                    list,
                    &l.text,
                    l.rect,
                    l.size,
                    if l.error {
                        ui.status_error
                    } else if l.dim {
                        ui.text_dim
                    } else {
                        ui.text
                    },
                    l.heading,
                );
            }
            for c in self.controls.iter().filter(|c| c.region == region) {
                if !self.visible(c) {
                    continue;
                }
                if region == Region::Popup && c.role == "option" {
                    let p = self.popup_rect();
                    list.push_clip(Rect::new(p.x, p.y + 80.0, p.w, (p.h - 86.0).max(1.0)));
                }
                self.paint_control(list, c, ui);
                if region == Region::Popup && c.role == "option" {
                    list.pop_clip();
                }
            }
            list.pop_clip();
        }
        let v = self.viewport();
        if self.content_height > v.h && self.picker.is_none() {
            let h = (v.h * v.h / self.content_height).max(24.0);
            box_fill(
                list,
                Rect::new(
                    self.width - 6.0,
                    v.y + (v.h - h) * self.scroll / (self.content_height - v.h),
                    3.0,
                    h,
                ),
                ui.separator,
                1.5,
            );
        }
    }
    fn paint_control(&self, list: &mut UiList, c: &Control, ui: &UiColors) {
        let r = c.rect;
        let hovered = self.hover.as_deref() == Some(&c.id);
        let focused = self.focused && self.focus.as_deref() == Some(&c.id);
        let color = if c.enabled { ui.text } else { ui.text_dim };
        if c.role == "switch" {
            box_fill(
                list,
                r,
                if c.value == true && c.enabled {
                    ui.accent
                } else {
                    ui.separator
                },
                r.h / 2.0,
            );
            box_fill(
                list,
                Rect::new(
                    r.x + if c.value == true {
                        r.w - r.h + 2.0
                    } else {
                        2.0
                    },
                    r.y + 2.0,
                    r.h - 4.0,
                    r.h - 4.0,
                ),
                Theme::light().ui.tab_active_bg,
                r.h / 2.0,
            );
            if focused {
                stroke(
                    list,
                    Rect::new(r.x - 3.0, r.y - 3.0, r.w + 6.0, r.h + 6.0),
                    ui.accent,
                    2.0,
                );
            }
            return;
        }
        let field = matches!(c.role, "button" | "textbox" | "popup");
        if field || c.selected || hovered {
            box_fill(
                list,
                r,
                if hovered {
                    ui.tab_hover_bg
                } else if c.selected {
                    ui.tab_active_bg
                } else {
                    ui.tab_bar_bg
                },
                6.0,
            );
        }
        if field {
            stroke(list, r, ui.separator, 1.0);
        }
        if focused {
            stroke(list, r, ui.accent, 2.0);
        }
        let inner = Rect::new(r.x + 10.0, r.y + (r.h - 16.0) / 2.0, r.w - 20.0, 18.0);
        if c.role == "textbox" {
            list.push_clip(Rect::new(
                r.x + 7.0,
                r.y + 2.0,
                (r.w - 14.0).max(1.0),
                r.h - 4.0,
            ));
            let draft = self.draft.as_ref().filter(|d| d.id == c.id);
            let value = draft
                .map(|d| d.text.as_str())
                .unwrap_or_else(|| text(&c.value));
            let style = TextStyle {
                font: UiFont::System,
                size_pt: 12.0,
                weight: Weight::Regular,
                color,
            };
            let measured = |s: &str| list.measure(s, &style, TextLayout::default()).width;
            let caret = draft
                .map(|d| measured(utf16_prefix(value, d.selection[0] + d.selection[1])))
                .unwrap_or(0.0);
            let offset = (caret - inner.w + 2.0).max(0.0);
            let x = inner.x - offset;
            if let Some(d) = draft {
                let start = measured(utf16_prefix(value, d.selection[0]));
                if d.selection[1] > 0 {
                    let mut fill = ui.accent;
                    fill.a = 70;
                    box_fill(
                        list,
                        Rect::new(x + start, r.y + 5.0, (caret - start).max(1.0), r.h - 10.0),
                        fill,
                        1.0,
                    );
                }
                if d.marked[1] > 0 {
                    let a = list
                        .measure(
                            utf16_prefix(value, d.marked[0]),
                            &style,
                            TextLayout::default(),
                        )
                        .width;
                    let b = list
                        .measure(
                            utf16_prefix(value, d.marked[0] + d.marked[1]),
                            &style,
                            TextLayout::default(),
                        )
                        .width;
                    list.hairline(Rect::new(x + a, r.y + r.h - 5.0, b - a, 0.0), ui.accent);
                }
            }
            words(
                list,
                if value.is_empty() { &c.label } else { value },
                Rect::new(x, inner.y, inner.w + offset, inner.h),
                12.0,
                if value.is_empty() { ui.text_dim } else { color },
                false,
            );
            if focused && draft.is_some() {
                box_fill(
                    list,
                    Rect::new(x + caret, r.y + 6.0, 1.0, r.h - 12.0),
                    ui.accent,
                    0.0,
                );
            }
            list.pop_clip();
            return;
        }
        let caption =
            if c.role == "popup" || c.id.ends_with("/increase") || c.id.ends_with("/decrease") {
                text(&c.value)
            } else {
                &c.label
            };
        let mut text_rect = inner;
        if c.role == "option" {
            text_rect.x += 17.0;
            text_rect.w -= 17.0;
            if c.selected {
                list.icon(
                    Rect::new(r.x + 9.0, r.y + 8.0, 12.0, 12.0),
                    Icon::Check,
                    ui.accent,
                );
            }
        }
        if c.role == "result" {
            text_rect.y = r.y + 7.0;
            words(
                list,
                text(&c.value),
                Rect::new(text_rect.x, r.y + 28.0, text_rect.w, 16.0),
                11.0,
                ui.text_dim,
                false,
            );
        }
        if c.role == "popup" {
            text_rect.w -= 18.0;
            list.icon(
                Rect::new(r.x + r.w - 20.0, r.y + 9.0, 10.0, 10.0),
                Icon::Chevron,
                color,
            );
        }
        words(list, caption, text_rect, 12.0, color, c.selected);
    }
    fn paint_preview(&self, list: &mut UiList, r: Rect, theme: &Theme, dark: bool) {
        let ui = &theme.ui;
        let rgb = theme.terminal.bg;
        let bg = Rgba::rgb(rgb.r, rgb.g, rgb.b);
        let fg = theme.terminal.fg;
        let fg = Rgba::rgb(fg.r, fg.g, fg.b);
        let chosen = self.item("theme").and_then(|i| {
            let value = &i["value"];
            let name = if value.is_object() {
                text(&value[if dark { "dark" } else { "light" }])
            } else {
                text(value)
            };
            i["themes"]
                .as_array()?
                .iter()
                .find(|t| text(&t["name"]) == name)
        });
        let parse = |key: &str| -> Option<Rgba> {
            let s = chosen?[key].as_str()?.strip_prefix('#')?;
            if s.len() != 6 || !s.is_ascii() {
                return None;
            }
            Some(Rgba::rgb(
                u8::from_str_radix(&s[..2], 16).ok()?,
                u8::from_str_radix(&s[2..4], 16).ok()?,
                u8::from_str_radix(&s[4..], 16).ok()?,
            ))
        };
        let bg = parse("background").unwrap_or(bg);
        let fg = parse("foreground").unwrap_or(fg);
        box_fill(list, r, bg, 6.0);
        list.push_clip(r);
        let pos = self
            .item("window.tab_position")
            .map(|i| text(&i["value"]))
            .unwrap_or("top");
        let side = matches!(pos, "left" | "right");
        let tabs = if side {
            Rect::new(
                if pos == "left" {
                    r.x
                } else {
                    r.x + r.w - 100.0
                },
                r.y,
                100.0,
                r.h,
            )
        } else {
            Rect::new(r.x, r.y, r.w, 30.0)
        };
        box_fill(list, tabs, ui.tab_bar_bg, 0.0);
        for (n, title) in ["Terminal", "Server"].iter().enumerate() {
            let tab = if side {
                Rect::new(tabs.x + 5.0, tabs.y + 6.0 + n as f32 * 32.0, 90.0, 28.0)
            } else {
                Rect::new(tabs.x + 5.0 + n as f32 * 110.0, tabs.y + 3.0, 105.0, 24.0)
            };
            if n == 0 {
                box_fill(list, tab, ui.tab_active_bg, 6.0);
            }
            words(
                list,
                title,
                Rect::new(tab.x + 8.0, tab.y + 5.0, tab.w - 16.0, 16.0),
                12.0,
                ui.text,
                false,
            );
        }
        let x = r.x + 16.0 + if side && pos == "left" { 100.0 } else { 0.0 };
        let y = r.y + if side { 24.0 } else { 54.0 };
        let size = self
            .item("font.size")
            .and_then(|i| i["value"].as_f64())
            .unwrap_or(13.0)
            .clamp(6.0, 30.0) as f32;
        let line = size
            * 1.3
            * self
                .item("font.cell_height")
                .and_then(|i| i["value"].as_f64())
                .unwrap_or(1.3) as f32;
        for (n, s) in [
            "~/Projects/kelp  main",
            "❯ cargo check",
            "    Finished dev profile",
            "❯ ",
        ]
        .iter()
        .enumerate()
        {
            list.text(
                [x, y + n as f32 * line],
                s,
                &TextStyle {
                    font: UiFont::Mono,
                    size_pt: size,
                    weight: Weight::Regular,
                    color: fg,
                },
                TextLayout {
                    max_width: Some((r.w - 32.0 - if side { 100.0 } else { 0.0 }).max(1.0)),
                    ..Default::default()
                },
            );
        }
        let cursor_x = x + list
            .measure(
                "❯ ",
                &TextStyle {
                    font: UiFont::Mono,
                    size_pt: size,
                    weight: Weight::Regular,
                    color: fg,
                },
                TextLayout::default(),
            )
            .width;
        let baseline = y + 3.0 * line;
        let style = self
            .item("cursor.style")
            .map(|i| text(&i["value"]))
            .unwrap_or("block");
        let cursor = match style {
            "bar" => Rect::new(cursor_x, baseline - size, 1.5, size),
            "underline" => Rect::new(cursor_x, baseline + 1.0, size * 0.6, 1.5),
            _ => Rect::new(cursor_x, baseline - size, size * 0.6, size + 2.0),
        };
        box_fill(list, cursor, fg, 0.0);
        list.pop_clip();
        stroke(list, r, ui.separator, 1.0);
    }
}
