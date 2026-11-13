use super::*;

impl Session {
    /// 鼠标移动：在 tab 栏上就更新 tab 的悬停状态；在网格上就查格子下面的超链接。
    pub(super) fn hover(&mut self, win: WindowId, pos: (f64, f64)) {
        let Some(ws) = self.windows.get_mut(win) else {
            return;
        };
        ws.pointer = Some(pos);
        // 拖分屏的分隔线时只管拖，和侧栏分隔条一样。
        if let Some(drag) = ws.split_drag {
            self.drag_divider(win, drag, pos);
            return;
        }
        // 拖分隔条时只管拖：侧栏边缘跟着指针走，指针在哪里都不算悬停。
        if let (Some(drag), Some(w)) = (ws.sidebar_drag, &ws.view) {
            let (x, _) = Self::logical(w, pos);
            let input = &w.chrome_input;
            let next = drag.moved(input.width, x, chrome::sidebar_limit(input));
            let collapsing = drag.overshoot(input.width, x);
            self.set_sidebar(win, next);
            if let Some(ws) = self.windows.get_mut(win)
                && collapsing != ws.sidebar_collapsing
            {
                ws.sidebar_collapsing = collapsing;
                self.redraw(win);
            }
            return;
        }
        // 拖 tab 时只管拖：不更新悬停、不查链接。拖出了 tab 栏就改走系统的拖动会话；指针在
        // tab 栏两端时自动滚动。
        if let (Some((drag, _)), Some(w)) = (&mut ws.tab_drag, &mut ws.view) {
            let (x, y) = Self::logical(w, pos);
            if drag.moved(x, y) {
                w.tab_hover = None;
                self.sync_thumbnail();
                if !self.tear_tab(win) {
                    let at = self
                        .windows
                        .get(win)
                        .and_then(|ws| ws.dragged_tab())
                        .map(|_| (x, y));
                    self.edge_scroll(win, at, Instant::now());
                }
                self.redraw(win);
                return;
            }
        }
        // 按着 pane 顶边的控件：同上，只管它。
        if let Some(at) = self.windows.view(win).map(|w| Self::logical(w, pos))
            && self.pane_handle_moved(win, at)
        {
            return;
        }
        let remote = self.remote_under(win, pos);
        self.remote_hover(win, remote);
        if remote.is_some() {
            self.set_hover(win, None);
            if let Some(ws) = self.windows.get_mut(win) {
                ws.handle = None;
            }
            return;
        }
        let tab_hit = self.tab_bar_hit(win, pos);
        if let Some(w) = self.windows.view_mut(win)
            && w.tab_hover != tab_hit
        {
            w.tab_hover = tab_hit;
            self.redraw(win);
        }
        let in_bar = self.in_chrome(win, pos);
        let link = if in_bar {
            None
        } else {
            self.link_under(win, pos)
        };
        self.set_hover(win, link);
        self.update_handle(win, Some(pos));
        self.update_grip_cursor(win);
        let Some(ws) = self.windows.get_mut(win) else {
            return;
        };
        // 从滚动条热区直接移到 tab 栏、标题条、侧栏：悬停状态只在 grid_move 里更新，这里要
        // 清掉，否则滚动条一直是粗的。
        if in_bar && ws.scrollbar.drag.is_none() && std::mem::take(&mut ws.scrollbar.hover) {
            self.redraw(win);
        }
        // 正在拖选区时，指针跑到 tab 栏上也要跟着（往上自动滚动）。
        if !in_bar
            || self
                .windows
                .get(win)
                .is_some_and(|w| w.mouse.selecting() || w.scrollbar.drag.is_some())
        {
            self.grid_move(win, pos);
        }
    }

    /// 画过 Nerd Font 图标、却没有一个字体能显示它时，提示一次。渲染器在画的时候才知道，
    /// 没有回调，所以每轮事件之后查一下（只读一个标记）。
    pub(super) fn note_missing_nerd_font(&mut self) {
        if self.nerd_font_noted || !self.windows.views().any(|w| w.renderer.nerd_font_missing()) {
            return;
        }
        self.nerd_font_noted = true;
        warn!("config: {NERD_FONT_MISSING}");
        self.notice(
            NoticeKind::NerdFontMissing,
            SETTINGS_NOT_APPLIED,
            NERD_FONT_MISSING,
        );
    }

    /// 按现在的指针位置、tab 布局和各 tab 的状态设置原生 tooltip。每轮事件之后都调
    /// （见 `about_to_wait`），所以 tab 关闭、切换、布局变化、agent 退出之后不会残留。
    pub(super) fn update_tooltip(&mut self, win: WindowId) {
        let Some(ws) = self.windows.get(win) else {
            return;
        };
        let Some(w) = ws.view.as_ref() else {
            return;
        };
        let scale = w.scale;
        let pointer = ws
            .pointer
            .map(|(x, y)| ((x / scale) as f32, (y / scale) as f32));
        // 指针不在 tab 栏上（大多数时候）：不用算布局。动画期间这里每帧都会跑。侧栏折叠后
        // 开关在网格上方那一条里，也要算。
        let in_bar = pointer.is_some_and(|(x, y)| w.chrome.in_chrome(x, y));
        // pane 顶边的按钮（不在 tab 栏里）。
        let button = ws
            .handle
            .and_then(|(_, part)| crate::pane_handle::tooltip(part?, self.active_zoomed(win)));
        if !in_bar && button.is_none() && w.tooltip.is_none() {
            return;
        }
        let want = if in_bar {
            self.tab_bar_tooltip(ws, w, pointer)
        } else {
            button.map(str::to_owned)
        };
        if want == w.tooltip {
            return;
        }
        self.effects
            .push_window(w.id, WindowEffect::SetTooltip(want.clone()));
        if let Some(w) = self.windows.view_mut(win) {
            w.tooltip = want;
        }
    }

    /// 指针在 tab 栏上时的 tooltip：状态图标上的说明。
    fn tab_bar_tooltip(
        &self,
        ws: &WindowState,
        w: &View,
        pointer: Option<(f32, f32)>,
    ) -> Option<String> {
        let layout = ws.tab_layout(w);
        // 和 tab 栏画的同一份汇总（`tab_shown`），图标画出来是什么，tooltip 就说什么。
        let now = Instant::now();
        let tips: Vec<_> = ws
            .tabs
            .iter()
            .map(|id| {
                let shown = self.tab_shown(id, now);
                TabItem {
                    title: String::new(),
                    status: shown.status,
                    exited: shown.exited,
                    bypass: shown.bypass,
                    program: String::new(),
                }
                .tooltip(shown.detail.as_deref())
            })
            .collect();
        // 拖 tab、tab 在滑的时候右边那一格不换成 ×，也不出 tooltip（kelp-10 定）。
        let settling = ws.dragged_tab().is_some() || ws.tab_slide.moving();
        let tips: Vec<_> = tips.iter().map(Option::as_deref).collect();
        let restart = self.update.as_ref().map(UpdateInfo::tooltip);
        let share = (layout.share.w > 0.0)
            .then(|| self.share_tooltip())
            .flatten();
        let pointer = pointer.filter(|_| !settling);
        let corner = tabbar::CornerTips {
            restart: restart.as_deref(),
            share: share.as_deref(),
        };
        tabbar::tooltip_at(&layout, &tips, corner, pointer).map(str::to_owned)
    }

    /// 物理像素坐标换成逻辑 pt。
    pub(super) fn logical(w: &View, pos: (f64, f64)) -> (f32, f32) {
        ((pos.0 / w.scale) as f32, (pos.1 / w.scale) as f32)
    }

    /// 物理像素坐标是否落在网格以外、归外壳的区域（tab 栏、侧栏、竖排时的标题条）。
    pub(super) fn in_chrome(&self, win: WindowId, pos: (f64, f64)) -> bool {
        self.windows.view(win).is_some_and(|w| {
            let (x, y) = Self::logical(w, pos);
            w.chrome.in_chrome(x, y)
        })
    }

    /// 物理像素坐标落在 tab 栏的哪里。
    pub(super) fn tab_bar_hit(&self, win: WindowId, pos: (f64, f64)) -> Option<Hit> {
        let ws = self.windows.get(win)?;
        let w = ws.view.as_ref()?;
        let layout = ws.tab_layout(w);
        let (x, y) = Self::logical(w, pos);
        tabbar::hit(&layout, x, y)
    }

    /// 窗口尺寸、全屏状态或 scale 变了：重读标题栏几何，重算各区域，tab 栏要重建。
    pub(super) fn relayout(&mut self, win: WindowId) {
        let corner = self.corner_items();
        let Some(ws) = self.windows.get_mut(win) else {
            return;
        };
        if let Some(w) = ws.view.as_mut() {
            w.chrome_input = chrome_input(
                &w.titlebar,
                w.scale,
                &w.renderer,
                &self.config.window,
                ws.sidebar,
                corner,
            );
            w.chrome = chrome::layout(&w.chrome_input);
            w.resized_at = Instant::now();
            w.tab_bar = None;
            if w.chrome.sidebar.is_none() {
                self.sidebar_went_away(win);
            }
        }
    }

    /// 布局里没有侧栏了（tab 换到了上方）：侧栏的动画不要了，拖到一半的分隔条按取消处理
    /// （不收起，留下拖到的宽度）。不等下一帧画的时候、或者松手时才发现。
    pub(super) fn sidebar_went_away(&mut self, win: WindowId) {
        if let Some(w) = self.windows.get_mut(win) {
            w.sidebar_anim = None;
        }
        self.end_sidebar_drag(win, false);
    }

    /// 标题栏几何可能在没有 `Resized` 的时候变：进出全屏的动画结束、窗口刚显示出来。
    /// 每轮事件之后重读一次（几次 objc 调用），变了才重排、重算网格。
    pub(super) fn relayout_if_changed(&mut self, win: WindowId) {
        let corner = self.corner_items();
        let Some(ws) = self.windows.get_mut(win) else {
            return;
        };
        let Some(w) = ws.view.as_mut() else {
            return;
        };
        let input = chrome::settled_input(
            &w.chrome_input,
            chrome_input(
                &w.titlebar,
                w.scale,
                &w.renderer,
                &self.config.window,
                ws.sidebar,
                corner,
            ),
            w.resized_at.elapsed(),
        );
        w.chrome_input = input;
        // 字号和 tab 位置都会改最小尺寸，所以每次都算，变了才设。
        let min_size = min_window_size(w);
        if min_size != w.min_size {
            w.min_size = min_size;
            self.effects
                .push_window(w.id, WindowEffect::SetMinSize(min_size.0, min_size.1));
        }
        let chrome = chrome::layout(&input);
        if chrome == w.chrome {
            return;
        }
        let gone = chrome.sidebar.is_none();
        w.chrome = chrome;
        w.tab_bar = None;
        self.grid_changed(win);
        if gone {
            self.sidebar_went_away(win);
        }
    }

    /// 指针在 `pos`（物理像素）时要显示的顶边控件：哪个 pane 的，指针在它的哪一样上。看得到两个
    /// 以上 pane、或者 tab 放大着时才有；在拖选区、分隔线、滚动条，或者按着控件、拖着 pane 时没有
    /// （`pane_handle`）。按着按钮时照常算，松开时用它确认还在同一个按钮上。
    pub(super) fn handle_under(
        &self,
        win: WindowId,
        pos: (f64, f64),
    ) -> Option<(PaneId, Option<Part>)> {
        let ws = self.windows.get(win)?;
        let w = ws.view.as_ref()?;
        if !ws.mouse.idle()
            || ws.split_drag.is_some()
            || ws.scrollbar.drag.is_some()
            || ws.handle_press.is_some_and(|p| p.part == Part::Grip)
        {
            return None;
        }
        let (x, y) = Self::logical(w, pos);
        if w.chrome.in_chrome(x, y) {
            return None;
        }
        let zoomed = self.active_zoomed(win);
        let layout = self.active_layout(win);
        if layout.panes.len() < 2 && !zoomed {
            return None;
        }
        layout
            .panes
            .iter()
            .find(|&&(_, rect)| crate::pane_handle::shows(rect, x, y))
            .map(|&(id, rect)| (id, crate::pane_handle::hit(rect, zoomed, x, y)))
    }

    /// 放大着常驻的还原那一格（`pane_handle`）要不要画：放大着，而且没在拖东西（拖选区、拖滚动条、
    /// 系统拖动会话）。只是按着鼠标不算，不然点一下终端它就闪一下。
    pub(super) fn zoom_badge(&self, win: WindowId) -> bool {
        self.active_zoomed(win)
            && self.system_drag.is_none()
            && self
                .windows
                .get(win)
                .is_some_and(|ws| !ws.mouse.selecting() && ws.scrollbar.drag.is_none())
    }

    /// 活动 tab 放大着。
    pub(super) fn active_zoomed(&self, win: WindowId) -> bool {
        self.active_tab(win)
            .and_then(|tab| self.panes.tree(tab))
            .is_some_and(PaneTree::zoomed)
    }

    /// 指针移动、离开后更新抓手，变了就重画。`pos` 为 None：指针离开了 view。
    pub(super) fn update_handle(&mut self, win: WindowId, pos: Option<(f64, f64)>) {
        let want = pos.and_then(|pos| self.handle_under(win, pos));
        if let Some(ws) = self.windows.get_mut(win)
            && ws.handle != want
        {
            ws.handle = want;
            self.redraw(win);
        }
    }

    /// 每帧画之前按指针现在的位置重算抓手和指针形状：布局变了（放大、关 pane、分屏、调分隔线、
    /// 切 tab、窗口变大小）而指针没动时，不画过期的抓手，分隔线的箭头也跟着出现或消失。前端会
    /// 丢掉位置没变的移动（kelp-ffi `move_pointer`），等不到指针再动。这一帧本来就要画，不另要
    /// 帧；形状没变时 `update_grip_cursor` 不发效果。
    pub(super) fn refresh_handle(&mut self, win: WindowId) {
        let pos = self.windows.get(win).and_then(|w| w.pointer);
        let want = pos.and_then(|pos| self.handle_under(win, pos));
        if let Some(ws) = self.windows.get_mut(win) {
            ws.handle = want;
        }
        // 只在抓手变了时才重算会漏掉分隔线：抓手一直是 None，分隔线却移到了指针下面。
        self.update_grip_cursor(win);
    }

    /// 在 pane 顶边的控件上按下左键：记下按下（[`HandlePress`]）。抓手拖过阈值发 BEGIN_PANE_DRAG，
    /// 按钮在松开时算点。不开始选区、不报给程序、不切焦点，打断连击计数。Ctrl+点击是右键，不算。
    /// 按指针现在的位置重新算，不信缓存的 `handle`：指针没动时布局也可能变了（放大、关掉旁边的
    /// pane、用键盘调分隔线）。
    pub(super) fn handle_press(&mut self, win: WindowId) -> bool {
        if self.mods.contains(kelp_core::Modifiers::CTRL) {
            return false;
        }
        let pos = self.windows.get(win).and_then(|w| w.pointer);
        let Some((pane, Some(part))) = pos.and_then(|pos| self.handle_under(win, pos)) else {
            return false;
        };
        let Some(ws) = self.windows.get_mut(win) else {
            return false;
        };
        let Some(at) = ws
            .view
            .as_ref()
            .zip(pos)
            .map(|(w, pos)| Self::logical(w, pos))
        else {
            return false;
        };
        ws.tab_presses.interrupt();
        ws.divider_presses.interrupt();
        ws.clicks = Default::default();
        self.press_pane_handle(win, pane, part, at);
        true
    }

    /// 在 tab 栏的拖动区（不在 tab、×、+ 上）按下左键：单击拖动窗口，双击按系统设置缩放或
    /// 最小化（kelp-shell.md §2.4）。winit 在 mouseDown 里同步分发事件，这时 AppKit 的
    /// 当前事件就是这次按下。Ctrl+点击在 macOS 上等于右键，由平台层判断后不拖。
    ///
    /// 开始拖动后，这次按下的 mouseUp 可能被系统吃掉，所以这里不记任何要等松开才清的状态
    /// （`pressed_close` 之类），以后加按下时的状态也要遵守这一条。
    pub(super) fn titlebar_press(&mut self, win: WindowId, pos: (f64, f64)) {
        let Some(w) = self.windows.view(win) else {
            return;
        };
        let (x, y) = Self::logical(w, pos);
        if w.chrome.in_drag(x, y) {
            self.effects.push_window(w.id, WindowEffect::TitlebarPress);
        }
    }

    /// 滚轮和触控板：换成行数交给活动 pane（发给程序、方向键或滚视口，见 `Pane::wheel`）。
    /// 惯性滚动（Momentum）照常处理；视口到顶或到底以后 `Pane::wheel` 不再要求重画。
    ///
    /// 分屏时给指针下的 pane，不一定是焦点 pane（和 macOS 的滚动视图一样）。指针还没动过
    /// （刚启动、刚切回窗口）或者在分隔线上时给焦点 pane，当作在它中间，不丢掉这一下。
    pub(super) fn wheel(&mut self, win: WindowId, delta: crate::mouse::ScrollDelta) {
        let pointer = self.windows.get(win).and_then(|w| w.pointer);
        if let Some(pos) = pointer
            && self.in_chrome(win, pos)
        {
            self.tab_wheel(win, pos, delta);
            return;
        }
        let (g, pos) = match pointer.and_then(|pos| Some((self.pane_geom_at(win, pos)?, pos))) {
            Some(under) => under,
            None => {
                let Some(g) = self
                    .active_pane_id(win)
                    .and_then(|id| self.pane_geom(win, id))
                else {
                    return;
                };
                (g, grid_center_px(g.origin, g.cell, g.grid))
            }
        };
        let shift = self.mods.contains(kelp_core::Modifiers::SHIFT);
        let Some(ws) = self.windows.get_mut(win) else {
            return;
        };
        let lines = crate::mouse::wheel_lines(
            crate::mouse::vertical(delta, shift),
            f64::from(g.cell.1),
            &mut ws.pixel_scroll,
        );
        let (point, pixel) = cell_clamped(pos, g.origin, g.cell, g.grid);
        let mods = self.mods;
        if self
            .panes
            .get(g.id)
            .is_some_and(|pane| pane.wheel(lines, point, pixel, mods))
        {
            self.redraw(win);
            // 拖选时指针在别的 pane 上，滚的是那个 pane，选区所在的活动 pane 没动。
            if self.active_pane_id(win) == Some(g.id) {
                self.follow_scroll(win);
            }
        }
    }

    /// 活动 tab、tab 数或窗口布局变了：平移到露出活动 tab，记下来，之后滚轮从这里接着滚。
    /// 窗口变大时平移量也跟着夹到新的上限。
    pub(super) fn sync_tab_scroll(&mut self, win: WindowId) {
        let Some(ws) = self.windows.get_mut(win) else {
            return;
        };
        let (count, active) = (ws.tabs.len(), ws.tabs.active_index());
        let tabs = &ws.tabs;
        let Some(w) = ws.view.as_mut() else {
            return;
        };
        if !revealed(w, tabs) {
            w.tab_scroll = tab_scroll(w, tabs);
            w.tab_revealed = Some((active, count, w.chrome.clone()));
        }
    }

    /// 滚轮在 tab 栏（或侧栏）上：滚 tab 列表。竖直和水平的滚动都算，取大的那个（触控板
    /// 横着划也能翻竖排的列表）。
    /// 标题条上的滚动不处理。
    pub(super) fn tab_wheel(
        &mut self,
        win: WindowId,
        pos: (f64, f64),
        delta: crate::mouse::ScrollDelta,
    ) {
        self.sync_tab_scroll(win);
        let Some(ws) = self.windows.get_mut(win) else {
            return;
        };
        let count = ws.tabs.len();
        let tabs = &ws.tabs;
        let Some(w) = ws.view.as_mut() else {
            return;
        };
        let (x, y) = Self::logical(w, pos);
        if !chrome::contains(w.chrome.tab_strip, x, y) {
            return;
        }
        let (dx, dy) = match delta {
            crate::mouse::ScrollDelta::Lines { x, y } => {
                (x * tabbar::ROW_HEIGHT, y * tabbar::ROW_HEIGHT)
            }
            crate::mouse::ScrollDelta::Pixels { x, y } => {
                ((x / w.scale) as f32, (y / w.scale) as f32)
            }
        };
        // winit 的正数是内容往下（往右）走，也就是往前翻。
        let amount = if dx.abs() > dy.abs() { dx } else { dy };
        let rows = sidebar_rows(w, tabs);
        let scroll = tabbar::scrolled_rows(
            &w.chrome,
            rows.as_deref(),
            &w.group_labels,
            count,
            tab_scroll(w, tabs),
            -amount,
        );
        if scroll == w.tab_scroll {
            return;
        }
        w.tab_scroll = scroll;
        // 指针下面换了一个 tab。
        w.tab_hover = None;
        self.hover(win, pos);
        self.redraw(win);
    }

    /// 指针所在格子上现在的超链接，和它在哪个 pane 里（分屏时不一定是焦点 pane）。每次都重新
    /// 问内核，不用缓存：内容可能已经滚动了。
    pub(super) fn link_under(
        &self,
        win: WindowId,
        pos: (f64, f64),
    ) -> Option<(PaneId, HoveredLink)> {
        let g = self.pane_geom_at(win, pos)?;
        let point = cell_at(pos, g.origin, g.cell, g.grid)?;
        Some((g.id, self.panes.get(g.id)?.link_at(point)?))
    }

    /// 画完一帧以后，这个窗口里有悬停着的链接，就按指针现在的位置重新查一次：指针没动、内容变了
    /// （输出盖掉了、滚走了）时，下划线和状态栏不留着旧的链接。没有悬停的链接时不查，平常的帧
    /// 不多锁内核。认出来的链接这时已经按这一帧的快照更新过。拖动时 [`Session::hover`] 不查
    /// 链接，这里也不查。
    pub(super) fn recheck_hover(&mut self, win: WindowId) {
        let Some(ws) = self.windows.get(win) else {
            return;
        };
        let (Some(pos), Some(w)) = (ws.pointer, &ws.view) else {
            return;
        };
        // 拖分隔线、侧栏分隔条、tab，按着 pane 顶边的控件：[`Session::hover`] 这时不查链接，
        // 这里也不查。
        if ws.split_drag.is_some()
            || ws.sidebar_drag.is_some()
            || ws.tab_drag.is_some()
            || ws.handle_press.is_some()
        {
            return;
        }
        // 只跟着已有的悬停走（清掉或者换成指针下面的另一个），不新开一个：悬停只由指针移动开始
        // （[`Session::hover`]）。指针停在网格上、输出不断滚过时，链接一经过指针就变手形、每帧都
        // 锁一次内核，所以没有悬停的链接时不查。
        let hovering = w
            .split_layout
            .panes
            .iter()
            .any(|&(id, _)| self.panes.get(id).is_some_and(|p| p.hovered_link.is_some()));
        if !hovering {
            return;
        }
        let link = if self.in_chrome(win, pos) {
            None
        } else {
            self.link_under(win, pos)
        };
        self.set_hover(win, link);
    }

    /// 悬停的链接记在它所在的 pane 上，别的 pane 的清掉（指针从一个 pane 挪到另一个，或者到了
    /// 别的窗口）。
    pub(super) fn set_hover(&mut self, win: WindowId, link: Option<(PaneId, HoveredLink)>) {
        let mut changed = false;
        for (id, pane) in self.panes.iter_mut() {
            let want = link.as_ref().filter(|(at, _)| *at == id).map(|(_, l)| l);
            if pane.hovered_link.as_ref().map(HoveredLink::key) == want.map(HoveredLink::key) {
                continue;
            }
            // 两种链接的下划线分开画，换成一种时另一种清掉。
            let (osc8, detected) = match want {
                Some(HoveredLink::Osc8(l)) => (Some(l.id), None),
                Some(HoveredLink::Detected(l)) => (None, Some(l.id)),
                None => (None, None),
            };
            pane.view.set_hovered_link(osc8);
            pane.view.set_hovered_url(detected);
            // 相对路径这时接上目录：状态栏显示的就是之后打开的。
            pane.hovered_link = want.cloned().map(|l| pane.with_base(l));
            changed = true;
        }
        if !changed {
            return;
        }
        let shape = if link.is_some() {
            CursorShape::Pointer
        } else {
            CursorShape::Default
        };
        // 在分隔条、分隔线上时拖动的箭头优先（`update_grip_cursor`）。
        if let Some(ws) = self.windows.get(win)
            && ws.view.is_some()
            && ws.grip_cursor.is_none()
        {
            self.effects
                .push_window(win, WindowEffect::SetCursor(shape));
        }
        self.redraw(win);
    }

    /// tab 栏上：选中、关闭或新建 tab。网格上：Cmd+点击（其他平台 Ctrl+点击）打开悬停的链接，
    /// 不带修饰键的点击留给以后的选区和鼠标上报。
    pub(super) fn click(&mut self, win: WindowId, click_count: Option<u8>) {
        let double_click = self.double_click;
        let Some(ws) = self.windows.get_mut(win) else {
            return;
        };
        // 上一次只切焦点的按下要是没等到松开（mouseUp 被系统吃掉），标记不能留到这一下。
        ws.focus_click = false;
        let Some(pos) = ws.pointer else { return };
        let in_chrome = self.in_chrome(win, pos);
        let hit = if in_chrome {
            self.tab_bar_hit(win, pos)
        } else {
            None
        };
        let Some(ws) = self.windows.get_mut(win) else {
            return;
        };
        // 点在 tab 以外（终端、tab 栏空白、×、+）就不算连击：A、终端、A 不是双击 A。
        if !matches!(hit, Some(Hit::Tab(_))) {
            ws.tab_presses.interrupt();
        }
        if in_chrome {
            ws.divider_presses.interrupt();
            // macOS 的惯例：Ctrl+点击等于右键。
            if self.mods.contains(kelp_core::Modifiers::CTRL) && self.chrome_context_menu(win, pos)
            {
                if let Some(ws) = self.windows.get_mut(win) {
                    ws.tab_presses.interrupt();
                }
                return;
            }
            match hit {
                Some(Hit::Tab(i)) => {
                    let Some(ws) = self.windows.get_mut(win) else {
                        return;
                    };
                    let id = ws.tabs.get(i);
                    let double =
                        id.is_some_and(|id| ws.tab_presses.press(id, Instant::now(), double_click));
                    self.switch_tab(win, |tabs| {
                        tabs.select_index(i);
                    });
                    if double {
                        if let Some(id) = id {
                            self.begin_rename(id);
                        }
                        // 第二下是改名，不是拖动。第一下的松开没送到时，它按下记的拖动还在，接着
                        // 一动就会被当成拖动。
                        self.cancel_tab_drag(win);
                        return;
                    }
                    // 按下就切换；同时记下来，移动过了阈值就是拖动排序。
                    if let Some(ws) = self.windows.get_mut(win)
                        && let Some(w) = ws.view.as_ref()
                        && let Some(id) = ws.tabs.get(i)
                    {
                        let layout = ws.tab_layout(w);
                        let (x, y) = Self::logical(w, pos);
                        ws.tab_drag = Some((TabDrag::press(&layout, i, x, y), id));
                        // 上一次拖动的缩略图不用了。
                        if let Some(w) = ws.view.as_mut() {
                            w.morph_image = None;
                        }
                    }
                }
                // 关闭在松开时才执行（见 `release_click`），按下只记下是哪个 ×。
                Some(Hit::Close(i)) => {
                    if let Some(ws) = self.windows.get_mut(win) {
                        ws.pressed_close = ws.tabs.get(i);
                    }
                }
                Some(Hit::Plus) => self.open_tab(win),
                Some(Hit::GroupMenu) => self.open_group_menu(win),
                Some(Hit::Corner(CornerItem::Restart)) => self.restart_requested(Some(win)),
                Some(Hit::Corner(CornerItem::Share)) => self.share_icon_pressed(),
                Some(Hit::Header(g)) => self.toggle_group(win, g),
                Some(Hit::SidebarToggle) => {
                    self.toggle_sidebar(win);
                    if let Some(ws) = self.windows.get_mut(win) {
                        ws.sidebar_toggled_at = Some(Instant::now());
                    }
                }
                Some(Hit::Grip) => {
                    let Some(ws) = self.windows.get_mut(win) else {
                        return;
                    };
                    // 侧栏还在滑（展开快结束时就按住了分隔条）：停在终点，拖动从那里开始。
                    ws.sidebar_anim = None;
                    if let Some(w) = ws.view.as_ref() {
                        let (x, _) = Self::logical(w, pos);
                        ws.sidebar_drag =
                            SidebarDrag::press(ws.sidebar, &w.chrome, w.chrome_input.width, x);
                        self.redraw(win);
                    }
                }
                // 刚点过侧栏开关、还在双击间隔里：是双击的第二下，开关已经挪走了，什么也不做。
                // 前端给了连击次数而且是单击（比如点完开关马上拖窗口），照常交给标题栏。没给
                // （None，别的平台）只能按间隔判断。
                None if self
                    .windows
                    .get_mut(win)
                    .and_then(|w| w.sidebar_toggled_at.take())
                    .is_some_and(|at| at.elapsed() < double_click)
                    && click_count.is_none_or(|n| n >= 2) => {}
                None => self.titlebar_press(win, pos),
            }
            return;
        }
        // 抓手的命中区伸进分隔线里，先看抓手。
        if self.handle_press(win) {
            return;
        }
        if self.split_press(win, kelp_core::MouseButton::Left, click_count) {
            return;
        }
        let wanted = self.mods.contains(if cfg!(target_os = "macos") {
            kelp_core::Modifiers::SUPER
        } else {
            kelp_core::Modifiers::CTRL
        });
        if !wanted {
            self.grid_press(win, kelp_core::MouseButton::Left, click_count);
            return;
        }
        // 按点击这一刻指针下的内容来，不用悬停时缓存的链接：之后内容可能滚动过了。
        let link = self.link_under(win, pos);
        self.set_hover(win, link.clone());
        if let Some((id, link)) = link
            && let Some(pane) = self.panes.get(id)
        {
            let link = pane.with_base(link);
            self.open_hovered(win, &link);
        }
    }

    /// 网格上按下，先看分屏：按在分隔线上，左键开始拖（双击等分这一处），别的键什么也不做；
    /// 按在别的 pane 上先把焦点切过去，左键这一下到此为止（和 Ghostty 一样，不交给程序、不
    /// 开始选区，松开也吞掉），右键、中键照常交给它。返回 true 表示这次按下到此为止。
    pub(super) fn split_press(
        &mut self,
        win: WindowId,
        button: kelp_core::MouseButton,
        click_count: Option<u8>,
    ) -> bool {
        let Some(pos) = self.windows.get(win).and_then(|w| w.pointer) else {
            return false;
        };
        let left = button == kelp_core::MouseButton::Left;
        if let Some(divider) = self.divider_under(win, pos) {
            let Some(tab) = self.active_tab(win).filter(|_| left) else {
                return true;
            };
            let double_click = self.double_click;
            let Some(ws) = self.windows.get_mut(win) else {
                return true;
            };
            // 前端给的连击次数跨目标累加（点了 pane 再点线也是 2），所以总要自己确认是同一条线。
            let same_divider = ws
                .divider_presses
                .press(divider.id, Instant::now(), double_click);
            let double =
                same_divider && click_count.is_none_or(|n| crate::mouse::wrap_click_count(n) == 2);
            if double {
                self.with_active_tree(win, |tree, p| tree.equalize_at(divider.id, p));
            } else {
                ws.split_drag = Some(SplitDrag {
                    tab,
                    divider: divider.id,
                    axis: divider.axis,
                });
                self.update_grip_cursor(win);
            }
            return true;
        }
        if let Some(ws) = self.windows.get_mut(win) {
            ws.divider_presses.interrupt();
        }
        let Some(id) = self.pane_under(win, pos) else {
            return false;
        };
        if Some(id) == self.active_pane_id(win) {
            return false;
        }
        self.with_active_tree(win, |tree, _| {
            tree.focus(id);
        });
        if let Some(ws) = self.windows.get_mut(win) {
            ws.focus_click = left;
        }
        left
    }

    /// 拖着分隔线移动：分隔线跟着指针走（受最小尺寸限制）。pane 的 resize 合并到这一轮事件
    /// 结束时（`tick` 里的 `apply_pending_grid`），和侧栏拖宽度一样。
    pub(super) fn drag_divider(&mut self, win: WindowId, drag: SplitDrag, pos: (f64, f64)) {
        let Some(w) = self.windows.view(win) else {
            return;
        };
        let (x, y) = Self::logical(w, pos);
        let at = match drag.axis {
            Axis::LeftRight => x,
            Axis::TopBottom => y,
        };
        let params = layout_params(w);
        let Some(tree) = self.panes.tree_mut(drag.tab) else {
            return;
        };
        if tree.drag(drag.divider, at, &params) {
            // 拖动过的这一下不算双击的第一下：拖完马上再点一下不该等分。
            if let Some(ws) = self.windows.get_mut(win) {
                ws.divider_presses.interrupt();
            }
            self.panes_relaid(win);
        }
    }

    /// 松开分隔线（或者手势被打断）。
    pub(super) fn end_split_drag(&mut self, win: WindowId) {
        if self
            .windows
            .get_mut(win)
            .is_some_and(|w| w.split_drag.take().is_some())
        {
            self.update_grip_cursor(win);
        }
    }

    /// `win` 的活动 tab 现在的布局（逻辑 pt）。鼠标事件按树当场算，不用上一帧画的那份：树改了、
    /// 还没画帧时也对。
    pub(super) fn active_layout(&self, win: WindowId) -> Layout {
        let mut layout = Layout::default();
        if let Some(w) = self.windows.view(win)
            && let Some(tree) = self.active_tab(win).and_then(|tab| self.panes.tree(tab))
        {
            tree.layout(&layout_params(w), &mut layout);
        }
        layout
    }

    /// 物理像素坐标下活动 tab 的哪个 pane。落在分隔线上、网格外时是 None。
    pub(super) fn pane_under(&self, win: WindowId, pos: (f64, f64)) -> Option<PaneId> {
        self.pane_geom_at(win, pos).map(|g| g.id)
    }

    pub(super) fn pane_geom_at(&self, win: WindowId, pos: (f64, f64)) -> Option<PaneGeom> {
        let w = self.windows.view(win)?;
        let (x, y) = Self::logical(w, pos);
        let layout = self.active_layout(win);
        let id = layout.pane_at(x, y)?;
        let pane = &self.panes.get(id)?.view;
        Some(PaneGeom::new(w, pane, id, layout.rect_of(id)?))
    }

    /// 活动 tab 里 `id` 的几何；不在活动 tab 里（或者放大时被藏起来）时是 None。
    pub(super) fn pane_geom(&self, win: WindowId, id: PaneId) -> Option<PaneGeom> {
        let w = self.windows.view(win)?;
        let pane = &self.panes.get(id)?.view;
        Some(PaneGeom::new(
            w,
            pane,
            id,
            self.active_layout(win).rect_of(id)?,
        ))
    }

    /// 物理像素坐标下可以拖的分隔线（比画出来的线宽，见 `pane_tree::DIVIDER_HIT`）。
    pub(super) fn divider_under(&self, win: WindowId, pos: (f64, f64)) -> Option<Divider> {
        let w = self.windows.view(win)?;
        let (x, y) = Self::logical(w, pos);
        if w.chrome.in_chrome(x, y) {
            return None;
        }
        self.active_layout(win).divider_at(x, y).copied()
    }
}

/// 上次露出活动 tab 之后，活动 tab、tab 数和布局都没变。侧栏的行变了（换组、收起、展开）不算：
/// 滚动位置不动，不为了跟着活动 tab 滚（sidebar-groups.md §5）。
pub(super) fn revealed(w: &View, tabs: &TabList) -> bool {
    matches!(&w.tab_revealed, Some((a, c, chrome))
        if (*a, *c) == (tabs.active_index(), tabs.len()) && *chrome == w.chrome)
}

/// 窗口的最小尺寸：网格至少 [`chrome::MIN_GRID_COLUMNS`] 列、[`chrome::MIN_GRID_ROWS`] 行，
/// 跟着现在的字号走。
pub(super) fn min_window_size(w: &View) -> (f32, f32) {
    let scale = w.scale as f32;
    let cell_h = f32::from(w.renderer.cell_metrics().cell_h) / scale;
    let padding = kelp_render::DEFAULT_PADDING;
    let grid_h = chrome::MIN_GRID_ROWS * cell_h + 2.0 * padding;
    chrome::min_size(&w.chrome_input, grid_h)
}

/// 窗口内的物理像素坐标 → 视口里的格子。`origin` 是第一个格子的左上角。落在留白、
/// tab 栏或网格外面时返回 `None`。
pub(super) fn cell_at(
    pos: (f64, f64),
    origin: (u32, u32),
    cell: (u16, u16),
    grid: GridSize,
) -> Option<ViewPoint> {
    let x = pos.0 - f64::from(origin.0);
    let y = pos.1 - f64::from(origin.1);
    if x < 0.0 || y < 0.0 || cell.0 == 0 || cell.1 == 0 {
        return None;
    }
    let col = (x / f64::from(cell.0)) as u32;
    let row = (y / f64::from(cell.1)) as u32;
    (col < u32::from(grid.cols) && row < u32::from(grid.rows)).then_some(ViewPoint {
        row: row as u16,
        col: col as u16,
    })
}

/// 网格中心的物理像素坐标（窗口坐标）：没有指针位置时的滚轮事件当作发生在这里。
pub(super) fn grid_center_px(origin: (u32, u32), cell: (u16, u16), grid: GridSize) -> (f64, f64) {
    (
        f64::from(origin.0) + f64::from(cell.0) * f64::from(grid.cols) / 2.0,
        f64::from(origin.1) + f64::from(cell.1) * f64::from(grid.rows) / 2.0,
    )
}
