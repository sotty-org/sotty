use super::*;

impl Session {
    /// 网格区域或格子大小可能变了（窗口尺寸、scale factor、字体），按现在的区域重算网格。
    pub(super) fn grid_changed(&mut self, win: WindowId) {
        if let Some(w) = self.windows.view_mut(win) {
            w.sync_grid();
        }
        self.redraw(win);
    }

    /// 某个 tab 的 pane 树改了布局：下一帧按新布局 resize 那些 pane，并重画。还原放大、关掉
    /// 放大时的别的 pane 这类焦点没变的改动，也可能露出原来藏着的 pane，它的 done 算看过了。
    pub(super) fn panes_relaid(&mut self, win: WindowId) {
        if let Some(w) = self.windows.view_mut(win) {
            w.grid.invalidate();
        }
        self.mark_active_seen(win);
        self.redraw(win);
    }

    /// 把 `win` 待处理的网格应用到活动 tab：按它的布局给每个 pane 算网格，先在锁内 reflow 内核，
    /// 再通知子进程（§4.2）。后台 tab 不当场 resize，记成落后（`WindowState::stale_tabs`）：拖动
    /// 窗口时一个写满的 pane reflow 一次要几毫秒，后台 tab 多了每一下都卡。落后的 tab 在切过去时、
    /// 画它之前补上（[`Session::fit_active`]），没切过去的在停下 [`CATCH_UP_DELAY`] 以后由 tick 一次
    /// 补一个 pane（[`Session::catch_up_tabs`]），里面的程序晚一点收到 SIGWINCH。放大的 tab 只
    /// resize 放大的 pane，别的等还原后再改。活动 tab 本来就落后（刚切过来）时也在这里补上。返回
    /// 是否要重画。
    pub(super) fn apply_pending_grid(&mut self, win: WindowId) -> bool {
        let Some(ws) = self.windows.get_mut(win) else {
            return false;
        };
        let Some(w) = ws.view.as_mut() else {
            return false;
        };
        let pending = w.grid.take_pending();
        if let Some(grid) = pending {
            debug!("grid resized to {}x{}", grid.cols, grid.rows);
            // 活动 tab 也记进去，下面当场补上、删掉。
            for tab in ws.tabs.iter() {
                if !ws.stale_tabs.contains(&tab) {
                    ws.stale_tabs.push(tab);
                }
            }
            ws.catch_up_at = Some(Instant::now() + CATCH_UP_DELAY);
        }
        self.fit_active(win, pending.is_some()) || pending.is_some()
    }

    /// 活动 tab 落后了（`force` 时不管落没落后）：当场按现在的布局 resize 它的 pane。返回是否
    /// resize 了。
    pub(super) fn fit_active(&mut self, win: WindowId, force: bool) -> bool {
        let Some(ws) = self.windows.get_mut(win) else {
            return false;
        };
        let Some(tab) = ws.tabs.active() else {
            return false;
        };
        let stale = ws.stale_tabs.iter().position(|&t| t == tab);
        if let Some(i) = stale {
            ws.stale_tabs.remove(i);
        }
        if stale.is_none() && !force {
            return false;
        }
        self.fit_tab(win, tab, usize::MAX).0 > 0
    }

    /// tick 里补落后的后台 tab：停下 [`CATCH_UP_DELAY`] 以后，所有窗口加起来每次只 resize 一个
    /// pane，下一个隔 [`CATCH_UP_STEP`]。网格已经对上的 pane 不碰锁，直接跳过。窗口被遮挡、不在
    /// 前台时照样补。
    pub(super) fn catch_up_tabs(&mut self, now: Instant) {
        for win in self.windows.ids() {
            while let Some(ws) = self.windows.get_mut(win) {
                if !ws.catch_up_at.is_some_and(|t| t <= now) {
                    break;
                }
                let Some(&tab) = ws.stale_tabs.first() else {
                    ws.catch_up_at = None;
                    break;
                };
                if !ws.tabs.iter().any(|t| t == tab) {
                    // 关掉了、挪走了。
                    ws.stale_tabs.remove(0);
                    continue;
                }
                let (resized, done) = self.fit_tab(win, tab, 1);
                let Some(ws) = self.windows.get_mut(win) else {
                    break;
                };
                if done {
                    ws.stale_tabs.remove(0);
                }
                if resized > 0 {
                    ws.catch_up_at = Some(now + CATCH_UP_STEP);
                    return;
                }
            }
        }
    }

    /// 按 `win` 现在的布局给 `tab` 的 pane 定网格，最多 resize `limit` 个。网格已经对的 pane 不碰
    /// 锁。返回 resize 了几个、是不是都对上了。
    ///
    /// 比的是 pane 记下的桌面尺寸（`Control::local_size`），不是终端现在的尺寸：本地控制时两者
    /// 相同；被控制时终端的尺寸不跟布局，比它的话永远对不上（后台 tab 每次 tick 都要再补），布局
    /// 改了又改回原来的尺寸时还会跳过，收回时用上中间那次的尺寸。
    fn fit_tab(&mut self, win: WindowId, tab: TabId, limit: usize) -> (usize, bool) {
        let (Some(w), Some(tree)) = (self.windows.view(win), self.panes.tree(tab)) else {
            return (0, true);
        };
        let mut layout = Layout::default();
        tree.layout(&layout_params(w), &mut layout);
        let sizes: Vec<(PaneId, GridSize)> = layout
            .panes
            .iter()
            .map(|&(id, rect)| (id, w.renderer.grid_size_for(rect)))
            .collect();
        let mut resized = 0;
        for (id, size) in sizes {
            let Some(pane) = self.panes.get_mut(id) else {
                continue;
            };
            if pane.control.local_size == size.clamped() {
                continue;
            }
            if resized == limit {
                return (resized, false);
            }
            pane.resize(size);
            resized += 1;
        }
        (resized, true)
    }

    pub(super) fn open_tab(&mut self, win: WindowId) {
        self.open_tab_in(win, None, None);
    }

    /// 打开新 tab：`after` 给了就插在它右边（Duplicate Tab、tab 右键的 New Tab），否则插在
    /// 活动 tab 右边。`cwd` 是新 shell 的工作目录；没给就按 [`new_tab_cwd`] 从 `after`（没有
    /// 就是活动 tab）取，第一个 tab 用主目录。总是显式给 shell 一个目录：从 Finder 启动时
    /// Kelp 自己的工作目录是 /，不能继承。窗口没有视图（还没接上）时什么也不做。
    pub(super) fn open_tab_in(
        &mut self,
        win: WindowId,
        after: Option<TabId>,
        cwd: Option<std::path::PathBuf>,
    ) {
        self.open_tab_placed(win, TabPlace::After(after), cwd);
    }

    /// 同 [`Session::open_tab_in`]，新 tab 放在 `place`。返回开出来的 tab；窗口在关、没有视图、
    /// shell 起不来时是 None。
    pub(super) fn open_tab_placed(
        &mut self,
        win: WindowId,
        place: TabPlace,
        cwd: Option<std::path::PathBuf>,
    ) -> Option<TabId> {
        if self.closing(win) {
            debug!("no tab opened: {win:?} is closing");
            return None;
        }
        // 生产代码里窗口都有视图（[`WindowState`]），走到这里是调用方给错了窗口。
        let Some(grid) = self.windows.view(win).map(|w| w.grid.current()) else {
            warn!("no tab opened: {win:?} has no view");
            return None;
        };
        let id = self.tab_ids.alloc();
        let ws = self.windows.get_mut(win)?;
        let previous = ws.tabs.active();
        let source = match place {
            TabPlace::After(after) => place_new_tab(&mut ws.tabs, after, id),
            TabPlace::End => {
                ws.tabs.insert(usize::MAX, id);
                None
            }
        };
        let count = ws.tabs.len();
        let cwd = cwd.or_else(|| {
            let source = source.and_then(|id| self.panes.focused(id));
            new_tab_cwd(source.and_then(Pane::working_dir), self.home_dir())
        });
        if self.core_factory.is_some() {
            let pane_id = self.panes.alloc();
            let dir = cwd.clone();
            match self.spawn_pane(win, pane_id, grid, cwd) {
                Some(pane) => {
                    self.panes.add_tab(id, pane_id, pane);
                    // 新目录在来源 tab 的项目根下面：项目根找到以前先跟来源 tab 在一个组（§4）。
                    if let (Some(source), Some(dir)) = (source, dir) {
                        self.roots.inherit(id, source, &dir);
                    }
                }
                None => {
                    let emptied = self.windows.get_mut(win).is_some_and(|ws| {
                        ws.tabs.close(id);
                        ws.tabs.is_empty()
                    });
                    if emptied {
                        self.window_emptied(win);
                    }
                    return None;
                }
            }
        }
        info!("opened {id:?}, {count} tabs");
        self.tab_switched(win, previous);
        Some(id)
    }

    /// 新 pane 的内核：颜色和 `win` 的渲染器当前的主题一致，光标形状用配置的。没有内核后端时 None。
    pub(super) fn new_core(
        &self,
        win: WindowId,
        grid: GridSize,
    ) -> Option<Box<dyn kelp_core::TerminalCore>> {
        let factory = self.core_factory.as_ref()?;
        let palette = self
            .windows
            .view(win)
            .map(|w| w.renderer.theme().palette())
            .unwrap_or_else(|| Theme::dark().palette());
        let mut core = factory(&term_config(
            grid,
            self.clipboard_policy,
            palette,
            self.version,
        ));
        // 在子进程起来之前设好，第一帧就是配置的形状。
        core.set_default_cursor_shape(self.config.cursor.style);
        Some(core)
    }

    /// 在 `win` 里起一个 pane 的 shell（新 tab、分屏），`id` 是给它分好的号。没有内核后端、或者
    /// shell 起不来时是 None。
    pub(super) fn spawn_pane(
        &mut self,
        win: WindowId,
        id: PaneId,
        grid: GridSize,
        cwd: Option<std::path::PathBuf>,
    ) -> Option<Pane> {
        self.spawn_pane_as(win, id, grid, cwd, None)
    }

    /// 同 [`Session::spawn_pane`]，`uid` 给了就沿用这个对外编号（会话恢复；调用方查过格式、
    /// 没被占用）。
    pub(super) fn spawn_pane_as(
        &mut self,
        win: WindowId,
        id: PaneId,
        grid: GridSize,
        cwd: Option<std::path::PathBuf>,
        uid: Option<String>,
    ) -> Option<Pane> {
        let core = self.new_core(win, grid)?;
        let gate = WakeupGate::default();
        let listener = ProxyListener {
            pane: id,
            main_tx: self.main_tx.clone(),
            gate: gate.clone(),
        };
        // hook 继承 KELP_SOCKET，就知道该连哪个实例（设计草案 §2.2、§6.1）。
        let mut env: Vec<_> = self
            .ipc
            .as_ref()
            .map(|h| ("KELP_SOCKET".to_owned(), h.path().display().to_string()))
            .into_iter()
            .collect();
        // 命令行工具所在的目录，zsh 集成把它加进 PATH（app 不改 PATH，见 bin_dir）。
        #[cfg(unix)]
        env.extend(bin_dir::env_for(self.bin_dir.as_ref()));
        // shell integration（docs/design/shell-integration.md）：环境变量，加上默认 shell 的参数和
        // argv[0]。
        #[cfg(unix)]
        let injection = shell_integration::injection(
            self.config.shell.integration,
            &kelp_term::pty::default_shell(),
            &self.paths.scripts,
            std::env::var_os("ZDOTDIR").as_deref(),
        );
        #[cfg(not(unix))]
        let injection = shell_integration::Injection::default();
        env.extend(injection.env);
        // 启动目录在 OSC 7 之前做分组的项目根（catalog 的 key、路径）：存去掉结尾斜杠和中间 `.`
        // 的写法，和以后 OSC 7 报的、主目录的 key 对得上。shell 照原样的 `cwd` 起，是同一个目录。
        let launch = cwd
            .as_deref()
            .filter(|dir| dir.is_absolute())
            .map(|dir| Arc::from(dir.components().collect::<std::path::PathBuf>()));
        #[cfg_attr(not(test), allow(unused_mut))]
        let mut options = SpawnOptions {
            env,
            cwd,
            ptys: self.ptys.clone(),
            pane_id: uid,
            default_shell_args: injection.args,
            default_shell_argv0: injection.argv0,
            ..Default::default()
        };
        #[cfg(test)]
        {
            options.shell = self.test_shell.clone();
        }
        match Pane::spawn(core, grid, options, gate, listener) {
            Ok(mut pane) => {
                self.inherit_instance_control(id, &mut pane);
                pane.launch_cwd = launch;
                info!("pane {} started, pid {}", pane.pane_id, pane.child_pid());
                self.tokens.insert(&pane.pane_id, pane.token());
                Some(pane)
            }
            Err(err) => {
                warn!("failed to start shell: {err}");
                None
            }
        }
    }

    /// 把活动 tab 的焦点 pane 一分为二，新 pane 在 `dir` 那一边并拿到焦点。放不下（或者嵌套
    /// 太深）时什么都不做，不响铃（splits.md §1）。新 pane 的工作目录和新 tab 一样按
    /// [`new_tab_cwd`] 从原来的焦点 pane 取；改名作用于 tab，tab 改过名的话新 pane 也叫这个名字。
    pub(super) fn split(&mut self, win: WindowId, dir: SplitDir) {
        let Some(tab) = self.active_tab(win) else {
            return;
        };
        let Some(source) = self.panes.focused_id(tab) else {
            return;
        };
        let Some(w) = self.windows.view(win) else {
            return;
        };
        let params = layout_params(w);
        let id = self.panes.alloc();
        if !self.panes.split(tab, dir, id, &params) {
            debug!("no room to split {source:?} {dir:?}");
            return;
        }
        let mut layout = Layout::default();
        if let Some(tree) = self.panes.tree(tab) {
            tree.layout(&params, &mut layout);
        }
        let grid = layout
            .rect_of(id)
            .map_or(w.grid.current(), |rect| w.renderer.grid_size_for(rect));
        let source_pane = self.panes.get(source);
        let custom = source_pane.and_then(Pane::custom_title).map(str::to_owned);
        let cwd = new_tab_cwd(source_pane.and_then(Pane::working_dir), self.home_dir());
        match self.spawn_pane(win, id, grid, cwd) {
            Some(mut pane) => {
                if custom.is_some() {
                    pane.set_custom_title(custom.as_deref());
                }
                self.panes.insert(id, pane);
            }
            None => {
                // 树回到分之前的样子，焦点也回到原来的 pane。
                self.panes.close(id);
                return;
            }
        }
        info!("split {source:?} {dir:?} into {id:?}");
        self.pane_focus_changed(tab, Some(source));
        self.panes_relaid(win);
    }

    /// 对活动 tab 的 pane 树做一件事（切焦点、挪分隔线、等分、放大）。之后焦点换了就走
    /// [`Session::pane_focus_changed`]，再按新布局 resize、重画（布局没变时 resize 什么也不发）。
    pub(super) fn with_active_tree(
        &mut self,
        win: WindowId,
        f: impl FnOnce(&mut PaneTree, &LayoutParams),
    ) {
        let Some(tab) = self.active_tab(win) else {
            return;
        };
        let Some(w) = self.windows.view(win) else {
            return;
        };
        let params = layout_params(w);
        let Some(tree) = self.panes.tree_mut(tab) else {
            return;
        };
        let previous = tree.focused();
        f(tree, &params);
        self.pane_focus_changed(tab, Some(previous));
        self.panes_relaid(win);
    }

    /// tab 里的焦点 pane 换了（切换、分屏、关 pane）之后。`previous` 是原来的焦点 pane，已经
    /// 关掉了也照样给。组字属于原来的 pane，取消掉（splits.md §5）；鼠标手势同理。活动 tab 的
    /// 话给新旧 pane 发焦点上报、光标从亮开始、更新窗口标题。
    pub(super) fn pane_focus_changed(&mut self, tab: TabId, previous: Option<PaneId>) {
        let current = self.panes.focused_id(tab);
        if previous == current {
            return;
        }
        if let Some(id) = previous {
            self.cancel_composition_of(id);
        }
        let Some(win) = self.windows.of_tab(tab) else {
            return;
        };
        if self.active_tab(win) != Some(tab) {
            return;
        }
        self.end_mouse_gesture(win, previous);
        let Some(ws) = self.windows.get_mut(win) else {
            return;
        };
        // 连击按格子数，换了 pane 同一个格子也不算连着点。
        ws.clicks = Default::default();
        ws.blink.activity(Instant::now());
        let focused = ws.view.as_ref().is_some_and(|w| w.focused);
        if let Some(pane) = previous.and_then(|id| self.panes.get(id)) {
            pane.focus(false);
        }
        if let Some(pane) = current.and_then(|id| self.panes.get(id)) {
            pane.focus(focused);
        }
        self.mark_active_seen(win);
        self.update_title(win);
    }

    /// ⌘W：关焦点 pane。tab 里只剩它时等于关 tab（[`Session::close_tab_asking`]），否则 pane 里
    /// 有任务在跑时先问。
    pub(super) fn close_pane_asking(&mut self, id: PaneId) {
        let Some(tab) = self.panes.tab_of(id) else {
            return;
        };
        if self.panes.tree(tab).is_none_or(|tree| tree.len() <= 1) {
            self.close_tab_asking(tab);
            return;
        }
        match self.panes.get(id).and_then(Pane::running_process) {
            Some(name) => {
                let (title, body) = crate::closing::close_pane_prompt(&name);
                self.ask(
                    self.windows.of_tab(tab),
                    Pending::ClosePane { tab, pane: id },
                    confirm_spec(title, body, "Close"),
                );
            }
            None => self.close_pane(id),
        }
    }

    /// 关一个 pane：tab 里还有别的 pane 时只关它，焦点给兄弟子树里离它最近的 pane，空出来的
    /// 地方归兄弟；是最后一个时关 tab。已经不在了（确认期间自己关掉了）时什么都不做。
    pub(super) fn close_pane(&mut self, id: PaneId) {
        let Some(tab) = self.panes.tab_of(id) else {
            return;
        };
        if self.panes.tree(tab).is_none_or(|tree| tree.len() <= 1) {
            self.close_tab(tab);
            return;
        }
        // 窗口已经放掉了（pane 留到 shutdown）：没有要关的界面。
        let Some(win) = self.windows.of_tab(tab) else {
            return;
        };
        let previous = self.panes.focused_id(tab);
        // 组字、鼠标手势属于它的话先结束（pane 还在，ImeCancel 之类照常发）。
        self.cancel_composition_of(id);
        if previous == Some(id) && self.active_tab(win) == Some(tab) {
            self.end_mouse_gesture(win, Some(id));
        }
        // 针对这个 pane 的确认（关它、往里粘贴）没有意义了。
        #[cfg(target_os = "macos")]
        if let Some(w) = self.windows.view_mut(win) {
            let (dropped, effects) = w.sheets.pane_closed(id);
            self.effects.push_sheets(w.id, effects);
            if let Some(pending) = dropped {
                debug!("dropped {pending:?} with its pane");
            }
        }
        // 树变了，拖着的分隔线的编号不再可靠。
        if self
            .windows
            .get(win)
            .is_some_and(|w| w.split_drag.is_some_and(|d| d.tab == tab))
        {
            self.end_split_drag(win);
        }
        // drop 会让 PTY 线程挂断子进程并退出，主线程不等它。
        let watched = self.phone_pane() == Some(id);
        let (outcome, pane) = self.panes.close(id);
        if let Some(pane) = pane {
            self.tokens.remove(&pane.pane_id);
        }
        // 手机在看的终端关了：每个窗口遮罩上的 "Working in" 那一行跟着去掉。
        if watched {
            self.instance_mask_changed();
        }
        self.forget_unused_roots();
        info!("closed {id:?} in {tab:?}: {outcome:?}");
        self.pane_focus_changed(tab, previous);
        self.panes_relaid(win);
    }

    /// ⌘K：活动 pane 清到开头（[`Pane::clear_to_start`]）。没有活动 pane 时是 None。
    pub(super) fn clear_to_start(&mut self, win: WindowId) -> Option<kelp_core::ClearOutcome> {
        let pane = self.active_pane(win)?;
        let outcome = pane.clear_to_start();
        if outcome != kelp_core::ClearOutcome::Ignored {
            // 清屏发生在主线程，PTY 线程不会因此唤醒，自己请求重画。
            self.redraw(win);
            // 视口变了也有意不调 `follow_scroll`：内核清到开头时连选区一起清掉，拖选途中再发
            // Update 也不起作用。
        }
        Some(outcome)
    }

    /// Rename Tab：`name` 为 None 或空就恢复程序设的标题。不切换 tab。名字作用于 tab：分屏时
    /// tab 里每个 pane 都设上，焦点换到哪个 pane 都显示这个名字（分屏时新 pane 也跟着设）。
    pub(super) fn rename_tab(&mut self, id: TabId, name: Option<&str>) {
        let ids = self.panes.tree(id).map(PaneTree::panes).unwrap_or_default();
        for pane in ids {
            if let Some(pane) = self.panes.get_mut(pane) {
                pane.set_custom_title(name);
            }
        }
        if let Some(win) = self.windows.of_tab(id) {
            self.update_title(win);
            self.redraw(win);
        }
        // 手机在看这个 tab 里的终端：每个窗口的遮罩上写着它的标题。
        if self
            .phone_pane()
            .is_some_and(|pane| self.panes.tab_of(pane) == Some(id))
        {
            self.instance_mask_changed();
        }
    }

    /// Close Other Tabs / Close Tabs to the Right（below）：要关的 tab 里有任务在跑时合成
    /// 一次确认（不逐个问），确认了再逐个关。`ids` 来自 TabList::others / after，都在 `win` 里。
    pub(super) fn close_tabs(
        &mut self,
        win: WindowId,
        ids: Vec<TabId>,
        kind: crate::closing::CloseMany,
    ) {
        let busy = ids
            .iter()
            .filter(|&&id| self.panes.of_tab(id).any(Pane::is_running))
            .count();
        match crate::closing::close_many_prompt(kind, busy) {
            Some((title, body)) => self.ask(
                Some(win),
                Pending::CloseTabs { ids, kind },
                confirm_spec(title, body, "Close"),
            ),
            None => self.close_existing(ids),
        }
    }

    /// 逐个关，已经不在的跳过（确认期间可能自己退出关掉了）。
    pub(super) fn close_existing(&mut self, ids: Vec<TabId>) {
        for id in ids {
            if self.windows.of_tab(id).is_some() {
                self.close_tab(id);
            }
        }
    }

    pub(super) fn close_tab(&mut self, id: TabId) {
        let Some(win) = self.windows.of_tab(id) else {
            return;
        };
        // Cmd+W 关掉正在组字的 tab：之后走的是 tab_switched(None)，那里不会再取消它。
        self.cancel_composition(id);
        let previous = self.active_tab(win);
        // 拖动中关掉活动 tab：手势属于它，结束掉，后续的移动和松开不能落到下一个 pane 上。
        if previous == Some(id) {
            self.end_mouse_gesture(win, None);
        }
        // 它的就地改名，和针对它的确认（关它、往里粘贴），都没有意义了。
        self.discard_renames(win, id);
        #[cfg(target_os = "macos")]
        if let Some(w) = self.windows.view_mut(win) {
            let (dropped, effects) = w.sheets.tab_closed(id);
            self.effects.push_sheets(w.id, effects);
            if let Some(pending) = dropped {
                debug!("dropped {pending:?} with its tab");
            }
        }
        let Some(ws) = self.windows.get_mut(win) else {
            return;
        };
        let next = ws.successor(id);
        ws.tabs.close(id);
        if let Some(next) = next {
            ws.tabs.select(next);
        }
        let left = ws.tabs.len();
        self.tab_uids.remove(&id);
        let watched = self
            .phone_pane()
            .is_some_and(|pane| self.panes.tab_of(pane) == Some(id));
        // drop 会让 PTY 线程挂断子进程并退出，主线程不等它。
        for pane in self.panes.remove_tab(id) {
            self.tokens.remove(&pane.pane_id);
        }
        // 手机在看的终端关了：每个窗口遮罩上的 "Working in" 那一行跟着去掉。
        if watched {
            self.instance_mask_changed();
        }
        self.forget_tab_groups(id);
        info!("closed {id:?}, {left} tabs");
        if left == 0 {
            self.window_emptied(win);
        } else if previous != Some(id) {
            self.redraw(win);
        } else {
            self.tab_switched(win, None);
        }
    }

    /// 把 `tab` 挪到 `dst` 的第 `index` 格：插在第 index 个 tab 前面，超出时放到最后，成为
    /// 活动 tab（macos-shell.md 第 4b 阶段第 9 节）。pane 和树按全局的 TabId、PaneId 存，只换
    /// TabList，PTY 不重启。原来的窗口里跟它有关的状态（组字、手势、改名、确认、拖动）清掉；
    /// 原来的窗口空了就关掉，这时什么也没关，不用问。
    pub(super) fn move_tab(&mut self, tab: TabId, dst: WindowId, index: usize) {
        let Some(src) = self.windows.of_tab(tab) else {
            debug!("{tab:?} is not in any window; not moved");
            return;
        };
        if self.windows.view(dst).is_none() {
            debug!("{dst:?} has no view; {tab:?} not moved");
            return;
        }
        if src == dst {
            // 插在哪一格换成"挪完在哪"：往后挪时自己空出来的那一格不算。不走 tab_move：
            // 那是原生 tab 栏的入口，Drawn 时不算数。
            let Some(ws) = self.windows.get_mut(src) else {
                return;
            };
            let Some(from) = ws.tabs.iter().position(|t| t == tab) else {
                return;
            };
            let to = if index > from { index - 1 } else { index };
            if ws.tabs.move_tab(from, to.min(ws.tabs.len() - 1)) {
                self.redraw(src);
            }
            return;
        }
        let Some((was_active, left)) = self.detach_tab(tab, src) else {
            return;
        };
        let Some(ws) = self.windows.get_mut(dst) else {
            return;
        };
        let previous = ws.tabs.active();
        ws.tabs.insert(index, tab);
        info!("moved {tab:?} from {src:?} to {dst:?}");
        // 下一帧按 dst 的网格 resize 它的 pane。
        self.panes_relaid(dst);
        self.tab_switched(dst, previous);
        self.tab_left(src, was_active, left);
    }

    /// tab 拖进 pane 松手（[`Session::drop_perform`]）：`tab` 整棵分屏树分进 `target` 的 `dir` 那一边
    /// （[`Panes::graft`]），焦点给 `tab` 原来的焦点 pane，退出放大。`tab` 从它的窗口里消失（同
    /// [`Session::move_tab`] 的清理），起的名字不带过去；那个窗口空了就关掉，这时什么也没关，不用
    /// 问。PTY 不重启，下一帧按新布局 resize。放不下、`target` 就在 `tab` 里时什么都不改，返回 false。
    pub(super) fn graft_tab(&mut self, tab: TabId, target: PaneId, dir: SplitDir) -> bool {
        let (Some(src), Some(into)) = (self.windows.of_tab(tab), self.panes.tab_of(target)) else {
            debug!("{tab:?} or {target:?} is gone; not grafted");
            return false;
        };
        let Some(dst) = self.windows.of_tab(into) else {
            return false;
        };
        let Some(p) = self.windows.view(dst).map(layout_params) else {
            return false;
        };
        // 先试一遍：tab 拿下来以后就不好放回去了。
        let fits = match (self.panes.tree(into), self.panes.tree(tab)) {
            (Some(a), Some(b)) if into != tab => {
                a.clone().graft(target, dir, b.clone(), &p).is_ok()
            }
            _ => false,
        };
        if !fits {
            debug!("{tab:?} does not fit {dir:?} of {target:?}");
            return false;
        }
        let previous = self.panes.focused_id(into);
        let Some((was_active, left)) = self.detach_tab(tab, src) else {
            return false;
        };
        if !self.panes.graft(target, dir, tab, &p) {
            // 上面试过，到不了这里；万一到了，tab 放回原来的窗口的最后。
            debug_assert!(false, "{tab:?} fitted but did not graft");
            if let Some(ws) = self.windows.get_mut(src) {
                ws.tabs.insert(usize::MAX, tab);
            }
            self.tab_switched(src, None);
            return false;
        }
        info!("grafted {tab:?} from {src:?} to {dir:?} of {target:?} in {into:?}");
        self.forget_tab_groups(tab);
        self.tab_uids.remove(&tab);
        // 焦点上报、标题：按 dst 的活动 tab 报。
        self.pane_focus_changed(into, previous);
        self.panes_relaid(dst);
        self.tab_left(src, was_active, left);
        true
    }

    /// 把 `tab` 从窗口 `src` 拿下来（[`Session::move_tab`]、[`Session::graft_tab`]）：`src` 里跟它
    /// 有关的状态（组字、手势、改名、确认、拖动）清掉，从 tab 列表里删掉；pane 和树不动。返回它
    /// 是不是 `src` 的活动 tab、`src` 还剩几个 tab，之后由调用方调 [`Session::tab_left`]。
    fn detach_tab(&mut self, tab: TabId, src: WindowId) -> Option<(bool, usize)> {
        self.cancel_composition(tab);
        let was_active = self.active_tab(src) == Some(tab);
        if was_active {
            self.end_mouse_gesture(src, None);
        }
        self.discard_renames(src, tab);
        #[cfg(target_os = "macos")]
        if let Some(w) = self.windows.view_mut(src) {
            let (dropped, effects) = w.sheets.tab_closed(tab);
            self.effects.push_sheets(w.id, effects);
            if let Some(pending) = dropped {
                debug!("dropped {pending:?}: its tab left {src:?}");
            }
        }
        if self.context_target.as_ref().is_some_and(|(w, target)| {
            *w == src
                && matches!(target, ContextTarget::Tab(t) | ContextTarget::Grid { tab: t, .. } if *t == tab)
        }) {
            self.context_target = None;
        }
        let ws = self.windows.get_mut(src)?;
        if ws.pressed_close == Some(tab) {
            ws.pressed_close = None;
        }
        if ws.tab_drag.as_ref().is_some_and(|(_, t)| *t == tab) {
            ws.tab_drag = None;
        }
        ws.tab_presses.interrupt();
        if was_active {
            ws.split_drag = None;
            ws.scroll_seen = None;
        }
        let next = ws.successor(tab);
        ws.tabs.close(tab);
        if let Some(next) = next {
            ws.tabs.select(next);
        }
        let left = ws.tabs.len();
        Some((was_active, left))
    }

    /// tab 离开了 `src` 之后（[`Session::detach_tab`]）：空了就关掉窗口，挪走的是活动 tab 就照切换
    /// tab 处理，不然重画。
    fn tab_left(&mut self, src: WindowId, was_active: bool, left: usize) {
        self.sync_thumbnail();
        if left == 0 {
            self.window_emptied(src);
        } else if was_active {
            // 不把 tab 当作 previous 传：它的焦点已经按新的地方报过了，再报一次失去焦点是重复的
            // （它的组字、手势在 detach_tab 里已经清掉）。
            self.tab_switched(src, None);
        } else {
            self.redraw(src);
        }
    }

    /// Move Pane to New Tab：把焦点 pane 拆出来，插在当前 tab 后面。tab 只有一个 pane 时什么也
    /// 不做（菜单项灰着，快捷键也走这里）。
    pub(super) fn move_pane_out(&mut self, win: WindowId) {
        let Some(tab) = self.active_tab(win) else {
            return;
        };
        if self.panes.tree(tab).is_none_or(|tree| tree.len() <= 1) {
            return;
        }
        let Some(pane) = self.panes.focused_id(tab) else {
            return;
        };
        let after = self
            .windows
            .get(win)
            .map_or(0, |w| w.tabs.active_index() + 1);
        self.move_pane_to_tab(win, pane, after);
    }

    /// 把 `pane` 从它的 tab 里拆出来，成为 `dst` 里的新 tab：插在第 `index` 个 tab 前面，超出时
    /// 放到最后；新 tab 成为活动 tab，焦点在这个 pane 上（pane 拖到 tab 条上松手）。
    /// 它是它的 tab 里唯一的 pane 时，整个 tab 挪过去（[`Session::move_tab`]，index 的算法一样）。
    /// 拆出来的 pane 不带走 tab 起的名字（两个 tab 同名容易认错），新 tab 用自动标题；整个 tab
    /// 挪过去时还是同一个 tab，名字留着。
    ///
    /// PTY 不重启：[`Panes::close`] 把 pane 交回来，再放进新 tab。原来的 tab 照关 pane 的规矩
    /// 处理：焦点交给相邻的 pane，组字、手势、针对它的确认、拖着的分隔线结束掉。
    pub(super) fn move_pane_to_tab(&mut self, dst: WindowId, pane: PaneId, index: usize) {
        let Some(tab) = self.panes.tab_of(pane) else {
            debug!("{pane:?} is not in any tab; not moved");
            return;
        };
        if self.panes.tree(tab).is_none_or(|tree| tree.len() <= 1) {
            self.move_tab(tab, dst, index);
            return;
        }
        let Some(src) = self.windows.of_tab(tab) else {
            debug!("{tab:?} is not in any window; {pane:?} not moved");
            return;
        };
        if self.windows.view(dst).is_none() {
            debug!("{dst:?} has no view; {pane:?} not moved");
            return;
        }
        let previous = self.panes.focused_id(tab);
        let was_active = self.active_tab(src) == Some(tab);
        self.cancel_composition_of(pane);
        if previous == Some(pane) && was_active {
            self.end_mouse_gesture(src, Some(pane));
        }
        #[cfg(target_os = "macos")]
        if let Some(w) = self.windows.view_mut(src) {
            let (dropped, effects) = w.sheets.pane_closed(pane);
            self.effects.push_sheets(w.id, effects);
            if let Some(pending) = dropped {
                debug!("dropped {pending:?}: its pane moved to a new tab");
            }
        }
        if self
            .windows
            .get(src)
            .is_some_and(|w| w.split_drag.is_some_and(|d| d.tab == tab))
        {
            self.end_split_drag(src);
        }
        let (_, Some(mut moved)) = self.panes.close(pane) else {
            return;
        };
        moved.set_custom_title(None);
        // 同一个窗口里从活动 tab 拆出来时，原来的 tab 接着就退到后面：不给接过焦点的 pane 报
        // 获得焦点（Pane::focus 每次都报给程序，不看状态），切 tab 时也不报它失去焦点。
        let stays_in_front = src != dst || !was_active;
        if stays_in_front {
            self.pane_focus_changed(tab, previous);
        }
        self.panes_relaid(src);
        let new_tab = self.tab_ids.alloc();
        let Some(ws) = self.windows.get_mut(dst) else {
            return;
        };
        let before = if !stays_in_front && previous == Some(pane) {
            None
        } else {
            ws.tabs.active()
        };
        ws.tabs.insert(index, new_tab);
        self.panes.add_tab(new_tab, pane, moved);
        info!("moved {pane:?} from {tab:?} in {src:?} to a new {new_tab:?} in {dst:?}");
        self.panes_relaid(dst);
        self.tab_switched(dst, before);
    }

    /// 改 `win` 的 tab 列表（选中、轮换），然后照切换 tab 处理。
    pub(super) fn switch_tab(&mut self, win: WindowId, f: impl FnOnce(&mut TabList)) {
        let Some(ws) = self.windows.get_mut(win) else {
            return;
        };
        let previous = ws.tabs.active();
        f(&mut ws.tabs);
        self.tab_switched(win, previous);
    }

    /// `win` 切换 tab 之后：给新旧 pane 发焦点上报，更新标题，重画。
    pub(super) fn tab_switched(&mut self, win: WindowId, previous: Option<TabId>) {
        let current = self.active_tab(win);
        if previous != current {
            self.commit_renames(win);
            // 换到别的 tab：光标从亮开始。
            if let Some(ws) = self.windows.get_mut(win) {
                ws.blink.activity(Instant::now());
            }
            // 正在组字时切走：组字属于原来那个 tab，取消它。
            if let Some(id) = previous {
                self.cancel_composition(id);
            }
            // 拖动中切走：手势也属于原来那个 tab。等确认的粘贴同理，作废。
            self.end_mouse_gesture(win, previous.and_then(|id| self.panes.focused_id(id)));
            #[cfg(target_os = "macos")]
            if let Some(w) = self.windows.view_mut(win) {
                let (_, effects) = w.sheets.withdraw(|p| matches!(p, Pending::Paste { .. }));
                self.effects.push_sheets(w.id, effects);
            }
            let focused = self.windows.view(win).is_some_and(|w| w.focused);
            if let Some(pane) = previous.and_then(|id| self.panes.focused(id)) {
                pane.focus(false);
            }
            if let Some(pane) = self.active_pane(win) {
                pane.focus(focused);
            }
            // 改尺寸时它在后台：在画它、交给它按键之前按现在的布局补上。
            self.fit_active(win, false);
        }
        self.mark_active_seen(win);
        self.update_title(win);
        self.redraw(win);
    }

    /// 用户看到了 `win` 的活动 tab（切过去、窗口重新拿到焦点，或者布局变了露出了原来藏着的
    /// pane）：它的 done 不再算未读，响过的铃也清掉。分屏时 tab 里画出来的 pane 都看得到
    /// （[`shown`]）。这里不要帧：调用方都会重画这个窗口，喇叭跟着那一帧消失。
    pub(super) fn mark_active_seen(&mut self, win: WindowId) {
        let focused = self.windows.view(win).is_some_and(|w| w.focused);
        let Some(tree) = self.active_tab(win).and_then(|id| self.panes.tree(id)) else {
            return;
        };
        if !focused {
            return;
        }
        let seen: Vec<PaneId> = tree
            .panes()
            .into_iter()
            .filter(|&id| shown(tree, id))
            .collect();
        let now = Instant::now();
        for id in seen {
            if let Some(pane) = self.panes.get_mut(id) {
                pane.mark_seen(now);
            }
        }
    }

    /// 用户正看着这个 pane：和 [`Session::mark_active_seen`] 算看过的是同一批（有焦点的窗口的
    /// 活动 tab 里画出来的 pane）。
    pub(super) fn watching(&self, pane: PaneId) -> bool {
        #[cfg(test)]
        self.watch_checks.set(self.watch_checks.get() + 1);
        let Some(tab) = self.panes.tab_of(pane) else {
            return false;
        };
        let Some(win) = self.windows.of_tab(tab) else {
            return false;
        };
        self.windows.view(win).is_some_and(|w| w.focused)
            && self.active_tab(win) == Some(tab)
            && self.panes.tree(tab).is_some_and(|tree| shown(tree, pane))
    }
}

/// 新 tab 放在哪（[`Session::open_tab_placed`]）。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum TabPlace {
    /// 插在这个 tab 右边，None 时插在活动 tab 右边（[`place_new_tab`]）。
    After(Option<TabId>),
    /// 放在最后（手机的 `new_tab`）。
    End,
}

/// 把新 tab `id` 放进 `tabs`，返回取工作目录的来源 tab。`after` 是 tab 右键菜单里被点的 tab
/// （New Tab、Duplicate Tab）：插在它右边，目录也从它取，不是活动 tab。⌘T 没有 `after`：插在
/// 活动 tab 右边，从开之前的活动 tab 取。第一个 tab 没有来源。
pub(super) fn place_new_tab(tabs: &mut TabList, after: Option<TabId>, id: TabId) -> Option<TabId> {
    let source = after.or(tabs.active());
    match after {
        Some(after) => tabs.open_after(after, id),
        None => tabs.open(id),
    }
    source
}
