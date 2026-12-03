use super::*;

impl Session {
    /// ⌃⌘S、侧栏开关：折叠或展开，宽度不动，记进状态文件。tab 在上方时什么也不做（菜单项
    /// 这时是灰的，`When::TabsOnSide`）。
    ///
    /// 侧栏滑进滑出（`sidebar_anim`），网格马上 resize 到最终尺寸，PTY 只收到一次；还在滑时
    /// 再按一次，从当前位置往回滑。系统开了减弱动态效果时直接到位。
    pub(super) fn toggle_sidebar(&mut self, win: WindowId) {
        if self.config.window.tab_position == TabPlacement::Top {
            return;
        }
        let reduce_motion = self.reduce_motion;
        let now = self.now();
        let Some(ws) = self.windows.get_mut(win) else {
            return;
        };
        if ws.sidebar_collapsing.is_some() {
            // 待收起时按：等于松手，从画出来的位置收起，宽度回到按下时的值。
            self.end_sidebar_drag(win, true);
        } else {
            ws.sidebar_drag = None;
            let next = ws.sidebar.toggled();
            ws.sidebar_anim = (!reduce_motion)
                .then(|| SidebarAnim::toward(ws.sidebar_anim.as_ref(), !next.collapsed, now));
            self.set_sidebar(win, next);
            self.save_sidebar(next);
        }
        // 开关换了位置（侧栏头部和网格上方那一条之间），指针下面换了东西。
        if let Some(pos) = self.windows.get(win).and_then(|w| w.pointer) {
            self.hover(win, pos);
        }
    }

    /// 换 `win` 的侧栏状态，重新划分窗口。网格变了照常等到下一帧前统一 resize
    /// （`apply_pending_grid`），拖分隔条时一轮事件里的多次移动只 resize 一次。
    pub(super) fn set_sidebar(&mut self, win: WindowId, sidebar: SidebarState) {
        let Some(ws) = self.windows.get_mut(win) else {
            return;
        };
        if sidebar == ws.sidebar {
            return;
        }
        ws.sidebar = sidebar;
        self.relayout_if_changed(win);
        self.redraw(win);
    }

    /// 把侧栏状态写进状态文件（一份，记最后一次改动）。文件里别的表（共享给 iPhone 的状态）
    /// 照原样写回去。写不了只记日志：下次启动回到配置的宽度。目录别人能改时 state_file 自己记过
    /// 一次，这里不再记。
    pub(super) fn save_sidebar(&self, sidebar: SidebarState) {
        let Some(path) = &self.state_path else { return };
        let state = state_file::load(path).with_sidebar(
            sidebar,
            self.config.window.sidebar_width,
            self.group_by,
        );
        if let Err(err) = state_file::save(path, &state)
            && !state_file::is_untrusted(&err)
        {
            warn!("could not write {}: {err}", path.display());
        }
    }

    /// 换侧栏的分组方式（Group Tabs）。全 app 一个：每个窗口都重画，写进状态文件，侧栏那几项
    /// 照文件里原来的写回去。写不了同 [`Session::save_sidebar`]。
    pub(super) fn set_group_by(&mut self, by: GroupBy) {
        if by == self.group_by {
            return;
        }
        self.group_by = by;
        for win in self.windows.ids() {
            self.redraw(win);
        }
        let Some(path) = &self.state_path else { return };
        let mut state = state_file::load(path);
        state.group_by = Some(by);
        if let Err(err) = state_file::save(path, &state)
            && !state_file::is_untrusted(&err)
        {
            warn!("could not write {}: {err}", path.display());
        }
    }

    /// 松开分隔条（`release` 为 true），或者拖到一半失焦、手势被取消：保留现在的宽度，变了就
    /// 记进状态文件。待收起时松开才收起：从松手时画的位置滑过去（减弱动态效果时直接到位），
    /// 宽度回到按下时的值；取消的话不收起，停在最小宽度。
    pub(super) fn end_sidebar_drag(&mut self, win: WindowId, release: bool) {
        let reduce_motion = self.reduce_motion;
        let now = self.now();
        let Some(ws) = self.windows.get_mut(win) else {
            return;
        };
        let Some(drag) = ws.sidebar_drag.take() else {
            return;
        };
        if let Some(over) = ws.sidebar_collapsing.take()
            && release
        {
            ws.sidebar_anim = ws.view.as_ref().filter(|_| !reduce_motion).map(|w| {
                let width = w.chrome.tab_strip.w;
                let shown = if width > 0.0 {
                    (width - over) / width
                } else {
                    0.0
                };
                SidebarAnim::starting_at(shown, false, now)
            });
            self.set_sidebar(win, drag.collapsed());
        }
        // 只按了一下没拖动：值没变，不写。
        if let Some(sidebar) = self.windows.get(win).map(|w| w.sidebar)
            && drag.start() != sidebar
        {
            self.save_sidebar(sidebar);
        }
        self.update_grip_cursor(win);
        self.redraw(win);
    }

    /// 指针在侧栏分隔条、分屏的分隔线上，或者正在拖它们时是拖动的箭头；离开后回到链接的手形
    /// 或默认箭头。
    pub(super) fn update_grip_cursor(&mut self, win: WindowId) {
        let want = self.grip_shape(win);
        let Some(ws) = self.windows.get_mut(win).filter(|w| w.view.is_some()) else {
            return;
        };
        if want == ws.grip_cursor {
            return;
        }
        ws.grip_cursor = want;
        let shape = want.unwrap_or(if self.panes.values().any(|p| p.hovered_link.is_some()) {
            CursorShape::Pointer
        } else {
            CursorShape::Default
        });
        self.effects
            .push_window(win, WindowEffect::SetCursor(shape));
    }

    /// 现在该是哪种拖动的箭头。拖选区、给程序上报拖动时经过分隔线不算。
    pub(super) fn grip_shape(&self, win: WindowId) -> Option<CursorShape> {
        let ws = self.windows.get(win)?;
        if ws.sidebar_drag.is_some() {
            return Some(CursorShape::ColResize);
        }
        if let Some(drag) = ws.split_drag {
            return Some(resize_cursor(drag.axis));
        }
        let (w, pos) = ws.view.as_ref().zip(ws.pointer)?;
        let (x, y) = Self::logical(w, pos);
        if w.chrome.in_grip(x, y) {
            return Some(CursorShape::ColResize);
        }
        // 抓手是张开的手；按钮上照常（默认箭头）。
        if ws.handle.is_some_and(|(_, hot)| hot == Some(Part::Grip)) {
            return Some(CursorShape::OpenHand);
        }
        if !ws.mouse.idle() {
            return None;
        }
        self.divider_under(win, pos).map(|d| resize_cursor(d.axis))
    }
}

/// 分隔线上的箭头：左右排的 pane 之间是竖线，左右拖。
pub(super) fn resize_cursor(axis: Axis) -> CursorShape {
    match axis {
        Axis::LeftRight => CursorShape::ColResize,
        Axis::TopBottom => CursorShape::RowResize,
    }
}
