use super::*;

impl Session {
    /// 前端建好了窗口（还没显示）：先按配置和系统明暗选主题，再在 `target` 上建渲染器，这样第一帧
    /// 就是对的颜色（kelp-shell.md §8.4）。窗口外观和背景色排成效果，前端要在显示窗口之前派发。
    ///
    /// 调用顺序：`attach_window` → 派发效果 → 显示窗口 → [`Session::set_titlebar`]（至少一次）
    /// → [`Session::start`]。第一次 `set_titlebar` 定下按标题栏排的网格，并提示启动时的配置
    /// 问题（sheet 要挂在已经显示的窗口上），所以一定要推。先 `start` 也行：已经开出来的 pane
    /// 在下一次 [`Session::tick`] 改到新网格，只是第一个 shell 先按没算标题栏的网格启动。
    ///
    /// # Safety
    ///
    /// `target` 里的窗口和视图要一直有效，直到 Session 被 drop 或者 [`Session::detach_window`]
    /// 返回（渲染器的 surface 指着它们）。
    pub unsafe fn attach_window(
        &mut self,
        id: WindowId,
        target: SurfaceTargetUnsafe,
        size: (u32, u32),
        scale: f64,
        seed: u64,
    ) -> anyhow::Result<()> {
        // 先取走：下面失败了 seed 也跟着丢掉，不留在表里。
        let seed = self.take_seed(seed);
        // wgpu 也会拒绝，但报的是 "No `DisplayHandle` is available"，看不出该改哪里。
        anyhow::ensure!(
            !crate::window::lacks_display_handle(&target),
            "the surface target has no display handle; build it with window::surface_target"
        );
        anyhow::ensure!(self.windows.get(id).is_none(), "{id:?} is already attached");
        let resolved = self.select_theme(&[id]);
        self.theme_problems = resolved.problems;
        let mut render = render_config(&self.config);
        render.theme = resolved.theme;

        let main_tx = self.main_tx.clone();
        let gpu_ctx = GpuContext::new()?;
        // SAFETY: 调用方保证 target 活得比 Session 久。
        let mut renderer = unsafe {
            Renderer::new_unsafe(
                gpu_ctx.clone(),
                target,
                size,
                scale,
                render,
                Arc::new(move || {
                    main_tx.send(MainMsg::RenderWake);
                }),
            )
        }?;
        // tab 栏和侧栏单独一层（kelp-render.md §7.8）。加不上时照旧画在网格层里。
        if let Err(e) = renderer.add_chrome_layer() {
            warn!("no separate chrome layer: {e:#}");
        }
        let sent_background = background_of(&renderer);
        self.effects.push_window(id, window_background(&renderer));
        let mut ws = WindowState::new(id, &self.config, None);
        ws.seed = seed;
        // 侧栏的宽度和折叠状态：状态文件里有就用它，没有用配置的宽度。
        if let Some(path) = &self.state_path {
            ws.sidebar = state_file::initial_sidebar(
                &state_file::load(path),
                self.config.window.sidebar_width,
            );
        }
        let titlebar = TitlebarMetrics::default();
        let corner = self.corner_items();
        let chrome_input = chrome_input(
            &titlebar,
            scale,
            &renderer,
            &self.config.window,
            ws.sidebar,
            corner,
        );
        let chrome = chrome::layout(&chrome_input);
        // 整个 Kelp 被控制时新窗口也让出控制条（`View::pane_area`）。
        let control_bar = self.instance_notice().is_some();
        let area = if control_bar {
            crate::remote_chrome::below_bar(chrome.grid)
        } else {
            chrome.grid
        };
        let grid = renderer.grid_size_for(area);
        let tab_ui = UiList::new(renderer.text_measurer());
        let status_ui = UiList::new(renderer.text_measurer());
        let scroll_ui = UiList::new(renderer.text_measurer());
        let handle_ui = UiList::new(renderer.text_measurer());
        let remote_ui = UiList::new(renderer.text_measurer());
        let drop_ui = UiList::new(renderer.text_measurer());
        let split_ui = UiList::new(renderer.text_measurer());
        ws.view = Some(View {
            id,
            renderer,
            gpu_ctx,
            grid: GridState::new(grid, area),
            sent_tabs: None,
            chrome,
            chrome_input,
            titlebar,
            laid_out: false,
            resized_at: Instant::now(),
            live_resize: false,
            live_resize_check: None,
            grid_hold: [false; 2],
            scale,
            focused: true,
            occluded: false,
            ime_area: None,
            retry: FrameRetry::default(),
            tab_ui,
            tab_bar: None,
            tab_hover: None,
            tab_scroll: 0.0,
            tab_revealed: None,
            groups: None,
            group_labels: Vec::new(),
            held_groups: None,
            label_widths: Default::default(),
            collapsed: HashSet::new(),
            a11y_group_ids: HashMap::new(),
            renames: Vec::new(),
            min_size: (0.0, 0.0),
            tooltip: None,
            status_ui,
            status: None,
            status_notice: None,
            scroll_ui,
            handle_ui,
            remote_ui,
            remote_drawn: None,
            control_bar,
            #[cfg(test)]
            handle_drawn: None,
            drop_ui,
            drop_drawn: None,
            split_layout: Layout::default(),
            split_ui,
            gpu: Default::default(),
            #[cfg(target_os = "macos")]
            sheets: Sheets::default(),
            frame_wanted: Cell::new(false),
            layers_wanted: Cell::new(Layers::default()),
            chrome_rect: Rect::default(),
            morph_image: None,
            chrome_drawn: None,
            painted: [0; 2],
            held: Vec::new(),
            held_since: None,
            held_expired: 0,
            dropped: Vec::new(),
            force_opaque: false,
            backdrop: false,
            opaque_hold: OpaqueHold::Off,
            sent_background,
        });
        self.windows.push(ws);
        // 透明不透明、tab 列表和外观、背景色一起在显示窗口之前设好。
        self.sync_opacity();
        self.sync_native_chrome();
        Ok(())
    }

    /// 窗口出来以后的启动：监视配置、进程探测、命令行工具目录、socket，然后开第一个 tab。
    pub fn start(&mut self) {
        self.watch_config();
        let main_tx = self.main_tx.clone();
        self.prober = probe::Prober::spawn(move |result| {
            main_tx.send(MainMsg::AgentProbe(result));
        });
        #[cfg(unix)]
        {
            self.bin_dir = self.setup_bin_dir();
            self.sweep_pastes();
        }
        match self.start_ipc() {
            Ok(handle) => {
                info!("listening on {}", handle.path().display());
                self.ipc = Some(handle);
            }
            Err(err) => warn!("agent integration is off, could not start the socket: {err}"),
        }
        if self.core_factory.is_none() {
            warn!("no terminal backend available, tabs will not run a shell");
        }
        // 已经建好的窗口（通常只有一个，恢复时可能有几个）在这里开 tab；之后建的窗口在第一次
        // 定下网格时自己开（`fill_new_window`）。
        let windows = self.windows.ids();
        if windows.is_empty() {
            warn!("started with no window, no tab opened");
        }
        for win in windows {
            self.fill_new_window(win);
        }
        self.started = true;
        // 上次退出时在共享给 iPhone：接着监听（身份在后台读）。前端在 kelp_app_start 之前报的
        // 网络环境这时还在队列里，先用上，主机名和主网卡才是真的。
        self.take_queued_network();
        self.share_resume();
    }

    #[cfg(all(unix, not(test)))]
    fn setup_bin_dir(&self) -> Option<bin_dir::BinDir> {
        bin_dir::setup(self.paths.cli.as_deref())
    }

    /// 单元测试：建在这个 Session 自己的临时目录下，不建、不清用户 $TMPDIR 下的 `kelp-<pid>`。
    #[cfg(all(unix, test))]
    fn setup_bin_dir(&self) -> Option<bin_dir::BinDir> {
        bin_dir::setup_in(self.test_root.path(), self.paths.cli.as_deref())
    }

    #[cfg(not(test))]
    fn start_ipc(&self) -> std::io::Result<kelp_ipc::ServerHandle> {
        ipc::start(self.tokens.clone(), ProxySink(self.main_tx.clone()))
    }

    /// 单元测试：socket 放在这个 Session 自己的临时目录下，不碰用户的运行目录。
    #[cfg(test)]
    fn start_ipc(&self) -> std::io::Result<kelp_ipc::ServerHandle> {
        ipc::start_in(
            &self.test_root.path().join("run"),
            std::process::id(),
            self.tokens.clone(),
            ProxySink(self.main_tx.clone()),
        )
    }

    /// 删掉崩溃的实例留下的粘贴图片（可能是敏感的截图）。
    #[cfg(unix)]
    pub(super) fn sweep_pastes(&self) {
        let swept = self.paste_store.sweep_dead();
        if swept > 0 {
            info!("removed pasted images left by {swept} exited instances");
        }
    }

    /// 进程要退出了（系统退出时进程直接结束，Session 不会被 drop）：删掉 IPC 的 socket 文件、
    /// 命令行工具的目录和粘贴存的图片，放掉 pane（挂断子进程），最多等 [`PTY_EXIT_WAIT`] 让
    /// PTY 线程收完尸。
    ///
    /// 等是在调用方的线程上：winit 前端的 `exiting` 和 Swift 的 `kelp_app_free` 都在主线程。
    /// Swift 调之前已经关掉了全部窗口，用户看不到这段等待，只是进程多活这么久。不等的话，进程
    /// 一退出，还在补发 SIGHUP 的 PTY 线程跟着没了，之后才出生的 shell 收不到挂断，留成孤儿
    /// （kelp-term `pty::unix` 的 Drop）。到期不杀，剩下的随进程结束。
    pub fn shutdown(&mut self) {
        self.stop_remote_direct();
        for w in self.windows.iter_mut() {
            w.sidebar_anim = None;
            w.view_text.show(None);
        }
        self.ipc = None;
        #[cfg(unix)]
        {
            self.bin_dir = None;
        }
        // 先让读图线程停下：清理之后它不会再存图，把目录建回来。
        #[cfg(unix)]
        {
            self.image_worker = None;
        }
        #[cfg(unix)]
        if let Err(err) = self.paste_store.cleanup() {
            warn!("could not remove pasted images: {err}");
        }
        self.panes.clear();
        self.wait_for_ptys(PTY_EXIT_WAIT);
        #[cfg(feature = "frame-stats")]
        self.stats.flush();
    }

    /// 等放掉的 pane 的 PTY 线程收完尸，最多等 `limit`，返回还剩几个。
    pub fn wait_for_ptys(&self, limit: Duration) -> usize {
        let started = Instant::now();
        let left = self.ptys.wait(started + limit);
        if left > 0 {
            warn!("{left} PTYs still hanging up after {limit:?}, not waiting for them");
        } else {
            debug!("PTYs released in {:?}", started.elapsed());
        }
        left
    }

    /// 开始记帧的统计（[`crate::frame_stats`]），写到 state 目录下。`frontend` 是 `winit` 或
    /// `swift`。设了 `KELP_FRAME_BENCH` 时还按 [`crate::frame_bench`] 的时间表跑一遍测量，然后退出。
    /// 在 [`Session::set_state_path`] 之后、[`Session::start`] 之前调。
    #[cfg(feature = "frame-stats")]
    pub fn record_frame_stats(&mut self, frontend: &'static str) {
        self.stats.open(self.state_path.as_deref(), frontend);
        self.bench = crate::frame_bench::Bench::from_env(Instant::now());
    }

    /// display link 给的这一帧的目标显示时间（秒，`CACurrentMediaTime` 的时基），在
    /// [`Session::frame`] 之前调。
    #[cfg(feature = "frame-stats")]
    pub fn frame_stats_vsync(&mut self, target_ts: f64) {
        self.stats.vsync(target_ts);
    }

    /// 测量的时间表到点了：记 mark、合成按键，最后退出。
    #[cfg(feature = "frame-stats")]
    pub(super) fn run_bench(&mut self, now: Instant) {
        use crate::frame_bench::{Look, Step};
        // 测量在第一个窗口上做；没有窗口时时间表不往前走。
        let Some(win) = self.windows.first_id() else {
            return;
        };
        let Some(mut bench) = self.bench.take() else {
            return;
        };
        let step = bench.step(now, || Look {
            busy: self.active_pane(win).is_some_and(Pane::is_running),
            last_line: self
                .windows
                .get(win)
                .map(|w| w.view_text.visible())
                .unwrap_or_default()
                .lines()
                .rev()
                .find(|l| !l.is_empty())
                .unwrap_or_default()
                .to_owned(),
        });
        self.bench = Some(bench);
        let Some(step) = step else {
            return;
        };
        match step {
            Step::Run(mark, keys) => {
                if let Some(mark) = mark {
                    self.stats.mark(mark);
                }
                // 按下的时刻取当下（在 mark 之后），这一步的按键算进 mark 开始的那一段。
                for key in keys {
                    self.stats.key(Instant::now());
                    self.handle_key(win, key);
                }
            }
            Step::Quit => {
                self.stats.mark("quit");
                self.perform(win, Action::Quit);
            }
        }
    }

    /// 前端要关掉这个窗口（Swift 外壳的 `kelp_window_free`）：当场放掉渲染器（surface 指着前端的
    /// 视图）和窗口上的状态（连同 tab 列表），返回后前端可以释放视图。之后对这个窗口的调用都
    /// 忽略。pane 不动，留到 [`Session::shutdown`]：现在只有一个窗口，接着就是退出。
    pub fn detach_window(&mut self, win: WindowId) {
        if !self.is_window(win) {
            return;
        }
        // 挂着的确认没有窗口可显示了，按取消回答（和被换下、被撤掉的确认一样）。系统发起的
        // 退出因此答复不退：不答复的话 AppKit 一直等 applicationShouldTerminate 的 LATER。
        #[cfg(target_os = "macos")]
        let pending = self
            .windows
            .view_mut(win)
            .and_then(|w| w.sheets.withdraw(|_| true).0);
        // 兜底：正常流程里 close_window 已经关好了 tab。前端自己释放了窗口时（退出时
        // applicationWillTerminate 逐个释放），剩下的 tab 和 pane 在这里关掉，不留到 shutdown，
        // 退出确认也就不会漏数它们。
        self.release_wakeups(win);
        if let Some(ws) = self.windows.get_mut(win) {
            ws.closing = true;
            let tabs: Vec<TabId> = ws.tabs.iter().collect();
            for tab in tabs {
                self.close_tab(tab);
            }
        }
        self.forget_drag_from(win);
        // 新窗口还没第一次定下网格就没了：等着挪进来的 tab 留在原来的窗口里，不再收起。
        let waiting = self.windows.get_mut(win).and_then(|ws| ws.seed.take());
        self.windows.remove(win);
        self.seed_gone(waiting);
        if self.key_window == Some(win) {
            self.key_window = None;
        }
        self.key_order.retain(|&w| w != win);
        // 开着的右键菜单是这个窗口的，之后选中的项不再执行。
        if self.context_target.as_ref().is_some_and(|(w, _)| *w == win) {
            self.context_target = None;
        }
        #[cfg(target_os = "macos")]
        if let Some(pending) = pending {
            self.answered(pending, Answer::Cancel);
        }
    }

    /// 配置文件换到 `path`（读、重载、监视、Settings 打开的都是它，用户主题在旁边的 `themes`）。
    /// 建窗口之前调；`loaded` 由前端从同一个文件读好交给 [`Session::new`]。
    pub fn set_config_path(&mut self, path: PathBuf) {
        self.config_path = Some(path);
    }

    /// 侧栏状态文件换到 `path`，None 是不读不写。建窗口之前调：分组方式在这里读，侧栏的宽度和
    /// 折叠在窗口建好时读。
    pub fn set_state_path(&mut self, path: Option<PathBuf>) {
        self.group_by = path
            .as_deref()
            .and_then(|path| state_file::load(path).group_by)
            .unwrap_or_default();
        self.state_path = path;
    }

    /// 测试用：没有视图的窗口，不开窗口也能测 tab 和 pane（见 [`WindowState`]）。
    #[cfg(test)]
    pub(super) fn headless_window(&mut self, id: WindowId) {
        let window = WindowState::new(id, &self.config, None);
        self.windows.push(window);
    }

    pub(super) fn is_window(&self, win: WindowId) -> bool {
        let ours = self.windows.get(win).is_some();
        if !ours {
            debug!("ignoring a call for {win:?}, not an open window");
        }
        ours
    }

    /// 系统设置的双击间隔。
    pub fn set_double_click_interval(&mut self, interval: Duration) {
        self.double_click = interval;
    }

    /// 系统设置的"减弱动态效果"（辅助功能 → 显示）。开着时侧栏展开、收起不放动画。
    pub fn set_reduce_motion(&mut self, reduce: bool) {
        self.reduce_motion = reduce;
    }

    /// 系统设置的"减少透明度"（辅助功能 → 显示）。开着时透明背景退回不透明
    /// （[`Session::sync_opacity`]）。前端可以每轮推，没变时什么也不做。
    pub fn set_reduce_transparency(&mut self, reduce: bool) {
        self.reduce_transparency = reduce;
        self.sync_opacity();
    }

    /// 新窗口第一次定下网格、还没有 tab（[`Session::start`] 时已经建好的窗口在 start 时）：
    /// 有恢复数据就按它开 tab；否则按 seed 开一个 tab，或者把 seed 里的 tab 挪过来。
    /// 没有 seed（前端自己开的窗口、seed 已经过期）、那个 tab 已经关了或者已经不在登记时的窗口
    /// 里、恢复的 tab 一个也没开出来时，开一个工作目录在主目录的 tab。
    pub(super) fn fill_new_window(&mut self, win: WindowId) {
        let Some(ws) = self.windows.get_mut(win) else {
            return;
        };
        // 第一次定下网格之前窗口就关了：不开 tab，也不挪，seed 跟着窗口丢掉。按 ABI 12 Swift 在
        // CLOSE_WINDOW 的回调里就 free 窗口，现在走不到这里，是兜底。
        if ws.closing {
            debug!("{win:?} closed before its first layout; no tab opened");
            return;
        }
        if !ws.tabs.is_empty() {
            return;
        }
        if let Some(saved) = ws.restore.take()
            && self.open_restored(win, saved)
        {
            let seed = self.windows.get_mut(win).and_then(|ws| ws.seed.take());
            self.seed_gone(seed);
            return;
        }
        let Some(ws) = self.windows.get_mut(win) else {
            return;
        };
        match ws.seed.take() {
            Some(Seed::Tab { tab, from }) if self.windows.of_tab(tab) == Some(from) => {
                self.move_tab(tab, win, 0);
            }
            Some(Seed::Cwd(cwd)) => self.open_tab_in(win, None, cwd),
            Some(Seed::Remote(seed)) => {
                let opened = self.open_tab_placed(win, TabPlace::End, Some(seed.cwd.clone()));
                self.remote_seed_opened(seed, opened);
            }
            Some(Seed::Tab { tab, .. }) => {
                debug!("{tab:?} left its window before the new one opened; opening a new tab");
                self.open_tab_in(win, None, None);
            }
            None => self.open_tab_in(win, None, None),
        }
    }

    /// 登记一个 seed，发 [`AppEffect::NewWindow`] 让前端建窗口。前端开不了新窗口（winit）、
    /// 或者已经有 [`MAX_SEEDS`] 个在等时不开，记一条日志，seed 当作没用上（[`Session::seed_gone`]）。
    pub(super) fn request_window(&mut self, seed: Seed) {
        if let Err(seed) = self.try_request_window(seed) {
            self.seed_gone(Some(seed));
        }
    }

    /// 同 [`Session::request_window`]，开不了时把 seed 交回来，由调用方处理。
    pub(super) fn try_request_window(&mut self, seed: Seed) -> Result<(), Seed> {
        if !self.can_open_windows {
            debug!("New Window ignored: this frontend has one window");
            return Err(seed);
        }
        let now = Instant::now();
        let expired: Vec<u64> = self
            .window_seeds
            .iter()
            .filter(|(_, (_, at))| now.duration_since(*at) >= SEED_TTL)
            .map(|(id, _)| *id)
            .collect();
        if !expired.is_empty() {
            warn!("{} new windows were never opened; dropped", expired.len());
        }
        for id in expired {
            let seed = self.window_seeds.remove(&id).map(|(seed, _)| seed);
            self.seed_gone(seed);
        }
        if self.window_seeds.len() >= MAX_SEEDS {
            warn!("{MAX_SEEDS} new windows are still opening; New Window ignored");
            return Err(seed);
        }
        let id = self.next_seed;
        self.next_seed += 1;
        self.window_seeds.insert(id, (seed, now));
        self.effects.push_app(AppEffect::NewWindow(id));
        Ok(())
    }

    /// 前端建窗口时交回的 seed（0 是没有）。取走，过期的不算。
    pub(super) fn take_seed(&mut self, id: u64) -> Option<Seed> {
        if id == 0 {
            return None;
        }
        match self.window_seeds.remove(&id) {
            Some((seed, at)) if at.elapsed() < SEED_TTL => Some(seed),
            Some((seed, _)) => {
                warn!("window seed {id} expired before its window opened");
                self.seed_gone(Some(seed));
                None
            }
            None => {
                debug!("unknown window seed {id}");
                None
            }
        }
    }

    /// 前端没能建出窗口（`kelp_window_new` 在交给 [`Session::attach_window`] 之前就失败了）：
    /// 丢掉它的 seed。
    pub fn drop_seed(&mut self, id: u64) {
        let seed = self.window_seeds.remove(&id).map(|(seed, _)| seed);
        self.seed_gone(seed);
    }

    /// 一个 seed 没用上就丢了：是 [`Seed::Tab`] 的话，那个 tab 留在原来的窗口里，不再收起
    /// （[`Session::leaving_tab`]），原来的窗口重画；是 [`Seed::Remote`] 的话告诉手机没开成。
    pub(super) fn seed_gone(&mut self, seed: Option<Seed>) {
        match seed {
            Some(Seed::Tab { from, .. }) => {
                self.redraw(from);
            }
            Some(Seed::Remote(seed)) => self.remote_seed_opened(seed, None),
            _ => {}
        }
    }

    /// 前端一直没来建窗口：过了 [`SEED_TTL`] 的 [`Seed::Tab`] 到点丢掉，tab 在原来的窗口里重新
    /// 露出来；[`Seed::Remote`] 也到点丢掉，告诉手机没开成（[`Session::tick`] 按
    /// [`Session::seed_expiry`] 醒来）。别的 seed 照旧等下一次登记时再清。
    pub(super) fn expire_tab_seeds(&mut self, now: Instant) {
        let expired: Vec<u64> = self
            .window_seeds
            .iter()
            .filter(|(_, (seed, at))| {
                matches!(seed, Seed::Tab { .. } | Seed::Remote(_))
                    && now.duration_since(*at) >= SEED_TTL
            })
            .map(|(id, _)| *id)
            .collect();
        for id in expired {
            warn!("window seed {id} expired before its window opened");
            let seed = self.window_seeds.remove(&id).map(|(seed, _)| seed);
            self.seed_gone(seed);
        }
    }

    /// 最早过期的 [`Seed::Tab`]、[`Seed::Remote`]：到时候要醒来把 tab 露出来、回复手机。
    pub(super) fn seed_expiry(&self) -> Option<Instant> {
        self.window_seeds
            .values()
            .filter(|(seed, _)| matches!(seed, Seed::Tab { .. } | Seed::Remote(_)))
            .map(|(_, at)| *at + SEED_TTL)
            .min()
    }

    /// `ws` 里正等着挪进新窗口的 tab（[`Session::tab_move_to_new_window`]）的位置：seed 还没交给
    /// 前端建的窗口，或者窗口建了、还没第一次定下网格。这段时间它照样收起（[`Session::torn_tab`]），
    /// 免得拖动结束以后先展开、挪走时再收起。
    pub(super) fn leaving_tab(&self, ws: &WindowState) -> Option<usize> {
        // 过期的由 expire_tab_seeds 到点清掉，这里不再看时间。
        let registered = self.window_seeds.values().map(|(seed, _)| seed);
        let attached = self.windows.iter().filter_map(|w| w.seed.as_ref());
        registered.chain(attached).find_map(|seed| match seed {
            Seed::Tab { tab, from } if *from == ws.id => ws.tabs.iter().position(|t| t == *tab),
            _ => None,
        })
    }

    /// `win` 的 tab 拖出窗口、松在所有窗口外面（`kelp_tab_move_to_new_window`）：登记 seed，
    /// 发 NEW_WINDOW，新窗口第一次定下网格时把 tab 挪过去，不另开 tab。用掉之前 tab 留在 `win`
    /// 里。什么也不做（记 debug）：tab 不在 `win` 里（正在关的窗口在 [`Session::close_window`]
    /// 里已经关掉了全部 tab，也算这一条）；它是 `win` 唯一的 tab（窗口也不跟着动）；同一个 tab
    /// 已经有一个还没建出来的新窗口在等（再登记的话第二个新窗口会把它从第一个里抢走）。
    pub fn tab_move_to_new_window(&mut self, win: WindowId, tab: TabId) {
        if self
            .tab_index(win, tab, "move a tab to a new window")
            .is_none()
        {
            return;
        }
        if self.windows.get(win).is_some_and(|w| w.tabs.len() <= 1) {
            debug!("{tab:?} is the only tab in {win:?}; no window opened");
            return;
        }
        if self.opening_window_for(tab) {
            debug!("{tab:?} already has a new window opening; no window opened");
            return;
        }
        self.request_window(Seed::Tab { tab, from: win });
        // 等新窗口的时候 tab 收起（leaving_tab）。
        self.redraw(win);
    }

    /// `tab` 正等着挪进一个还没建好的新窗口（[`Session::tab_move_to_new_window`]）。
    pub(super) fn opening_window_for(&self, tab: TabId) -> bool {
        let now = Instant::now();
        self.window_seeds.values().any(|(seed, at)| {
            matches!(seed, Seed::Tab { tab: t, .. } if *t == tab)
                && now.duration_since(*at) < SEED_TTL
        })
    }

    /// 前端能不能开新窗口（Swift 外壳能）。默认不能：New Window 的菜单项是灰的。
    pub fn set_can_open_windows(&mut self, yes: bool) {
        self.can_open_windows = yes;
    }

    /// 有任务在跑的 tab 有几个（退出前要不要问）。文案说的是 tab：数 tab，不数 pane。每个 pane
    /// 读一次前台进程组和组长的父进程，不拿终端内核的锁：Swift 外壳在
    /// applicationShouldTerminate: 里当场调。
    pub fn busy_tab_count(&self) -> usize {
        self.windows
            .iter()
            .flat_map(|w| w.tabs.iter())
            .filter(|&id| self.panes.of_tab(id).any(Pane::is_running))
            .count()
    }

    /// `win` 里有任务在跑的 tab 有几个（关这个窗口前要不要问），同 [`Session::busy_tab_count`]。
    pub fn busy_tab_count_in(&self, win: WindowId) -> usize {
        self.windows.get(win).map_or(0, |w| {
            w.tabs
                .iter()
                .filter(|&id| self.panes.of_tab(id).any(Pane::is_running))
                .count()
        })
    }

    /// 用户要关窗口（红灯）。窗口里有任务在跑的 tab 时先在这个窗口上问，见
    /// [`Session::close_window`]。
    pub fn close_requested(&mut self, win: WindowId) {
        if !self.is_window(win) {
            return;
        }
        match crate::closing::close_window_prompt(self.busy_tab_count_in(win)) {
            Some((title, body)) => self.ask(
                Some(win),
                Pending::CloseWindow(win),
                confirm_spec(title, body, "Close"),
            ),
            None => self.close_window(win),
        }
    }

    /// 关掉 `win`：它的 tab 和 pane 全部关掉（drop 时 PTY 线程挂断子进程，主线程不等），窗口上
    /// 还挂着的确认按取消回答。还有别的窗口时发 [`WindowEffect::Close`]，前端关窗再
    /// [`Session::detach_window`]；这是最后一个窗口时退出，不再问（关窗口时问过了）。
    ///
    /// 例外是退出确认：它是整个 app 的，不属于这个窗口。按取消回答的话，系统发起的退出会被
    /// 答复不退（注销、关机被 Kelp 拦下）。所以还有别的窗口时在那里重新问（这个窗口的 tab
    /// 已经关了，不再算进去）；没有别的窗口时这次关窗本来就是退出，按确认回答。
    pub(super) fn close_window(&mut self, win: WindowId) {
        let Some(ws) = self.windows.get_mut(win) else {
            return;
        };
        if ws.closing {
            return;
        }
        ws.closing = true;
        // 正在关的窗口不再按 seed 挪 tab（fill_new_window），等着挪进来的 tab 不再收起。
        let waiting = ws.seed.take();
        let tabs: Vec<TabId> = ws.tabs.iter().collect();
        for tab in tabs {
            self.close_tab(tab);
        }
        self.seed_gone(waiting);
        // 从这个窗口拖出去的东西跟着关了：别的窗口不再为这次拖动冻结组（§15）。
        self.thaw_all_groups();
        let mut quit = None;
        #[cfg(target_os = "macos")]
        if let Some(w) = self.windows.view_mut(win) {
            let (pending, effects) = w.sheets.withdraw(|_| true);
            self.effects.push_sheets(w.id, effects);
            match pending {
                Some(Pending::Quit {
                    reply_terminate,
                    relaunch,
                }) => quit = Some((reply_terminate, relaunch)),
                Some(pending) => self.answered(pending, Answer::Cancel),
                None => {}
            }
        }
        if self.context_target.as_ref().is_some_and(|(w, _)| *w == win) {
            self.context_target = None;
        }
        if self.windows.others_open(win) {
            info!("closing {win:?}");
            self.effects.push_window(win, WindowEffect::Close);
            if let Some((reply_terminate, relaunch)) = quit {
                self.quit_asking(reply_terminate, relaunch);
            }
        } else {
            // 关的是最后一个窗口：照常退出。还没答的重启不算确认过，不再打开。
            let reply_terminate = quit.is_some_and(|(reply, _)| reply);
            self.answered(
                Pending::Quit {
                    reply_terminate,
                    relaunch: false,
                },
                Answer::Confirm,
            );
        }
    }

    /// `win` 的 tab 都没了（关掉最后一个 tab、第一个 tab 没开出来）：关这个窗口，最后一个窗口
    /// 时退出。正在关窗口时什么也不做。
    pub(super) fn window_emptied(&mut self, win: WindowId) {
        if self.windows.get(win).is_some_and(|w| !w.closing) {
            self.close_window(win);
        }
    }
}

pub(super) fn window_background(renderer: &Renderer) -> WindowEffect {
    let (rgb, opacity) = background_of(renderer);
    WindowEffect::SetBackground { rgb, opacity }
}

/// 窗口背景的颜色和不透明度。
pub(super) fn background_of(renderer: &Renderer) -> ([u8; 3], f32) {
    let bg = renderer.theme().terminal.bg;
    ([bg.r, bg.g, bg.b], renderer.background_alpha())
}
