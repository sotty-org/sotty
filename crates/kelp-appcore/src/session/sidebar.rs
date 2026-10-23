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
        let Some(ws) = self.windows.get_mut(win) else {
            return;
        };
        if ws.sidebar_collapsing.is_some() {
            // 待收起时按：等于松手，从画出来的位置收起，宽度回到按下时的值。
            self.end_sidebar_drag(win, true);
        } else {
            ws.sidebar_drag = None;
            let next = ws.sidebar.toggled();
            // 原生侧栏（Native）由前端自己做动画。
            let drawn = ws
                .view
                .as_ref()
                .is_some_and(|w| w.chrome_mode == ChromeMode::Drawn);
            ws.sidebar_anim = (!reduce_motion && drawn).then(|| {
                SidebarAnim::toward(ws.sidebar_anim.as_ref(), !next.collapsed, Instant::now())
            });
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

    /// 把侧栏状态写进状态文件（一份，记最后一次改动）。写不了只记日志：下次启动回到配置的
    /// 宽度。目录别人能改时 state_file 自己记过一次，这里不再记。
    pub(super) fn save_sidebar(&self, sidebar: SidebarState) {
        let Some(path) = &self.state_path else { return };
        let state = state_file::State::new(sidebar, self.config.window.sidebar_width);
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
        let Some(ws) = self.windows.get_mut(win) else {
            return;
        };
        let Some(drag) = ws.sidebar_drag.take() else {
            return;
        };
        if let Some(over) = ws.sidebar_collapsing.take()
            && release
        {
            let now = Instant::now();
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
        // 抓手的命中区伸进分隔线里，那一小段归抓手。
        if ws.handle.is_some_and(|(_, hot)| hot) {
            return Some(CursorShape::OpenHand);
        }
        if !ws.mouse.idle() {
            return None;
        }
        self.divider_under(win, pos).map(|d| resize_cursor(d.axis))
    }

    /// 用户在原生侧栏上改了宽度或折叠状态（`kelp_window_sidebar_changed`）：夹到范围里，存进状态
    /// 文件。前端已经是这个样子，不用再发 `TabLayoutChanged`；夹过范围的话下次同步时发回去。
    pub fn sidebar_changed(&mut self, win: WindowId, width: f32, collapsed: bool) {
        if !self.native_call(win, "sidebar changed") {
            return;
        }
        let next = SidebarState::new(width, collapsed);
        let Some(current) = self.windows.get(win).map(|w| w.sidebar) else {
            return;
        };
        let reported = TabLayout {
            width,
            collapsed,
            ..self.native_tab_layout(current)
        };
        if let Some(w) = self.windows.view_mut(win) {
            w.sent_tab_layout = Some(reported);
        }
        if next != current {
            self.set_sidebar(win, next);
            self.save_sidebar(next);
        }
    }
}

/// 分隔线上的箭头：左右排的 pane 之间是竖线，左右拖。
pub(super) fn resize_cursor(axis: Axis) -> CursorShape {
    match axis {
        Axis::LeftRight => CursorShape::ColResize,
        Axis::TopBottom => CursorShape::RowResize,
    }
}
