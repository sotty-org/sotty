use super::*;

impl Session {
    pub(super) fn tab_bar_key(&self, ws: &WindowState, w: &View) -> TabBarKey {
        let now = Instant::now();
        let c = &w.chrome;
        TabBarKey {
            tabs: ws.tabs.iter().map(|id| self.tab_key(id, now)).collect(),
            active: ws.tabs.active_index(),
            hovered: w.tab_hover,
            bar: (c.placement, c.tab_strip, c.reserve_x, c.title_strip),
            scroll: tab_scroll(w, ws.tabs.len(), ws.tabs.active_index()),
            resizing_sidebar: ws.sidebar_drag.is_some(),
            renaming: ws.renaming_tab(),
            collapsing_sidebar: ws.sidebar_collapsing.is_some(),
            // 只有拖动时才算一次布局。
            drag: ws.dragged_tab().map(|from| {
                let layout = ws.arranged_tab_layout(w);
                (from, layout.tabs.get(from).map(|t| t.tab))
            }),
            colors: chrome_colors(&w.renderer.theme().ui, w.focused, w.glass.is_some()),
        }
    }

    /// 一个 tab 显示的东西的版本：标题看焦点 pane 的 `title_generation`，不克隆标题。
    pub(super) fn tab_key(&self, id: TabId, now: Instant) -> TabKey {
        (
            id,
            // 焦点换了 pane 时标题换了，title_generation 却可能碰巧相同。
            self.panes.focused_id(id),
            self.panes.focused(id).map_or(0, |p| p.title_generation),
            self.tab_shown(id, now),
        )
    }

    /// tab 列表（两种 chrome 都发）和原生 tab 栏的布局（只有 Native 发）和上次发出的不同就发出去。
    /// kelp-ffi 每次派发效果前调，所以每次调用最多发一次，Swift 调完 `kelp_tab_select` 当场就收到
    /// 新的活动 tab。比的时候只比编号和版本（[`Session::tab_key`]），不克隆标题；`tab_shown` 每个
    /// tab 收集一次 pane 的状态。每个窗口各比各的。Drawn 的窗口也要 tab 列表：无障碍、点通知切 tab
    /// 用它；tab 栏由 Rust 画，拖动预览、侧栏滑动都不改列表，所以动画期间不会发。
    pub fn sync_native_chrome(&mut self) {
        for win in self.windows.ids() {
            self.sync_native_chrome_of(win);
        }
    }

    pub(super) fn sync_native_chrome_of(&mut self, win: WindowId) {
        let Some(ws) = self.windows.get(win) else {
            return;
        };
        let Some(w) = ws.view.as_ref() else {
            return;
        };
        let layout =
            (w.chrome_mode == ChromeMode::Native).then(|| self.native_tab_layout(ws.sidebar));
        let layout_changed = layout.is_some_and(|l| w.sent_tab_layout != Some(l));
        let now = Instant::now();
        let tabs_unchanged = w.sent_tabs.as_ref().is_some_and(|sent| {
            sent.active == ws.tabs.active()
                && sent.tabs.len() == ws.tabs.len()
                && ws
                    .tabs
                    .iter()
                    .zip(&sent.tabs)
                    .all(|(id, key)| *key == self.tab_key(id, now))
        });
        let sent = (!tabs_unchanged).then(|| {
            let key = NativeTabsKey {
                tabs: ws.tabs.iter().map(|id| self.tab_key(id, now)).collect(),
                active: ws.tabs.active(),
            };
            let tabs: Vec<NativeTab> = ws
                .tabs
                .iter()
                .map(|id| {
                    let shown = self.tab_shown(id, now);
                    NativeTab {
                        id,
                        title: self.tab_title(id),
                        status: shown.status,
                        tooltip: shown.status.map(|s| s.tooltip(shown.bypass)),
                        exited: shown.exited,
                    }
                })
                .collect();
            (key, tabs)
        });
        if let Some(layout) = layout.filter(|_| layout_changed) {
            self.effects
                .push_window(win, WindowEffect::TabLayoutChanged(layout));
        }
        let sent = sent.map(|(key, tabs)| {
            self.effects.push_window(
                win,
                WindowEffect::TabsChanged {
                    tabs,
                    active: key.active,
                },
            );
            key
        });
        let Some(w) = self.windows.view_mut(win) else {
            return;
        };
        if layout.is_some() {
            w.sent_tab_layout = layout;
        }
        if let Some(key) = sent {
            w.sent_tabs = Some(key);
        }
    }

    /// 原生 tab 栏现在该有的位置和侧栏（侧栏是那个窗口的 `sidebar`）。
    pub(super) fn native_tab_layout(&self, sidebar: SidebarState) -> TabLayout {
        TabLayout {
            placement: self.config.window.tab_position,
            collapsed: sidebar.collapsed,
            sidebar_glass: self.config.window.sidebar_glass,
            width: sidebar.width,
        }
    }

    /// 原生 tab 栏和侧栏的调用（`kelp_tab_*`、`kelp_window_sidebar_changed`）只在 Native 下算数。
    /// Drawn 下 tab 栏和侧栏归 Rust 自己画，误调了什么也不做（不改侧栏、不写状态文件），记 debug。
    pub(super) fn native_call(&self, win: WindowId, what: &str) -> bool {
        if !self.is_window(win) {
            return false;
        }
        let native = self
            .windows
            .view(win)
            .is_some_and(|w| w.chrome_mode == ChromeMode::Native);
        if !native {
            debug!("{what}: ignored with drawn chrome");
        }
        native
    }

    /// 原生 tab 栏传回来的 tab 现在在第几个。窗口不对、不是 Native、tab 已经关了（快照之后）时是
    /// None，记 debug。
    pub(super) fn native_tab_index(&self, win: WindowId, tab: TabId, what: &str) -> Option<usize> {
        if !self.native_call(win, what) {
            return None;
        }
        self.tab_index(win, tab, what)
    }

    /// 前端按 TABS_CHANGED 传回来的 tab 现在在第几个，两种 chrome 都算。窗口不对、tab 已经关了
    /// （快照之后）时是 None，记 debug。
    fn tab_index(&self, win: WindowId, tab: TabId, what: &str) -> Option<usize> {
        let i = self.windows.get(win)?.tabs.iter().position(|t| t == tab);
        if i.is_none() {
            debug!("{what}: tab {} is gone", tab.get());
        }
        i
    }

    /// 原生 tab 栏上点了一个 tab，或者点了 agent 的通知（`kelp_tab_select`）。通知在 Drawn 窗口上
    /// 也要切过去，所以不看 chrome。
    pub fn tab_select(&mut self, win: WindowId, tab: TabId) {
        let Some(i) = self.tab_index(win, tab, "select") else {
            return;
        };
        self.switch_tab(win, |tabs| {
            tabs.select_index(i);
        });
    }

    /// 原生 tab 栏上点了 ×（`kelp_tab_close`）：和 ⌘W 一样，有任务在跑时先问。
    pub fn tab_close(&mut self, win: WindowId, tab: TabId) {
        if self.native_tab_index(win, tab, "close").is_some() {
            self.close_tab_asking(tab);
        }
    }

    /// 原生 tab 栏上的 +（`kelp_tab_new`），同菜单的 New Tab。
    pub fn tab_new(&mut self, win: WindowId) {
        if self.native_call(win, "new tab") {
            self.open_tab(win);
        }
    }

    /// 原生 tab 栏上拖动排序松手（`kelp_tab_move`）：挪完 `tab` 在第 `to` 个，超出范围时夹到最后。
    pub fn tab_move(&mut self, win: WindowId, tab: TabId, to: usize) {
        let Some(from) = self.native_tab_index(win, tab, "move") else {
            return;
        };
        let Some(w) = self.windows.get_mut(win) else {
            return;
        };
        let to = to.min(w.tabs.len() - 1);
        if w.tabs.move_tab(from, to) {
            self.redraw(win);
        }
    }

    /// tab 拖到原生 tab 栏或侧栏上松手（`kelp_tab_move_to_window`）：挪到 `win` 的第 `index`
    /// 格，见 [`Session::move_tab`]。tab 可以在别的窗口里；同一个窗口里就是排序，活动 tab 不变。
    /// `win` 正在关、不是 Native 或者 tab 不认识时什么也不做，记 debug。
    pub fn tab_move_to_window(&mut self, win: WindowId, tab: TabId, index: usize) {
        if self.closing(win) {
            debug!("{tab:?} dropped on {win:?}, which is closing; not moved");
            return;
        }
        if self.native_call(win, "move a tab") {
            self.move_tab(tab, win, index);
        }
    }

    /// pane 拖到原生 tab 栏或侧栏上松手（`kelp_pane_move_to_tab`）：拆成 `win` 里的新 tab，
    /// 见 [`Session::move_pane_to_tab`]。pane 可以在别的窗口里。
    pub fn pane_move_to_tab(&mut self, win: WindowId, pane: PaneId, index: usize) {
        if self.closing(win) {
            debug!("{pane:?} dropped on {win:?}, which is closing; not moved");
            return;
        }
        if self.native_call(win, "move a pane") {
            self.move_pane_to_tab(win, pane, index);
        }
    }

    /// 原生 tab 栏上就地改名提交（`kelp_tab_rename`）。`prefill` 是开始编辑时预填的标题：原样提交、
    /// 原来又没起过名字时不算起名字；`title` 是空的或只有空白时清掉起的名字。
    pub fn tab_renamed(&mut self, win: WindowId, tab: TabId, title: &str, prefill: &str) {
        if self.native_tab_index(win, tab, "rename").is_some() {
            self.renamed(tab, title, prefill);
        }
    }

    /// 原生 tab 栏上右键一个 tab（`kelp_tab_context_menu`）：在前端记下的位置弹 tab 菜单。
    pub fn tab_context_menu_native(&mut self, win: WindowId, tab: TabId) {
        if self.native_tab_index(win, tab, "context menu").is_some() {
            self.open_tab_menu(win, tab, None);
        }
    }

    /// 原生 tab 栏的空白处右键（`kelp_tab_bar_context_menu`）。
    pub fn tab_bar_context_menu_native(&mut self, win: WindowId) {
        if self.native_call(win, "tab bar context menu") {
            self.open_bar_menu(win, None);
        }
    }

    /// tab 上除了标题以外显示的东西，分屏时汇总 tab 里所有的 pane：状态取最要紧的
    /// （[`TabStatus::summary`]），所有 pane 都退出了才算退出。bypass 只看显示出来的那个状态
    /// 所属的 pane：别的 pane 在绕过权限确认，不能让 "Waiting for permission" 后面跟一行
    /// "Permissions bypassed"。
    pub(super) fn tab_shown(&self, tab: TabId, now: Instant) -> TabShown {
        let panes: Vec<_> = self
            .panes
            .of_tab(tab)
            .map(|p| {
                (
                    p.tab_status(now),
                    p.bypass() && p.exited.is_none(),
                    p.exited.is_some(),
                )
            })
            .collect();
        let status = TabStatus::summary(panes.iter().map(|p| p.0));
        TabShown {
            status,
            exited: !panes.is_empty() && panes.iter().all(|p| p.2),
            bypass: status.is_some() && panes.iter().any(|p| p.0 == status && p.1),
        }
    }

    /// tab 栏要显示的内容。标题用焦点 pane 里缓存的 OSC 0/2 标题（已经去掉了 agent 的状态字形）。
    pub(super) fn tab_bar_model(&self, ws: &WindowState) -> TabBarModel {
        let now = Instant::now();
        let tabs = ws
            .tabs
            .iter()
            .map(|id| {
                let title = self.panes.focused(id).map_or_else(
                    || crate::pane::DEFAULT_TITLE.to_owned(),
                    |p| p.title.clone(),
                );
                let shown = self.tab_shown(id, now);
                TabItem {
                    title,
                    status: shown.status,
                    exited: shown.exited,
                    bypass: shown.bypass,
                }
            })
            .collect();
        TabBarModel {
            tabs,
            active: ws.tabs.active_index(),
            hovered: ws.view.as_ref().and_then(|w| w.tab_hover),
            dragging: ws.dragged_tab(),
            drop_slot: ws.tab_drop_slot(),
            resizing_sidebar: ws.sidebar_drag.is_some(),
            renaming: ws
                .renaming_tab()
                .and_then(|tab| ws.tabs.iter().position(|t| t == tab)),
            collapsing_sidebar: ws.sidebar_collapsing.is_some(),
        }
    }
}

/// tab 栏和侧栏用的颜色（网格上方那一条不画底色，见 `tabbar::build`）：窗口失焦时底色换成
/// `chrome_inactive_bg`，像原生
/// 标题栏那样降低和内容区的反差：浅色主题变淡，深色主题变暗（kelp-shell.md §8.5）。tab 的
/// 文字颜色不变。玻璃侧栏（`glass`）不画底色，失焦时的样子由玻璃自己处理。
pub(super) fn chrome_colors(ui: &UiColors, focused: bool, glass: bool) -> UiColors {
    let mut colors = ui.clone();
    if glass {
        colors.tab_bar_bg.a = 0;
    } else if !focused {
        colors.tab_bar_bg = ui.chrome_inactive_bg;
    }
    colors
}
