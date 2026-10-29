use super::*;

impl SettingsPage {
    #[allow(clippy::too_many_arguments)]
    fn label(
        &mut self,
        id: impl Into<String>,
        value: &str,
        rect: Rect,
        size: f32,
        dim: bool,
        heading: bool,
        region: Region,
    ) {
        if !value.is_empty() {
            self.labels.push(Label {
                id: id.into(),
                text: value.into(),
                rect,
                size,
                heading,
                dim,
                error: false,
                region,
            });
        }
    }
    #[allow(clippy::too_many_arguments)]
    fn content_label(
        &mut self,
        id: &str,
        value: &str,
        x: f32,
        y: f32,
        w: f32,
        size: f32,
        dim: bool,
        heading: bool,
    ) {
        self.label(
            id,
            value,
            Rect::new(x, y - self.scroll, w, size + 5.0),
            size,
            dim,
            heading,
            Region::Content,
        );
    }
    #[allow(clippy::too_many_arguments)]
    fn control(
        &mut self,
        id: impl Into<String>,
        label: &str,
        value: Value,
        role: &'static str,
        rect: Rect,
        enabled: bool,
        selected: bool,
        action: Action,
        region: Region,
    ) {
        // 控件本身保留已提交值，草稿在 paint / AX 中覆盖。
        self.controls.push(Control {
            id: id.into(),
            label: label.into(),
            value,
            role,
            rect,
            enabled,
            selected,
            action,
            region,
        });
    }
}

fn named(v: &Value, key: &str, fallback: &str) -> String {
    v[key].as_str().unwrap_or(fallback).into()
}

impl SettingsPage {
    fn para(&mut self, id: &str, value: &str, y: &mut f32, dim: bool, error: bool) {
        let x = self.sidebar() + 24.0;
        let w = (self.width - x - 24.0).max(50.0);
        for (i, line) in self.lines(value, w, 12.0).iter().enumerate() {
            self.content_label(&format!("{id}/{i}"), line, x, *y, w, 12.0, dim, false);
            if error && let Some(last) = self.labels.last_mut() {
                last.error = true;
            }
            *y += 18.0;
        }
        *y += 8.0;
    }
    fn heading(&mut self, title: &str, y: &mut f32) {
        self.content_label(
            &format!("heading/{}/{title}", self.page),
            title,
            self.sidebar() + 24.0,
            *y,
            self.width - self.sidebar() - 48.0,
            11.0,
            true,
            true,
        );
        *y += 25.0;
    }
    fn row(&mut self, id: &str, title: &str, note: Option<&str>, y: &mut f32) -> (Rect, Rect) {
        let x = self.sidebar() + 24.0;
        let w = (self.width - x - 24.0).max(70.0);
        let control_w = (w * 0.45).clamp(62.0, 188.0);
        let title_w = (w - control_w - 18.0).max(20.0);
        let top = *y;
        self.separators.push(top - self.scroll);
        let lines = self.lines(title, title_w, 13.0);
        let title_h = (lines.len() as f32 * 18.0).max(20.0);
        for (n, line) in lines.iter().enumerate() {
            self.content_label(
                &format!("label/{id}/{n}"),
                line,
                x,
                top + 11.0 + n as f32 * 18.0,
                title_w,
                13.0,
                false,
                false,
            );
        }
        *y = top + title_h + 20.0;
        if let Some(note) = note.filter(|n| !n.is_empty()) {
            for (n, line) in self.lines(note, w, 11.0).iter().enumerate() {
                self.content_label(&format!("note/{id}/{n}"), line, x, *y, w, 11.0, true, false);
                *y += 17.0;
            }
            *y += 8.0;
        }
        let row = Rect::new(x, top - self.scroll, w, *y - top);
        self.targets.push((id.into(), row));
        self.targets.push((title.into(), row));
        (
            Rect::new(x + w - control_w, top + 8.0 - self.scroll, control_w, 28.0),
            row,
        )
    }
    fn button(
        &mut self,
        id: impl Into<String>,
        label: &str,
        rect: Rect,
        enabled: bool,
        event: Value,
    ) {
        self.control(
            id,
            label,
            Value::Null,
            "button",
            rect,
            enabled,
            false,
            Action::Event(event),
            Region::Content,
        );
    }
    fn choice(
        &mut self,
        id: &str,
        label: &str,
        rect: Rect,
        current: Value,
        options: Vec<Choice>,
        enabled: bool,
    ) {
        let shown = options
            .iter()
            .find(|o| o.value == current)
            .map(|o| o.label.clone())
            .unwrap_or_else(|| text(&current).into());
        self.control(
            id,
            label,
            json!(shown),
            "popup",
            rect,
            enabled,
            false,
            Action::Pick(Picker {
                id: id.into(),
                title: label.into(),
                current,
                choices: options,
            }),
            Region::Content,
        );
    }
    pub(super) fn build_layout(&mut self) {
        self.controls.clear();
        self.labels.clear();
        self.separators.clear();
        self.targets.clear();
        self.preview = None;
        let state = self.state.clone();
        let side = self.sidebar();
        self.label(
            "window-title",
            "Settings",
            Rect::new(100.0, 12.0, 180.0, 20.0),
            12.0,
            false,
            true,
            Region::Chrome,
        );
        self.control(
            "search",
            "Search Settings",
            json!(self.query),
            "textbox",
            Rect::new(12.0, 56.0, side - 24.0, 30.0),
            true,
            false,
            Action::Edit("search".into(), self.query.clone()),
            Region::Chrome,
        );
        let mut nav_y = 110.0;
        for p in state["pages"].as_array().into_iter().flatten() {
            let id = text(&p["id"]);
            let title = text(&p["title"]);
            self.control(
                format!("nav/{id}"),
                title,
                json!(self.page == id && self.query.is_empty()),
                "tab",
                Rect::new(6.0, nav_y, side - 12.0, ROW),
                true,
                self.page == id && self.query.is_empty(),
                Action::Navigate(id.into(), None),
                Region::Chrome,
            );
            nav_y += ROW + 2.0;
        }
        self.control(
            "open_settings_file",
            "Open Settings File…",
            Value::Null,
            "button",
            Rect::new(
                10.0,
                (self.height - 42.0).max(nav_y + 12.0),
                side - 20.0,
                28.0,
            ),
            true,
            false,
            Action::Event(json!({"action":"open_settings_file"})),
            Region::Chrome,
        );
        let title = if self.query.is_empty() {
            state["pages"]
                .as_array()
                .and_then(|p| p.iter().find(|p| text(&p["id"]) == self.page))
                .map(|p| text(&p["title"]))
                .unwrap_or("Settings")
        } else {
            "Search Results"
        };
        self.label(
            "page-title",
            title,
            Rect::new(
                side + 24.0,
                62.0,
                (self.width - side - 48.0).max(30.0),
                28.0,
            ),
            20.0,
            false,
            true,
            Region::Chrome,
        );
        let mut y = BODY_TOP + 12.0;
        if !self.query.is_empty() {
            self.search_results(&mut y);
        } else {
            for (id, message) in [
                ("problem", state["problem"].as_str()),
                ("notice", state["notice"].as_str()),
                ("local_notice", self.notice.clone().as_deref()),
            ] {
                if let Some(message) = message {
                    self.para(id, message, &mut y, false, true);
                }
            }
            match self.page.as_str() {
                "shortcuts" => self.shortcuts(&mut y),
                "import" => self.import(&mut y),
                _ => self.form(&mut y),
            }
        }
        self.content_height = (y - BODY_TOP + 20.0).max(0.0);
        self.build_picker();
    }
    fn form(&mut self, y: &mut f32) {
        let state = self.state.clone();
        let Some(page) = state["pages"]
            .as_array()
            .and_then(|p| p.iter().find(|p| text(&p["id"]) == self.page))
        else {
            return;
        };
        for section in page["sections"].as_array().into_iter().flatten() {
            self.heading(text(&section["title"]), y);
            for item in section["items"].as_array().into_iter().flatten() {
                self.form_item(item, y);
            }
            self.separators.push(*y - self.scroll);
            *y += 27.0;
        }
        if self.page == "appearance" || self.page == "general" {
            self.heading(
                if self.page == "appearance" {
                    "Appearance Preview"
                } else {
                    "Tab Layout Preview"
                },
                y,
            );
            self.preview = Some(Rect::new(
                self.sidebar() + 24.0,
                *y - self.scroll,
                (self.width - self.sidebar() - 48.0).max(60.0),
                176.0,
            ));
            *y += 190.0;
        }
    }
    fn form_item(&mut self, item: &Value, y: &mut f32) {
        let key = text(&item["key"]);
        let title = text(&item["title"]);
        let kind = text(&item["kind"]);
        let enabled = self.editable(item);
        if kind == "theme" {
            self.theme(item, y);
            return;
        }
        let (r, _) = self.row(
            if key.is_empty() { title } else { key },
            title,
            item["note"].as_str(),
            y,
        );
        match kind {
            "toggle" => self.control(
                key,
                title,
                item["value"].clone(),
                "switch",
                Rect::new(r.x + r.w - 32.0, r.y + 4.0, 32.0, 20.0),
                enabled,
                item["value"] == true,
                Action::Event(config(key, json!(item["value"] != true))),
                Region::Content,
            ),
            "choice" => {
                let choices = item["options"]
                    .as_array()
                    .into_iter()
                    .flatten()
                    .map(|o| Choice {
                        label: text(&o["title"]).into(),
                        value: o["value"].clone(),
                        event: config(key, o["value"].clone()),
                    })
                    .collect();
                self.choice(key, title, r, item["value"].clone(), choices, enabled);
            }
            "font" => {
                let mut fonts: Vec<_> = self.state["_ui"]["fonts"]
                    .as_array()
                    .into_iter()
                    .flatten()
                    .filter_map(Value::as_str)
                    .map(str::to_owned)
                    .collect();
                let current = text(&item["value"]);
                if !fonts.iter().any(|f| f == current) {
                    fonts.insert(0, current.into());
                }
                if fonts.len() > 1 {
                    let choices = fonts
                        .into_iter()
                        .map(|f| Choice {
                            label: f.clone(),
                            value: json!(f),
                            event: config(key, json!(f)),
                        })
                        .collect();
                    self.choice(key, title, r, item["value"].clone(), choices, enabled);
                } else {
                    self.control(
                        key,
                        title,
                        item["value"].clone(),
                        "textbox",
                        r,
                        enabled,
                        false,
                        Action::Edit(key.into(), current.into()),
                        Region::Content,
                    );
                }
            }
            "number" => {
                let value = item["value"].as_f64().unwrap_or(0.0);
                let step = item["step"].as_f64().unwrap_or(1.0);
                let min = item["min"].as_f64().unwrap_or(0.0);
                let max = item["max"].as_f64().unwrap_or(100.0);
                let field = Rect::new(r.x, r.y, (r.w - 64.0).max(32.0), r.h);
                self.control(
                    key,
                    title,
                    json!(number(value)),
                    "textbox",
                    field,
                    enabled,
                    false,
                    Action::Edit(key.into(), number(value)),
                    Region::Content,
                );
                for (suffix, caption, delta, x) in [
                    ("decrease", "−", -step, field.x + field.w + 5.0),
                    ("increase", "+", step, field.x + field.w + 34.0),
                ] {
                    let next = ((value + delta).clamp(min, max) * 1000.0).round() / 1000.0;
                    self.button(
                        format!("{key}/{suffix}"),
                        caption,
                        Rect::new(x, r.y, 26.0, 28.0),
                        enabled && next != value,
                        config(key, json!(next)),
                    );
                    if let Some(c) = self.controls.last_mut() {
                        c.label = format!(
                            "{} {title}",
                            if delta < 0.0 { "Decrease" } else { "Increase" }
                        );
                        c.value = json!(caption);
                    }
                }
            }
            "font_list" => {
                self.control(
                    "font.fallback/add",
                    text(&item["button"]),
                    json!(""),
                    "textbox",
                    r,
                    enabled,
                    false,
                    Action::Edit("font.fallback/add".into(), String::new()),
                    Region::Content,
                );
                let fonts = item["value"].as_array().cloned().unwrap_or_default();
                for (i, font) in fonts.iter().enumerate() {
                    let label = text(font);
                    let (r, _) = self.row(&format!("font.fallback/{i}"), label, None, y);
                    let mut next = fonts.clone();
                    next.remove(i);
                    self.button(
                        format!("font.fallback/remove/{i}"),
                        "Remove",
                        r,
                        enabled,
                        config(key, json!(next)),
                    );
                }
            }
            "file" => {
                self.button(
                    "file/open",
                    text(&item["button"]),
                    r,
                    true,
                    json!({"action":"open_settings_file"}),
                );
                if let Some(path) = item["value"].as_str() {
                    self.para("config-path", path, y, true, false);
                }
            }
            "text" => {
                if let Some(value) = item["value"].as_str() {
                    self.para(&format!("text/{title}"), value, y, true, false);
                }
            }
            _ => {}
        }
        if let Some(problem) = item["problem"].as_str() {
            self.para(&format!("problem/{key}"), problem, y, false, true);
        }
    }
    fn theme(&mut self, item: &Value, y: &mut f32) {
        let labels = &item["labels"];
        let follows = item["value"].is_object();
        let enabled = self.editable(item);
        let follow = named(labels, "follow", "Match System Appearance");
        let (r, _) = self.row("theme", &follow, None, y);
        let fixed = item["value"]["dark"].as_str().unwrap_or("Kelp Dark");
        self.control(
            "theme/follow",
            &follow,
            json!(follows),
            "switch",
            Rect::new(r.x + r.w - 32.0, r.y + 4.0, 32.0, 20.0),
            enabled,
            follows,
            Action::Event(config(
                "theme",
                if follows {
                    json!(fixed)
                } else {
                    item["system"].clone()
                },
            )),
            Region::Content,
        );
        for side in if follows {
            vec![Some("light"), Some("dark")]
        } else {
            vec![None]
        } {
            let id = side
                .map(|s| format!("theme/{s}"))
                .unwrap_or_else(|| "theme/value".into());
            let label = side
                .map(|s| {
                    named(
                        labels,
                        s,
                        if s == "light" {
                            "Light Theme"
                        } else {
                            "Dark Theme"
                        },
                    )
                })
                .unwrap_or_else(|| "Theme".into());
            let current = side
                .map(|s| item["value"][s].clone())
                .unwrap_or_else(|| item["value"].clone());
            let (r, _) = self.row(&id, &label, None, y);
            let choices = item["themes"]
                .as_array()
                .into_iter()
                .flatten()
                .filter(|t| side.is_none_or(|s| t["appearance"] == s))
                .map(|t| {
                    let name = text(&t["name"]);
                    let value = json!(name);
                    let set = if let Some(side) = side {
                        let mut value = item["value"].clone();
                        value[side] = json!(name);
                        value
                    } else {
                        value.clone()
                    };
                    Choice {
                        label: name.into(),
                        value,
                        event: config("theme", set),
                    }
                })
                .collect();
            self.choice(&id, &label, r, current, choices, enabled);
        }
        if let Some(problem) = item["problem"].as_str() {
            self.para("theme/problem", problem, y, false, true);
        }
    }
    fn search_results(&mut self, y: &mut f32) {
        let state = self.state.clone();
        let query = self.query.to_lowercase();
        let mut results = Vec::new();
        for p in state["pages"].as_array().into_iter().flatten() {
            let page = text(&p["id"]);
            let title = text(&p["title"]);
            if title.to_lowercase().contains(&query) {
                results.push((page.to_owned(), title.to_owned(), None, title.to_owned()));
            }
            for section in p["sections"].as_array().into_iter().flatten() {
                for item in section["items"].as_array().into_iter().flatten() {
                    let name = text(&item["title"]);
                    let hay = format!("{} {} {}", name, text(&item["note"]), item["value"]);
                    if hay.to_lowercase().contains(&query) {
                        let id = item["key"].as_str().unwrap_or(name).to_owned();
                        results.push((page.into(), name.into(), Some(id), title.into()));
                    }
                }
            }
        }
        for command in state["shortcuts"]["commands"]
            .as_array()
            .into_iter()
            .flatten()
        {
            let hay = format!(
                "{} {} {}",
                text(&command["title"]),
                text(&command["group"]),
                command["bindings"]
            );
            if hay.to_lowercase().contains(&query) {
                results.push((
                    "shortcuts".into(),
                    text(&command["title"]).into(),
                    Some(format!("command/{}", text(&command["id"]))),
                    "Shortcuts".into(),
                ));
            }
        }
        for (i, source) in state["import"]["sources"]
            .as_array()
            .into_iter()
            .flatten()
            .enumerate()
        {
            let name = text(&source["name"]);
            if format!("{name} {}", text(&source["detail"]))
                .to_lowercase()
                .contains(&query)
            {
                results.push((
                    "import".into(),
                    name.into(),
                    Some(format!("source/{i}")),
                    "Import".into(),
                ));
            }
        }
        if results.is_empty() {
            self.para("search-empty", "No settings found.", y, true, false);
        }
        for (i, (page, label, target, section)) in results.into_iter().enumerate() {
            let x = self.sidebar() + 24.0;
            let r = Rect::new(x, *y - self.scroll, (self.width - x - 24.0).max(40.0), 52.0);
            self.control(
                format!("result/{i}"),
                &label,
                json!(section),
                "result",
                r,
                true,
                false,
                Action::Navigate(page, target),
                Region::Content,
            );
            *y += 58.0;
        }
    }
    fn shortcuts(&mut self, y: &mut f32) {
        let state = self.state.clone();
        let shortcuts = &state["shortcuts"];
        let labels = &shortcuts["labels"];
        let enabled = shortcuts["editable"] == true;
        if let Some(problem) = shortcuts["problem"].as_str() {
            self.para("shortcuts-problem", problem, y, false, true);
        }
        let x = self.sidebar() + 24.0;
        let w = (self.width - x - 24.0).max(70.0);
        for (i, (id, label)) in [
            ("all", "All"),
            ("customized", "Customized"),
            ("unassigned", "Unassigned"),
        ]
        .into_iter()
        .enumerate()
        {
            let bw = (w / 3.0).min(110.0);
            self.control(
                format!("filter/{id}"),
                label,
                json!(self.shortcut_filter == id),
                "tab",
                Rect::new(x + i as f32 * bw, *y - self.scroll, bw - 4.0, 28.0),
                true,
                self.shortcut_filter == id,
                Action::Filter(id.into()),
                Region::Content,
            );
        }
        *y += 44.0;
        let recording = state["_ui"]["recording_command"].as_str();
        let mut group = String::new();
        for command in shortcuts["commands"].as_array().into_iter().flatten() {
            if self.shortcut_filter == "customized" && command["customized"] != true
                || self.shortcut_filter == "unassigned"
                    && command["bindings"]
                        .as_array()
                        .is_some_and(|v| !v.is_empty())
            {
                continue;
            }
            let g = text(&command["group"]);
            if group != g {
                if !group.is_empty() {
                    *y += 18.0;
                }
                self.heading(g, y);
                group = g.into();
            }
            let id = text(&command["id"]);
            let title = text(&command["title"]);
            let row_id = format!("command/{id}");
            let (r, _) = self.row(&row_id, title, None, y);
            self.button(
                format!("shortcut/{id}/add"),
                "Add Shortcut",
                r,
                enabled,
                json!({"host":"shortcut_edit","command":id}),
            );
            for (i, binding) in command["bindings"]
                .as_array()
                .into_iter()
                .flatten()
                .enumerate()
            {
                let (r, _) = self.row(
                    &format!("shortcut/{id}/{i}"),
                    text(&binding["display"]),
                    None,
                    y,
                );
                let bw = (r.w - 5.0) / 2.0;
                self.button(
                    format!("shortcut/{id}/change/{i}"),
                    "Change",
                    Rect::new(r.x, r.y, bw, r.h),
                    enabled,
                    json!({"host":"shortcut_edit","command":id,"index":i}),
                );
                self.button(
                    format!("shortcut/{id}/remove/{i}"),
                    "Remove",
                    Rect::new(r.x + bw + 5.0, r.y, bw, r.h),
                    enabled,
                    json!({"host":"shortcut_remove","command":id,"index":i}),
                );
            }
            if command["customized"] == true {
                let r = Rect::new(x, *y - self.scroll, 148.0, 28.0);
                self.button(
                    format!("shortcut/{id}/restore"),
                    "Restore Default",
                    r,
                    enabled,
                    json!({"host":"shortcut_restore","command":id}),
                );
                *y += 36.0;
            }
            if recording == Some(id) && state["_ui"]["capturing"] == true {
                self.para(
                    &format!("recording/{id}"),
                    &named(
                        labels,
                        "record_prompt",
                        "Press a key combination. Press Escape to cancel.",
                    ),
                    y,
                    false,
                    false,
                );
                self.button(
                    "shortcut/cancel",
                    "Cancel",
                    Rect::new(x, *y - self.scroll, 100.0, 28.0),
                    true,
                    host("shortcut_cancel"),
                );
                *y += 36.0;
            }
            if state["_ui"]["shortcut_notice"]["command"] == id
                && let Some(message) = state["_ui"]["shortcut_notice"]["message"].as_str()
            {
                self.para(&format!("shortcut-error/{id}"), message, y, false, true);
            }
        }
        *y += 16.0;
        self.button(
            "shortcut/restore_all",
            &named(labels, "restore_all", "Restore All Defaults…"),
            Rect::new(x, *y - self.scroll, 190.0, 28.0),
            enabled,
            host("shortcut_restore_all"),
        );
        *y += 42.0;
        if state["_ui"]["shortcut_notice"]["command"].is_null()
            && let Some(message) = state["_ui"]["shortcut_notice"]["message"].as_str()
        {
            self.para("shortcut-error/all", message, y, false, true);
        }
    }
    fn import(&mut self, y: &mut f32) {
        let state = self.state.clone();
        let page = &state["import"];
        let labels = &page["labels"];
        self.para("import-intro", text(&labels["intro"]), y, true, false);
        for (i, source) in page["sources"].as_array().into_iter().flatten().enumerate() {
            let (r, _) = self.row(
                &format!("source/{i}"),
                text(&source["name"]),
                source["detail"].as_str(),
                y,
            );
            if source["choose"] == true {
                self.button(
                    format!("source/{i}/choose"),
                    &named(labels, "choose_file", "Choose File…"),
                    r,
                    true,
                    host("choose_import_file"),
                );
            } else {
                self.control(
                    format!("source/{i}/select"),
                    "Select",
                    json!(source["selected"] == true),
                    "option",
                    r,
                    source["enabled"] == true,
                    source["selected"] == true,
                    Action::Event(json!({"action":"select","index":i})),
                    Region::Content,
                );
            }
        }
        *y += 18.0;
        let preview = &page["preview"];
        if preview.is_null() {
            self.para("import-empty", text(&labels["no_source"]), y, true, false);
        }
        for (name, error) in [("error", true), ("notice", true), ("summary", false)] {
            if let Some(message) = preview[name].as_str() {
                self.para(&format!("import/{name}"), message, y, !error, error);
            }
        }
        for (n, section) in preview["sections"]
            .as_array()
            .into_iter()
            .flatten()
            .enumerate()
        {
            if section["rows"].as_array().is_none_or(Vec::is_empty) {
                continue;
            }
            self.heading(text(&section["title"]), y);
            for (i, row) in section["rows"].as_array().into_iter().flatten().enumerate() {
                let s = format!(
                    "{}{}{}",
                    text(&row["label"]),
                    if row["value"].is_string() { ": " } else { "" },
                    text(&row["value"])
                );
                self.para(&format!("preview/{n}/{i}"), &s, y, false, false);
                if let Some(note) = row["note"].as_str() {
                    self.para(&format!("preview/{n}/{i}/note"), note, y, true, false);
                }
            }
            *y += 12.0;
        }
        for key in ["read_from", "files"] {
            if let Some(files) = preview[key].as_array().filter(|a| !a.is_empty()) {
                self.heading(text(&labels[key]), y);
                for (i, path) in files.iter().enumerate() {
                    self.para(&format!("import/{key}/{i}"), text(path), y, true, false);
                }
            }
        }
        if let Some(message) = page["status"]["text"].as_str() {
            self.para(
                "import-status",
                message,
                y,
                false,
                page["status"]["error"] == true,
            );
        }
        let x = self.sidebar() + 24.0;
        if page["status"]["reveal"].is_string() {
            self.button(
                "import/reveal",
                &named(labels, "reveal", "Show in Finder"),
                Rect::new(x, *y - self.scroll, 140.0, 28.0),
                true,
                host("reveal_import"),
            );
            *y += 38.0;
        }
        self.button(
            "import/confirm",
            &named(labels, "import", "Import"),
            Rect::new(x, *y - self.scroll, 120.0, 28.0),
            page["can_import"] == true,
            json!({"action":"import"}),
        );
        *y += 44.0;
    }
    fn build_picker(&mut self) {
        let Some(picker) = self.picker.clone() else {
            return;
        };
        let r = self.popup_rect();
        self.label(
            "picker-title",
            &picker.title,
            Rect::new(r.x + 14.0, r.y + 10.0, r.w - 90.0, 20.0),
            13.0,
            false,
            true,
            Region::Popup,
        );
        self.control(
            "picker_close",
            "Close",
            Value::Null,
            "button",
            Rect::new(r.x + r.w - 74.0, r.y + 7.0, 64.0, 25.0),
            true,
            false,
            Action::ClosePicker,
            Region::Popup,
        );
        self.control(
            "picker_filter",
            "Filter Options",
            json!(self.filter),
            "textbox",
            Rect::new(r.x + 12.0, r.y + 39.0, r.w - 24.0, 28.0),
            true,
            false,
            Action::Edit("picker_filter".into(), self.filter.clone()),
            Region::Popup,
        );
        let query = self.filter.to_lowercase();
        let choices: Vec<_> = picker
            .choices
            .iter()
            .enumerate()
            .filter(|(_, c)| c.label.to_lowercase().contains(&query))
            .collect();
        let visible = ((r.h - 90.0) / ROW).max(1.0);
        self.picker_scroll = self
            .picker_scroll
            .clamp(0.0, (choices.len() as f32 - visible).max(0.0));
        for (n, (i, choice)) in choices.iter().enumerate() {
            self.control(
                format!("picker/option/{i}"),
                &choice.label,
                json!(choice.value == picker.current),
                "option",
                Rect::new(
                    r.x + 12.0,
                    r.y + 80.0 + (n as f32 - self.picker_scroll) * ROW,
                    r.w - 24.0,
                    ROW - 2.0,
                ),
                true,
                choice.value == picker.current,
                Action::Event(choice.event.clone()),
                Region::Popup,
            );
        }
        if choices.is_empty() {
            self.label(
                "picker-empty",
                "No matching options.",
                Rect::new(r.x + 16.0, r.y + 86.0, r.w - 32.0, 20.0),
                12.0,
                true,
                false,
                Region::Popup,
            );
        }
    }
}
