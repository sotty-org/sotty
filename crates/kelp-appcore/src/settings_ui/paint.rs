use super::*;
use kelp_render::ui::{Border, Icon, RectStyle, Rgba, Shadow, TextLayout, TextStyle, UiList};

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
    stroke_r(list, r, color, width, 6.0);
}
fn stroke_r(list: &mut UiList, r: Rect, color: Rgba, width: f32, radius: f32) {
    list.rect(
        r,
        RectStyle {
            border: Some(Border { width, color }),
            radius,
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
fn nav_icon(id: &str) -> Option<Icon> {
    match id {
        "nav/general" => Some(Icon::Gear),
        "nav/appearance" => Some(Icon::Palette),
        "nav/controls" => Some(Icon::Mouse),
        "nav/shortcuts" => Some(Icon::Keyboard),
        "nav/import" => Some(Icon::Import),
        _ => None,
    }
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
        let palette = self.chrome.palette(dark);
        let ui = &palette;
        box_fill(
            list,
            Rect::new(0.0, 0.0, self.width, self.height),
            ui.background,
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
            ui.panel,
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
        for region in [Region::Chrome, Region::Content] {
            self.paint_region(list, region, palette, dark);
        }
        if self.picker.is_some() {
            let r = self.popup_rect();
            list.shadow(
                r,
                8.0,
                Shadow {
                    radius: 16.0,
                    offset_y: 6.0,
                    color: Rgba::new(0, 0, 0, 64),
                },
            );
            // 菜单不带系统模糊，底色必须不透明，避免底层表单文字穿透。
            box_fill(
                list,
                r,
                Rgba {
                    a: 255,
                    ..ui.overlay
                },
                8.0,
            );
            stroke_r(list, r, ui.overlay_border, 1.0, 8.0);
            self.paint_region(list, Region::Popup, palette, dark);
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
    fn paint_region(&self, list: &mut UiList, region: Region, palette: Palette, dark: bool) {
        let ui = &palette;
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
                self.paint_preview(list, r, palette, dark);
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
                    ui.error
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
                list.push_clip(self.popup_list_rect());
            }
            self.paint_control(list, c, ui);
            if region == Region::Popup && c.role == "option" {
                list.pop_clip();
            }
        }
        list.pop_clip();
    }

    fn paint_control(&self, list: &mut UiList, c: &Control, ui: &Palette) {
        let r = c.rect;
        let hovered = self.hover.as_deref() == Some(&c.id);
        let open = self.picker.as_ref().is_some_and(|p| p.id == c.id);
        let focused = self.focused && self.focus.as_deref() == Some(&c.id);
        let color = if c.role == "option" {
            ui.overlay_text
        } else if c.enabled {
            ui.text
        } else {
            ui.text_dim
        };
        if c.role == "layout" {
            self.paint_layout_card(list, c, ui);
            return;
        }
        if c.role == "keycap" {
            box_fill(list, r, if hovered { ui.hover } else { ui.panel }, 5.0);
            stroke_r(
                list,
                r,
                if focused && self.keyboard {
                    ui.accent
                } else {
                    ui.separator
                },
                if focused && self.keyboard { 1.5 } else { 1.0 },
                5.0,
            );
            let style = TextStyle {
                font: UiFont::System,
                size_pt: 12.0,
                weight: Weight::Regular,
                color: if c.enabled { ui.text } else { ui.text_dim },
            };
            let caption = c.value.as_str().unwrap_or(&c.label);
            let width = list.measure(caption, &style, TextLayout::default()).width;
            list.text(
                [
                    r.x + ((r.w - width) / 2.0).max(4.0),
                    r.y + (r.h + 12.0) / 2.0,
                ],
                caption,
                &style,
                TextLayout {
                    max_width: Some((r.w - 8.0).max(1.0)),
                    ..Default::default()
                },
            );
            return;
        }
        if c.role == "recording" {
            let mut fill = ui.accent;
            fill.a = 28;
            box_fill(list, r, fill, 5.0);
            stroke_r(list, r, ui.accent, 1.5, 5.0);
            let style = TextStyle {
                font: UiFont::System,
                size_pt: 12.0,
                weight: Weight::Regular,
                color: ui.text,
            };
            let caption = c.value.as_str().unwrap_or("Press keys…");
            let width = list.measure(caption, &style, TextLayout::default()).width;
            list.text(
                [
                    r.x + ((r.w - width) / 2.0).max(4.0),
                    r.y + (r.h + 12.0) / 2.0,
                ],
                caption,
                &style,
                TextLayout {
                    max_width: Some((r.w - 8.0).max(1.0)),
                    ..Default::default()
                },
            );
            return;
        }
        if c.role == "icon" {
            if hovered {
                box_fill(list, r, ui.hover, 5.0);
            }
            if focused && self.keyboard {
                stroke_r(list, r, ui.accent, 1.5, 5.0);
            }
            let icon = if c.id.ends_with("/add") {
                Icon::Plus
            } else {
                Icon::Close
            };
            list.icon(
                Rect::new(
                    r.x + (r.w - 10.0) / 2.0,
                    r.y + (r.h - 10.0) / 2.0,
                    10.0,
                    10.0,
                ),
                icon,
                if hovered || focused {
                    ui.text
                } else {
                    ui.text_dim
                },
            );
            return;
        }
        if c.role == "textlink" {
            if hovered {
                box_fill(list, r, ui.hover, 5.0);
            }
            if focused && self.keyboard {
                stroke_r(list, r, ui.accent, 1.5, 5.0);
            }
            words(
                list,
                &c.label,
                Rect::new(
                    r.x + 6.0,
                    r.y + (r.h - 14.0) / 2.0,
                    (r.w - 12.0).max(1.0),
                    14.0,
                ),
                11.0,
                if c.enabled && (hovered || focused) {
                    ui.text
                } else {
                    ui.text_dim
                },
                false,
            );
            return;
        }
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
                Rgba::rgb(255, 255, 255),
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
        if field || c.selected || hovered || open {
            box_fill(
                list,
                r,
                if hovered || open {
                    ui.hover
                } else if c.selected {
                    ui.panel
                } else {
                    ui.background
                },
                6.0,
            );
        }
        if matches!(c.role, "button" | "textbox") {
            stroke(list, r, ui.separator, 1.0);
        }
        if focused {
            stroke(list, r, ui.accent, 2.0);
        }
        let lead = if c.id == "search" { 22.0 } else { 0.0 };
        let inner = Rect::new(
            r.x + EDIT_PAD + lead,
            r.y + (r.h - 16.0) / 2.0,
            (r.w - 2.0 * EDIT_PAD - lead).max(1.0),
            18.0,
        );
        if c.role == "textbox" {
            if c.id == "search" {
                list.icon(
                    Rect::new(r.x + 8.0, r.y + 9.0, 12.0, 12.0),
                    Icon::Search,
                    ui.text_dim,
                );
            }
            list.push_clip(Rect::new(
                r.x + 7.0 + lead,
                r.y + 2.0,
                (r.w - 14.0 - lead).max(1.0),
                r.h - 4.0,
            ));
            let draft = self.draft.as_ref().filter(|d| d.id == c.id);
            let value = draft
                .map(|d| d.text.as_str())
                .unwrap_or_else(|| text(&c.value));
            let measured = |s: &str| self.edit_width(s);
            let EditGeometry { caret, offset } = self.edit_geometry(r.w - lead, draft);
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
                    let a = measured(utf16_prefix(value, d.marked[0]));
                    let b = measured(utf16_prefix(value, d.marked[0] + d.marked[1]));
                    list.hairline(Rect::new(x + a, r.y + r.h - 5.0, b - a, 0.0), ui.accent);
                }
            }
            words(
                list,
                if value.is_empty() { &c.label } else { value },
                Rect::new(x, inner.y, inner.w + offset, inner.h),
                EDIT_SIZE,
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
        if c.role == "tab" {
            let icon = nav_icon(&c.id);
            if let Some(icon) = icon {
                list.icon(
                    Rect::new(r.x + 10.0, r.y + 7.0, 16.0, 16.0),
                    icon,
                    if c.selected { ui.text } else { ui.text_dim },
                );
                text_rect.x += 27.0;
                text_rect.w -= 27.0;
            }
        }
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
            text_rect.w -= 26.0;
            list.icon(
                Rect::new(r.x + r.w - 22.0, r.y + 7.0, 9.0, 9.0),
                Icon::ChevronUp,
                ui.text_dim,
            );
            list.icon(
                Rect::new(r.x + r.w - 22.0, r.y + 14.0, 9.0, 9.0),
                Icon::Chevron,
                ui.text_dim,
            );
        }
        words(list, caption, text_rect, 12.0, color, c.selected);
    }
    fn paint_layout_card(&self, list: &mut UiList, c: &Control, ui: &Palette) {
        let r = c.rect;
        let focused = self.focused && self.focus.as_deref() == Some(&c.id);
        box_fill(
            list,
            r,
            if c.selected { ui.panel } else { ui.background },
            8.0,
        );
        let outlined = c.selected || (focused && self.keyboard);
        stroke_r(
            list,
            r,
            if outlined { ui.accent } else { ui.separator },
            if outlined { 2.0 } else { 1.0 },
            8.0,
        );
        let thumb = Rect::new(
            r.x + 10.0,
            r.y + 10.0,
            (r.w - 20.0).max(10.0),
            (r.h - 34.0).max(10.0),
        );
        box_fill(list, thumb, ui.terminal_bg, 4.0);
        let placement = text(&c.value);
        let (tabs, content) = match placement {
            "left" => (
                Rect::new(thumb.x, thumb.y, (thumb.w * 0.3).max(12.0), thumb.h),
                Rect::new(
                    thumb.x + (thumb.w * 0.3).max(12.0),
                    thumb.y,
                    thumb.w - (thumb.w * 0.3).max(12.0),
                    thumb.h,
                ),
            ),
            "right" => {
                let w = (thumb.w * 0.3).max(12.0);
                (
                    Rect::new(thumb.x + thumb.w - w, thumb.y, w, thumb.h),
                    Rect::new(thumb.x, thumb.y, thumb.w - w, thumb.h),
                )
            }
            _ => (
                Rect::new(thumb.x, thumb.y, thumb.w, (thumb.h * 0.22).max(8.0)),
                Rect::new(
                    thumb.x,
                    thumb.y + (thumb.h * 0.22).max(8.0),
                    thumb.w,
                    thumb.h - (thumb.h * 0.22).max(8.0),
                ),
            ),
        };
        box_fill(list, content, ui.terminal_bg, 0.0);
        box_fill(list, tabs, ui.background, 2.0);
        let side = matches!(placement, "left" | "right");
        for n in 0..2 {
            let tab = if side {
                Rect::new(
                    tabs.x + 3.0,
                    tabs.y + 3.0 + n as f32 * (tabs.h * 0.4),
                    (tabs.w - 6.0).max(4.0),
                    (tabs.h * 0.28).max(3.0),
                )
            } else {
                Rect::new(
                    tabs.x + 3.0 + n as f32 * (tabs.w * 0.42),
                    tabs.y + 3.0,
                    (tabs.w * 0.38).max(6.0),
                    (tabs.h - 6.0).max(3.0),
                )
            };
            if n == 0 {
                box_fill(list, tab, ui.panel, 2.0);
            }
        }
        let style = TextStyle {
            font: UiFont::System,
            size_pt: 11.0,
            weight: Weight::Regular,
            color: if c.selected { ui.text } else { ui.text_dim },
        };
        let width = list.measure(&c.label, &style, TextLayout::default()).width;
        list.text(
            [r.x + ((r.w - width) / 2.0).max(4.0), r.y + r.h - 16.0],
            &c.label,
            &style,
            TextLayout {
                max_width: Some((r.w - 8.0).max(1.0)),
                ..Default::default()
            },
        );
    }

    fn paint_preview(&self, list: &mut UiList, r: Rect, palette: Palette, dark: bool) {
        let ui = &palette;
        let bg = palette.terminal_bg;
        let fg = palette.terminal_fg;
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
        box_fill(list, tabs, ui.background, 0.0);
        for (n, title) in ["Terminal", "Server"].iter().enumerate() {
            let tab = if side {
                Rect::new(tabs.x + 5.0, tabs.y + 6.0 + n as f32 * 32.0, 90.0, 28.0)
            } else {
                Rect::new(tabs.x + 5.0 + n as f32 * 110.0, tabs.y + 3.0, 105.0, 24.0)
            };
            if n == 0 {
                box_fill(list, tab, ui.panel, 6.0);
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
