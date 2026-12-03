use super::*;

impl Session {
    /// 按配置选主题（sotty-shell.md §8.4）。跟随系统时用前端推送的系统明暗
    /// （[`Session::set_system_appearance`]），窗口外观交还给系统；固定一个主题时让窗口（红绿灯、
    /// 原生控件）跟着主题的明暗走。窗口外观排给 `wins` 里的每个窗口。
    pub(super) fn select_theme(&mut self, wins: &[WindowId]) -> themes::Resolved {
        let user_dir = self
            .config_path
            .as_ref()
            .and_then(|p| p.parent().map(|d| d.join("themes")));
        let follow = matches!(self.config.theme, ThemeSpec::System { .. });
        let resolved = themes::resolve(
            &self.config.theme,
            self.system_appearance,
            &self.config.colors,
            user_dir.as_deref(),
            sotty_render::theme::builtin_themes(),
        );
        let appearance = (!follow).then(|| resolved.theme.appearance());
        for &win in wins {
            self.effects
                .push_window(win, WindowEffect::SetAppearance(appearance));
        }
        resolved
    }

    /// 换主题：每个窗口的渲染器先换，作废 tab 栏和状态条的缓存，再让每个终端（包括后台 tab）
    /// 换调色板并把应答送出去。新旧主题相同时什么也不做，内核不会收到 `set_palette`，也就
    /// 不会推送 997。
    pub(super) fn apply_theme(&mut self, theme: Theme) {
        let mut changed = false;
        for w in self.windows.views_mut() {
            if *w.renderer.theme() == theme {
                continue;
            }
            w.renderer.set_theme(theme.clone());
            send_background(&mut self.effects, w);
            w.tab_bar = None;
            w.status = None;
            changed = true;
        }
        if !changed {
            return;
        }
        let palette = theme.palette();
        for pane in self.panes.values() {
            pane.set_palette(&palette);
        }
        self.redraw_all();
    }

    /// 系统在浅色和深色之间切换了。只有 `theme` 写成表（跟随系统）时才换主题。
    pub(super) fn follow_system_appearance(&mut self) {
        if !matches!(self.config.theme, ThemeSpec::System { .. }) {
            return;
        }
        let wins = self.windows.ids();
        if wins.is_empty() {
            return;
        }
        let resolved = self.select_theme(&wins);
        for problem in &resolved.problems {
            warn!("theme: {}", crate::sanitize::clean(problem, 300));
        }
        // 比如只有深色那一边的主题文件找不到：切到深色时才会发现，这时提示一次。
        if reload::should_report(&resolved.problems, &self.theme_problems, false) {
            self.notice(
                NoticeKind::Config,
                SETTINGS_NOT_APPLIED,
                &config_problem_detail(&resolved.problems, None),
            );
        }
        // 配置本身的问题照旧，只换掉主题那部分，下次重载才能和它比。
        let previous = std::mem::replace(&mut self.theme_problems, resolved.problems);
        self.notices.replace_theme(&previous, &self.theme_problems);
        self.apply_theme(resolved.theme);
    }

    /// 设置窗口发回的事件。
    pub(super) fn settings_event(&mut self, json: &str) {
        let event: serde_json::Value = serde_json::from_str(json).unwrap_or_default();
        match event["action"].as_str() {
            Some("open_settings_file") => self.open_settings_file(),
            _ => warn!(
                "unknown settings window event: {}",
                crate::sanitize::clean(json, 200)
            ),
        }
    }

    /// "Open settings file"：用文本编辑器打开配置文件。文件不存在时先写一份全部注释掉的模板，之后的修改
    /// 由热重载接手。打不开时弹提示，不只写日志：这里就失败了（没有配置路径、写不了模板）时发
    /// [`AppEffect::SettingsFailed`]，由前端决定弹在设置窗口上还是交回 [`Self::settings_failed`]；
    /// `open` 在后台失败时经 [`MainMsg::SettingsFailed`] 回到主线程再弹。
    pub fn open_settings_file(&mut self) {
        let Some(path) = self.config_path.clone() else {
            warn!("no config path: neither XDG_CONFIG_HOME nor HOME is set");
            self.effects.push_app(AppEffect::SettingsFailed(
                "Neither XDG_CONFIG_HOME nor HOME is set.".into(),
            ));
            return;
        };
        match config::create_template(&path) {
            Ok(created) => {
                if created {
                    info!("wrote a settings template to {}", path.display());
                }
                self.effects.push_app(AppEffect::OpenTextEditor(path));
            }
            Err(err) => {
                warn!("could not open {}: {err}", path.display());
                self.effects.push_app(AppEffect::SettingsFailed(format!(
                    "{}: {err}",
                    path.display()
                )));
            }
        }
    }

    /// 右键菜单的 "Move Tabs to …"：写进配置文件，然后马上重载，不等文件监视。新位置由重载
    /// 用上（`apply_config` 重新划分窗口，侧栏的宽度和折叠照各窗口的 `sidebar`）。
    pub(super) fn move_tabs(&mut self, placement: TabPlacement) {
        use crate::tab_position::SaveError;
        let Some(path) = self.config_path.clone() else {
            warn!("no config path: neither XDG_CONFIG_HOME nor HOME is set");
            self.move_tabs_failed("Neither XDG_CONFIG_HOME nor HOME is set.");
            return;
        };
        match crate::tab_position::save(&path, placement) {
            Ok(()) => {
                info!(
                    "tab_position is now {}",
                    config::tab_position_name(placement)
                );
                self.reload_config(false);
            }
            // 有语法错误时没写：照手动重载报一次配置的问题，用户知道要先修哪里。
            Err(SaveError::Syntax) => self.reload_config(true),
            Err(SaveError::Changed) => {
                info!("{} changed while saving tab_position", path.display());
                self.move_tabs_failed("config.toml changed while saving; try again.");
            }
            Err(SaveError::Other(reason)) => {
                warn!("could not write {}: {reason}", path.display());
                self.move_tabs_failed(&format!("{}: {reason}", path.display()));
            }
        }
    }

    pub(super) fn move_tabs_failed(&mut self, detail: &str) {
        self.notice(
            NoticeKind::TabPositionFailed,
            "Sotty couldn't move the tabs.",
            detail,
        );
    }

    /// 打不开配置文件的提示，弹在终端窗口上。前端弹不了 [`AppEffect::SettingsFailed`] 时调，
    /// 编辑器在后台打不开时经 [`MainMsg::SettingsFailed`] 调。
    pub fn settings_failed(&mut self, detail: &str) {
        self.notice(
            NoticeKind::SettingsFailed,
            crate::settings::OPEN_FAILED_TITLE,
            detail,
        );
    }

    /// 按当前配置（重新）开始监视配置文件和主题文件。主线程上只算要盯的路径、发给监视线程，
    /// 路径没变时线程那边什么也不做。
    pub(super) fn watch_config(&mut self) {
        let Some(path) = self.config_path.clone() else {
            return;
        };
        let theme_files: Vec<PathBuf> = match &self.config.theme {
            ThemeSpec::Fixed(name) => vec![name.clone()],
            ThemeSpec::System { light, dark } => vec![light.clone(), dark.clone()],
        }
        .into_iter()
        .map(PathBuf::from)
        .filter(|p| p.is_absolute())
        .collect();
        let themes_dir = path.parent().map(|dir| dir.join("themes"));
        let targets = reload::Targets::new(&path, &theme_files, themes_dir.as_deref());
        // 建、换监视都在线程上做（notify 要 join 它自己的线程），路径没变时线程那边不重建。
        if self.config_watch.is_none() {
            self.config_watch = self.spawn_config_watch();
        }
        let sent = self
            .config_watch
            .as_ref()
            .is_some_and(|thread| thread.watch(targets.clone()));
        // 线程没了（panic）：重起一次。重起的也发不出去就放下，下次重读配置时再起，不在这里
        // 一直重试。
        if !sent && self.config_watch.is_some() {
            warn!("the config watcher thread is gone; starting it again");
            self.config_watch = self
                .spawn_config_watch()
                .filter(|thread| thread.watch(targets));
            if self.config_watch.is_none() {
                warn!("the config watcher is off until the next reload");
            }
        }
    }

    fn spawn_config_watch(&self) -> Option<reload::WatchThread> {
        let main_tx = self.main_tx.clone();
        reload::WatchThread::spawn(move || {
            main_tx.send(MainMsg::ConfigChanged);
        })
    }

    /// 重读配置，只重建变了的部分（sotty-shell.md §9.2）。文件整份不可用时保留旧配置。
    /// `manual` 是菜单的 Reload Configuration：有问题时总要提示一次，让用户知道重载做了。
    pub(super) fn reload_config(&mut self, manual: bool) {
        let Some(path) = self.config_path.clone() else {
            return;
        };
        // 每条问题自己说了那一项怎么处理的（默认值还是旧值），只有整份没用上时才另加一句。
        let (mut problems, font, closing) = match config::reload(&path, &self.config) {
            // 多半是编辑器先截断再写，读在了中间：等写完的那个事件。
            config::Reloaded::Empty if !manual => {
                debug!("config file is empty; keeping the previous settings");
                return;
            }
            config::Reloaded::Empty => (
                vec![format!("{}: the file is empty", path.display())],
                FontOutcome::default(),
                Some(KEPT_PREVIOUS),
            ),
            config::Reloaded::Unusable(problems) => {
                (problems, FontOutcome::default(), Some(KEPT_PREVIOUS))
            }
            config::Reloaded::Loaded(loaded) => {
                let changes = reload::Changes::between(&self.config, &loaded.config);
                let widths = (
                    self.config.window.sidebar_width,
                    loaded.config.window.sidebar_width,
                );
                self.config = loaded.config;
                // 配置里的 sidebar_width 确实改了才以它为准，拖出来的宽度不被无关的保存冲掉。
                let mut saved = None;
                for w in self.windows.iter_mut() {
                    if let Some(sidebar) =
                        state_file::reloaded_sidebar(w.sidebar, widths.0, widths.1)
                    {
                        w.sidebar = sidebar;
                        saved = Some(sidebar);
                    }
                }
                // 换上新配置以后再写：文件里记的配置宽度要是新的。
                if let Some(sidebar) = saved {
                    self.save_sidebar(sidebar);
                }
                let font = self.apply_config(&changes);
                (loaded.problems, font, None)
            }
        };
        // 字体问题也算进来：字体换不上时配置会改回旧字体，之后每次保存都会再试一次、再报一次，
        // 和上次一样就不弹。
        problems.extend(font.problems);
        let report = ProblemReport {
            problems,
            closing,
            kind: ReportKind::Reload { manual },
        };
        self.report_problems(report, font.missing);
        self.watch_config();
    }

    /// 告诉用户配置的问题，加上装不上的字体。有字体装不上时，猜写错的提示要列已安装的字体
    /// （没加载过字体的进程里第一次要 0.8–2.7 s，见 [`installed_font_families`]），放到后台
    /// 线程算，算完经 [`MainMsg::ConfigProblems`] 回到 [`Self::finish_problems`]。代号和取代的
    /// 规则见 [`ProblemNotices`]。
    pub(super) fn report_problems(&mut self, report: ProblemReport, missing_fonts: Vec<String>) {
        let begun = self.notices.begin(report.kind);
        let generation = begun.generation;
        // 取第一个窗口的：各窗口用同一份字体配置，装不上的字体也一样，不用按窗口分。
        let missing_fonts = begun.missing_fonts(missing_fonts, || {
            self.windows
                .views()
                .next()
                .map(|w| w.renderer.missing_fonts().to_vec())
                .unwrap_or_default()
        });
        if missing_fonts.is_empty() {
            self.finish_problems(generation, report);
            return;
        }
        let main_tx = self.main_tx.clone();
        let spawn = |job: FontJob| {
            std::thread::Builder::new()
                .name("sotty-font-hints".into())
                .spawn(move || {
                    let report = job();
                    main_tx.send(MainMsg::ConfigProblems(generation, report));
                })
                .map(drop)
        };
        let family = self.config.font.family.clone();
        if let Some(report) = with_font_problems(
            report,
            missing_fonts,
            family,
            installed_font_families,
            spawn,
        ) {
            self.finish_problems(generation, report);
        }
    }

    /// 报告齐了：接上现在的主题问题，该提示就提示（[`ProblemNotices::finish`]）。
    pub(super) fn finish_problems(&mut self, generation: u64, report: ProblemReport) {
        let detail = self
            .notices
            .finish(generation, report, &self.theme_problems);
        if let Some(detail) = detail {
            self.notice(NoticeKind::Config, SETTINGS_NOT_APPLIED, &detail);
        }
    }

    /// 把新配置里变了的部分用上。返回字体的问题；主题的问题记在 `theme_problems` 里。
    pub(super) fn apply_config(&mut self, changes: &reload::Changes) -> FontOutcome {
        let mut font = FontOutcome::default();
        let next = crate::shortcuts::Snapshot::compile(
            self.config.shortcuts.clone(),
            self.config.keyboard.macos_text_editing,
        )
        .expect("reloaded shortcut configuration is valid");
        if next != self.shortcuts {
            self.shortcuts = next;
            self.shortcuts_revision = self.shortcuts_revision.wrapping_add(1);
            self.effects.push_app(AppEffect::ShortcutsChanged);
        }
        // 配置里的字号没变时保留 Cmd+=/- 调过的字号。
        if changes.font_size {
            self.set_font_size(self.config.font.size);
        }
        if changes.font_face || changes.cell_height || changes.thicken {
            font = self.apply_font_face(changes.font_face);
        }
        if changes.text {
            for w in self.windows.views_mut() {
                w.renderer
                    .set_minimum_contrast(self.config.text.minimum_contrast);
                w.renderer
                    .set_bold_is_bright(self.config.text.bold_is_bright);
            }
            self.redraw_all();
        }
        if changes.cursor {
            debug!(
                "cursor.blink is now {}, cursor.style {:?}",
                self.config.cursor.blink, self.config.cursor.style
            );
            // 关掉时马上常亮、不再定时；打开时从亮开始。
            for w in self.windows.iter_mut() {
                w.blink
                    .set_enabled(self.config.cursor.blink, Instant::now());
            }
            // 已经开着的 pane 也换；程序用 DECSCUSR 设过形状的由内核保留程序的。
            for pane in self.panes.values() {
                pane.set_default_cursor_shape(self.config.cursor.style);
            }
            self.redraw_all();
        }
        // 主题每次都重新选：配置里的名字没变，主题文件的内容也可能变了。没变时 apply_theme
        // 什么也不做。
        let wins = self.windows.ids();
        if !wins.is_empty() {
            let resolved = self.select_theme(&wins);
            self.theme_problems = resolved.problems;
            self.apply_theme(resolved.theme);
        }
        // 失焦变暗的设置每帧读，重画一帧就用上了。背景不透明度要交给渲染器，窗口跟着切换 opaque。
        if changes.window {
            for &win in &wins {
                self.sync_background_opacity(win);
            }
            self.redraw_all();
        }
        // tab_position 变了、sidebar_width 改了侧栏宽度（`reload_config` 里）都要重新划分窗口。
        for win in wins {
            self.relayout_if_changed(win);
        }
        font
    }

    /// 换字体族、回退列表和行高（sotty-shell.md §9.2）。渲染器换不上时保持原样，这里报问题，
    /// 并把配置里的这几项改回渲染器实际在用的，下次重载才会再试。`face_changed`：字体族或
    /// 回退列表变了（不只是行高）。每个窗口的渲染器都换；【推断】它们装的是同样的字体，换不上
    /// 时在第一个窗口就换不上，后面的不再试。
    pub(super) fn apply_font_face(&mut self, face_changed: bool) -> FontOutcome {
        let mut outcome = FontOutcome::default();
        for win in self.windows.ids() {
            let Some(w) = self.windows.view_mut(win) else {
                continue;
            };
            let font = FontConfig {
                family: self.config.font.family.clone(),
                fallback: self.config.font.fallback.clone(),
                cell_height: self.config.font.cell_height,
                thicken: self.config.font.thicken,
                size_pt: self.font_size,
                ..w.renderer.font_config().clone()
            };
            if let Err(err) = w.renderer.set_font(font) {
                let current = w.renderer.font_config();
                self.config.font.family = current.family.clone();
                self.config.font.fallback = current.fallback.clone();
                self.config.font.cell_height = current.cell_height;
                self.config.font.thicken = current.thicken;
                return FontOutcome {
                    problems: vec![format!("font: {err:#}; keeping the previous font")],
                    missing: Vec::new(),
                };
            }
            outcome.missing = w.renderer.missing_fonts().to_vec();
            // 用户换了字体，可能就是为了装上 Nerd Font：新字体还缺的话再说一次。只改行高不算。
            if face_changed {
                self.nerd_font_noted = false;
            }
            self.fonts_changed(win);
        }
        outcome
    }

    /// 渲染器换了字体之后：重建 UI 列表（它们按建的时候的字体度量排版，不重建的话下一帧
    /// 还会按旧字体的尺寸画一次），作废缓存，按新的格子尺寸重算网格。
    pub(super) fn fonts_changed(&mut self, win: WindowId) {
        let Some(w) = self.windows.view_mut(win) else {
            return;
        };
        w.tab_ui = UiList::new(w.renderer.text_measurer());
        w.status_ui = UiList::new(w.renderer.text_measurer());
        w.tab_bar = None;
        w.status = None;
        self.grid_changed(win);
    }

    /// 换字号，限制在配置允许的范围里。只记下要的字号，在 `about_to_wait` 里由
    /// [`Self::apply_font_size`] 统一生效：按住 Cmd+= 自动重复时，一轮事件里的几次合成一次
    /// 重建字体、reflow 和 SIGWINCH。
    pub(super) fn set_font_size(&mut self, size: f32) {
        self.font_size = size.clamp(config::MIN_FONT_SIZE, config::MAX_FONT_SIZE);
    }

    /// 把 `font_size` 交给渲染器（和它正在用的不同时）。渲染器返回的是整窗的网格，不能直接
    /// 用：网格只占 `chrome.grid` 那一块，要按它重算。失败时 `font_size` 退回渲染器的字号。
    pub(super) fn apply_font_size(&mut self) {
        for win in self.windows.ids() {
            let Some(w) = self.windows.view_mut(win) else {
                continue;
            };
            let current = w.renderer.font_config().size_pt;
            if self.font_size == current {
                continue;
            }
            if let Err(err) = w.renderer.set_font_size(self.font_size) {
                warn!("failed to set font size {}: {err:#}", self.font_size);
                self.font_size = current;
                return;
            }
            self.fonts_changed(win);
        }
    }
}

/// 把装不上的字体的说明补进报告。猜写错的名字要列已安装的字体（`installed`，正式代码里是
/// [`installed_font_families`]），交给 `spawn` 在后台跑；起不了线程时（`spawn` 返回 Err）在这里
/// 补上不带猜名的说明，返回 Some 让调用方马上结束报告。列字体时 panic 也退回不带猜名的说明。
pub(super) fn with_font_problems(
    report: ProblemReport,
    missing: Vec<String>,
    family: String,
    installed: fn() -> Vec<String>,
    spawn: impl FnOnce(FontJob) -> std::io::Result<()>,
) -> Option<ProblemReport> {
    let fallback = (report.clone(), missing.clone(), family.clone());
    let job: FontJob = Box::new(move || {
        let mut report = report;
        let hinted = std::panic::catch_unwind(|| font_problems(&missing, &family, installed));
        report.problems.extend(match hinted {
            Ok(problems) => problems,
            Err(_) => {
                warn!(
                    "listing the installed fonts panicked; reporting missing fonts without hints"
                );
                font_problems(&missing, &family, Vec::new)
            }
        });
        report
    });
    if let Err(err) = spawn(job) {
        warn!("could not start the font hint thread: {err}");
        let (mut report, missing, family) = fallback;
        report
            .problems
            .extend(font_problems(&missing, &family, Vec::new));
        return Some(report);
    }
    None
}

/// 渲染器装不上的字体（主字体和回退列表里的）→ 给用户看的说明。主字体装不上时渲染器已经
/// 改用 Menlo；回退列表里的直接跳过。`installed` 给出已安装的族名，只在有字体装不上时才调，
/// 用来猜用户想写的是哪个字体（[`font_hint`]）。
///
/// 同一个字体既是 family 又在回退列表里时，渲染器会报两次：第一次按主字体说，之后的按
/// 回退字体说（复查发现两条都说 "using Menlo"）。
pub(super) fn font_problems(
    missing: &[String],
    family: &str,
    installed: impl FnOnce() -> Vec<String>,
) -> Vec<String> {
    if missing.is_empty() {
        return Vec::new();
    }
    let installed = installed();
    let mut family_reported = false;
    missing
        .iter()
        .map(|name| {
            let mut problem = if !family_reported && name.eq_ignore_ascii_case(family) {
                family_reported = true;
                format!("Font not found: {name}, using Menlo")
            } else {
                format!("Fallback font not found: {name}, skipped")
            };
            if let Some(hint) = font_hint(name, &installed) {
                problem.push_str(". ");
                problem.push_str(&hint);
            }
            problem
        })
        .collect()
}

/// 找不到的字体名像是哪种写错了，None 时不知道。CoreText 认族名、全名和 PostScript 名，
/// 下面两种写法它都找不到（docs/design/sotty-render.md）：
/// - 结尾带字号，iTerm2 的写法："Maple Mono NF CN Medium 13"。去掉数字后是装了的字体才建议
///   去掉字号：正好是族名，或者是族名后面跟着字重之类的词、又不是更长族名的开头；
/// - 只写了族名的前面一段："Maple Mono"，装的是 "Maple Mono NF CN"。带字号时拿去掉数字的
///   名字找。
///
/// 本地化的族名（"苹方-简"）对不上 `installed` 里的英文族名，不提示。
pub(super) fn font_hint(name: &str, installed: &[String]) -> Option<String> {
    let mut name = name.trim();
    let mut sized = false;
    if let Some((rest, last)) = name.rsplit_once(' ')
        && last.parse::<f64>().is_ok_and(f64::is_finite)
    {
        name = rest.trim_end();
        sized = true;
    }
    if name.is_empty() {
        return None;
    }
    let mut longer: Vec<&str> = installed
        .iter()
        .map(String::as_str)
        .filter(|f| f.len() > name.len() && starts_with_words(f, name))
        .collect();
    let exact = installed.iter().any(|f| f.eq_ignore_ascii_case(name));
    let styled = installed.iter().any(|f| starts_with_words(name, f));
    if sized && (exact || (longer.is_empty() && styled)) {
        return Some(format!("Font names don't include a size; try \"{name}\""));
    }
    if longer.is_empty() {
        return None;
    }
    longer.sort_unstable_by_key(|f| (f.len(), *f));
    longer.dedup();
    let shown: Vec<String> = longer
        .iter()
        .take(MAX_HINTED_FAMILIES)
        .map(|f| format!("\"{f}\""))
        .collect();
    let more = longer.len().saturating_sub(MAX_HINTED_FAMILIES);
    let list = match more {
        0 => shown.join(", "),
        n => format!("{} and {n} more", shown.join(", ")),
    };
    Some(format!(
        "Installed families starting with \"{name}\": {list}"
    ))
}

/// `text` 是不是 `words` 本身，或者以 `words` 加空格开头，不分大小写（只比 ASCII）。
pub(super) fn starts_with_words(text: &str, words: &str) -> bool {
    text.get(..words.len())
        .is_some_and(|head| head.eq_ignore_ascii_case(words))
        && (text.len() == words.len() || text[words.len()..].starts_with(' '))
}

/// 已安装字体的族名，给 [`font_problems`] 猜写错的字体名用。只在有字体装不上时调，在后台
/// 线程上（[`Session::report_problems`]）。【实测】debug 构建，207 个族：先像渲染器那样建
/// `CoreTextFonts` 再第一次调，6.5–11.7 ms；没加载过字体的进程里第一次 0.8–2.7 s（机器很忙时
/// 量的）。sotty-b1 另外量到 42–54 ms。都可能超过一帧，所以不放在主线程。
pub(super) fn installed_font_families() -> Vec<String> {
    #[cfg(target_os = "macos")]
    {
        sotty_render::installed_font_families()
    }
    #[cfg(not(target_os = "macos"))]
    {
        Vec::new()
    }
}

/// 提示框里的说明：最多列 [`MAX_SHOWN_PROBLEMS`] 条，每条清理过（里面可能引用了文件内容）。
/// `closing` 另起一段，说明这些问题整体怎么处理的。
pub(super) fn config_problem_detail(problems: &[String], closing: Option<&str>) -> String {
    let mut lines: Vec<String> = problems
        .iter()
        .take(MAX_SHOWN_PROBLEMS)
        .map(|p| crate::sanitize::clean(p, 300))
        .collect();
    if problems.len() > MAX_SHOWN_PROBLEMS {
        lines.push(format!("and {} more", problems.len() - MAX_SHOWN_PROBLEMS));
    }
    if let Some(closing) = closing.filter(|_| !problems.is_empty()) {
        lines.push(String::new());
        lines.push(closing.to_owned());
    }
    lines.join("\n")
}
