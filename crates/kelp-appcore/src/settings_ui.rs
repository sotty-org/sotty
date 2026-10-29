//! 设置内容区的布局和交互。配置写入由调用方处理，页面只返回操作。
use kelp_render::font::ui_text::UiTextSystem;
use kelp_render::ui::{
    Border, Rect, RectStyle, Rgba, TextLayout, TextStyle, UiFont, UiList, Weight,
};
use serde_json::{Value, json};
use std::sync::Arc;

#[derive(Clone, Debug)]
enum Action {
    Toggle(String, bool),
    Choose(String),
    Set(String, Value),
    OpenFile,
}

#[derive(Clone, Debug)]
struct Control {
    id: String,
    label: String,
    value: Value,
    role: &'static str,
    rect: Rect,
    enabled: bool,
    selected: bool,
    action: Action,
}

#[derive(Clone)]
struct Label {
    text: String,
    rect: Rect,
    secondary: bool,
    heading: bool,
}

#[derive(Default)]
pub struct SettingsPage {
    state: Value,
    revision: u64,
    text_system: Option<Arc<UiTextSystem>>,
    scale: f32,
    highlight: Option<String>,
    targets: Vec<(String, Rect)>,
    layout_key: Option<(f32, f32, f32, Option<String>)>,
    width: f32,
    height: f32,
    scroll: f32,
    content_height: f32,
    controls: Vec<Control>,
    labels: Vec<Label>,
    cards: Vec<Rect>,
    expanded: Option<String>,
    focus: Option<String>,
    hover: Option<String>,
    pressed: Option<String>,
    focused: bool,
}

fn contains(r: Rect, x: f32, y: f32) -> bool {
    x >= r.x && x < r.x + r.w && y >= r.y && y < r.y + r.h
}

impl SettingsPage {
    pub fn update(&mut self, state: Value) {
        let general = state["pages"]
            .as_array()
            .and_then(|pages| pages.iter().find(|p| p["id"] == "general"))
            .cloned()
            .unwrap_or(Value::Null);
        let state = json!({"pages":[general],"problem":state["problem"],"notice":state["notice"]});
        if self.state == state {
            return;
        }
        self.state = state;
        self.layout_key = None;
        self.layout(self.width, self.height);
        if self
            .focus
            .as_ref()
            .is_some_and(|id| !self.controls.iter().any(|c| &c.id == id && c.enabled))
        {
            self.focus = None;
        }
    }

    pub fn layout(&mut self, width: f32, height: f32) {
        self.width = width.max(1.0);
        self.height = height.max(1.0);
        let key = (self.width, self.height, self.scroll, self.expanded.clone());
        if self.layout_key.as_ref() == Some(&key) {
            return;
        }
        self.revision = self.revision.wrapping_add(1);
        self.build_layout();
        let scroll = self
            .scroll
            .clamp(0.0, (self.content_height - self.height).max(0.0));
        if scroll != self.scroll {
            self.scroll = scroll;
            self.build_layout();
        }
        self.layout_key = Some((self.width, self.height, self.scroll, self.expanded.clone()));
    }

    pub fn set_scale(&mut self, scale: f32) {
        if self.scale != scale {
            self.scale = scale;
            self.layout_key = None;
        }
    }

    fn lines(&mut self, text: &str, width: f32) -> Vec<String> {
        let system = self
            .text_system
            .get_or_insert_with(|| UiTextSystem::new("Menlo", &[]));
        let scale = self.scale.max(1.0);
        let mut out = Vec::new();
        for paragraph in text.split('\n') {
            let mut rest = paragraph;
            while !rest.is_empty() {
                let mut ends: Vec<_> = rest.char_indices().map(|(i, _)| i).skip(1).collect();
                ends.push(rest.len());
                let fits = |n: usize| {
                    system
                        .layout(
                            &rest[..n],
                            UiFont::System,
                            Weight::Regular,
                            13.0 * scale,
                            None,
                            false,
                            false,
                        )
                        .width
                        / scale
                        <= width
                };
                let count = ends.partition_point(|&n| fits(n)).max(1);
                let mut end = ends[count - 1];
                if end < rest.len()
                    && let Some((i, ch)) = rest[..end]
                        .char_indices()
                        .rev()
                        .find(|(_, ch)| ch.is_whitespace())
                {
                    end = i + ch.len_utf8();
                }
                out.push(rest[..end].trim_end().to_owned());
                rest = &rest[end..];
            }
        }
        out
    }

    pub fn revision(&self) -> u64 {
        self.revision
    }

    fn label(&mut self, text: &str, x: f32, y: f32, width: f32, secondary: bool, heading: bool) {
        if !text.is_empty() {
            self.labels.push(Label {
                text: text.into(),
                rect: Rect::new(x, y - self.scroll, width, 20.0),
                secondary,
                heading,
            });
        }
    }

    fn build_layout(&mut self) {
        self.controls.clear();
        self.labels.clear();
        self.cards.clear();
        self.targets.clear();
        let state = self.state.clone();
        let mut y = 24.0;
        let margin = 24.0;
        let width = (self.width - margin * 2.0).max(120.0);
        for message in [state["problem"].as_str(), state["notice"].as_str()]
            .into_iter()
            .flatten()
        {
            for line in self.lines(message, width) {
                self.label(&line, margin, y, width, false, false);
                y += 22.0;
            }
            y += 12.0;
        }
        let editable = state["problem"].is_null();
        let page = state["pages"]
            .as_array()
            .and_then(|pages| pages.iter().find(|p| p["id"] == "general"));
        for section in page
            .and_then(|p| p["sections"].as_array())
            .into_iter()
            .flatten()
        {
            self.label(
                section["title"].as_str().unwrap_or(""),
                margin + 2.0,
                y,
                width,
                false,
                true,
            );
            y += 30.0;
            let top = y;
            for item in section["items"].as_array().into_iter().flatten() {
                let item_top = y;
                let title = item["title"].as_str().unwrap_or("");
                let key = item["key"].as_str().unwrap_or("");
                let kind = item["kind"].as_str().unwrap_or("");
                let enabled = editable && item["disabled"] != true;
                let control_w = if kind == "toggle" {
                    42.0
                } else {
                    166.0_f32.min(width * 0.48)
                };
                let control_x = margin + width - 14.0 - control_w;
                let title_w = (control_x - margin - 26.0).max(30.0);
                if kind != "file" {
                    self.label(
                        title,
                        margin + 14.0,
                        y + 13.0,
                        if kind == "text" {
                            width - 28.0
                        } else {
                            title_w
                        },
                        false,
                        false,
                    );
                }
                match kind {
                    "toggle" => self.controls.push(Control {
                        id: key.into(),
                        label: title.into(),
                        value: item["value"].clone(),
                        role: "switch",
                        rect: Rect::new(control_x, y + 11.0 - self.scroll, control_w, 24.0),
                        enabled,
                        selected: item["value"] == true,
                        action: Action::Toggle(key.into(), item["value"] != true),
                    }),
                    "choice" => {
                        let value = item["options"]
                            .as_array()
                            .and_then(|opts| opts.iter().find(|v| v["value"] == item["value"]))
                            .and_then(|v| v["title"].as_str())
                            .unwrap_or("");
                        self.controls.push(Control {
                            id: key.into(),
                            label: title.into(),
                            value: json!(value),
                            role: "popup",
                            rect: Rect::new(control_x, y + 9.0 - self.scroll, control_w, 28.0),
                            enabled,
                            selected: false,
                            action: Action::Choose(key.into()),
                        });
                    }
                    "file" => {
                        let button = item["button"].as_str().unwrap_or("Open Settings File");
                        self.controls.push(Control {
                            id: "open_settings_file".into(),
                            label: button.into(),
                            value: Value::Null,
                            role: "button",
                            rect: Rect::new(
                                margin + 14.0,
                                y + 10.0 - self.scroll,
                                178.0_f32.min(width - 28.0),
                                28.0,
                            ),
                            enabled: true,
                            selected: false,
                            action: Action::OpenFile,
                        });
                    }
                    _ => {}
                }
                y += 46.0;
                for note in [
                    item["note"].as_str(),
                    item["problem"].as_str(),
                    if kind == "file" {
                        item["value"].as_str()
                    } else {
                        None
                    },
                ]
                .into_iter()
                .flatten()
                {
                    for line in self.lines(note, width - 28.0) {
                        self.label(&line, margin + 14.0, y, width - 28.0, true, false);
                        y += 20.0;
                    }
                    y += 8.0;
                }
                if kind == "choice" && self.expanded.as_deref() == Some(key) && enabled {
                    for (i, option) in item["options"].as_array().into_iter().flatten().enumerate()
                    {
                        self.controls.push(Control {
                            id: format!("{key}/{i}"),
                            label: option["title"].as_str().unwrap_or("").into(),
                            value: option["value"].clone(),
                            role: "option",
                            rect: Rect::new(margin + 14.0, y - self.scroll, width - 28.0, 30.0),
                            enabled: true,
                            selected: item["value"] == option["value"],
                            action: Action::Set(key.into(), option["value"].clone()),
                        });
                        y += 34.0;
                    }
                    y += 8.0;
                }
                self.targets.push((
                    title.to_owned(),
                    Rect::new(margin, item_top - self.scroll, width, y - item_top),
                ));
            }
            self.cards
                .push(Rect::new(margin, top - self.scroll, width, y - top));
            y += 24.0;
        }
        self.content_height = y;
    }

    fn hit(&self, x: f32, y: f32) -> Option<String> {
        if !contains(Rect::new(0.0, 0.0, self.width, self.height), x, y) {
            return None;
        }
        self.controls
            .iter()
            .find(|c| c.enabled && contains(c.rect, x, y))
            .map(|c| c.id.clone())
    }

    fn reveal_focus(&mut self) {
        if let Some(c) = self
            .controls
            .iter()
            .find(|c| Some(&c.id) == self.focus.as_ref())
        {
            if c.rect.y < 8.0 {
                self.scroll += c.rect.y - 8.0;
            } else if c.rect.y + c.rect.h > self.height - 8.0 {
                self.scroll += c.rect.y + c.rect.h - self.height + 8.0;
            }
        }
        self.layout(self.width, self.height);
    }

    fn advance(&mut self, backwards: bool, options_only: bool) {
        let ids: Vec<_> = self
            .controls
            .iter()
            .filter(|c| c.enabled && (!options_only || c.role == "option"))
            .map(|c| c.id.clone())
            .collect();
        if ids.is_empty() {
            return;
        }
        let current = ids.iter().position(|id| Some(id) == self.focus.as_ref());
        let i = match current {
            Some(i) if backwards => (i + ids.len() - 1) % ids.len(),
            Some(i) => (i + 1) % ids.len(),
            None if backwards => ids.len() - 1,
            None => 0,
        };
        self.focus = Some(ids[i].clone());
        self.reveal_focus();
    }

    fn activate(&mut self, id: &str) -> Option<Value> {
        let c = self
            .controls
            .iter()
            .find(|c| c.id == id && c.enabled)?
            .clone();
        self.focus = Some(id.into());
        match c.action {
            Action::Choose(key) => {
                if self.expanded.as_ref() == Some(&key) {
                    self.expanded = None;
                } else {
                    self.expanded = Some(key);
                    self.layout(self.width, self.height);
                    self.focus = self
                        .controls
                        .iter()
                        .find(|c| c.role == "option" && c.selected)
                        .map(|c| c.id.clone());
                }
                self.layout(self.width, self.height);
                self.reveal_focus();
                None
            }
            Action::Toggle(key, value) => Some(json!({"action":"set", "key":key, "value":value})),
            Action::Set(key, value) => {
                self.expanded = None;
                self.focus = Some(key.clone());
                self.layout(self.width, self.height);
                Some(json!({"action":"set", "key":key, "value":value}))
            }
            Action::OpenFile => Some(json!({"action":"open_settings_file"})),
        }
    }

    pub fn input(&mut self, event: &Value) -> Option<Value> {
        let before = (
            self.scroll,
            self.expanded.clone(),
            self.focus.clone(),
            self.hover.clone(),
            self.pressed.clone(),
            self.focused,
            self.highlight.clone(),
        );
        let result = self.handle_input(event);
        let after = (
            self.scroll,
            self.expanded.clone(),
            self.focus.clone(),
            self.hover.clone(),
            self.pressed.clone(),
            self.focused,
            self.highlight.clone(),
        );
        if before != after {
            self.revision = self.revision.wrapping_add(1);
        }
        result
    }

    fn handle_input(&mut self, event: &Value) -> Option<Value> {
        let x = event["x"].as_f64().unwrap_or(-1.0) as f32;
        let y = event["y"].as_f64().unwrap_or(-1.0) as f32;
        match event["type"].as_str()? {
            "move" => self.hover = self.hit(x, y),
            "down" => {
                self.pressed = self.hit(x, y);
                self.focus = self.pressed.clone();
            }
            "up" => {
                let pressed = self.pressed.take();
                if let Some(id) = pressed.filter(|id| Some(id) == self.hit(x, y).as_ref()) {
                    return self.activate(&id);
                }
            }
            "activate" => return self.activate(event["id"].as_str()?),
            "focus_item" => {
                let id = event["id"].as_str()?;
                self.focus = self
                    .controls
                    .iter()
                    .find(|c| c.id == id && c.enabled)
                    .map(|c| c.id.clone());
                self.focused = true;
                self.reveal_focus();
            }
            "reveal" => {
                self.highlight = event["label"].as_str().map(str::to_owned);
                if let Some((_, rect)) = self
                    .targets
                    .iter()
                    .find(|(label, _)| Some(label) == self.highlight.as_ref())
                {
                    self.scroll += rect.y - 12.0;
                    self.layout(self.width, self.height);
                }
            }

            "scroll" => {
                let delta = event["delta"].as_f64().unwrap_or(0.0) as f32;
                if delta.is_finite() {
                    self.scroll += delta;
                    self.layout(self.width, self.height);
                }
            }
            "focus" => {
                self.focused = event["active"] == true;
                if self.focused && event["keyboard"] == true {
                    self.focus = None;
                    self.advance(event["backward"] == true, false);
                }
                if !self.focused {
                    self.pressed = None;
                    self.expanded = None;
                    self.layout(self.width, self.height);
                }
            }
            "key" => match event["key"].as_str()? {
                "tab" | "backtab" => {
                    let backwards = event["key"] == "backtab";
                    let mut available = self.controls.iter().filter(|c| c.enabled);
                    let edge = if backwards {
                        available.next()
                    } else {
                        available.next_back()
                    };
                    if self.focus.is_some()
                        && edge.is_some_and(|c| Some(&c.id) == self.focus.as_ref())
                    {
                        self.focus = None;
                        return Some(
                            json!({"host":if backwards { "focus_previous" } else { "focus_next" }}),
                        );
                    }
                    self.advance(backwards, false);
                }
                "up" | "down" if self.expanded.is_some() => {
                    self.advance(event["key"] == "up", true)
                }
                "down" => {
                    if let Some(id) = self.focus.clone().filter(|id| {
                        self.controls
                            .iter()
                            .any(|c| c.id == *id && c.role == "popup")
                    }) {
                        return self.activate(&id);
                    }
                }
                "enter" | "space" => {
                    if let Some(id) = self.focus.clone() {
                        return self.activate(&id);
                    }
                    self.advance(false, false);
                }
                "escape" => {
                    if let Some(key) = self.expanded.take() {
                        self.focus = Some(key);
                        self.layout(self.width, self.height);
                    }
                }
                _ => {}
            },
            _ => {}
        }
        None
    }

    pub fn accessibility(&self) -> Value {
        let mut nodes: Vec<Value> = self.labels.iter().enumerate().map(|(i,l)| json!({
            "id":format!("label/{i}"), "role":"text", "label":l.text, "value":null, "enabled":true,
            "rect":[l.rect.x,l.rect.y,l.rect.w,l.rect.h], "focused":false,
        })).collect();
        nodes.extend(self.controls.iter().map(|c| json!({
            "id":c.id, "role":c.role, "label":c.label, "value":if c.role == "option" { json!(c.selected) } else { c.value.clone() },
            "enabled":c.enabled, "rect":[c.rect.x,c.rect.y,c.rect.w,c.rect.h],
            "focused":self.focused && Some(&c.id) == self.focus.as_ref(),
            "expanded":self.expanded.as_ref() == Some(&c.id),
        })));
        json!(nodes)
    }

    pub fn paint(&self, ui: &mut UiList, dark: bool) {
        let bg = if dark {
            Rgba::rgb(29, 31, 35)
        } else {
            Rgba::rgb(245, 245, 247)
        };
        let card = if dark {
            Rgba::rgb(39, 41, 46)
        } else {
            Rgba::rgb(255, 255, 255)
        };
        let text = if dark {
            Rgba::rgb(237, 238, 242)
        } else {
            Rgba::rgb(35, 37, 42)
        };
        let muted = if dark {
            Rgba::rgb(166, 170, 181)
        } else {
            Rgba::rgb(98, 102, 112)
        };
        let border = if dark {
            Rgba::rgb(66, 70, 80)
        } else {
            Rgba::rgb(215, 218, 224)
        };
        let accent = Rgba::rgb(35, 113, 224);
        let highlight = if dark {
            Rgba::rgb(53, 58, 68)
        } else {
            Rgba::rgb(232, 237, 246)
        };
        ui.clear();
        ui.rect(
            Rect::new(0.0, 0.0, self.width, self.height),
            RectStyle {
                fill: Some(bg),
                ..Default::default()
            },
        );
        ui.push_clip(Rect::new(0.0, 0.0, self.width, self.height));
        for rect in &self.cards {
            ui.rect(
                *rect,
                RectStyle {
                    fill: Some(card),
                    border: Some(Border {
                        width: 1.0,
                        color: border,
                    }),
                    radius: 9.0,
                },
            );
        }
        if let Some((_, rect)) = self
            .targets
            .iter()
            .find(|(label, _)| Some(label) == self.highlight.as_ref())
        {
            ui.rect(
                *rect,
                RectStyle {
                    fill: Some(highlight),
                    border: Some(Border {
                        width: 2.0,
                        color: accent,
                    }),
                    radius: 8.0,
                },
            );
        }
        let draw_text = |ui: &mut UiList, s: &str, r: Rect, color, heading| {
            ui.text(
                [r.x, r.y + 14.0],
                s,
                &TextStyle {
                    font: UiFont::System,
                    size_pt: 13.0,
                    weight: if heading {
                        Weight::Medium
                    } else {
                        Weight::Regular
                    },
                    color,
                },
                TextLayout {
                    max_width: Some(r.w.max(0.0)),
                    ..Default::default()
                },
            );
        };
        for l in &self.labels {
            draw_text(
                ui,
                &l.text,
                l.rect,
                if l.secondary { muted } else { text },
                l.heading,
            );
        }
        for c in &self.controls {
            let focused = self.focused && Some(&c.id) == self.focus.as_ref();
            if focused {
                ui.rect(
                    Rect::new(
                        c.rect.x - 3.0,
                        c.rect.y - 3.0,
                        c.rect.w + 6.0,
                        c.rect.h + 6.0,
                    ),
                    RectStyle {
                        border: Some(Border {
                            width: 2.0,
                            color: accent,
                        }),
                        radius: 7.0,
                        ..Default::default()
                    },
                );
            }
            let hot = Some(&c.id) == self.hover.as_ref() || Some(&c.id) == self.pressed.as_ref();
            if c.role == "switch" {
                ui.rect(
                    c.rect,
                    RectStyle {
                        fill: Some(if !c.enabled {
                            border
                        } else if c.selected {
                            accent
                        } else {
                            muted
                        }),
                        radius: 12.0,
                        ..Default::default()
                    },
                );
                ui.rect(
                    Rect::new(
                        c.rect.x + if c.selected { 20.0 } else { 2.0 },
                        c.rect.y + 2.0,
                        20.0,
                        20.0,
                    ),
                    RectStyle {
                        fill: Some(Rgba::rgb(255, 255, 255)),
                        radius: 10.0,
                        ..Default::default()
                    },
                );
            } else {
                ui.rect(
                    c.rect,
                    RectStyle {
                        fill: Some(if hot || c.selected { highlight } else { card }),
                        border: Some(Border {
                            width: 1.0,
                            color: border,
                        }),
                        radius: 5.0,
                    },
                );
                let label = if c.role == "popup" {
                    format!("{}  ▾", c.value.as_str().unwrap_or(""))
                } else if c.role == "option" && c.selected {
                    format!("✓  {}", c.label)
                } else {
                    c.label.clone()
                };
                draw_text(
                    ui,
                    &label,
                    Rect::new(c.rect.x + 9.0, c.rect.y + 6.0, c.rect.w - 18.0, 20.0),
                    if c.enabled { text } else { muted },
                    false,
                );
            }
        }
        if self.content_height > self.height {
            let h = (self.height * self.height / self.content_height).max(24.0);
            let y = self.scroll / (self.content_height - self.height) * (self.height - h);
            ui.rect(
                Rect::new(self.width - 7.0, y, 4.0, h),
                RectStyle {
                    fill: Some(muted),
                    radius: 2.0,
                    ..Default::default()
                },
            );
        }
        ui.pop_clip();
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    fn page() -> SettingsPage {
        let mut page = SettingsPage::default();
        page.update(json!({"pages":[{"id":"general","sections":[{"title":"Tabs","items":[
            {"kind":"choice","key":"window.tab_position","title":"Tab Position","value":"top","options":[{"title":"Top","value":"top"},{"title":"Left","value":"left"}]},
            {"kind":"toggle","key":"shell.integration","title":"Shell Integration","value":true},
            {"kind":"file","button":"Open Settings File"}
        ]}]}]}));
        page.layout(560.0, 400.0);
        page
    }
    #[test]
    fn stationary_hover_and_unchanged_layout_preserve_revision() {
        let mut p = page();
        let r = p.controls[1].rect;
        let event = json!({"type":"move","x":r.x+2.0,"y":r.y+2.0});
        p.input(&event);
        let revision = p.revision();
        p.input(&event);
        p.layout(560.0, 400.0);
        p.update(p.state.clone());
        assert_eq!(p.revision(), revision);
    }
    #[test]
    fn arrows_do_not_activate_actions_and_tab_can_leave_page() {
        let mut p = page();
        p.input(&json!({"type":"focus_item","id":"shell.integration"}));
        assert_eq!(p.input(&json!({"type":"key","key":"down"})), None);
        p.input(&json!({"type":"focus_item","id":"open_settings_file"}));
        assert_eq!(p.input(&json!({"type":"key","key":"down"})), None);
        assert_eq!(
            p.input(&json!({"type":"key","key":"tab"})),
            Some(json!({"host":"focus_next"}))
        );
    }
    #[test]
    fn search_highlight_is_independent_of_keyboard_focus() {
        let mut p = page();
        p.input(&json!({"type":"reveal","label":"Shell Integration"}));
        assert_eq!(p.highlight.as_deref(), Some("Shell Integration"));
        assert_eq!(p.focus, None);
        assert!(
            p.targets
                .iter()
                .any(|(label, _)| label == "Shell Integration")
        );
        p.input(&json!({"type":"reveal","label":null}));
        assert_eq!(p.highlight, None);
    }
    #[test]
    fn keyboard_selection_returns_config_event_without_optimistic_write() {
        let mut p = page();
        for key in ["tab", "space", "down"] {
            assert_eq!(p.input(&json!({"type":"key","key":key})), None);
        }
        assert_eq!(
            p.input(&json!({"type":"key","key":"enter"})),
            Some(json!({"action":"set","key":"window.tab_position","value":"left"}))
        );
        assert_eq!(p.controls[0].value, "Top");
        assert!(p.expanded.is_none());
    }
    #[test]
    fn disabled_configuration_still_allows_opening_file() {
        let mut p = page();
        let mut state = p.state.clone();
        state["problem"] = json!("Fix the configuration first.");
        p.update(state);
        assert_eq!(
            p.input(&json!({"type":"activate","id":"shell.integration"})),
            None
        );
        assert_eq!(
            p.input(&json!({"type":"activate","id":"open_settings_file"})),
            Some(json!({"action":"open_settings_file"}))
        );
    }
    #[test]
    fn pointer_release_must_match_press_and_escape_does_not_write() {
        let mut p = page();
        let r = p.controls[1].rect;
        p.input(&json!({"type":"down","x":r.x+2.0,"y":r.y+2.0}));
        assert_eq!(p.input(&json!({"type":"up","x":0,"y":0})), None);
        p.input(&json!({"type":"activate","id":"window.tab_position"}));
        assert_eq!(p.input(&json!({"type":"key","key":"escape"})), None);
        assert!(p.expanded.is_none());
    }
    #[test]
    fn keyboard_reveals_focus_and_resize_clamps_scroll() {
        let mut p = page();
        p.layout(340.0, 90.0);
        p.input(&json!({"type":"key","key":"backtab"}));
        let c = p
            .controls
            .iter()
            .find(|c| Some(&c.id) == p.focus.as_ref())
            .unwrap();
        assert!(c.rect.y >= 0.0 && c.rect.y + c.rect.h <= 90.0);
        p.layout(560.0, 900.0);
        assert_eq!(p.scroll, 0.0);
    }
}
