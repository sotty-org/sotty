use kelp_render::Reserve;

use super::*;

impl Session {
    /// 侧栏、tab 滑动用的当前时刻。测试可以用 `clock` 定住它，滑没滑完不看测试跑得快不快。
    pub(super) fn now(&self) -> Instant {
        #[cfg(test)]
        if let Some(now) = self.clock {
            return now;
        }
        Instant::now()
    }

    pub(super) fn render(&mut self, win: WindowId) {
        // 先放唤醒闸、再取快照（paint 里），顺序不能反：放开以后来的输出会再唤醒、画进下一帧；
        // 反过来的话，取完快照到放开之间来的输出既没画进这一帧，也不会再唤醒。
        // 这一帧最后画不画（GPU 丢了、尺寸是 0）都放：拿着的理由是"马上要画"，不管画没画成。
        self.release_wakeups(win);
        // 拖动的第一帧就停住，松手后的第一帧就居中（这一帧本来就要画，不用另要）。
        self.sync_grid_hold(win);
        // RedrawRequested 比 about_to_wait 先到。先应用新网格再取快照，这一帧就是新尺寸，
        // 不用等子进程下一次输出（前台跑着 sleep、tail -f 时它可能一直不输出）。
        self.apply_pending_grid(win);
        self.refresh_handle(win);
        self.tick_edge_scroll(win);
        // 每一帧先过 GPU 这一关：设备丢了就不再画（网格照样应用，子进程照样拿到新尺寸）。
        // kelp-render 在设备丢失后上传字形会 panic，所以碰 GPU 的事都在 paint 里。
        let Some(w) = self.windows.view_mut(win) else {
            return;
        };
        match w.gpu.gate(w.renderer.gpu_device_lost()) {
            crate::gpu_loss::Gate::Draw => self.paint(win),
            crate::gpu_loss::Gate::Skip { newly_lost } => {
                if let Some(reason) = newly_lost {
                    Self::announce_gpu_loss(w, &mut self.effects, &reason);
                }
            }
        }
    }

    /// 画一帧。只能经 `render` 调（过了 GPU 那一关之后）。侧栏正在滑时，这一帧按滑到一半的
    /// 布局画（换进 `w.chrome`，画完换回来，点击照旧按终点的布局算），再要下一帧：Fifo 的
    /// present 按显示器的刷新放行，所以动画跟着刷新率走，不用自己定时。
    pub(super) fn paint(&mut self, win: WindowId) {
        debug_assert!(
            self.windows.view(win).is_none_or(|w| w.held.is_empty()),
            "wakeup gates are released before the snapshot (see render)"
        );
        // 在换成滑到一半的布局之前：组变了要按终点的布局重新算悬停，和点击一致。
        self.refresh_groups(win);
        let Some(sliding) = self.sliding_chrome(win, self.now()) else {
            self.paint_frame(win);
            return;
        };
        let Some(w) = self.windows.view_mut(win) else {
            return;
        };
        let target = std::mem::replace(&mut w.chrome, sliding);
        self.paint_frame(win);
        if let Some(w) = self.windows.view_mut(win) {
            w.chrome = target;
        }
        // 待收起时画面跟着指针，指针动了才要下一帧。
        if self
            .windows
            .get(win)
            .is_some_and(|w| w.sidebar_anim.is_some())
        {
            self.redraw(win);
        }
    }

    /// 侧栏这一帧要画的布局（[`chrome::sliding`]）：动画中途，或者拖分隔条到了待收起（边缘按
    /// 阻尼往里退，宽度不变）。都不是、动画已经放完（顺手清掉）、或者换成了没有侧栏的上方布局时
    /// 为 None，按 `w.chrome` 画。
    pub(super) fn sliding_chrome(&mut self, win: WindowId, now: Instant) -> Option<Chrome> {
        let ws = self.windows.get_mut(win)?;
        let w = ws.view.as_ref()?;
        let shown = match (ws.sidebar_collapsing, ws.sidebar_anim) {
            (Some(over), _) => {
                let width = w.chrome.tab_strip.w;
                if w.chrome.sidebar.is_none_or(|s| s.collapsed) || width <= 0.0 {
                    return None;
                }
                ((width - over) / width).max(0.0)
            }
            (None, Some(anim)) => {
                if anim.finished(now) || w.chrome.sidebar.is_none() {
                    ws.sidebar_anim = None;
                    return None;
                }
                anim.shown(now)
            }
            (None, None) => return None,
        };
        let side = |collapsed| {
            chrome::layout(&ChromeInput {
                sidebar_collapsed: collapsed,
                ..w.chrome_input
            })
        };
        Some(chrome::sliding(
            &w.chrome,
            &side(false),
            &side(true),
            shown,
            w.scale as f32,
        ))
    }

    /// chrome 层要怎么预留（`Renderer::set_chrome_rect_reserving`）。拖 tab 时盖住整个 view：被拖的
    /// tab 离开 tab 栏以后长成小窗，画在 view 的任何地方（[`crate::tabdrag::TabDrag::drawn`]）。
    /// 一过拖动阈值就盖住（换成 view 大小的 drawable 头两帧慢，那时画面还和原来一样），松手、Esc
    /// 以后变形退完才放开（之后渲染器再留 1 s 才缩）。
    /// 拖侧栏、侧栏滑动期间预留宽度（逻辑 pt），别的时候不预留。drawable 开始时就按这段时间里
    /// canvas 最宽的时候分配，中途只挪位置、不 configure（kelp-render.md §7.8）：
    /// - 滑动：侧栏只平移，宽度不变；开关和加号走到折叠时的位置就停住。canvas 是三者的并集，
    ///   侧栏整条滑出窗口时最宽；
    /// - 拖动：侧栏最宽能拖到 `sidebar_limit`；拖到待收起再松手时，按按下时的宽度滑走，两者取大的。
    pub(super) fn chrome_reserve(&self, win: WindowId) -> Reserve {
        let Some(ws) = self.windows.get(win) else {
            return Reserve::None;
        };
        // 变形退没退完看这一帧的 tab_slide（[`Session::paint_frame`] 算完它才来问）：退完的那一帧
        // 就放开，之后不再要帧，渲染器自己排缩回去的那一帧。
        if ws.dragged_tab().is_some() || ws.tab_slide.morph().is_some() {
            return Reserve::View;
        }
        let Some(w) = ws.view.as_ref().filter(|w| w.chrome.sidebar.is_some()) else {
            return Reserve::None;
        };
        // 宽 `width` 的侧栏整条滑出窗口时的 canvas 宽度
        let slid_out = |width: f32| {
            let side = |collapsed| {
                chrome::layout(&ChromeInput {
                    sidebar_collapsed: collapsed,
                    sidebar_width: width,
                    ..w.chrome_input
                })
            };
            let (open, shut) = (side(false), side(true));
            let hidden = chrome::sliding(&shut, &open, &shut, 0.0, w.scale as f32);
            tabbar::canvas(&tabbar::layout_for(&hidden, 0, 0.0)).w
        };
        match &ws.sidebar_drag {
            Some(drag) => Reserve::Width(
                slid_out(drag.start().width).max(chrome::sidebar_limit(&w.chrome_input)),
            ),
            None if ws.sidebar_anim.is_some() => {
                Reserve::Width(slid_out(w.chrome_input.sidebar_width))
            }
            None => Reserve::None,
        }
    }

    /// 按 `w.chrome` 画一帧。
    pub(super) fn paint_frame(&mut self, win: WindowId) {
        let instance_notice = self.instance_notice();
        let clock = self.now();
        #[cfg(feature = "frame-stats")]
        let started = Instant::now();
        debug_assert!(
            !self.windows.view(win).is_some_and(|w| w.gpu.lost()),
            "paint after the GPU device was lost"
        );
        self.sync_backdrop(win);
        // 先比一个便宜的 key（tab、标题版本、退出状态、活动 tab、悬停、宽度），没变就不构建
        // 模型、不克隆标题，也不碰任何 pane 的锁。
        let key = self.windows.get(win).and_then(|ws| {
            let w = ws.view.as_ref()?;
            Some(self.tab_bar_key(ws, w)).filter(|key| w.tab_bar.as_ref() != Some(key))
        });
        if let Some(key) = key
            && let Some(ws) = self.windows.get(win)
            && let Some(w) = ws.view.as_ref()
        {
            let torn = self.torn_tab(ws);
            let layout = ws.arranged_tab_layout(w, torn);
            let arrangement = ws.arrangement(torn);
            let ids: Vec<TabId> = ws.tabs.iter().collect();
            // 正在改名的标题挪了位置（窗口 resize、侧栏、tab 增减、滚动）：输入框不跟着挪，按
            // Finder 的习惯提交。标题文字变了（程序发了 OSC 2）位置不变，不打断。按终点算，滑动
            // 的中途不算。
            let moved = w
                .renames
                .iter()
                .any(|r| !r.ending && ws.title_rect(&layout, r.tab) != Some(r.rect));
            let animate = !self.reduce_motion;
            // 跟着指针的 tab 和它变形的进度；缩略图刚画好、拖动图像还在长时要下一帧。
            let now = self.now();
            let view = w.renderer.window_rect();
            let dragging = ws.reordering().map(|drag| {
                let t = drag.progress(&ws.tab_layout(w), view);
                (drag.from(), t, t > 0.0 && drag.growing(now))
            });
            let (group_ids, tab_groups) = slide_groups(w, &ids);
            // 让位、收起、换组时从上一帧画的位置滑过去（tab_slide），还在滑就要下一帧。先滑再建
            // 模型：模型要知道这一帧在不在滑（`TabBarModel::sliding`），滑动开始的那一帧也算。
            let drawn = self.windows.get_mut(win).map(|ws| {
                let groups = crate::tab_slide::Groups {
                    ids: &group_ids,
                    headers: &key.groups,
                    tabs: &tab_groups,
                };
                ws.tab_slide.frame(
                    arrangement,
                    &ids,
                    groups,
                    &layout,
                    dragging.map(|(from, t, _)| (from, t)),
                    animate,
                    now,
                )
            });
            // 变形退完了：缩略图不再画。
            if let Some(ws) = self.windows.get_mut(win)
                && ws.tab_slide.morph().is_none()
                && let Some(w) = ws.view.as_mut()
            {
                w.morph_image = None;
            }
            let model = self.windows.get(win).map(|ws| self.tab_bar_model(ws));
            let mut sliding = false;
            if let (Some(drawn), Some(model)) = (drawn, model)
                && let Some(w) = self.windows.view_mut(win)
            {
                tabbar::build(&mut w.tab_ui, &model, &drawn, &key.colors);
                w.chrome_rect = tabbar::canvas(&drawn);
                w.tab_bar = Some(key);
                sliding = model.sliding;
            }
            if sliding || dragging.is_some_and(|(_, _, growing)| growing) {
                self.redraw(win);
            }
            if moved {
                self.commit_renames(win);
            }
        }
        // tab_slide 算完再定预留：变形在这一帧退完时，这一帧就放开。
        let reserve = self.chrome_reserve(win);
        let zoomed = self.active_zoomed(win);
        let badge = self.zoom_badge(win);
        let Some(ws) = self.windows.get_mut(win) else {
            return;
        };
        let Some(w) = ws.view.as_mut() else {
            return;
        };
        // 活动 tab 的布局（splits.md §4）：每个 pane 画在自己的矩形里，滚动条、状态条按焦点
        // pane 的矩形摆。没有 pane 时（没有内核后端）布局是空的，按整个网格区域摆。
        let active = ws.tabs.active();
        match active.and_then(|tab| self.panes.tree(tab)) {
            Some(tree) => tree.layout(&layout_params(w), &mut w.split_layout),
            None => {
                w.split_layout.panes.clear();
                w.split_layout.dividers.clear();
            }
        }
        let focused = active.and_then(|tab| self.panes.focused_id(tab));
        let grid_rect = focused
            .and_then(|id| w.split_layout.rect_of(id))
            .unwrap_or(w.chrome.grid);

        // 悬停在链接上时，左下角显示它真实指向哪里（显示的文字可能是假的）。分屏时摆在链接
        // 所在的 pane 里，不一定是焦点 pane。
        let hovered = w.split_layout.panes.iter().find_map(|&(id, rect)| {
            let link = self.panes.get(id)?.hovered_link.as_ref()?;
            Some((display_uri(&link.status_text(), 300), rect))
        });
        let status_rect = hovered.as_ref().map_or(grid_rect, |&(_, rect)| rect);
        let notice = w.status_notice.as_ref().map(|n| n.0.clone());
        let status = (
            notice.or(hovered.map(|(text, _)| text)),
            status_rect,
            w.renderer.theme().ui.clone(),
        );
        if w.status.as_ref() != Some(&status) {
            status::build(
                &mut w.status_ui,
                status.0.as_deref(),
                status_rect,
                &status.2,
            );
            w.status = Some(status);
        }

        let colors = w.renderer.theme().ui.clone();
        // 分隔线和失焦变暗（一个 pane 或放大时是空的）。"background" 每帧取主题背景，
        // 换主题、跟随系统换明暗后自然跟上。
        match focused {
            Some(focused) => {
                let window = &self.config.window;
                let fill = match window.unfocused_split_fill {
                    SplitFill::Color(color) => color,
                    SplitFill::Background => w.renderer.theme().terminal.bg,
                };
                split_chrome::build(
                    &mut w.split_ui,
                    &w.split_layout,
                    focused,
                    fill,
                    window.unfocused_split_opacity,
                    &colors,
                );
            }
            None => w.split_ui.clear(),
        }
        let now = Instant::now();
        // 有 chrome 层时两层分开画（kelp-render.md §7.8）：PTY 输出、闪烁只要网格层，spinner 只要
        // chrome 层；别的请求两层都画。tab_ui 换了内容、chrome 层挪了位置，chrome 层一定重画；
        // 挪了位置时网格层也画，两层和新位置在同一个事务里上屏（set_chrome_rect 打开同步 present）。
        let two_layers = w.renderer.has_chrome_layer();
        let wanted = match w.layers_wanted.take() {
            Layers {
                grid: false,
                chrome: false,
            } => Layers::BOTH,
            wanted => wanted,
        };
        let (draw_grid, draw_chrome) = if two_layers {
            let moved = w
                .renderer
                .set_chrome_rect_reserving(w.chrome_rect, reserve, now);
            let due = w
                .renderer
                .next_wakeup_of(Layer::Chrome)
                .is_some_and(|t| t <= now);
            let changed = w.chrome_drawn != Some(w.tab_ui.revision());
            (
                wanted.grid || moved,
                wanted.chrome || moved || due || changed,
            )
        } else {
            (true, false)
        };
        let mut outcomes = Vec::with_capacity(2);
        // 控制条闪烁还剩多少；闪完的这一帧清掉，之后不再为它要帧。
        let flash = ws
            .control_flash
            .map_or(0.0, |start| crate::remote_chrome::flash_level(start, clock));
        if flash <= 0.0 {
            ws.control_flash = None;
        }
        if draw_grid {
            // 不在本地控制的 pane 照常画终端：按 pane 控制时画在 pane 顶部的控制条下面；整个
            // Kelp 被控制时控制条在网格区顶部，布局已经让开了。手机改过尺寸的网格靠左上，比 pane 小。
            let draw_rect = |pane: &Pane, rect: Rect| {
                if pane.control.local || instance_notice.is_some() {
                    rect
                } else {
                    crate::remote_chrome::below_bar(rect)
                }
            };
            let scene = remote_chrome::RemoteScene::new(
                &self.panes,
                ws.remote_hot,
                w,
                instance_notice.clone(),
                draw_rect,
                flash,
                &colors,
            );
            let mut frame = w.renderer.begin_frame();
            let blink = &ws.blink;
            let text_on = blink.text_on(now);
            for &(id, rect) in &w.split_layout.panes {
                let Some(pane) = self.panes.get_mut(id) else {
                    continue;
                };
                let rect = draw_rect(pane, rect);
                pane.view.set_focused(Some(id) == focused);
                let find = Some(&ws.find).filter(|f| f.open && f.pane == Some(id));
                pane.draw_with_find(&mut frame, rect, |b| blink.on(b, now), text_on, find);
            }
            frame.ui(&mut w.split_ui);
            // 文字闪烁的相位所有 pane 共用：任何一个画出来的 pane 有闪烁的字就要定时醒来。
            ws.text_blinking = crate::pane::text_blinking(
                w.split_layout
                    .panes
                    .iter()
                    .filter_map(|&(id, _)| self.panes.get(id)),
            );
            let pane = focused
                .and_then(|id| self.panes.get(id))
                .filter(|p| p.control.local);
            ws.view_text.show(focused.zip(pane));
            // 浮层滚动条：视口偏移和上一帧不同（同一个 pane）就是滚动过，显示一会儿。
            let scrollbar = pane.and_then(|pane| {
                let viewport = pane.snapshot().viewport;
                let seen = focused.map(|id| (id, viewport.display_offset));
                if let (Some((id, before)), Some((now_id, offset))) = (ws.scroll_seen, seen)
                    && id == now_id
                    && before != offset
                {
                    ws.scrollbar.scrolled(now);
                }
                ws.scroll_seen = seen;
                ws.scrollbar
                    .visible(now)
                    .then(|| {
                        crate::scrollbar::geometry(
                            grid_rect,
                            viewport,
                            pane.snapshot().rows_count,
                            ws.scrollbar.thick(),
                        )
                    })
                    .flatten()
            });
            crate::scrollbar::build(&mut w.scroll_ui, scrollbar, ws.scrollbar.thick(), &colors);
            // 画在网格之上。
            frame.ui(&mut w.scroll_ui);
            // 指针靠近顶边时画整套控件；放大着时还原那一格一直在（放大时只显示焦点 pane）。
            let shown = match ws.handle {
                Some((id, hot)) => Some((id, hot, true)),
                None if badge => focused.map(|id| (id, None, false)),
                None => None,
            }
            .and_then(|(id, hot, near)| {
                Some(crate::pane_handle::Shown {
                    pane: w.split_layout.rect_of(id)?,
                    zoomed,
                    hot,
                    near,
                })
            });
            crate::pane_handle::build(&mut w.handle_ui, shown, &colors);
            #[cfg(test)]
            {
                w.handle_drawn = shown;
            }
            frame.ui(&mut w.handle_ui);
            if w.remote_drawn.as_ref() != Some(&scene) {
                scene.build(&mut w.remote_ui);
                w.remote_drawn = Some(scene);
            }
            frame.ui(&mut w.remote_ui);
            // 拖放的落点预览：按这一帧的布局摆，在网格、分隔线和抓手上面，tab 栏下面。
            let drop = match ws.drop_hint.map(|h| h.mark) {
                Some(DropMark::Pane(target, zone)) => w.split_layout.rect_of(target).map(|rect| {
                    let swap_with = match (zone, self.system_drag.map(|d| d.item)) {
                        (crate::drop_zone::Zone::Center, Some(Dragged::Pane(pane))) => {
                            w.split_layout.rect_of(pane)
                        }
                        _ => None,
                    };
                    (
                        crate::drop_zone::area(rect, zone),
                        swap_with,
                        colors.clone(),
                    )
                }),
                _ => None,
            };
            if w.drop_drawn != drop {
                match &drop {
                    Some((area, swap_with, colors)) => {
                        crate::drop_zone::build(&mut w.drop_ui, *area, *swap_with, colors)
                    }
                    None => w.drop_ui.clear(),
                }
                w.drop_drawn = drop;
            }
            frame.ui(&mut w.drop_ui);
            frame.ui(&mut w.status_ui);
            // tab 栏和侧栏最后画：侧栏滑进滑出时盖在网格上（右侧布局时网格不动），平时它们和
            // 网格不重叠。有 chrome 层时画在那一层上，盖在网格层上面，效果一样。
            if !two_layers {
                frame.ui(&mut w.tab_ui);
            }
            outcomes.push(frame.present());
            w.painted[0] += 1;
            // 候选窗位置由渲染端算：有预编辑时对准插入点，没有时对准终端光标所在的格子，
            // 已经算上了网格区域的偏移（逻辑像素）。
            if let Some(pane) = pane {
                let area = w.renderer.ime_cursor_area(&pane.view);
                if w.ime_area != Some(area) {
                    w.ime_area = Some(area);
                    self.effects
                        .push_window(w.id, WindowEffect::SetImeRect(area));
                }
            }
        }
        if draw_chrome {
            let mut frame = w.renderer.begin_frame_on(Layer::Chrome);
            frame.ui(&mut w.tab_ui);
            let outcome = frame.present();
            if matches!(outcome, FrameOutcome::Presented(_)) {
                w.chrome_drawn = Some(w.tab_ui.revision());
            }
            outcomes.push(outcome);
            w.painted[1] += 1;
        }
        let presented = outcomes
            .iter()
            .all(|o| matches!(o, FrameOutcome::Presented(_)));
        #[cfg(feature = "frame-stats")]
        self.stats.frame(started, presented);
        for outcome in &outcomes {
            if let FrameOutcome::Skipped(reason) = outcome {
                debug!("frame skipped: {reason:?}");
            }
        }
        // 画帧失败时兜底查一次设备丢失（万一哪个后端的 lost 回调没来）。
        if !presented {
            Self::check_gpu_of(w, &mut self.effects);
        }
        if presented {
            w.retry.succeeded();
        } else if outcomes.iter().any(|&o| needs_another_frame(o))
            // NeedsRedraw 有两种来源：字形还在 worker 里，或者 present 超时、surface 失效后重试
            // 仍然失败，渲染器对外不区分。前几次马上重试，之后退避（等 about_to_wait 按
            // retry.at 唤醒），免得一直失败时按刷新率空转；字形画好时 worker 会另外经
            // RenderWake 唤醒，所以退避不会拖慢字形出现。重试两层都画。
            && !w.gpu.lost()
            && w.retry.failed(Instant::now())
        {
            w.frame_wanted.set(true);
        }
        if ws.control_flash.is_some() {
            w.request_layers(Layers::of(Layer::Grid));
        }
    }

    /// 失败帧的定时重试到点了就清掉它并请求一帧。
    pub(super) fn redraw_if_due(&mut self) {
        let now = Instant::now();
        for w in self.windows.views_mut() {
            if w.retry.take_due(now) {
                w.frame_wanted.set(true);
            }
        }
    }

    /// 按需渲染：只有窗口可见时才请求重画（§1.3）。前端派发完效果取一次
    /// （[`Session::take_frames_wanted`]）。返回真的要了一帧没有。
    pub(super) fn redraw(&self, win: WindowId) -> bool {
        self.windows.view(win).is_some_and(View::request_frame)
    }

    /// 同 [`Session::redraw`]，只重画 `layer` 那一层（有 chrome 层时，kelp-render.md §7.8）：
    /// 只有 PTY 输出、光标和字的闪烁、滚动条消失（网格层）和 chrome 层的动画到点用它，别的
    /// 一律 `redraw`。chrome 层的内容变了（比如输出改了 tab 标题）paint_frame 自己会补画。
    pub(super) fn redraw_layer(&self, win: WindowId, layer: Layer) -> bool {
        self.windows
            .view(win)
            .is_some_and(|w| w.request_layers(Layers::of(layer)))
    }

    /// 这个窗口要画 `pane` 的新输出：拿住它的唤醒闸，等这一帧开画时再放（[`Session::render`]）。
    /// 闸放开之前 PTY 线程不再发 `Wakeup`。display link 那条路上，两次 vsync 之间主线程是空的，
    /// 在处理 `Wakeup` 时就放的话，PTY 线程每次持锁都能再唤醒一次，持续输出时每秒上万次
    /// （macos-shell.md §1.2.1）。
    pub(super) fn hold_wakeup(&mut self, win: WindowId, pane: PaneId, now: Instant) {
        if let Some(w) = self.windows.view_mut(win) {
            w.held_since.get_or_insert(now);
            w.held.push(pane);
        }
    }

    /// 放掉这个窗口拿着的唤醒闸，之后的新输出会再唤醒。
    ///
    /// pane 拿着闸被挪到别的窗口（`move_pane_to_tab`、`tab_move_to_window`、`graft_tab`）时还记在原窗口这里，
    /// 要等原窗口下一帧开画或者兜底（[`WAKEUP_HOLD_MAX`]）才放。这期间来的输出不再唤醒，新窗口
    /// 的帧也许已经画过了：放的时候给现在显示它的窗口再要一帧（ac7 复查）。
    pub(super) fn release_wakeups(&mut self, win: WindowId) {
        let Some(w) = self.windows.view_mut(win) else {
            return;
        };
        w.held_since = None;
        let mut moved = Vec::new();
        for id in std::mem::take(&mut w.held) {
            let Some(pane) = self.panes.get(id) else {
                continue;
            };
            if !pane.wakeup.reset() {
                continue;
            }
            // 拿着期间又有输出：没有再唤醒，frame-stats 在这里补记，按键才对得上这次输出
            // 之后画的帧。
            #[cfg(feature = "frame-stats")]
            self.stats.output(Instant::now());
            moved.push(id);
        }
        // 还在这个窗口里的，这一帧（或者兜底要的那一帧）就画；挪走了的，给它现在的窗口要帧。
        for id in moved {
            if let Some(shown) = self.shown_window(id)
                && shown != win
            {
                self.redraw(shown);
            }
        }
    }

    /// 活动 tab 里有这个 pane 的窗口（后台 tab 里的 pane 不算显示）。
    pub(super) fn shown_window(&self, pane: PaneId) -> Option<WindowId> {
        self.windows
            .iter()
            .find(|w| {
                w.tabs
                    .active()
                    .and_then(|tab| self.panes.tree(tab))
                    .is_some_and(|tree| tree.contains(pane))
            })
            .map(|w| w.id)
    }

    /// 所有窗口都重画（换主题、改配置这类全局的变化）。
    pub(super) fn redraw_all(&self) {
        for w in self.windows.views() {
            w.request_frame();
        }
    }

    /// GPU 设备丢了没有。第一次发现时记日志（原因只写日志），在窗口上挂一个不阻塞的提示，
    /// 之后不再画帧。终端照常运行。
    pub(super) fn check_gpu(&mut self) {
        for w in self.windows.views_mut() {
            Self::check_gpu_of(w, &mut self.effects);
        }
    }

    pub(super) fn check_gpu_of(w: &mut View, effects: &mut EffectQueue) {
        if let Some(reason) = w.gpu.observe(w.renderer.gpu_device_lost()) {
            Self::announce_gpu_loss(w, effects, &reason);
        }
    }

    /// 第一次发现设备丢失：记日志（原因只写日志），在窗口上挂一个不阻塞的提示。
    pub(super) fn announce_gpu_loss(w: &mut View, effects: &mut EffectQueue, reason: &str) {
        error!("GPU device lost, rendering stopped: {reason}");
        #[cfg(target_os = "macos")]
        effects.push_sheets(
            w.id,
            w.sheets.notice(NoticeSpec {
                kind: NoticeKind::GpuLost,
                title: crate::gpu_loss::TITLE.to_owned(),
                body: crate::gpu_loss::BODY.to_owned(),
            }),
        );
        #[cfg(not(target_os = "macos"))]
        let _ = (w, effects);
    }

    /// 窗口要不要退回不透明，由前端报的事实算：系统开了"减少透明度"或者窗口在原生全屏里
    /// （`set_titlebar` 的 `fullscreen`）时不透明。
    pub(super) fn sync_opacity(&mut self) {
        for win in self.windows.ids() {
            let Some(w) = self.windows.view(win) else {
                continue;
            };
            let opaque = self.reduce_transparency || w.titlebar.fullscreen;
            self.set_force_opaque(win, opaque);
        }
    }

    /// 修饰键变了。
    pub fn set_modifiers(&mut self, mods: kelp_core::Modifiers) {
        self.mods = mods;
    }

    /// 系统的明暗。变了而且主题跟随系统时换主题。
    pub fn set_system_appearance(&mut self, appearance: Appearance) {
        if appearance != self.system_appearance {
            self.system_appearance = appearance;
            self.follow_system_appearance();
        }
    }

    pub fn set_app_active(&mut self, active: bool) {
        self.app_active = active;
    }

    /// 透明背景要不要暂时退回不透明（kelp-render.md §7.6），由 [`Session::sync_opacity`] 算。没变时
    /// 什么也不做；变了就切换渲染器和窗口背景并重画。
    pub(super) fn set_force_opaque(&mut self, win: WindowId, on: bool) {
        let Some(w) = self.windows.view_mut(win) else {
            return;
        };
        if w.force_opaque != on {
            w.force_opaque = on;
            self.sync_background_opacity(win);
        }
    }

    /// 用户在不在拖窗口边缘改尺寸（kelp-render.md §5）。拖动期间网格两个方向都停在开始拖时的位置，
    /// 不然居中会让内容跟着拖动锯齿状地挪；结束时重新居中（[`Session::sync_grid_hold`]），要一帧。
    /// 没变时什么也不做。
    ///
    /// Swift 外壳在 viewWillStartLiveResize 和 viewDidEndLiveResize 里调（`kelp_window_live_resize`）。
    /// winit 没有这两个事件：前端在 Resized 里和每轮推一次 `NSView.inLiveResize`，拖动期间
    /// [`Session::tick`] 每隔 [`kelp_render::RESIZE_SYNC`] 醒一次，松手以后没有别的事件也能读到
    /// 拖动结束。进出全屏、缩放按钮这些不是拖动的改尺寸照旧居中。
    pub fn set_live_resize(&mut self, win: WindowId, active: bool) {
        if !self.is_window(win) {
            return;
        }
        let Some(w) = self
            .windows
            .view_mut(win)
            .filter(|w| w.live_resize != active)
        else {
            return;
        };
        w.live_resize = active;
        // 按住边缘还没动时也定一个：之后一次改尺寸都没有，松手也能读到（winit 没有结束事件）。
        w.live_resize_check = active.then(|| Instant::now() + kelp_render::RESIZE_SYNC);
        if self.sync_grid_hold(win) {
            self.redraw(win);
        }
    }

    /// 网格停不停、停哪个方向（kelp-render.md §5）：拖窗口边缘、分屏的分隔线、侧栏的分隔条期间，
    /// pane 的尺寸在连续变，居中会让内容锯齿状地挪，这时停住尺寸在变的方向（渲染器让网格留在开始
    /// 停时的位置，见 [`kelp_render::Renderer::set_grid_hold`]）：拖侧栏、左右分屏的竖线只有宽度在
    /// 变，停水平方向；上下分屏的横线停垂直方向；窗口边缘两个方向都停。都松手了再居中。拖动的开始
    /// 和结束散在好几处（按下、松手、关 tab、失焦……），所以不在每处切换，而是在 tick、画帧之前和
    /// `set_live_resize` 里看一次。返回 true 表示有方向刚放开、回到居中，调用方要一帧（画帧时不用）。
    pub(super) fn sync_grid_hold(&mut self, win: WindowId) -> bool {
        let Some(ws) = self.windows.get_mut(win) else {
            return false;
        };
        let split = ws.split_drag.map(|d| d.axis);
        let sidebar = ws.sidebar_drag.is_some();
        let Some(w) = ws.view.as_mut() else {
            return false;
        };
        let hold = [
            w.live_resize || sidebar || split == Some(Axis::LeftRight),
            w.live_resize || split == Some(Axis::TopBottom),
        ];
        if w.grid_hold == hold {
            return false;
        }
        let released = w.grid_hold.iter().zip(hold).any(|(&was, now)| was && !now);
        w.grid_hold = hold;
        w.renderer.set_grid_hold(hold);
        released
    }

    /// 把生效的背景不透明度（配置的值，暂时退回不透明时是 1）交给渲染器；变了就让窗口跟着切换
    /// opaque，并重画一帧。模糊跟着不透明度走，画帧时同步（[`Session::sync_backdrop`]）。
    ///
    /// 从透明回到不透明时晚一帧切（kelp-render.md §7.6）：屏上那一帧的默认背景是预乘过的半透明色，
    /// layer 的 opaque 随 CA 事务生效，可能比新的一帧先到，这时那一帧被当成不透明合成，暗一帧
    /// （【推断】，a5b 复查提出）。所以先让渲染器保持非 opaque（`see_through`）按不透明画一帧，下一帧
    /// 再切 layer、发窗口背景、撤模糊。变透明时没有这个问题，当场切。
    pub(super) fn sync_background_opacity(&mut self, win: WindowId) {
        let Some(w) = self.windows.view_mut(win) else {
            return;
        };
        let want = if w.force_opaque {
            1.0
        } else {
            self.config.window.background_opacity
        };
        let was_transparent = w.renderer.background_alpha() < 1.0;
        if was_transparent {
            // 先撑住非 opaque，回到 1 时 set_background_opacity 就不会当场切成 Opaque
            w.renderer.set_see_through(true);
        }
        // 渲染器把值量化到 1/255（0.999 算 1），按量化后的值比，才不会每次都重发
        let before = w.renderer.background_opacity();
        w.renderer.set_background_opacity(want);
        let changed = w.renderer.background_opacity() != before;
        if changed {
            if was_transparent && w.renderer.background_opacity() >= 1.0 {
                w.opaque_hold = OpaqueHold::Pending;
            } else {
                w.opaque_hold = OpaqueHold::Off;
                send_background(&mut self.effects, w);
            }
        }
        w.renderer.set_see_through(w.opaque_hold != OpaqueHold::Off);
        if changed {
            self.redraw(win);
        }
    }

    /// Metal 层下面的背景（[`WindowEffect::SetBackdrop`]），和上次发的不同时才发。只在画帧开头调，
    /// 别处改了相关状态只要求重画。模糊只在默认背景实际透明时开（渲染器不支持透明、全屏、"减少
    /// 透明度"时都不开）；背景刚回到不透明、layer 还没切的那一帧留着。
    pub(super) fn sync_backdrop(&mut self, win: WindowId) {
        let Some(w) = self.windows.view_mut(win) else {
            return;
        };
        // 背景回到不透明（[`Session::sync_background_opacity`]）：这一帧按不透明画，下一帧再切
        let mut again = false;
        match w.opaque_hold {
            OpaqueHold::Off => {}
            OpaqueHold::Pending => {
                w.opaque_hold = OpaqueHold::Drawn;
                again = true;
            }
            OpaqueHold::Drawn => {
                w.opaque_hold = OpaqueHold::Off;
                send_background(&mut self.effects, w);
            }
        }
        let holding = w.opaque_hold != OpaqueHold::Off;
        w.renderer.set_see_through(holding);
        let opaque = w.renderer.background_alpha() >= 1.0;
        let blur = self.config.window.background_blur && (!opaque || holding);
        if again {
            w.frame_wanted.set(true);
        }
        if w.backdrop != blur {
            w.backdrop = blur;
            self.effects
                .push_window(w.id, WindowEffect::SetBackdrop { blur });
        }
    }

    /// 标题栏几何。平时只记下来：窗口尺寸、scale 变化时的重排和每轮 [`Session::tick`] 里的
    /// `relayout_if_changed` 用它。第一次推来时（窗口刚显示）定下第一个网格，并提示启动时的
    /// 配置问题（sheet 要挂在已经显示的窗口上）。
    pub fn set_titlebar(&mut self, win: WindowId, metrics: TitlebarMetrics) {
        if !self.is_window(win) {
            return;
        }
        self.apply_titlebar(win, metrics);
        // 进出全屏：透明背景跟着切换。
        self.sync_opacity();
    }

    pub(super) fn apply_titlebar(&mut self, win: WindowId, metrics: TitlebarMetrics) {
        let corner = self.corner_items();
        let config = &self.config.window;
        let Some(ws) = self.windows.get_mut(win) else {
            return;
        };
        let sidebar = ws.sidebar;
        let Some(w) = ws.view.as_mut() else {
            return;
        };
        w.titlebar = metrics;
        if w.laid_out {
            return;
        }
        w.laid_out = true;
        w.chrome_input = chrome_input(&w.titlebar, w.scale, &w.renderer, config, sidebar, corner);
        w.chrome = chrome::layout(&w.chrome_input);
        // 走 update：前端先调了 start 的话，已经开出来的 pane 也会在下一次 tick 改到这个网格。
        let grid = w.sync_grid();
        info!(
            "window created, scale factor {}, grid {}x{}",
            w.scale, grid.cols, grid.rows
        );
        // 启动时的配置问题只在第一个窗口上提示一次。
        if !std::mem::replace(&mut self.startup_reported, true) {
            let missing_fonts = w.renderer.missing_fonts().to_vec();
            let report = ProblemReport {
                problems: std::mem::take(&mut self.config_problems),
                closing: Some(STARTUP_CLOSING),
                kind: ReportKind::Startup,
            };
            self.report_problems(report, missing_fonts);
        }
        #[cfg(target_os = "macos")]
        self.show_held_notices(win);
        // 第一个窗口的 tab 由 start 开；之后建的窗口在这里按 seed 开。
        if self.started {
            self.fill_new_window(win);
        }
    }
}

/// 这一帧之后要不要再画一帧（经 [`FrameRetry`] 决定马上画还是退避）。
/// - NeedsRedraw：字形还在 worker 里，或者 present 超时、surface 失效后重试仍失败；
/// - Skipped(Reconfigured | Timeout)：渲染器现在对外报成 NeedsRedraw，这里留着以防万一；
/// - Occluded：等 `Occluded(false)` 再画；SyncHeld：内核同步输出结束时会发 Damage。
pub(super) fn needs_another_frame(outcome: FrameOutcome) -> bool {
    matches!(
        outcome,
        FrameOutcome::NeedsRedraw(_)
            | FrameOutcome::Skipped(SkipReason::Reconfigured | SkipReason::Timeout)
    )
}

/// 给人看的 URI：去掉看不见的字符（bidi 控制符能把文字倒过来显示，零宽字符能藏东西），
/// 限制组合字符叠加，过长截断。
pub(super) fn display_uri(uri: &str, max_chars: usize) -> String {
    crate::sanitize::clean(uri, max_chars)
}

/// 给 [`crate::tab_slide::Groups`] 用的分组标识：各组一个（分组方式和组一起算），`ids` 里每个
/// tab 一个（它所在的组；上一帧以后新开的还没分到组，给 0）。不分组时都是空的。
fn slide_groups(w: &View, ids: &[TabId]) -> (Vec<u64>, Vec<u64>) {
    use std::hash::{BuildHasher, BuildHasherDefault, DefaultHasher};
    let Some((by, groups)) = w.groups.as_ref() else {
        return (Vec::new(), Vec::new());
    };
    let hasher = BuildHasherDefault::<DefaultHasher>::default();
    let group_ids: Vec<u64> = groups
        .iter()
        .map(|g| hasher.hash_one((by, &g.key)))
        .collect();
    let tab_groups = ids
        .iter()
        .map(|id| {
            groups
                .iter()
                .zip(&group_ids)
                .find(|(g, _)| g.tabs.contains(id))
                .map_or(0, |(_, &g)| g)
        })
        .collect();
    (group_ids, tab_groups)
}
