use super::*;

impl Session {
    /// 取消某个 tab 上正在进行的组字：清掉渲染端的预编辑，让系统输入法丢掉 marked text
    /// （候选窗消失、不提交），再把 winit 的 IME 关一下再开，重置它自己的组字状态。
    ///
    /// 输入法丢弃组字时可能回调视图，产生的 Preedit/Commit 事件要排队，送到时活动 tab 已经
    /// 换了。所以在 `set_ime_allowed(false)` 排在后面的那个 `Ime::Disabled` 到来之前，
    /// 丢掉所有 Preedit/Commit，免得提交的字落进新 tab。
    pub(super) fn cancel_composition(&mut self, tab: TabId) {
        if let Some(id) = self.panes.focused_id(tab) {
            self.cancel_composition_of(id);
        }
    }

    /// 输入法正在 `id` 上组字的话取消它（切走焦点、关掉 pane）。
    pub(super) fn cancel_composition_of(&mut self, id: PaneId) {
        let Some(pane) = self.panes.get_mut(id) else {
            return;
        };
        if !pane.composing {
            return;
        }
        pane.view.set_preedit(None);
        pane.composing = false;
        if let Some(w) = self
            .panes
            .tab_of(id)
            .and_then(|tab| self.windows.of_tab(tab))
            .and_then(|win| self.windows.view(win))
        {
            self.effects.push_window(w.id, WindowEffect::ImeCancel);
        }
    }

    pub(super) fn active_pane_id(&self, win: WindowId) -> Option<PaneId> {
        self.active_tab(win)
            .and_then(|id| self.panes.focused_id(id))
    }

    pub(super) fn active_pane(&self, win: WindowId) -> Option<&Pane> {
        self.active_tab(win).and_then(|id| self.panes.focused(id))
    }

    pub(super) fn update_title(&mut self, win: WindowId) {
        let Some(w) = self.windows.view(win) else {
            return;
        };
        let title = self
            .active_pane(win)
            .map_or("Sotty", |pane| pane.title.as_str())
            .to_owned();
        self.effects
            .push_window(w.id, WindowEffect::SetTitle(title));
    }

    /// 在 `win` 上执行一条命令（菜单、快捷键、右键菜单）。正在关的窗口（发了 CLOSE_WINDOW、
    /// 前端还没释放）不再接窗口的命令，不能在它里面开出 tab；和窗口无关的命令（退出、字号、
    /// Settings、New Window）照常执行，当作没有窗口发的（New Window 不从它取工作目录）。
    pub(super) fn perform(&mut self, win: WindowId, action: Action) {
        if self.closing(win) {
            if commands::is_app(action) {
                self.perform_app(None, action);
            } else {
                debug!(
                    "command {} for a closing window; dropped",
                    commands::id(action)
                );
            }
            return;
        }
        debug!("command {}", commands::id(action));
        // 命令（菜单、快捷键）来了，就地改名先提交：编辑时的复制粘贴不经过这里（菜单直接发给
        // 输入框）。
        self.commit_renames(win);
        // 和窗口无关的命令，名单只有 `commands::is_app` 一份。
        if commands::is_app(action) {
            self.perform_app(Some(win), action);
            return;
        }
        let previous = self.active_tab(win);
        match action {
            Action::NewWindow
            | Action::Quit
            | Action::Restart
            | Action::IncreaseFontSize
            | Action::DecreaseFontSize
            | Action::ResetFontSize
            | Action::ReloadConfiguration
            | Action::OpenSettings
            | Action::ShareToIPhone
            | Action::GroupTabs(_) => {
                // 走到这里是 is_app 和这份名单对不上。只是分派错了，照样执行；panic 会把正在
                // 用的终端一起崩掉（winit 版）。
                debug_assert!(
                    false,
                    "{action:?} is an app command; is_app should send it to perform_app"
                );
                warn!("{action:?} reached perform; running it as an app command");
                self.perform_app(Some(win), action);
            }
            Action::NewTab => self.open_tab(win),
            Action::Close => {
                if let Some(id) = self.active_pane_id(win) {
                    self.close_pane_asking(id);
                }
            }
            Action::Split(dir) => self.split(win, dir),
            Action::PrevPane => self.with_active_tree(win, |tree, _| tree.focus_cycle(-1)),
            Action::NextPane => self.with_active_tree(win, |tree, _| tree.focus_cycle(1)),
            Action::FocusPane(dir) => self.with_active_tree(win, |tree, p| {
                tree.focus_dir(dir, p);
            }),
            Action::MoveDivider(dir) => {
                if let Some(step) = self.windows.view(win).map(|w| divider_step(w, dir)) {
                    self.with_active_tree(win, |tree, p| {
                        tree.nudge(dir, step, p);
                    });
                }
            }
            Action::EqualizePanes => self.with_active_tree(win, |tree, p| tree.equalize(p)),
            Action::ZoomPane => self.with_active_tree(win, |tree, _| tree.toggle_zoom()),
            Action::MovePaneToNewTab => self.move_pane_out(win),
            Action::CloseTab => {
                if let Some(id) = previous {
                    self.close_tab_asking(id);
                }
            }
            Action::SelectTab(idx) => self.select_seen(
                win,
                |seen, _| seen.get(idx).copied(),
                |tabs| {
                    tabs.select_index(idx);
                },
            ),
            Action::SelectLastTab => {
                self.select_seen(win, |seen, _| seen.last().copied(), TabList::select_last)
            }
            Action::NextTab => self.select_seen(
                win,
                |seen, at| grouping::step_seen(seen, at, 1),
                |tabs| tabs.cycle(1),
            ),
            Action::PrevTab => self.select_seen(
                win,
                |seen, at| grouping::step_seen(seen, at, -1),
                |tabs| tabs.cycle(-1),
            ),
            Action::Copy => self.copy_selection(win),
            Action::Paste => {
                // 菜单先于输入法拿到 Cmd+V。不先丢掉组字的话，粘贴的内容会插在组字前面
                // （sotty-shell.md §10.3）。
                if let Some(id) = previous {
                    self.cancel_composition(id);
                }
                self.paste(win);
            }
            Action::SelectAll => {
                if let Some(pane) = previous.and_then(|id| self.panes.focused_mut(id)) {
                    pane.select_all();
                    self.redraw(win);
                }
            }
            // 菜单点击和 macOS 的 ⌘K 都走这里。alt screen 上内核返回 Ignored，什么也不做：
            // 在 macOS 上按键不交还给程序，因为 Cmd 快捷键是菜单的
            // key equivalent，按键已经被菜单吃掉，不经过 handle_key。其他平台的 Ctrl+Shift+K
            // 走 handle_key，在那里交还。
            Action::ClearToStart => {
                self.clear_to_start(win);
            }
            Action::ScrollPageUp => self.scroll(win, ViewportScroll::Pages(1)),
            Action::ScrollPageDown => self.scroll(win, ViewportScroll::Pages(-1)),
            Action::ScrollToTop => self.scroll(win, ViewportScroll::Top),
            Action::ScrollToBottom => self.scroll(win, ViewportScroll::Bottom),
            Action::ToggleFullScreen => {
                if let Some(w) = self.windows.view(win) {
                    self.effects
                        .push_window(w.id, WindowEffect::ToggleFullscreen);
                }
            }
            Action::ToggleSidebar => self.toggle_sidebar(win),
            Action::TakeBackControl => self.take_back_control(win),
            Action::Find
            | Action::FindNext
            | Action::FindPrevious
            | Action::UseSelectionForFind => self.find_command(win, action),
            // 子进程退出了的 pane 不发：和别的带修饰键的按键一样，什么也不做（`closes_exited_pane`）。
            Action::TextEdit(edit) => {
                if self.active_pane(win).is_some_and(|p| p.exited.is_none()) {
                    self.type_text(win, edit.bytes());
                }
            }
        }
    }

    /// 和窗口无关的命令：新窗口、退出、字号（整个 app 一个）、重载配置、打开 Settings。不带
    /// 窗口的菜单命令也走这里（[`MainMsg::Command`]），要窗口的命令那时记一条 debug 丢掉。
    /// `from` 是发命令的窗口，New Window 从它取工作目录。
    pub(super) fn perform_app(&mut self, from: Option<WindowId>, action: Action) {
        match action {
            Action::NewWindow => {
                let source = from.and_then(|win| self.active_pane(win));
                let cwd = new_tab_cwd(source.and_then(Pane::working_dir), self.home_dir());
                self.request_window(Seed::Cwd(cwd));
            }
            Action::Quit => self.quit_asking(false, false),
            Action::Restart => self.restart_requested(from),
            Action::IncreaseFontSize => self.set_font_size(self.font_size + FONT_SIZE_STEP),
            Action::DecreaseFontSize => self.set_font_size(self.font_size - FONT_SIZE_STEP),
            Action::ResetFontSize => self.set_font_size(self.config.font.size),
            Action::ReloadConfiguration => self.reload_config(true),
            Action::OpenSettings => self.effects.push_app(AppEffect::OpenSettingsWindow),
            Action::ShareToIPhone => self.effects.push_app(AppEffect::OpenRemotePanel),
            Action::GroupTabs(by) => self.set_group_by(by),
            Action::NewTab if from.is_none() && self.opens_window_for_new_tab() => {
                self.request_window(Seed::Cwd(None));
            }
            other => debug!("{} needs a window; dropped", commands::id(other)),
        }
    }

    /// 原生终端 view 的 Command 组合优先路由。匹配和执行同一快照，未命中绝不写 PTY。
    pub fn perform_key_equivalent(
        &mut self,
        win: WindowId,
        input: KeyInput,
        composing: bool,
    ) -> bool {
        if !self.is_window(win)
            || !input.mods.contains(sotty_core::Modifiers::SUPER)
            || input.event.state == KeyState::Release
            || input.modifier_only
        {
            return false;
        }
        let Some(action) = self.shortcuts.lookup(input.event.logical, input.mods) else {
            return false;
        };
        if composing && matches!(action, Action::TextEdit(_)) {
            return false;
        }
        self.set_modifiers(input.mods);
        self.key(win, input);
        true
    }

    pub(super) fn handle_key(&mut self, win: WindowId, input: KeyInput) {
        // 松开：只有按下交给过内核的键才把松开交给它，并且交给当时收到按下的 pane。
        // 被快捷键或原生菜单吃掉的按下从没交给内核，它们的松开也就不会发出去（review #7）。
        if input.event.state == KeyState::Release {
            let Some((held, mods)) = self
                .windows
                .get_mut(win)
                .and_then(|w| w.held_keys.release(input.physical))
            else {
                return;
            };
            if let Some(pane) = self.panes.get(held)
                && pane.exited.is_none()
            {
                let mut release = input.event;
                // 修饰键沿用按下时算好的：右 Option+a 按下时去掉了 ALT，松开时也不能再带上。
                release.mods = mods;
                pane.key(&release);
            }
            return;
        }
        let escape = input.event.logical == sotty_core::Key::Named(sotty_core::NamedKey::Escape);
        // 拖着 tab 时按 Esc：取消拖动，tab 回到原位。这次按键不交给终端。拖 pane 从一开始就是系统
        // 的拖动会话，Esc 归会话管。
        if escape
            && let Some((drag, _)) = self.windows.get_mut(win).and_then(|w| w.tab_drag.as_mut())
            && drag.cancel()
        {
            self.sync_thumbnail();
            self.redraw(win);
            return;
        }
        // 查找栏开着时，不带修饰键的 Esc 关查找栏（和 find_close 一样），焦点在输入框还是终端都
        // 一样，这次按键不交给终端。Caps Lock、Num Lock 是锁定状态，不算按着修饰键。按住不放时，
        // 按下没交给终端的 Esc（关了查找栏、取消了拖动），它的重复也不交，免得关完接着往程序里发。
        if escape {
            let locks = sotty_core::Modifiers::CAPS_LOCK | sotty_core::Modifiers::NUM_LOCK;
            let plain = (input.mods - locks).is_empty();
            let Some(ws) = self.windows.get(win) else {
                return;
            };
            if plain && input.event.state == KeyState::Press && ws.find.open {
                self.find_close(win);
                return;
            }
            if plain && input.event.state == KeyState::Repeat && !ws.held_keys.holds(input.physical)
            {
                return;
            }
        }
        // 修饰键用原样的，不用去掉右 Option 之后的。
        let state = WindowCommands {
            session: self,
            win: Some(win),
        };
        let dispatch = if cfg!(target_os = "macos") {
            self.shortcuts.dispatch(
                input.event.logical,
                input.mods,
                input.event.state == KeyState::Repeat,
                &state,
            )
        } else {
            commands::dispatch(
                Platform::current(),
                &input.event.logical,
                input.mods,
                input.event.state == KeyState::Repeat,
                &state,
            )
        };
        match key_command(Platform::current(), dispatch, || self.clear_to_start(win)) {
            KeyCommand::Perform(action) => return self.perform(win, action),
            KeyCommand::Done => return,
            KeyCommand::Encode => {}
        }

        let Some(id) = self.active_tab(win) else {
            return;
        };
        let Some(pane_id) = self.panes.focused_id(id) else {
            return;
        };
        let Some(pane) = self.panes.get(pane_id) else {
            return;
        };
        // 子进程退出后，按一个普通键关掉这个 pane。分屏时只关它，兄弟 pane 里的程序照常跑；
        // 最后一个 pane 时 `close_pane` 连 tab 一起关，和分屏之前一样。
        if pane.exited.is_some() {
            if closes_exited_pane(&input) {
                self.close_pane(pane_id);
            }
            return;
        }
        // 别的设备在控制：按键不进终端，也不记成按着（松开时没有要交的）。遮罩上的按钮闪一下，
        // 提醒用 Take Back Control；按住不放的重复不再闪。
        if !pane.control.local {
            if input.event.state == KeyState::Press {
                self.flash_control(win);
            }
            return;
        }
        if let Some(ws) = self.windows.get_mut(win) {
            ws.held_keys.press(input.physical, pane_id, &input.event);
        }
        let wrote = pane.key(&input.event);
        if wrote {
            // 单按修饰键不算打字：kitty 键盘协议下它们也会发给程序，按着 Shift 准备扩选区时不能清。
            if !input.modifier_only {
                pane.clear_selection();
            }
            // 内核不为主线程的调用发 Damage，滚回底部后要自己请求重画。
            pane.core().lock().scroll_viewport(ViewportScroll::Bottom);
            if let Some(w) = self.windows.get_mut(win) {
                w.blink.activity(Instant::now());
            }
            if let Some(pane) = self.panes.get_mut(pane_id) {
                pane.typed_at = Some(Instant::now());
            }
            self.redraw(win);
            self.follow_scroll(win);
        }
    }

    /// 输入法提交：清掉预编辑，把文字交给活动 pane。
    pub(super) fn ime_commit(&mut self, win: WindowId, text: &str) {
        self.ime_preedit(win, None);
        self.type_text(win, text);
    }

    /// 把文字原样发给活动 pane（不按键盘协议编码），和打字一样滚回底部、光标重新开始闪。
    fn type_text(&mut self, win: WindowId, text: &str) {
        if self.active_pane(win).is_some_and(|p| !p.control.local) {
            self.flash_control(win);
            return;
        }
        if let Some(pane) = self.active_pane(win) {
            pane.core().lock().scroll_viewport(ViewportScroll::Bottom);
            if pane.commit_text(text) {
                pane.clear_selection();
            }
            if let Some(pane) = self.active_pane_id(win).and_then(|id| self.panes.get_mut(id)) {
                pane.typed_at = Some(Instant::now());
            }
            if let Some(w) = self.windows.get_mut(win) {
                w.blink.activity(Instant::now());
            }
            self.redraw(win);
            self.follow_scroll(win);
        }
    }

    /// 换掉活动 pane 的预编辑；None 是清掉。预编辑每变一次在内核锁里量一次簇（`measure_text`），
    /// 渲染端照着排，和上屏以后的网格一致。组字途中模式（2027）或宽度表变了不重算，等下一次变化。
    pub(super) fn ime_preedit(&mut self, win: WindowId, mut preedit: Option<Preedit>) {
        if preedit.is_some() && self.active_pane(win).is_some_and(|p| !p.control.local) {
            return;
        }
        if let Some(pane) = self
            .active_tab(win)
            .and_then(|id| self.panes.focused_mut(id))
        {
            if let Some(p) = &mut preedit {
                pane.core().lock().measure_text(&p.text, &mut p.clusters);
            }
            // 组字和打字一样清选区：开始组字、组字内容变了、组字结束都算。
            if preedit.is_some() || pane.composing {
                pane.clear_selection();
            }
            pane.composing = preedit.is_some();
            pane.view.set_preedit(preedit);
            self.redraw(win);
        }
    }
}

/// 按键路径上的命令分发。Clear to Start 在这里直接做（`clear` 对活动 pane 清屏），不走
/// perform：其他平台的 Ctrl+Shift+K 在 alt screen 上内核不清屏（Ignored），按键照普通按键
/// 交给程序。macOS 上永远不交还（方案 A，见 perform 里 ClearToStart 的注释），⌘K 平时也
/// 走不到这里，菜单的 key equivalent 先吃掉了。
pub(super) fn key_command(
    platform: Platform,
    dispatch: Dispatch,
    clear: impl FnOnce() -> Option<sotty_core::ClearOutcome>,
) -> KeyCommand {
    match dispatch {
        Dispatch::Run(Action::ClearToStart) => {
            let outcome = clear();
            if platform == Platform::Other && outcome == Some(sotty_core::ClearOutcome::Ignored) {
                KeyCommand::Encode
            } else {
                KeyCommand::Done
            }
        }
        Dispatch::Run(action) => KeyCommand::Perform(action),
        Dispatch::Swallow => KeyCommand::Done,
        Dispatch::Unbound => KeyCommand::Encode,
    }
}

/// ⌘⌃方向键挪分隔线一次挪一格（逻辑 pt）：左右挪一列宽，上下挪一行高。
pub(super) fn divider_step(w: &View, dir: Direction) -> f32 {
    let m = w.renderer.cell_metrics();
    let cell = match dir {
        Direction::Left | Direction::Right => m.cell_w,
        Direction::Up | Direction::Down => m.cell_h,
    };
    (f64::from(cell) / w.scale) as f32
}
