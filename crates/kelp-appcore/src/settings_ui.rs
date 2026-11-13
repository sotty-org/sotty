//! 独立设置窗口的布局、导航和表单交互。平台输入与配置事务在调用返回以后执行。
mod layout;
mod paint;
#[cfg(test)]
mod tests;

use kelp_render::font::ui_text::UiTextSystem;
use kelp_render::theme::Theme;
use kelp_render::ui::{Rect, Rgba, UiFont, Weight};
use serde_json::{Value, json};
use std::sync::Arc;

const TITLE: f32 = 40.0;
const BODY_TOP: f32 = 100.0;
const ROW: f32 = 30.0;
const EDIT_SIZE: f32 = 12.0;
const EDIT_PAD: f32 = 10.0;
/// 下拉菜单的内边距、行高、最大高度，以及列表超过多少项时给过滤框。
const MENU_PAD: f32 = 5.0;
const MENU_ROW: f32 = 28.0;
const MENU_MAX: f32 = 340.0;
const MENU_FILTER: f32 = 34.0;
const MENU_FILTER_MIN: usize = 9;
struct EditGeometry {
    caret: f32,
    offset: f32,
}

/// 整窗的语义配色，来自终端当前主题（`settings.rs` 的 `chrome` 字段）。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct Palette {
    background: Rgba,
    panel: Rgba,
    hover: Rgba,
    separator: Rgba,
    text: Rgba,
    text_dim: Rgba,
    accent: Rgba,
    error: Rgba,
    overlay: Rgba,
    overlay_border: Rgba,
    overlay_text: Rgba,
    terminal_bg: Rgba,
    terminal_fg: Rgba,
}

impl Palette {
    fn of(theme: &Theme) -> Self {
        let ui = &theme.ui;
        let rgb = |c: kelp_core::Rgb| Rgba::rgb(c.r, c.g, c.b);
        Self {
            background: ui.tab_bar_bg,
            panel: ui.tab_active_bg,
            hover: ui.tab_hover_bg,
            separator: ui.separator,
            text: ui.text,
            text_dim: ui.text_dim,
            accent: ui.accent,
            error: ui.status_error,
            overlay: ui.overlay_bg,
            overlay_border: ui.overlay_border,
            overlay_text: ui.overlay_text,
            terminal_bg: rgb(theme.terminal.bg),
            terminal_fg: rgb(theme.terminal.fg),
        }
    }

    fn parse(v: &Value) -> Option<Self> {
        let hex = |key: &str| {
            let s = v[key].as_str()?.strip_prefix('#')?;
            if s.len() != 6 || !s.is_ascii() {
                return None;
            }
            Some(Rgba::rgb(
                u8::from_str_radix(&s[..2], 16).ok()?,
                u8::from_str_radix(&s[2..4], 16).ok()?,
                u8::from_str_radix(&s[4..], 16).ok()?,
            ))
        };
        Some(Self {
            background: hex("background")?,
            panel: hex("panel")?,
            hover: hex("hover")?,
            separator: hex("separator")?,
            text: hex("text")?,
            text_dim: hex("text_dim")?,
            accent: hex("accent")?,
            error: hex("error")?,
            overlay: hex("overlay")?,
            overlay_border: hex("overlay_border")?,
            overlay_text: hex("overlay_text")?,
            terminal_bg: hex("terminal_bg")?,
            terminal_fg: hex("terminal_fg")?,
        })
    }
}

/// `fixed` 是固定主题自己的明暗（`None` 跟随宿主）；两套配色在 `system` 模式下按宿主明暗选。
#[derive(Clone, Copy, Debug)]
struct Chrome {
    fixed: Option<bool>,
    light: Palette,
    dark: Palette,
}

impl Default for Chrome {
    fn default() -> Self {
        Self {
            fixed: None,
            light: Palette::of(&Theme::light()),
            dark: Palette::of(&Theme::dark()),
        }
    }
}

impl Chrome {
    fn parse(v: &Value) -> Option<Self> {
        let mode = v["mode"].as_str()?;
        let fixed = match mode {
            "system" => None,
            "fixed" => Some(v["appearance"].as_str()? == "dark"),
            _ => return None,
        };
        Some(Self {
            fixed,
            light: Palette::parse(&v["light"])?,
            dark: Palette::parse(&v["dark"])?,
        })
    }

    fn palette(&self, host_dark: bool) -> Palette {
        match self.fixed {
            Some(true) => self.dark,
            Some(false) => self.light,
            None if host_dark => self.dark,
            None => self.light,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Region {
    Chrome,
    Content,
    Popup,
}

#[derive(Clone, Debug)]
struct Choice {
    label: String,
    value: Value,
    event: Value,
}
#[derive(Clone, Debug)]
struct Picker {
    id: String,
    current: Value,
    choices: Vec<Choice>,
}
impl Picker {
    /// 过滤后还列出的选项，带着各自在 `choices` 里的下标。
    fn matches(&self, filter: &str) -> impl Iterator<Item = (usize, &Choice)> {
        let query = filter.to_lowercase();
        self.choices
            .iter()
            .enumerate()
            .filter(move |(_, c)| c.label.to_lowercase().contains(&query))
    }
}
#[derive(Clone, Debug)]
enum Action {
    Event(Value),
    Navigate(String, Option<String>),
    Pick(Picker),
    Edit(String, String),
    Filter(String),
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
    region: Region,
}
#[derive(Clone)]
struct Label {
    id: String,
    text: String,
    rect: Rect,
    size: f32,
    heading: bool,
    dim: bool,
    error: bool,
    region: Region,
}
#[derive(Clone, Debug, Default, PartialEq)]
struct Draft {
    id: String,
    text: String,
    selection: [usize; 2],
    marked: [usize; 2],
}

pub struct SettingsPage {
    state: Arc<Value>,
    page: String,
    query: String,
    filter: String,
    revision: u64,
    dirty: bool,
    width: f32,
    height: f32,
    scale: f32,
    scroll: f32,
    content_height: f32,
    picker_scroll: f32,
    picker: Option<Picker>,
    picker_rect: Option<Rect>,
    picker_list: Rect,
    text_system: Option<Arc<UiTextSystem>>,
    draft: Option<Draft>,
    focus: Option<String>,
    hover: Option<String>,
    pressed: Option<String>,
    focused: bool,
    keyboard: bool,
    dark: bool,
    chrome: Chrome,
    notice: Option<String>,
    highlight: Option<String>,
    controls: Vec<Control>,
    labels: Vec<Label>,
    separators: Vec<f32>,
    targets: Vec<(String, Rect)>,
    preview: Option<Rect>,
    shortcut_filter: String,
}
impl Default for SettingsPage {
    fn default() -> Self {
        Self {
            state: Arc::new(Value::Null),
            page: "general".into(),
            query: String::new(),
            filter: String::new(),
            revision: 0,
            dirty: true,
            width: 900.0,
            height: 640.0,
            scale: 1.0,
            scroll: 0.0,
            content_height: 0.0,
            picker_scroll: 0.0,
            picker: None,
            picker_rect: None,
            picker_list: Rect::new(0.0, 0.0, 1.0, 1.0),
            text_system: None,
            draft: None,
            focus: None,
            hover: None,
            pressed: None,
            focused: false,
            keyboard: false,
            dark: true,
            chrome: Chrome::default(),
            notice: None,
            highlight: None,
            controls: Vec::new(),
            labels: Vec::new(),
            separators: Vec::new(),
            targets: Vec::new(),
            preview: None,
            shortcut_filter: "all".into(),
        }
    }
}
fn text(v: &Value) -> &str {
    v.as_str().unwrap_or("")
}
fn contains(r: Rect, x: f32, y: f32) -> bool {
    x >= r.x && x < r.x + r.w && y >= r.y && y < r.y + r.h
}
fn config(key: &str, value: Value) -> Value {
    json!({"action":"set","key":key,"value":value})
}
fn host(name: &str) -> Value {
    json!({"host":name})
}
fn number(v: f64) -> String {
    let s = format!("{v:.3}");
    s.trim_end_matches('0').trim_end_matches('.').to_owned()
}

impl SettingsPage {
    pub fn revision(&self) -> u64 {
        self.revision
    }
    fn changed(&mut self) {
        self.revision = self.revision.wrapping_add(1);
    }
    fn invalidate(&mut self) {
        self.dirty = true;
        self.changed();
    }
    pub fn set_scale(&mut self, scale: f32) {
        if self.scale != scale {
            self.scale = scale;
            self.invalidate();
        }
    }
    pub fn update(&mut self, state: Value) {
        if *self.state == state {
            return;
        }
        // 保存后、文件重载后不能继续应用旧下拉列表中的复合配置值。
        let changed_config =
            self.state["pages"] != state["pages"] || self.state["problem"] != state["problem"];
        self.chrome = Chrome::parse(&state["chrome"]).unwrap_or_default();
        self.state = Arc::new(state);
        if changed_config {
            self.close_picker();
        }
        self.invalidate();
        self.layout(self.width, self.height);
        if self
            .focus
            .as_ref()
            .is_some_and(|id| !self.controls.iter().any(|c| &c.id == id && c.enabled))
        {
            self.focus = None;
        }
        if self
            .draft
            .as_ref()
            .is_some_and(|d| !self.controls.iter().any(|c| c.id == d.id && c.enabled))
        {
            self.draft = None;
        }
    }
    fn sidebar(&self) -> f32 {
        if self.width < 760.0 {
            160.0
        } else {
            crate::chrome::DEFAULT_SIDEBAR
        }
    }
    fn viewport(&self) -> Rect {
        Rect::new(
            self.sidebar(),
            BODY_TOP,
            (self.width - self.sidebar()).max(1.0),
            (self.height - BODY_TOP).max(1.0),
        )
    }
    fn popup_rect(&self) -> Rect {
        self.picker_rect.unwrap_or_else(|| {
            let v = self.viewport();
            Rect::new(v.x + 16.0, TITLE + 16.0, (v.w - 32.0).max(90.0), 70.0)
        })
    }
    fn popup_list_rect(&self) -> Rect {
        self.picker_list
    }
    fn region_clip(&self, region: Region) -> Rect {
        match region {
            Region::Content => self.viewport(),
            Region::Popup => self.popup_rect(),
            Region::Chrome => Rect::new(0.0, 0.0, self.width, self.height),
        }
    }
    fn control_clip(&self, c: &Control) -> Rect {
        if c.region == Region::Popup && c.role == "option" {
            self.popup_list_rect()
        } else {
            self.region_clip(c.region)
        }
    }
    fn visible(&self, c: &Control) -> bool {
        let clip = self.control_clip(c);
        c.rect.y + c.rect.h > clip.y && c.rect.y < clip.y + clip.h
    }
    fn edit_width(&self, s: &str) -> f32 {
        let system = self
            .text_system
            .clone()
            .unwrap_or_else(|| UiTextSystem::new("Menlo", &[]));
        system
            .layout(
                s,
                UiFont::System,
                Weight::Regular,
                EDIT_SIZE * self.scale,
                EDIT_SIZE,
                None,
                false,
                false,
            )
            .width
            / self.scale
    }
    fn edit_geometry(&self, width: f32, draft: Option<&Draft>) -> EditGeometry {
        let caret = draft
            .map(|d| {
                self.edit_width(paint::utf16_prefix(
                    &d.text,
                    d.selection[0] + d.selection[1],
                ))
            })
            .unwrap_or(0.0);
        EditGeometry {
            caret,
            offset: (caret - (width - 2.0 * EDIT_PAD) + 2.0).max(0.0),
        }
    }
    fn edit_pointer(&self, event: &Value) -> Option<Value> {
        let id = text(&event["id"]);
        let draft = self.draft.as_ref().filter(|d| d.id == id)?;
        let c = self
            .controls
            .iter()
            .find(|c| c.id == id && c.enabled && c.role == "textbox")?;
        let x = event["x"].as_f64()? as f32;
        if !x.is_finite() {
            return None;
        }
        let lead = if id == "search" { 22.0 } else { 0.0 };
        let geometry = self.edit_geometry(c.rect.w - lead, Some(draft));
        let target = x - EDIT_PAD - lead + geometry.offset;
        let mut index = 0;
        let mut distance = target.abs();
        let mut utf16 = 0;
        for (byte, ch) in draft.text.char_indices() {
            utf16 += ch.len_utf16();
            let width = self.edit_width(&draft.text[..byte + ch.len_utf8()]);
            let next = (width - target).abs();
            if next < distance {
                distance = next;
                index = utf16;
            }
        }
        Some(json!({"host":"text_index","id":id,"index":index,"extend":event["extend"]==true}))
    }
    pub fn layout(&mut self, width: f32, height: f32) {
        let (width, height) = (width.max(1.0), height.max(1.0));
        if self.width != width || self.height != height {
            self.width = width;
            self.height = height;
            self.invalidate();
        }
        if !self.dirty {
            return;
        }
        self.build_layout();
        let limit = (self.content_height - self.viewport().h).max(0.0);
        let scroll = self.scroll.clamp(0.0, limit);
        if scroll != self.scroll {
            self.scroll = scroll;
            self.build_layout();
        }
        self.dirty = false;
    }
    fn relayout(&mut self) {
        self.invalidate();
        self.layout(self.width, self.height);
    }
    fn measure(&mut self, s: &str, size: f32) -> f32 {
        let sys = self
            .text_system
            .get_or_insert_with(|| UiTextSystem::new("Menlo", &[]));
        sys.layout(
            s,
            UiFont::System,
            Weight::Regular,
            size * self.scale,
            size,
            None,
            false,
            false,
        )
        .width
            / self.scale
    }
    fn lines(&mut self, s: &str, width: f32, size: f32) -> Vec<String> {
        let mut lines = Vec::new();
        for paragraph in s.split('\n') {
            let mut rest = paragraph;
            while !rest.is_empty() {
                let mut ends: Vec<_> = rest.char_indices().map(|(i, _)| i).skip(1).collect();
                ends.push(rest.len());
                let count = ends
                    .partition_point(|&i| self.measure(&rest[..i], size) <= width)
                    .max(1);
                let mut end = ends[count - 1];
                if end < rest.len()
                    && let Some((i, ch)) = rest[..end]
                        .char_indices()
                        .rev()
                        .find(|(_, ch)| ch.is_whitespace())
                {
                    end = i + ch.len_utf8();
                }
                lines.push(rest[..end].trim_end().to_owned());
                rest = &rest[end..];
            }
        }
        lines
    }
    fn item(&self, key: &str) -> Option<&Value> {
        self.state["pages"]
            .as_array()?
            .iter()
            .flat_map(|p| p["sections"].as_array().into_iter().flatten())
            .flat_map(|s| s["items"].as_array().into_iter().flatten())
            .find(|i| text(&i["key"]) == key)
    }
    fn editable(&self, item: &Value) -> bool {
        self.state["problem"].is_null()
            && item["disabled"] != true
            && !self.state["_ui"]["unavailable_classes"]
                .as_array()
                .is_some_and(|a| a.contains(&item["requires_class"]))
    }
    fn navigate(&mut self, page: &str, target: Option<String>) {
        if !self.state["pages"]
            .as_array()
            .is_some_and(|pages| pages.iter().any(|p| text(&p["id"]) == page))
        {
            return;
        }
        self.page = page.into();
        self.shortcut_filter = "all".into();
        self.query.clear();
        self.picker = None;
        self.draft = None;
        self.scroll = 0.0;
        self.focus = None;
        self.notice = None;
        self.highlight = target;
        self.relayout();
        if let Some((_, r)) = self
            .targets
            .iter()
            .find(|(id, _)| Some(id) == self.highlight.as_ref())
        {
            self.scroll_to((r.y - BODY_TOP - 12.0).max(0.0));
        }
    }
    // 滚动只平移已排版几何；文字换行和选项布局留到状态、尺寸变化时重建。
    fn scroll_to(&mut self, next: f32) {
        let next = next.clamp(0.0, (self.content_height - self.viewport().h).max(0.0));
        let dy = self.scroll - next;
        if dy == 0.0 {
            return;
        }
        self.scroll = next;
        for c in &mut self.controls {
            if c.region == Region::Content {
                c.rect.y += dy;
            }
        }
        for l in &mut self.labels {
            if l.region == Region::Content {
                l.rect.y += dy;
            }
        }
        for y in &mut self.separators {
            *y += dy;
        }
        for (_, r) in &mut self.targets {
            r.y += dy;
        }
        if let Some(r) = &mut self.preview {
            r.y += dy;
        }
        self.changed();
    }
    fn reveal_focus(&mut self) {
        if let Some(c) = self
            .controls
            .iter()
            .find(|c| Some(&c.id) == self.focus.as_ref())
            .cloned()
        {
            let v = self.viewport();
            if c.region == Region::Content {
                if c.rect.y < v.y + 6.0 {
                    self.scroll_to(self.scroll + c.rect.y - v.y - 6.0);
                } else if c.rect.y + c.rect.h > v.y + v.h - 6.0 {
                    self.scroll_to(self.scroll + c.rect.y + c.rect.h - v.y - v.h + 6.0);
                }
            } else if c.region == Region::Popup && c.role == "option" {
                let r = self.popup_rect();
                if c.rect.y < r.y + 80.0 {
                    self.picker_scroll += (c.rect.y - r.y - 80.0) / ROW;
                } else if c.rect.y + c.rect.h > r.y + r.h - 10.0 {
                    self.picker_scroll += (c.rect.y + c.rect.h - r.y - r.h + 10.0) / ROW;
                }
                self.relayout();
            }
        }
    }
    fn hit(&self, x: f32, y: f32) -> Option<String> {
        self.controls
            .iter()
            .rev()
            .find(|c| {
                c.enabled
                    && self.visible(c)
                    && contains(c.rect, x, y)
                    && contains(self.control_clip(c), x, y)
                    && (self.picker.is_none() || c.region == Region::Popup)
            })
            .map(|c| c.id.clone())
    }
    fn activate(&mut self, id: &str) -> Option<Value> {
        let c = self
            .controls
            .iter()
            .find(|c| {
                c.id == id && c.enabled && (self.picker.is_none() || c.region == Region::Popup)
            })
            .cloned()?;
        self.focus = Some(id.into());
        self.changed();
        match c.action {
            Action::Event(mut event) => {
                if id == "theme/follow"
                    && c.value == true
                    && let Some(item) = self.item("theme")
                {
                    event = config(
                        "theme",
                        item["value"][if self.dark { "dark" } else { "light" }].clone(),
                    );
                }
                if c.region == Region::Popup {
                    self.close_picker();
                }
                Some(event)
            }
            Action::Navigate(page, target) => {
                self.navigate(&page, target);
                Some(host("shortcut_cancel"))
            }
            Action::Pick(picker) => {
                self.focus = picker
                    .choices
                    .iter()
                    .position(|c| c.value == picker.current)
                    .map(|i| format!("picker/option/{i}"));
                self.picker = Some(picker);
                self.filter.clear();
                self.picker_scroll = 0.0;
                self.draft = None;
                self.relayout();
                // 当前值排在后面时先滚到它：不可见的行没有控件，Enter 会落空。
                self.reveal_picker_focus();
                None
            }
            Action::Edit(id, value) => {
                let text = self
                    .draft
                    .as_ref()
                    .filter(|d| d.id == id)
                    .map(|d| d.text.clone())
                    .unwrap_or(value);
                let select_all = id != "search" && id != "picker_filter";
                self.draft = Some(Draft {
                    id: id.clone(),
                    text: text.clone(),
                    selection: if select_all {
                        [0, text.encode_utf16().count()]
                    } else {
                        [text.encode_utf16().count(), 0]
                    },
                    marked: [0, 0],
                });
                self.relayout();
                Some(
                    json!({"host":"edit","id":id,"text":text,"rect":[c.rect.x,c.rect.y,c.rect.w,c.rect.h],"select_all":select_all}),
                )
            }
            Action::Filter(value) => {
                self.shortcut_filter = value;
                self.scroll = 0.0;
                self.relayout();
                None
            }
        }
    }
    fn close_picker(&mut self) {
        if let Some(picker) = self.picker.take() {
            self.focus = Some(picker.id);
            self.draft = None;
            self.filter.clear();
            self.picker_rect = None;
            self.picker_list = Rect::new(0.0, 0.0, 1.0, 1.0);
            self.relayout();
        }
    }
    /// 键盘在菜单里移动时把选中的那一行滚进可见范围。
    fn reveal_picker_focus(&mut self) {
        let Some(index) = self
            .focus
            .as_deref()
            .and_then(|id| id.strip_prefix("picker/option/"))
            .and_then(|s| s.parse::<usize>().ok())
        else {
            return;
        };
        let Some(picker) = self.picker.clone() else {
            return;
        };
        let position = picker.matches(&self.filter).position(|(i, _)| i == index);
        let Some(position) = position else {
            return;
        };
        let visible = (self.picker_list.h / MENU_ROW).floor().max(1.0);
        let position = position as f32;
        if position < self.picker_scroll {
            self.picker_scroll = position;
        } else if position >= self.picker_scroll + visible {
            self.picker_scroll = position - visible + 1.0;
        }
        self.relayout();
    }
    fn advance(&mut self, back: bool, options: bool) -> Option<Value> {
        self.keyboard = true;
        // 菜单只给可见的行建控件，上下键要走遍全部选项，所以从选项本身数。
        let ids: Vec<_> = match &self.picker {
            Some(picker) if options => picker
                .matches(&self.filter)
                .map(|(i, _)| format!("picker/option/{i}"))
                .collect(),
            _ => self
                .controls
                .iter()
                .filter(|c| c.enabled && (self.picker.is_none() || c.region == Region::Popup))
                .map(|c| c.id.clone())
                .collect(),
        };
        let index = ids.iter().position(|id| Some(id) == self.focus.as_ref());
        if ids.is_empty() {
            return None;
        }
        if !options
            && self.picker.is_none()
            && index.is_some_and(|i| if back { i == 0 } else { i + 1 == ids.len() })
        {
            self.focus = None;
            self.changed();
            return Some(host(if back { "focus_previous" } else { "focus_next" }));
        }
        let i = match index {
            Some(i) if back => (i + ids.len() - 1) % ids.len(),
            Some(i) => (i + 1) % ids.len(),
            None if back => ids.len() - 1,
            None => 0,
        };
        self.focus = Some(ids[i].clone());
        self.changed();
        if options {
            self.reveal_picker_focus();
        } else {
            self.reveal_focus();
        }
        None
    }
    fn commit(&mut self, id: &str, value: &str) -> Option<Value> {
        if self.draft.as_ref().is_none_or(|d| d.id != id) {
            return None;
        }
        if id == "search" || id == "picker_filter" {
            self.draft = None;
            self.relayout();
            return None;
        }
        self.draft = None;
        self.notice = None;
        let key = if id == "font.fallback/add" {
            "font.fallback"
        } else {
            id
        };
        let item = self.item(key)?.clone();
        if !self.editable(&item) {
            self.relayout();
            return None;
        }
        let result = match text(&item["kind"]) {
            "number" => {
                let min = item["min"].as_f64().unwrap_or(f64::MIN);
                let max = item["max"].as_f64().unwrap_or(f64::MAX);
                match value.trim().parse::<f64>() {
                    Ok(v) if v.is_finite() && v >= min && v <= max => Some(config(key, json!(v))),
                    _ => {
                        self.notice = Some(format!(
                            "Enter a number between {} and {}.",
                            number(min),
                            number(max)
                        ));
                        None
                    }
                }
            }
            "font" => {
                let value = value.trim();
                if value.is_empty() {
                    self.notice = Some("Enter a font family name.".into());
                    None
                } else {
                    Some(config(key, json!(value)))
                }
            }
            "font_list" => {
                let mut list = item["value"].as_array().cloned().unwrap_or_default();
                let value = value.trim();
                if value.is_empty() {
                    None
                } else {
                    let v = json!(value);
                    if !list.contains(&v) {
                        list.push(v);
                    }
                    Some(config(key, json!(list)))
                }
            }
            _ => None,
        };
        self.relayout();
        result
    }
    pub fn input(&mut self, event: &Value) -> Option<Value> {
        let x = event["x"].as_f64().unwrap_or(-1.0) as f32;
        let y = event["y"].as_f64().unwrap_or(-1.0) as f32;
        match text(&event["type"]) {
            "navigate" => {
                self.navigate(text(&event["page"]), None);
                None
            }
            "move" => {
                let next = self.hit(x, y);
                if next != self.hover {
                    self.hover = next;
                    self.changed();
                }
                None
            }
            "down" => {
                self.keyboard = false;
                if y < TITLE && x >= 90.0 {
                    return Some(host("drag_window"));
                }
                if self.picker.is_some() && !contains(self.popup_rect(), x, y) {
                    self.close_picker();
                    return None;
                }
                self.pressed = self.hit(x, y);
                self.focus = self.pressed.clone();
                self.changed();
                None
            }
            "up" => {
                let pressed = self.pressed.take();
                self.changed();
                if let Some(id) = pressed.filter(|id| Some(id) == self.hit(x, y).as_ref()) {
                    self.activate(&id)
                } else {
                    None
                }
            }
            "activate" => self.activate(text(&event["id"])),
            "focus_item" => {
                let id = text(&event["id"]);
                if self.controls.iter().any(|c| c.id == id && c.enabled) {
                    self.focus = Some(id.into());
                    self.focused = true;
                    self.keyboard = true;
                    self.changed();
                    self.reveal_focus();
                }
                None
            }
            "scroll" => {
                let delta = event["delta"].as_f64().unwrap_or(0.0) as f32;
                if delta.is_finite() {
                    if self.picker.is_some() {
                        self.picker_scroll += delta / ROW;
                        self.relayout();
                    } else {
                        self.scroll_to(self.scroll + delta);
                    }
                }
                None
            }
            "focus" => {
                self.focused = event["active"] == true;
                self.keyboard = event["keyboard"] == true;
                if !self.focused {
                    self.pressed = None;
                    self.close_picker();
                } else if event["keyboard"] == true {
                    self.focus = None;
                    self.advance(event["backward"] == true, false);
                }
                self.changed();
                None
            }
            "reveal" => {
                let label = text(&event["label"]);
                let state = self.state.clone();
                let target = state["pages"]
                    .as_array()
                    .into_iter()
                    .flatten()
                    .find_map(|page| {
                        page["sections"]
                            .as_array()
                            .into_iter()
                            .flatten()
                            .flat_map(|s| s["items"].as_array().into_iter().flatten())
                            .find(|i| text(&i["title"]) == label || text(&i["key"]) == label)
                            .map(|i| {
                                (
                                    text(&page["id"]).to_owned(),
                                    i["key"].as_str().unwrap_or(label).to_owned(),
                                )
                            })
                    });
                if let Some((page, key)) = target {
                    self.navigate(&page, Some(key));
                }
                None
            }
            "edit_changed" => {
                let id = text(&event["id"]);
                if self.draft.as_ref().is_none_or(|d| d.id != id) {
                    return None;
                }
                let value = text(&event["text"]);
                let pair = |name: &str| {
                    let len = value.encode_utf16().count();
                    let start = (event[name][0].as_u64().unwrap_or(0) as usize).min(len);
                    let length = (event[name][1].as_u64().unwrap_or(0) as usize).min(len - start);
                    [start, length]
                };
                let next = Draft {
                    id: id.into(),
                    text: value.into(),
                    selection: pair("selection"),
                    marked: pair("marked"),
                };
                if self.draft.as_ref() == Some(&next) {
                    return None;
                }
                self.draft = Some(next);
                if id == "search" {
                    self.query = value.into();
                    self.scroll = 0.0;
                } else if id == "picker_filter" {
                    self.filter = value.into();
                    self.picker_scroll = 0.0;
                }
                self.relayout();
                None
            }
            "edit_pointer" => self.edit_pointer(event),
            "edit_commit" => self.commit(text(&event["id"]), text(&event["text"])),
            "edit_cancel" => {
                if self
                    .draft
                    .as_ref()
                    .is_some_and(|d| d.id == text(&event["id"]))
                {
                    self.draft = None;
                    self.relayout();
                }
                None
            }
            "key" => match text(&event["key"]) {
                "tab" | "backtab" => self.advance(event["key"] == "backtab", false),
                "up" | "down" if self.picker.is_some() => self.advance(event["key"] == "up", true),
                "down" => {
                    let id = self.focus.clone().filter(|id| {
                        self.controls
                            .iter()
                            .any(|c| c.id == *id && c.role == "popup")
                    });
                    id.and_then(|id| self.activate(&id))
                }
                "enter" | "space" => {
                    if let Some(id) = self.focus.clone() {
                        self.activate(&id)
                    } else {
                        self.advance(false, false)
                    }
                }
                "escape" => {
                    if self.picker.is_some() {
                        self.close_picker();
                        None
                    } else {
                        Some(host("shortcut_cancel"))
                    }
                }
                _ => None,
            },
            _ => None,
        }
    }
    pub fn accessibility(&self) -> Value {
        let mut nodes:Vec<_>=self.labels.iter().filter(|l|self.picker.is_none()||l.region==Region::Popup).map(|l|json!({"id":l.id,"role":"text","label":l.text,"enabled":true,"rect":[l.rect.x,l.rect.y,l.rect.w,l.rect.h],"focused":false,"clip":({let r=self.region_clip(l.region);json!([r.x,r.y,r.w,r.h])})})).collect();
        nodes.extend(self.controls.iter().filter(|c|self.picker.is_none()||c.region==Region::Popup).map(|c|{
            let draft=self.draft.as_ref().filter(|d|d.id==c.id);
            json!({"id":c.id,"role":c.role,"label":c.label,"value":if c.role=="layout"{json!(c.selected)}else{draft.map(|d|json!(d.text)).unwrap_or_else(||c.value.clone())},"enabled":c.enabled,"rect":[c.rect.x,c.rect.y,c.rect.w,c.rect.h],"focused":self.focused&&Some(&c.id)==self.focus.as_ref(),"selected":c.selected,"expanded":self.picker.as_ref().is_some_and(|p|p.id==c.id),"selection":draft.map(|d|d.selection),"marked":draft.map(|d|d.marked),"clip":({let r=self.control_clip(c);json!([r.x,r.y,r.w,r.h])})})
        }));
        json!(nodes)
    }
}
