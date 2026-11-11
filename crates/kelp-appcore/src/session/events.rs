use super::*;

impl Session {
    pub(super) fn handle_core_events(&mut self, id: PaneId, events: Vec<TermEvent>) {
        // 一批是同一个 pane 的事件，批里没有哪个会改焦点、活动 tab 或放大，响铃的结果对整批都
        // 一样：程序狂响铃时只有第一个 BEL 查 `watching`（它要找 pane 在哪个 tab，tab 多了慢）。
        let mut bell_seen = false;
        for event in events {
            match event {
                TermEvent::Title(title) => {
                    // 显示的没变（同样的标题又发了一遍）就不重设窗口标题、不重画。
                    if self
                        .panes
                        .get_mut(id)
                        .is_some_and(|pane| pane.set_title(&title))
                    {
                        self.pane_title_changed(id);
                    }
                }
                TermEvent::ClipboardStore { kind, data } => self.store_clipboard(kind, data),
                // 读取默认拒绝，不应答（§3.5）。
                TermEvent::ClipboardLoad { kind } => {
                    debug!("denied OSC 52 read of {kind:?} from {id:?}");
                }
                TermEvent::ProgramStatus(change) => {
                    if let Some(outcome) = kelp_agents::osc::interpret(&change)
                        && let Some(pane) = self.panes.get_mut(id)
                    {
                        // 根记录的 title 当 tab 标题（term-notify.md §2）。
                        let retitled = pane.set_status_title(outcome.title.as_deref());
                        pane.agent.on_osc(outcome, Instant::now());
                        self.pane_agent_changed(id);
                        if retitled {
                            self.pane_title_changed(id);
                        }
                    }
                }
                // OSC 9;4：没有 agent 状态时 tab 上转圈（term-notify.md §3）。
                TermEvent::Progress(state) => {
                    if self
                        .panes
                        .get_mut(id)
                        .is_some_and(|pane| pane.set_progress(state, Instant::now()))
                    {
                        self.pane_agent_changed(id);
                    }
                }
                // 程序要发系统通知：清理好排着，这一轮事件处理完由 `sync_attention` 判断发不发
                // （term-notify.md §4）。OSC 99 只给了 body 时按协议把它当标题（§5）。
                TermEvent::Notify {
                    title,
                    body,
                    source,
                    silent,
                } => match (title, source) {
                    (None, kelp_core::NotifySource::Osc99) => {
                        self.queue_term_notice(id, Some(&body), "", silent)
                    }
                    (title, _) => self.queue_term_notice(id, title.as_deref(), &body, silent),
                },
                // 用户没在看这个 pane 时响铃：tab 上标一个喇叭，看到时清掉（term-notify.md §11）。
                // 一批里只看第一个：已经标着的什么也不做，不重画、不记日志。
                TermEvent::Bell => {
                    if std::mem::replace(&mut bell_seen, true) {
                        continue;
                    }
                    if self.panes.get(id).is_some_and(|p| !p.rang()) && !self.watching(id) {
                        if let Some(pane) = self.panes.get_mut(id) {
                            pane.ring();
                        }
                        self.pane_agent_changed(id);
                    }
                }
                // shell 重新显示提示符：前台的 agent 结束了，前台程序报的标题和进度也过时了。
                TermEvent::PromptStart => {
                    let mut retitled = false;
                    if let Some(pane) = self.panes.get_mut(id) {
                        pane.agent_prompt_start(Instant::now());
                        pane.last_probe = None;
                        retitled = pane.program_ended();
                        pane.type_resume_line();
                    }
                    self.pane_agent_changed(id);
                    if retitled {
                        self.pane_title_changed(id);
                    }
                    self.title_activity(id);
                }
                // 开始跑一条命令：可能就是 claude / codex，马上探测一次。
                TermEvent::CommandStart => {
                    if let Some(pane) = self.panes.get_mut(id) {
                        pane.last_probe = None;
                        // 还没敲进去就跑了别的命令（手机控制着时用户自己接回了）：不再替它接。
                        pane.restored_agent = None;
                    }
                    self.maybe_probe(id);
                    self.title_activity(id);
                }
                TermEvent::Cwd(_) => self.pane_cwd_reported(id),
                // TermEvent 的 Debug 不带标题、目录、通知的原文。
                other => debug!("{id:?}: {other:?}"),
            }
        }
    }

    /// OSC 52 写入：默认允许，超过上限丢弃（§3.5）。Linux 的 primary selection 以后再做。
    pub(super) fn store_clipboard(&mut self, kind: ClipboardKind, data: Vec<u8>) {
        let policy = self.clipboard_policy;
        if !policy.allow_write || data.len() > policy.max_bytes || kind != ClipboardKind::Clipboard
        {
            debug!("dropped OSC 52 write of {} bytes to {kind:?}", data.len());
            return;
        }
        let text = String::from_utf8_lossy(&data).into_owned();
        self.host.clipboard_write(text);
    }

    /// 后台线程和原生回调经 [`MainSender`] 发来的一条消息。
    pub(super) fn main_message(&mut self, event: MainMsg) {
        match event {
            MainMsg::RemoteDirect(message) => self.direct_message(message),
            MainMsg::RemoteShare(request) => self.direct_share(request),
            MainMsg::RemoteNetwork(env) => self.share_network(env),
            MainMsg::RemoteIdentity(generation, result) => self.share_loaded(generation, result),
            MainMsg::RemoteSaved(seq, ok) => self.share_saved(seq, ok),
            MainMsg::Wakeup(id) => {
                // agent 在输出：顺便确认一下前台跑的是谁（限频）。
                self.maybe_probe(id);
                self.find_output(id);
                self.title_activity(id);
                // 后台 tab 照常解析，但不画；被遮罩盖住的 pane（不在本地控制）也一样。所在窗口的
                // 活动 tab 有输出：光标重新开始闪。
                let panes = &self.panes;
                let drawn = panes.get(id).is_some_and(|p| p.control.local);
                let shown = self.windows.iter_mut().filter(|_| drawn).find(|w| {
                    w.tabs
                        .active()
                        .and_then(|tab| panes.tree(tab))
                        .is_some_and(|tree| tree.contains(id))
                });
                let mut held = false;
                if let Some(w) = shown {
                    let now = Instant::now();
                    w.blink.activity(now);
                    let win = w.id;
                    #[cfg(feature = "frame-stats")]
                    self.stats.output(now);
                    // 只画网格层：tab 上的状态、标题跟着变了时，paint_frame 按 tab_ui 补画 chrome 层。
                    if self.redraw_layer(win, Layer::Grid) {
                        self.hold_wakeup(win, id, now);
                        held = true;
                    }
                }
                // 不画（后台 tab、遮罩下、窗口被遮挡）：马上放开，之后的输出照常唤醒（标题的活动标记、
                // agent 探测要它）。
                if !held && let Some(pane) = self.panes.get(id) {
                    pane.wakeup.reset();
                }
            }
            MainMsg::CoreEvents(id, events) => self.handle_core_events(id, events),
            MainMsg::ChildExit(id, status) => {
                let mut retitled = false;
                if let Some(pane) = self.panes.get_mut(id) {
                    info!("pane {} exited: {status:?}", pane.pane_id);
                    pane.exited = Some(status);
                    pane.agent_child_exit(Instant::now());
                    retitled = pane.program_ended();
                }
                if retitled {
                    self.pane_title_changed(id);
                }
                if let Some(win) = self
                    .panes
                    .tab_of(id)
                    .and_then(|tab| self.windows.of_tab(tab))
                {
                    self.redraw(win);
                }
            }
            MainMsg::Command(win, id, repeat) => {
                // 带窗口的是那个窗口接住的菜单命令（kelp_window_command）。不带窗口的
                // （kelp_app_command：Settings、About 在前面，或者没有窗口）只做和窗口无关的命令。
                // 窗口在消息排队期间关掉了就丢掉：不能落到别的窗口上。
                if let Some(win) = win
                    && self.windows.get(win).is_none()
                {
                    debug!("menu command {id} for a closed window; dropped");
                    return;
                }
                // 菜单的快捷键在自动重复时也会触发，和键盘路径用同一条规则过滤。菜单项变灰
                // 时 AppKit 不会回调，这里再按 Session 自己的状态查一次：菜单的快照可能晚一轮。
                let state = WindowCommands { session: self, win };
                if let Dispatch::Run(action) = commands::dispatch_menu(id, repeat, &state) {
                    match win {
                        Some(win) => self.perform(win, action),
                        None => self.perform_app(None, action),
                    }
                }
            }
            // 字形、图片就绪会唤醒，GPU 设备丢失也会：先查一下是不是后者。
            MainMsg::RenderWake => {
                self.check_gpu();
                self.redraw_all();
            }
            MainMsg::AgentReport(report) => self.handle_agent_report(report),
            // 原始 hook 事件的解析和状态融合是 kelp-agents 的事，接进来之前只记日志。
            MainMsg::AgentEvent(event) => self.handle_agent_event(event),
            MainMsg::AgentProbe((id, pgid, detected, session)) => {
                // 探测的进程组已经不在前台：agent 在探测以后结束了，或者换了前台程序，结果过时，
                // 不认（不然退出了的会话又被记上，恢复时接回来）。
                let current = |p: &&mut Pane| p.foreground_pgid() == Some(pgid);
                if let Some(pane) = self.panes.get_mut(id).filter(current) {
                    // 有输出就探测（每秒最多一次），结果多半和上次一样：画出来的没变就不重画。
                    let now = Instant::now();
                    let before = pane.agent_view(now);
                    pane.agent.on_detected(detected, session, now);
                    pane.probe_pending |= pane.agent.awaits_session();
                    if pane.agent_view(now) != before {
                        self.pane_agent_changed(id);
                    }
                }
            }
            #[cfg(target_os = "macos")]
            MainMsg::DialogResult { id, answer } => {
                // sheet 的编号整个进程里唯一，不是自己的确认，窗口什么也不做。窗口已经放掉了
                // （detach 时挂着的确认已经按取消回答过）：迟到的回报没人认，丢掉。
                let mut answered = None;
                for w in self.windows.views_mut() {
                    let (mine, effects) = w.sheets.resolve(id, answer.clone());
                    self.effects.push_sheets(w.id, effects);
                    answered = answered.or(mine);
                }
                match answered {
                    Some((pending, answer)) => self.answered(pending, answer),
                    None => debug!("dialog {id} answered with no confirm waiting; dropped"),
                }
            }
            #[cfg(target_os = "macos")]
            MainMsg::SheetEnded(id) => {
                for w in self.windows.views_mut() {
                    let effects = w.sheets.ended(id);
                    self.effects.push_sheets(w.id, effects);
                }
            }
            #[cfg(not(target_os = "macos"))]
            MainMsg::DialogResult { .. } | MainMsg::SheetEnded(_) => {}
            MainMsg::InlineEditEnded { id, text } => self.inline_edit_ended(id, text),
            MainMsg::ContextCommand(id) => self.context_command(id),
            MainMsg::SessionList(reply, reveal) => {
                let _ = reply.send(self.session_list(reveal));
            }
            MainMsg::ConfigChanged => self.reload_debounce.poke(Instant::now()),
            MainMsg::SettingsFailed(reason) => self.settings_failed(&reason),
            MainMsg::Thumbnail { job, thumb } => self.thumbnail_arrived(job, thumb),
            MainMsg::ConfigProblems(generation, report) => {
                self.finish_problems(generation, report);
            }
            MainMsg::SettingsEvent(json) => self.settings_event(&json),
            MainMsg::TerminateRequested => self.quit_asking(true, false),
            MainMsg::ProjectRoot { cwd, root } => self.root_found(cwd, root),
            #[cfg(unix)]
            MainMsg::ImageRead(read) => self.image_read(read),
            MainMsg::Find { win, job, reply } => self.find_reply(win, job, reply),
            MainMsg::UpdateAvailable(update) => self.set_update_available(update),
        }
    }

    pub fn focus_changed(&mut self, win: WindowId, focused: bool) {
        if !self.is_window(win) {
            return;
        }
        if focused {
            self.key_window = Some(win);
            self.key_order.retain(|&w| w != win);
            self.key_order.insert(0, win);
        } else if self.key_window == Some(win) {
            self.key_window = None;
        }
        // 失焦时常亮；回到焦点重新开始闪，先亮。
        if let Some(ws) = self.windows.get_mut(win) {
            ws.blink.set_focused(focused, Instant::now());
        }
        // 失焦期间松开的键收不到事件。给每个还按着的键补发一次松开，否则开了 kitty
        // 事件上报的程序（按 Cmd+Tab 切走时）会一直以为 Super 还按着。
        if !focused {
            self.commit_renames(win);
            // 按着鼠标切走应用时可能收不到松开：结束手势，免得之后不按键移动也在
            // 扩展选区、或者自动滚动一直重画。拖到一半的 tab 回到原位。
            self.end_mouse_gesture(win, self.active_pane_id(win));
            self.cancel_tab_drag(win);
            self.end_sidebar_drag(win, false);
            let held = self
                .windows
                .get_mut(win)
                .map(|w| w.held_keys.release_all())
                .unwrap_or_default();
            for (held, release) in held {
                if let Some(pane) = self.panes.get(held)
                    && pane.exited.is_none()
                {
                    pane.key(&release);
                }
            }
        }
        #[cfg(feature = "frame-stats")]
        self.stats
            .mark(if focused { "focused" } else { "unfocused" });
        if let Some(w) = self.windows.view_mut(win) {
            w.focused = focused;
            // 失焦时渲染器画空心光标。
            w.renderer.set_focused(focused);
        }
        self.redraw(win);
        if let Some(pane) = self.active_pane(win) {
            pane.focus(focused);
        }
        if focused {
            self.mark_active_seen(win);
        }
    }

    pub fn occlusion_changed(&mut self, win: WindowId, occluded: bool) {
        if !self.is_window(win) {
            return;
        }
        #[cfg(feature = "frame-stats")]
        self.stats
            .mark(if occluded { "occluded" } else { "visible" });
        if let Some(w) = self.windows.view_mut(win) {
            w.occluded = occluded;
            // 遮挡期间渲染器的 next_wakeup 返回 None，动画不会让事件循环空转。
            w.renderer.set_occluded(occluded);
        }
        // 被遮挡就不画了：拿着的闸放掉，遮挡期间的输出照常唤醒、只是不画。
        if occluded {
            self.release_wakeups(win);
        }
        // 重新可见时补画一帧。
        if !occluded {
            self.redraw(win);
        }
    }

    /// 一次按键（中立类型，前端翻译好）。
    pub fn key(&mut self, win: WindowId, input: KeyInput) {
        if self.is_window(win) {
            #[cfg(feature = "frame-stats")]
            if input.event.state == KeyState::Press && !input.modifier_only {
                self.stats.key(Instant::now());
            }
            self.handle_key(win, input);
        }
    }

    /// 换掉活动 pane 的预编辑；None 是清掉。
    pub fn preedit(&mut self, win: WindowId, preedit: Option<Preedit>) {
        if self.is_window(win) {
            self.ime_preedit(win, preedit);
        }
    }

    /// 输入法提交。
    pub fn commit_text(&mut self, win: WindowId, text: &str) {
        if self.is_window(win) {
            self.ime_commit(win, text);
        }
    }

    /// 指针移动到 `pos`（物理像素，view 左上角原点）。
    pub fn pointer_moved(&mut self, win: WindowId, pos: (f64, f64)) {
        if self.is_window(win) {
            self.hover(win, pos);
            self.thaw_groups(win);
        }
    }

    pub fn pointer_left(&mut self, win: WindowId) {
        if !self.is_window(win) {
            return;
        }
        if let Some(ws) = self.windows.get_mut(win) {
            ws.pointer = None;
        }
        self.remote_hover(win, None);
        self.set_hover(win, None);
        self.update_handle(win, None);
        self.update_grip_cursor(win);
        if self
            .windows
            .get_mut(win)
            .is_some_and(|w| std::mem::take(&mut w.scrollbar.hover))
        {
            self.redraw(win);
        }
        if let Some(w) = self.windows.view_mut(win)
            && w.tab_hover.take().is_some()
        {
            self.redraw(win);
        }
        self.thaw_groups(win);
    }

    pub fn scroll_wheel(&mut self, win: WindowId, delta: crate::mouse::ScrollDelta) {
        if self
            .windows
            .get(win)
            .and_then(|w| w.pointer)
            .and_then(|pos| self.remote_under(win, pos))
            .is_some()
        {
            return;
        }
        if self.is_window(win) {
            self.wheel(win, delta);
        }
    }

    /// 鼠标按键。`button` 为 None 是内核不认识的键（只用来打断 tab 上的双击）。`click_count` 是
    /// 按下的连击次数（macOS 上两个前端都给 `NSEvent.clickCount`）；None 时（别的平台，或者
    /// 读不到）Session 按格子和 [`Session::set_double_click_interval`] 自己数。tab 上的双击总是
    /// 自己数。
    pub fn mouse_button(
        &mut self,
        win: WindowId,
        button: Option<kelp_core::MouseButton>,
        pressed: bool,
        click_count: Option<u8>,
    ) {
        if !self.is_window(win) {
            return;
        }
        // 点了别处：就地改名提交。点在输入框上的按下由输入框自己收，到不了这里。漏调了
        // drag_end 的拖动在源窗口下一次按下时收尾。
        if pressed {
            self.commit_renames(win);
            self.forget_drag_from(win);
        }
        if self.remote_mouse_button(win, button, pressed) {
            return;
        }
        match (button, pressed) {
            (Some(kelp_core::MouseButton::Left), true) => self.click(win, click_count),
            (Some(kelp_core::MouseButton::Left), false) => {
                self.release_click(win);
                self.grid_release(win, kelp_core::MouseButton::Left);
            }
            (button, pressed) => {
                if pressed && let Some(ws) = self.windows.get_mut(win) {
                    // 右键、中键也打断 tab 上、分隔线上的双击。
                    ws.tab_presses.interrupt();
                    ws.divider_presses.interrupt();
                }
                if let Some(button) = button {
                    if pressed {
                        self.grid_press(win, button, click_count);
                    } else {
                        self.grid_release(win, button);
                    }
                }
            }
        }
        self.thaw_groups(win);
    }

    /// 窗口尺寸变了（物理像素）。进出全屏也会来一次，前端在这之前推好标题栏几何。
    pub fn resized(&mut self, win: WindowId, size: (u32, u32)) {
        if !self.is_window(win) {
            return;
        }
        if let Some(w) = self.windows.view_mut(win) {
            w.renderer.resize(size);
            if w.live_resize {
                w.live_resize_check = Some(Instant::now() + kelp_render::RESIZE_SYNC);
            }
        }
        self.relayout(win);
        if let Some(w) = self.windows.view_mut(win) {
            w.sync_grid();
        }
        // 当场画一帧，不等下一轮 tick：渲染端在改尺寸后的一小段时间里同步 present
        // （kelp-render gpu/layer.rs），只有在这个事件里画，新的一帧才和窗口的尺寸变化
        // 落在同一个 Core Animation 事务里，拖动边缘时内容不会落后、抖动。render 开头
        // 的 apply_pending_grid 让活动 tab 的内核先 reflow、子进程收到新尺寸（行列数没变时
        // Pane::resize 什么也不发；后台 tab 停下以后再补），同时取走待处理的网格，tick
        // 不会再为它重画一次。这里也不调 grid_changed，免得再请求一帧。
        // 窗口被遮挡时不画（redraw() 也这样判断）：这时 acquire 可能一直等到超时
        // （每次约 1 s），只让内核 reflow、子进程拿到新尺寸。
        if self.windows.view(win).is_some_and(|w| w.occluded) {
            self.apply_pending_grid(win);
        } else {
            self.render(win);
        }
    }

    /// scale factor 变了。前端在这之前推好标题栏几何；随后还会来一次 [`Session::resized`]。
    /// Swift 外壳改尺寸和 scale 的入口（`kelp_window_resize`，macos-shell.md §3.5）：尺寸是点，按
    /// scale 换成像素，取整和 winit 一样四舍五入（dpi 的 `LogicalSize::to_physical`）。scale 变了先换
    /// scale，再走 [`Session::resized`]，当场画好这一帧，前端之后不用再调 [`Session::frame`]。
    pub fn resize_view(&mut self, win: WindowId, size_pt: (f64, f64), scale: f64) {
        if !self.is_window(win) {
            return;
        }
        if self.windows.view(win).is_some_and(|w| w.scale != scale) {
            self.scale_changed(win, scale);
            // 换 scale 请求的那一帧由 resized 当场画掉。被遮挡时 resized 不画，换 scale 也不会请求
            if let Some(w) = self.windows.view(win) {
                w.frame_wanted.set(false);
            }
        }
        let px = |pt: f64| (pt * scale).round() as u32;
        self.resized(win, (px(size_pt.0), px(size_pt.1)));
    }

    pub fn scale_changed(&mut self, win: WindowId, scale_factor: f64) {
        if !self.is_window(win) {
            return;
        }
        info!("scale factor changed to {scale_factor}");
        let applied = self
            .windows
            .view_mut(win)
            .map(|w| w.renderer.set_scale_factor(scale_factor));
        match applied {
            Some(Ok(_)) => {
                if let Some(w) = self.windows.view_mut(win) {
                    w.scale = scale_factor;
                }
                self.relayout(win);
                self.grid_changed(win);
            }
            Some(Err(err)) => warn!("failed to apply scale factor {scale_factor}: {err:#}"),
            None => {}
        }
    }

    /// 画一帧。
    pub fn frame(&mut self, win: WindowId) {
        if self.is_window(win) {
            self.render(win);
            self.recheck_hover(win);
        }
    }

    /// 前端被 [`MainQueue`] 的 waker 叫醒了：取走这一批，按发送顺序处理。处理时新发来的消息
    /// 留到下一批。
    pub fn process_main_queue(&mut self) {
        let mut batch = std::mem::take(&mut self.main_batch);
        self.main_queue.take_into(&mut batch);
        for msg in batch.drain(..) {
            self.main_message(msg);
        }
        self.main_batch = batch;
    }

    /// 定时的醒来到点了（前端按 [`Session::tick`] 给的时间定时）：失败帧的重试到点就重画。
    /// 别的定时（动画、闪烁、滚动条、agent……）由紧接着的 `tick` 各自决定要不要画，这里不
    /// 一律重画：不然空闲时补一次探测也多画一帧。
    pub fn timer_fired(&mut self) {
        self.redraw_if_due();
    }

    /// 每轮事件处理完调一次：处理到点的定时事情，同步 tab 栏、tooltip、Dock 等，返回下次要
    /// 醒来的时间（None 是只等事件）。
    pub fn tick(&mut self, now: Instant) -> Option<Instant> {
        self.remote_tick(now);
        self.direct_tick(now);
        self.share_tick(now);
        #[cfg(feature = "frame-stats")]
        {
            self.stats.tick();
            self.run_bench(now);
        }
        self.paste_dropped();
        self.expire_tab_seeds(now);
        // agent 的定时事情（融合窗口结束、补探测）不受窗口遮挡影响，单独排。
        if let Some(due) = self.agent_wake_at.filter(|&t| t <= now) {
            self.agent_timers(due, now);
        }
        let wins = self.windows.ids();
        for &win in &wins {
            self.window_timers(win, now);
        }
        self.agent_wake_at = self.panes.values().filter_map(|p| p.agent_wake(now)).min();
        if self.reload_debounce.take_due(now) {
            self.reload_config(false);
        }
        self.apply_font_size();
        for &win in &wins {
            self.relayout_if_changed(win);
            self.sync_tab_scroll(win);
            self.update_tooltip(win);
        }
        self.note_missing_nerd_font();
        #[cfg(target_os = "macos")]
        self.sync_attention(now);
        // 一轮事件里的多次 Resized 合并成一次 reflow；resize 完要重画，新露出的区域才会出现。
        for &win in &wins {
            if self.apply_pending_grid(win) {
                self.redraw(win);
            }
            // 网格大小定下来以后：大小变了要整个重扫。
            self.sync_find(win);
        }
        self.catch_up_tabs(now);
        // 各窗口的渲染各自定时，取最早的那个。
        let mut render = None;
        for win in wins {
            match self.window_render_wake(win) {
                Wake::At(t) => render = Some(render.map_or(t, |r: Instant| r.min(t))),
                Wake::Now => {
                    // 失败帧的重试两层都画；不然是渲染器自己的钟到了（spinner 在哪层转就只画哪层）。
                    let now = Instant::now();
                    let Some(w) = self.windows.view_mut(win) else {
                        continue;
                    };
                    let layers = if w.retry.take_due(now) {
                        w.frame_wanted.set(true);
                        Layers::BOTH
                    } else {
                        // 两层都没到时是空的，paint_frame 当成两层都画
                        let due =
                            |layer| w.renderer.next_wakeup_of(layer).is_some_and(|t| t <= now);
                        Layers {
                            grid: due(Layer::Grid),
                            chrome: due(Layer::Chrome),
                        }
                    };
                    w.request_layers(layers);
                }
                Wake::Wait => {}
            }
        }
        next_wake(render, self.timers())
    }

    /// `tick` 里一个窗口到点的定时：拿太久的唤醒闸、拖选区的自动滚动、滚动条隐藏、光标闪烁，
    /// 再排下一次闪烁。
    pub(super) fn window_timers(&mut self, win: WindowId, now: Instant) {
        // 要了帧、前端却一直没画：display link 停了没告诉我们（显示器睡眠、锁屏，窗口没有收到
        // 遮挡通知）、前端漏了帧。放掉，新输出照常唤醒、照常要帧，PTY 输出不会因此卡住。
        // 再要一帧（不再拿闸）：原来要的那一帧前端已经取走了，拿着期间的输出（之后不再唤醒的
        // 话）就一直不画（kelp-d9 复查）。被遮挡、GPU 丢了时 redraw 不要。
        if let Some(w) = self.windows.view_mut(win)
            && w.held_since.is_some_and(|t| now >= t + WAKEUP_HOLD_MAX)
        {
            w.held_expired += 1;
            debug!(
                "wakeup gates held {:?} without a frame, releasing (#{})",
                WAKEUP_HOLD_MAX, w.held_expired
            );
            self.release_wakeups(win);
            self.redraw(win);
        }
        if self
            .windows
            .get(win)
            .and_then(|w| w.autoscroll_at)
            .is_some_and(|t| t <= now)
        {
            self.autoscroll(win, now);
        }
        // 分隔线、分隔条松手（或者被关 tab、失焦打断）以后回到居中。
        if self.sync_grid_hold(win) {
            self.redraw(win);
        }
        // 状态条上的提示到点了：清掉，重画回悬停链接的文字（或者什么都不显示）。
        if let Some(w) = self.windows.view_mut(win)
            && w.status_notice.as_ref().is_some_and(|n| n.1 <= now)
        {
            w.status_notice = None;
            self.redraw(win);
        }
        let Some(ws) = self.windows.get_mut(win) else {
            return;
        };
        // 拖窗口边缘期间定时回来：前端在 tick 之前已经推过这一轮的拖动状态，松手了的话
        // `set_live_resize` 已经清掉定时；还在拖（停在那里不动）就接着定时。
        if let Some(w) = ws.view.as_mut()
            && w.live_resize_check.is_some_and(|t| t <= now)
        {
            w.live_resize_check = w.live_resize.then(|| now + kelp_render::RESIZE_SYNC);
        }
        // 滚动停下一秒：藏起滚动条（重画一次，之后不再定时）。光标或闪烁的字亮灭到了切换的
        // 时刻：重画（只改光标那一格、有闪烁字的那几行）。
        let expired = ws.scrollbar.expire(now);
        if expired || ws.blink_wake_at.is_some_and(|t| t <= now) {
            self.redraw_layer(win, Layer::Grid);
        }
        // 遮罩下的光标不画，不为它定时。
        let blinking = self
            .active_pane(win)
            .is_some_and(|p| p.control.local && p.cursor_blinks());
        let Some(ws) = self.windows.get_mut(win) else {
            return;
        };
        let paused = ws.view.as_ref().is_some_and(|w| w.occluded || w.gpu.lost());
        ws.blink_wake_at = blink_wake(&ws.blink, blinking, ws.text_blinking, paused, now);
    }

    /// 一个窗口的渲染什么时候要醒来。tab 上有 spinner 时，渲染器给出下一帧的时间；没有动画
    /// （或窗口被遮挡）时一直等事件。窗口被遮挡时不画，渲染器给的动画时间也就不会往前走，照着
    /// 它定时会空转、CPU 跑满。这时只等事件，Occluded(false) 会触发重画。
    pub(super) fn window_render_wake(&self, win: WindowId) -> Wake {
        self.windows.view(win).map_or(Wake::Wait, |w| {
            // GPU 设备丢了以后和被遮挡一样：不画，动画、重试都不定时，而且根本不去问渲染器
            // 的动画时间（设备丢失时转着的 spinner 会一直报一个已经过去的时间）。
            window_wake(
                w.occluded || w.gpu.lost(),
                || w.renderer.next_wakeup(),
                w.retry.at(),
                Instant::now(),
            )
        })
    }
}

/// 闪烁下一次要醒来的时刻：光标（`blinking`）和闪烁的字（`has_text`，上一帧画出来的）
/// 两个翻转时刻里较早的那个，只占一个定时器。`paused`：窗口被遮挡（看不见，也不画）或者
/// GPU 设备丢了（不再画）时不定时醒来；重新可见时那一帧会按当时的相位画，之后接着排。
pub(super) fn blink_wake(
    blink: &crate::blink::Blink,
    blinking: bool,
    has_text: bool,
    paused: bool,
    now: Instant,
) -> Option<Instant> {
    if paused {
        return None;
    }
    let cursor = blink.next_change(blinking, now);
    let text = blink.next_text_change(has_text, now);
    cursor.into_iter().chain(text).min()
}

/// 渲染要的醒来时间和其他定时取早的那个；都没有就只等事件。
pub(super) fn next_wake(render: Option<Instant>, timers: Option<Instant>) -> Option<Instant> {
    render.into_iter().chain(timers).min()
}
