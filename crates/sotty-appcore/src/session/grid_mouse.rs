use super::*;

impl Session {
    /// 指针所在的格子（贴到网格里）、相对网格原点的物理像素、指针相对网格顶边的像素和网格高度。
    ///
    /// 按焦点 pane 算：网格上的手势都在焦点 pane 里（按在别的 pane 上先切焦点，见
    /// `split_press`），拖到它外面时贴到它的边上，所以选区不会跨 pane，自动滚动也按它的上下边。
    pub(super) fn grid_point(
        &self,
        win: WindowId,
        pos: (f64, f64),
    ) -> Option<(ViewPoint, (u32, u32), f64, f64)> {
        let g = self.pane_geom(win, self.active_pane_id(win)?)?;
        let (point, pixel) = cell_clamped(pos, g.origin, g.cell, g.grid);
        let y = pos.1 - f64::from(g.origin.1);
        let height = f64::from(g.grid.rows) * f64::from(g.cell.1);
        Some((point, pixel, y, height))
    }

    /// 网格上按下鼠标键：交给 `mouse::Pointer` 决定是上报给程序还是选区。
    pub(super) fn grid_press(
        &mut self,
        win: WindowId,
        button: sotty_core::MouseButton,
        click_count: Option<u8>,
    ) {
        let Some(pos) = self.windows.get(win).and_then(|w| w.pointer) else {
            return;
        };
        if self.in_chrome(win, pos) {
            if button == sotty_core::MouseButton::Right {
                self.chrome_context_menu(win, pos);
            }
            return;
        }
        // 左键在 `click` 里已经看过分隔线和别的 pane。
        if button != sotty_core::MouseButton::Left && self.split_press(win, button, click_count) {
            return;
        }
        if button == sotty_core::MouseButton::Left && self.scrollbar_press(win, pos) {
            return;
        }
        let Some((point, pixel, _, _)) = self.grid_point(win, pos) else {
            return;
        };
        let Some(pane) = self.active_pane(win) else {
            return;
        };
        // 有没有选区现问内核，不看上一帧的快照：单击的 Arm 清掉了旧选区、下一帧还没画出来时，
        // 快照里还留着它，这时 Shift+点击会发 Update，让还没生效的起点生效。
        let (modes, has_selection) = {
            let core = pane.core().lock();
            (core.modes(), core.has_selection())
        };
        let mods = self.mods;
        // 右键（Ctrl+左键）不进 Pointer：不清选区，菜单里的 Copy 才有东西可复制。
        if crate::mouse::context_click(button, &modes, mods) == Some(crate::mouse::RightClick::Menu)
            && self.grid_context_menu(win, pos, has_selection)
        {
            return;
        }
        let double_click = self.double_click;
        let Some(ws) = self.windows.get_mut(win) else {
            return;
        };
        // 左键都算进连击，和 NSEvent.clickCount 一样，不管这一下是发给程序还是选区。前端给了
        // 次数（macOS 上的 NSEvent.clickCount）就用它，折成 1、2、3 循环；没给就按格子自己数。
        let clicks = match (button, click_count) {
            (sotty_core::MouseButton::Left, Some(n)) => crate::mouse::wrap_click_count(n),
            (sotty_core::MouseButton::Left, None) => {
                ws.clicks.press(point, Instant::now(), double_click)
            }
            _ => 1,
        };
        let outs = ws
            .mouse
            .press(button, point, mods, &modes, has_selection, clicks);
        self.apply_mouse(win, &outs, point, pixel);
    }

    /// 网格上松开鼠标键。打开了 `[selection] copy_on_select` 时，松开的是拖选区（包括双击、三击、
    /// Shift 点击扩展，程序开着鼠标上报时按住 Shift 拖的）就复制，走 ⌘C 那条路；没有选区时什么
    /// 也不做。拖的途中不复制。
    pub(super) fn grid_release(&mut self, win: WindowId, button: sotty_core::MouseButton) {
        let Some(ws) = self.windows.get_mut(win) else {
            return;
        };
        if button == sotty_core::MouseButton::Left && std::mem::take(&mut ws.focus_click) {
            return;
        }
        if ws.scrollbar.drag.take().is_some() {
            self.redraw(win);
            return;
        }
        let selected = button == sotty_core::MouseButton::Left && ws.mouse.selecting();
        let outs = ws.mouse.release(button);
        ws.autoscroll_at = None;
        let pointer = ws.pointer;
        // 先 CursorLeft 再松开时没有指针位置：报在最后按下或移动到的格子上。
        let at = match pointer.and_then(|pos| self.grid_point(win, pos)) {
            Some((point, pixel, _, _)) => Some((point, pixel)),
            None => self
                .active_pane_id(win)
                .and_then(|id| self.last_mouse_cell(win, id)),
        };
        if let Some((point, pixel)) = at {
            self.apply_mouse(win, &outs, point, pixel);
        }
        if selected && self.config.selection.copy_on_select {
            self.copy_selection(win);
        }
    }

    /// 焦点 pane 的矩形（逻辑 pt）、指针的逻辑坐标、视口和行数：滚动条要的输入。滚动条只画在
    /// 焦点 pane 上。
    ///
    /// 右边缘这时不归滚动条时（见 `scrollbar::claims`：程序开着鼠标上报，滚动条又不是因为
    /// 刚滚动过而显示着）返回 None。
    pub(super) fn scrollbar_input(
        &self,
        win: WindowId,
        pos: (f64, f64),
    ) -> Option<(Rect, (f32, f32), sotty_core::Viewport, u16)> {
        let ws = self.windows.get(win)?;
        let w = ws.view.as_ref()?;
        let pane = self.active_pane(win)?;
        // 用上一帧的模式，不为每次鼠标移动锁一次内核。
        let reporting = pane.modes.mouse != sotty_core::MouseTracking::Off;
        if !crate::scrollbar::claims(reporting, ws.scrollbar.scrolling(Instant::now())) {
            return None;
        }
        let rect = self.pane_geom(win, self.active_pane_id(win)?)?.rect;
        Some((
            rect,
            Self::logical(w, pos),
            pane.snapshot().viewport,
            pane.snapshot().rows_count,
        ))
    }

    /// 在滚动条上按下：按在滑块上开始拖，按在轨道上翻一页。按在滚动条上的不开始选区、
    /// 也不上报给程序（返回 true 表示这次按下归滚动条）。
    pub(super) fn scrollbar_press(&mut self, win: WindowId, pos: (f64, f64)) -> bool {
        let Some((area, (x, y), viewport, rows)) = self.scrollbar_input(win, pos) else {
            return false;
        };
        let Some(hit) = crate::scrollbar::hit(area, viewport, rows, x, y) else {
            return false;
        };
        match crate::scrollbar::page(hit) {
            Some(scroll) => {
                if let Some(pane) = self.active_pane(win) {
                    pane.core().lock().scroll_viewport(scroll);
                }
                if let Some(ws) = self.windows.get_mut(win) {
                    ws.scrollbar.scrolled(Instant::now());
                }
            }
            None => {
                if let crate::scrollbar::Hit::Thumb { grab } = hit
                    && let Some(ws) = self.windows.get_mut(win)
                {
                    ws.scrollbar.drag = Some(grab);
                }
            }
        }
        self.redraw(win);
        true
    }

    /// 指针移动：拖着滑块时滚视口；否则更新"指针在滚动条热区里"（显示、变粗）。返回 true
    /// 表示这次移动归滚动条，不交给选区和上报。
    pub(super) fn scrollbar_move(&mut self, win: WindowId, pos: (f64, f64)) -> bool {
        let Some(ws) = self.windows.get(win) else {
            return false;
        };
        if let Some(grab) = ws.scrollbar.drag {
            let Some(tab) = ws.tabs.active() else {
                return true;
            };
            let Some(w) = ws.view.as_ref() else {
                return true;
            };
            let Some(area) = self
                .panes
                .focused_id(tab)
                .and_then(|id| self.pane_geom(win, id))
            else {
                return true;
            };
            let area = area.rect;
            let (_, y) = Self::logical(w, pos);
            let Some(pane) = self.panes.focused_mut(tab) else {
                return true;
            };
            // 快照只在画的时候刷新；两帧之间可能来好几次移动，按最新的视口算差值。
            let (viewport, rows) = {
                let snap = pane.refresh_snapshot();
                (snap.viewport, snap.rows_count)
            };
            let lines = crate::scrollbar::drag_lines(area, viewport, rows, grab, y);
            if lines != 0 {
                pane.core()
                    .lock()
                    .scroll_viewport(ViewportScroll::Lines(lines));
                self.redraw(win);
            }
            return true;
        }
        // 有手势在进行（拖选区、给程序上报的拖动）时，移动归手势，热区不算悬停。
        let hover = ws.mouse.idle()
            && self
                .scrollbar_input(win, pos)
                .is_some_and(|(area, (x, y), viewport, rows)| {
                    viewport.history > 0 && rows > 0 && crate::scrollbar::in_hot_zone(area, x, y)
                });
        let Some(ws) = self.windows.get_mut(win) else {
            return hover;
        };
        if hover != ws.scrollbar.hover {
            ws.scrollbar.hover = hover;
            self.redraw(win);
        }
        hover
    }

    /// `mouse::Pointer` 记下的最后一个格子，和它左上角相对网格的物理像素。格子夹到 `pane`
    /// 现在的网格里：记下以后网格可能变小了（改字号、拖分隔线），不能报出网格以外的格子。
    pub(super) fn last_mouse_cell(
        &self,
        win: WindowId,
        pane: PaneId,
    ) -> Option<(ViewPoint, (u32, u32))> {
        let ws = self.windows.get(win)?;
        let last = ws.mouse.last_point()?;
        let size = self.panes.get(pane)?.size();
        let point = ViewPoint {
            row: last.row.min(size.rows.saturating_sub(1)),
            col: last.col.min(size.cols.saturating_sub(1)),
        };
        let m = ws.view.as_ref()?.renderer.cell_metrics();
        let pixel = (
            u32::from(point.col) * u32::from(m.cell_w),
            u32::from(point.row) * u32::from(m.cell_h),
        );
        Some((point, pixel))
    }

    /// 手势被打断（切 tab、切 pane、关 tab、失焦）：结束它，停掉自动滚动。正在上报时给 `pane`
    /// 的程序补发还按着的键的 Release（`pane` 是 None 时那个 pane 已经不在了，不用发）。
    pub(super) fn end_mouse_gesture(&mut self, win: WindowId, pane: Option<PaneId>) {
        let Some(ws) = self.windows.get_mut(win) else {
            return;
        };
        ws.autoscroll_at = None;
        ws.remote_press = None;
        ws.scrollbar.drag = None;
        ws.focus_click = false;
        // 按着 pane 顶边的控件也是这次按下的手势。
        if ws.handle_press.take().is_some() {
            self.sync_thumbnail();
        }
        self.end_split_drag(win);
        let Some(ws) = self.windows.get_mut(win) else {
            return;
        };
        let outs = ws.mouse.cancel();
        if outs.is_empty() {
            return;
        }
        let Some((id, (point, pixel))) =
            pane.and_then(|id| Some((id, self.last_mouse_cell(win, id)?)))
        else {
            return;
        };
        let mods = self.mods;
        if let Some(pane) = self.panes.get(id) {
            pane.apply_mouse(&outs, point, pixel, mods);
        }
    }

    /// 指针移动（在网格上，或者正拖着选区出了网格）。
    pub(super) fn grid_move(&mut self, win: WindowId, pos: (f64, f64)) {
        if self.scrollbar_move(win, pos) {
            return;
        }
        // 没有手势时只给指针下的焦点 pane 报移动：指针在别的 pane、分隔线上时不报，贴到边上
        // 的格子会让焦点 pane 的程序以为指针停在它的边上。
        if self.windows.get(win).is_some_and(|w| w.mouse.idle())
            && self.pane_under(win, pos) != self.active_pane_id(win)
        {
            return;
        }
        let Some((point, pixel, y, height)) = self.grid_point(win, pos) else {
            return;
        };
        let Some(pane) = self.active_pane(win) else {
            return;
        };
        let modes = pane.core().lock().modes();
        let Some(ws) = self.windows.get_mut(win) else {
            return;
        };
        let outs = ws.mouse.moved(point, &modes);
        self.apply_mouse(win, &outs, point, pixel);
        let Some(ws) = self.windows.get_mut(win) else {
            return;
        };
        // 拖出网格上下边缘：开始自动滚动（之后由 about_to_wait 按时推进）。
        if ws.mouse.selecting() && ws.autoscroll_at.is_none() {
            let cell_h = ws
                .view
                .as_ref()
                .map_or(0.0, |w| f64::from(w.renderer.cell_metrics().cell_h));
            if crate::mouse::autoscroll_lines(y, height, cell_h) != 0 {
                ws.autoscroll_at = Some(Instant::now());
            }
        }
    }

    /// 拖选区停在网格外：滚一次视口，选区端点跟到边缘那一行，再定下一次。
    pub(super) fn autoscroll(&mut self, win: WindowId, now: Instant) {
        let Some(ws) = self.windows.get_mut(win) else {
            return;
        };
        ws.autoscroll_at = None;
        if !ws.mouse.selecting() {
            return;
        }
        let Some(pos) = ws.pointer else { return };
        let Some((_, pixel, y, height)) = self.grid_point(win, pos) else {
            return;
        };
        let Some(g) = self
            .active_pane_id(win)
            .and_then(|id| self.pane_geom(win, id))
        else {
            return;
        };
        let (cell_h, rows) = (f64::from(g.cell.1), g.grid.rows);
        let lines = crate::mouse::autoscroll_lines(y, height, cell_h);
        if lines == 0 {
            return;
        }
        // 视口已经到顶或到底：不滚、不改选区、不重画，也不再定时（指针再动时 grid_move
        // 会重新开始）。
        let Some(pane) = self.active_pane(win) else {
            return;
        };
        if !crate::mouse::viewport_can_move(pane.snapshot().viewport, lines) {
            return;
        }
        pane.core()
            .lock()
            .scroll_viewport(ViewportScroll::Lines(lines));
        if let Some(out) = self
            .windows
            .get_mut(win)
            .and_then(|w| w.mouse.edge_update(rows, lines))
        {
            let point = match out {
                crate::mouse::Out::Select(sotty_core::SelectOp::Update { point }) => point,
                _ => ViewPoint { row: 0, col: 0 },
            };
            self.apply_mouse(win, &[out], point, pixel);
        }
        if let Some(ws) = self.windows.get_mut(win) {
            ws.autoscroll_at = Some(now + crate::mouse::AUTOSCROLL_EVERY);
        }
    }

    /// 活动 pane 的视口滚了（滚轮、翻页，打字、输入法提交、粘贴滚回底部）：正在拖的选区端点
    /// 跟到指针现在所在的格子（见 `Pointer::scrolled`），指针在网格外时贴到边上，和
    /// `grid_move` 一样。只按下还没拖时不动。视口其实没动（已经在底部）时也照发，等于指针在
    /// 原地又动了一下：一般端点本来就在这个格子上，选区不变；PTY 输出把内容往上推过时，端点
    /// 跳到指针底下现在的内容上，和再移动一次指针一样。
    pub(super) fn follow_scroll(&mut self, win: WindowId) {
        let Some(ws) = self.windows.get(win) else {
            return;
        };
        if !ws.mouse.selecting() {
            return;
        }
        let Some((point, pixel, _, _)) = ws.pointer.and_then(|pos| self.grid_point(win, pos))
        else {
            return;
        };
        let Some(ws) = self.windows.get_mut(win) else {
            return;
        };
        let outs = ws.mouse.scrolled(point);
        self.apply_mouse(win, &outs, point, pixel);
    }

    /// 把鼠标手势的结果交给活动 pane：选区操作给内核，上报事件按当前修饰键编码给程序。
    pub(super) fn apply_mouse(
        &mut self,
        win: WindowId,
        outs: &[crate::mouse::Out],
        point: ViewPoint,
        pixel: (u32, u32),
    ) {
        if outs.is_empty() {
            return;
        }
        let mods = self.mods;
        if self
            .active_pane(win)
            .is_some_and(|pane| pane.apply_mouse(outs, point, pixel, mods))
        {
            self.redraw(win);
        }
    }

    /// 鼠标松开：按下和松开落在同一个 × 上才关 tab。双击 × 时第二次按下落在的是下一个 tab
    /// 的 ×，松开时对不上，不会连关两个；按下后拖出去再松开也算取消。
    pub(super) fn release_click(&mut self, win: WindowId) {
        self.end_sidebar_drag(win, true);
        self.end_split_drag(win);
        self.end_tab_drag(win);
        self.end_pane_press(win);
        // 记的是 TabId 不是下标：按下和松开之间 tab 列表可能变了（比如别的 tab 退出关掉了），
        // 下标会指到另一个 tab 上。
        let pointer = self.windows.get(win).and_then(|w| w.pointer);
        let released = match pointer.and_then(|pos| self.tab_bar_hit(win, pos)) {
            Some(Hit::Close(i)) => self.windows.get(win).and_then(|w| w.tabs.get(i)),
            _ => None,
        };
        let pressed = self
            .windows
            .get_mut(win)
            .and_then(|w| w.pressed_close.take());
        if let Some(id) = close_on_release(pressed, released) {
            self.close_tab_asking(id);
        }
    }

    /// 丢掉 tab 上的按下，tab 不挪：拖动的缩略图、自动滚动一起收掉（双击的第二下、失焦）。
    pub(super) fn cancel_tab_drag(&mut self, win: WindowId) {
        let Some(ws) = self.windows.get_mut(win) else {
            return;
        };
        ws.edge_scroll = None;
        if ws.tab_drag.take().is_some() {
            self.sync_thumbnail();
            self.redraw(win);
        }
    }

    /// 松开鼠标，结束 tab 上的按下：拖过阈值、落在 tab 栏里别的位置就挪过去；拖到外面或者
    /// 放回原位什么也不做。
    pub(super) fn end_tab_drag(&mut self, win: WindowId) {
        let Some(ws) = self.windows.get_mut(win) else {
            return;
        };
        let drag = ws.current_tab_drag();
        ws.edge_scroll = None;
        if ws.tab_drag.take().is_none() {
            return;
        }
        // 没拖起来就是单击，切换在按下时已经做了。
        let Some(drag) = drag.filter(|d| d.dragging() || d.cancelled()) else {
            return;
        };
        let mut grouped = None;
        if let Some(w) = ws.view.as_ref() {
            if ws.grouped() {
                // 分组的侧栏按组放（§6）；Esc 取消了、指针在侧栏外面时不动。
                grouped = ws.tabs.get(drag.from()).zip(ws.group_drop(w, &drag));
            } else {
                let layout = ws.tab_layout(w);
                if let Release::Move { from, to } = drag.release(&layout) {
                    ws.tabs.move_tab(from, to);
                }
            }
        }
        if let Some((tab, drop)) = grouped {
            self.drop_in_group(win, tab, drop);
        }
        self.sync_thumbnail();
        // 松开的地方可能悬停在另一个 tab 上。
        let pointer = self.windows.get(win).and_then(|ws| ws.pointer);
        if let Some(pos) = pointer {
            self.hover(win, pos);
        }
        self.redraw(win);
    }

    /// tab 竖排在侧栏里（"to the right" 要说成 "below"）。
    pub(super) fn tabs_vertical(&self, win: WindowId) -> bool {
        self.tab_placement(win) != TabPlacement::Top
    }

    /// `win` 的 tab 栏现在画在哪里（没有视图时按配置）。
    pub(super) fn tab_placement(&self, win: WindowId) -> TabPlacement {
        self.windows
            .view(win)
            .map_or(self.config.window.tab_position, |w| w.chrome.placement)
    }
}

/// 按下和松开都落在同一个 tab 的 × 上才关它。`released` 是松开时指针下那个 × 所属的 tab。
pub(super) fn close_on_release(pressed: Option<TabId>, released: Option<TabId>) -> Option<TabId> {
    match (pressed, released) {
        (Some(p), Some(r)) if p == r => Some(p),
        _ => None,
    }
}
