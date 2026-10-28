use super::*;
use crate::group_drag::Drop;

impl Session {
    pub(super) fn tab_bar_key(&self, ws: &WindowState, w: &View) -> TabBarKey {
        let now = Instant::now();
        let c = &w.chrome;
        TabBarKey {
            tabs: ws.tabs.iter().map(|id| self.tab_key(id, now)).collect(),
            active: ws.tabs.active_index(),
            hovered: w.tab_hover,
            bar: (c.placement, c.tab_strip, c.reserve_x, c.title_strip),
            scroll: tab_scroll(w, &ws.tabs),
            resizing_sidebar: ws.sidebar_drag.is_some(),
            renaming: ws.renaming_tab(),
            collapsing_sidebar: ws.sidebar_collapsing.is_some(),
            // 只有拖动时才算一次布局。
            drag: ws.dragged_tab().map(|from| {
                let layout = ws.arranged_tab_layout(w, None);
                (from, layout.tabs.get(from).map(|t| t.tab))
            }),
            morph_image: w.morph_image.is_some(),
            torn: self.torn_tab(ws),
            drop: ws.drop_gap().zip(ws.drop_hint.map(|h| h.at)),
            sliding: ws.tab_slide.moving().then_some(now),
            rows: sidebar_rows(w, &ws.tabs),
            groups: self.group_headers(ws, now),
            colors: chrome_colors(&w.renderer.theme().ui, w.focused),
            share: self.share_look(),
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

    /// tab 列表和上次发出的不同就发出去。kelp-ffi 每次派发效果前调，所以每次调用最多发一次，
    /// Swift 调完 `kelp_tab_select` 当场就收到新的活动 tab。比的时候只比编号和版本
    /// （[`Session::tab_key`]），不克隆标题；`tab_shown` 每个 tab 收集一次 pane 的状态。每个窗口
    /// 各比各的。前端用它建无障碍元素、点通知时切 tab；tab 栏由 Rust 画，拖动预览、侧栏滑动都不改
    /// 列表，所以动画期间不会发。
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
                        detail: shown.detail,
                    }
                })
                .collect();
            (key, tabs)
        });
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
        if let Some(key) = sent {
            w.sent_tabs = Some(key);
        }
    }

    /// 前端按 TABS_CHANGED 传回来的 tab 现在在第几个。窗口不对、tab 已经关了（快照之后）时是
    /// None，记 debug。
    pub(super) fn tab_index(&self, win: WindowId, tab: TabId, what: &str) -> Option<usize> {
        let i = self.windows.get(win)?.tabs.iter().position(|t| t == tab);
        if i.is_none() {
            debug!("{what}: tab {} is gone", tab.get());
        }
        i
    }

    /// 前端要切到这个 tab（`kelp_tab_select`）：点了 agent 的通知、无障碍的 press。
    pub fn tab_select(&mut self, win: WindowId, tab: TabId) {
        let Some(i) = self.tab_index(win, tab, "select") else {
            return;
        };
        self.switch_tab(win, |tabs| {
            tabs.select_index(i);
        });
    }

    /// tab 拖到 `win` 的 tab 条上松手（[`Session::drop_perform`]）：挪到 `win` 的第 `index` 格，见
    /// [`Session::move_tab`]。tab 可以在别的窗口里；同一个窗口里就是排序，活动 tab 不变。`win`
    /// 不在、正在关、挂着 sheet 或者 tab 不认识时什么也不做，记 debug（[`Session::accepts_drop`]）。
    pub(super) fn tab_move_to_window(&mut self, win: WindowId, tab: TabId, index: usize) {
        if !self.accepts_drop(win) {
            debug!("{tab:?} dropped on {win:?}, which is gone, closing or showing a sheet");
            return;
        }
        self.move_tab(tab, win, index);
    }

    /// pane 拖到 `win` 的 tab 条上松手（[`Session::drop_perform`]）：拆成 `win` 里的新 tab，见
    /// [`Session::move_pane_to_tab`]。pane 可以在别的窗口里。
    pub(super) fn pane_move_to_tab(&mut self, win: WindowId, pane: PaneId, index: usize) {
        if !self.accepts_drop(win) {
            debug!("{pane:?} dropped on {win:?}, which is gone, closing or showing a sheet");
            return;
        }
        self.move_pane_to_tab(win, pane, index);
    }

    /// 松手的地方收不收：窗口在、没在关、没挂着 sheet。挂着 sheet 时不收：确认框确认以后会连刚
    /// 挪进来的 tab 一起关掉，而它里面的任务用户没被问过。不管收不收，`win` 的提示都清掉。
    fn accepts_drop(&mut self, win: WindowId) -> bool {
        self.drop_exit(win);
        self.is_window(win) && !self.closing(win) && !self.sheet_shown(win)
    }

    /// tab 上除了标题以外显示的东西，分屏时汇总 tab 里所有的 pane：状态取最要紧的
    /// （[`TabStatus::summary`]），有 pane 响过铃、还没看到时把响铃也算进去比，所有 pane 都退出了
    /// 才算退出。bypass 只看显示出来的那个状态所属的 pane：别的 pane 在绕过权限确认，不能让
    /// "Waiting for permission" 后面跟一行 "Permissions bypassed"。说明也一样，取显示出来的那个
    /// 状态所属的第一个 pane 的；状态不显示说明时（Working）不取。显示的是响铃时两样都没有。
    pub(super) fn tab_shown(&self, tab: TabId, now: Instant) -> TabShown {
        let panes: Vec<_> = self
            .panes
            .of_tab(tab)
            .map(|p| {
                (
                    p.tab_status(now),
                    p.bypass() && p.exited.is_none(),
                    p.exited.is_some(),
                    p,
                )
            })
            .collect();
        let pane_status = TabStatus::summary(panes.iter().map(|p| p.0));
        let rang = panes.iter().any(|p| p.3.rang());
        let status = TabStatus::summary([pane_status, rang.then_some(TabStatus::Bell)]);
        let detail = status
            .filter(|s| s.shows_detail())
            .and_then(|_| panes.iter().find(|p| p.0 == status))
            .and_then(|p| p.3.agent_status(now)?.detail);
        TabShown {
            status,
            pane_status,
            exited: !panes.is_empty() && panes.iter().all(|p| p.2),
            bypass: status.is_some() && panes.iter().any(|p| p.0 == status && p.1),
            detail,
        }
    }

    /// 系统拖动经过 tab 条时跟着指针画的被拖的东西（kelp.h 的 `KELP_DROP_HIDE_IMAGE`）：tab 照它在
    /// tab 栏上的样子，pane 画成带它的标题的 tab；和空位一样大（分组的侧栏上落在收起的组标题上时
    /// 没有空位，是一行 tab 的大小），中心在指针上。
    fn floating_tab(&self, ws: &WindowState) -> Option<(TabItem, Rect)> {
        let hint = ws
            .drop_hint
            .filter(|h| matches!(h.mark, DropMark::Gap(_) | DropMark::Group(_)))?;
        let torn = self.torn_tab(ws);
        let size = match ws.view.as_ref().and_then(|v| ws.grouped_opening(v, torn)) {
            Some(grouped) => grouped.size?,
            None => ws.tab_drop_slot(torn).map(|slot| (slot.w, slot.h))?,
        };
        let now = Instant::now();
        let item = match self.system_drag?.item {
            Dragged::Tab(tab) => self.tab_item(tab, now),
            Dragged::Pane(pane) => {
                let p = self.panes.get(pane)?;
                let status = p.tab_status(now);
                TabItem {
                    title: p.title.clone(),
                    status,
                    exited: p.exited.is_some(),
                    bypass: status.is_some() && p.bypass() && p.exited.is_none(),
                }
            }
        };
        let (x, y) = hint.at;
        let rect = Rect::new(x - size.0 / 2.0, y - size.1 / 2.0, size.0, size.1);
        Some((item, rect))
    }

    /// tab 栏上的一个 tab 显示什么。
    fn tab_item(&self, id: TabId, now: Instant) -> TabItem {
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
    }

    /// tab 栏要显示的内容。标题用焦点 pane 里缓存的 OSC 0/2 标题（已经去掉了 agent 的状态字形）。
    pub(super) fn tab_bar_model(&self, ws: &WindowState) -> TabBarModel {
        let now = Instant::now();
        let torn = self.torn_tab(ws);
        let opening = ws.opening(torn, None);
        let tabs = ws.tabs.iter().map(|id| self.tab_item(id, now)).collect();
        TabBarModel {
            tabs,
            active: ws.tabs.active_index(),
            hovered: ws.view.as_ref().and_then(|w| w.tab_hover),
            dragging: ws.dragged_tab(),
            morph: ws.tab_slide.morph().map(|(index, t)| tabbar::Morph {
                index,
                t,
                image: ws.view.as_ref().and_then(|w| w.morph_image.clone()),
                backdrop: ws.view.as_ref().map_or(Default::default(), |w| {
                    let bg = w.renderer.theme().terminal.bg;
                    kelp_render::ui::Rgba::rgb(bg.r, bg.g, bg.b)
                }),
            }),
            drop_slot: ws.tab_drop_slot(torn),
            faded: torn.filter(|_| opening.out.is_none()),
            hidden: opening.out,
            floating: self.floating_tab(ws),
            resizing_sidebar: ws.sidebar_drag.is_some(),
            renaming: ws
                .renaming_tab()
                .and_then(|tab| ws.tabs.iter().position(|t| t == tab)),
            collapsing_sidebar: ws.sidebar_collapsing.is_some(),
            // `paint_frame` 先让 `tab_slide` 算完这一帧再建模型，这里就是这一帧的：组标题按滑动
            // 这一帧的样子画，带淡入淡出的不透明度，正在淡出的也在里面。
            sliding: ws.tab_slide.moving(),
            groups: ws.tab_slide.headers(),
            share: self.share_look(),
        }
    }

    /// 侧栏分组时各组标题上显示的东西，按上一帧排好的组（`View::groups`）；不分组时是空的。
    /// 关掉了的 tab 不算进个数。
    pub(super) fn group_headers(&self, ws: &WindowState, now: Instant) -> Vec<GroupHeader> {
        let Some((by, groups)) = ws.view.as_ref().and_then(|w| w.groups.as_ref()) else {
            return Vec::new();
        };
        let collapsed = |key: &GroupKey| {
            ws.view
                .as_ref()
                .is_some_and(|w| w.collapsed.contains(&(*by, key.clone())))
        };
        // 拖着的 tab、系统拖动经过的东西落在哪个收起的组上（§6）。
        let drop = ws
            .view
            .as_ref()
            .and_then(|w| ws.group_drop(w, &ws.reordering()?))
            .or_else(|| ws.group_mark());
        let target = match drop {
            Some(Drop::Header(g)) => Some(g),
            _ => None,
        };
        let home = std::env::var_os("HOME").map(std::path::PathBuf::from);
        let titles = crate::groups::titles(groups, home.as_deref());
        groups
            .iter()
            .zip(titles)
            .enumerate()
            .map(|(g, (group, title))| {
                let tabs: Vec<TabId> = group
                    .tabs
                    .iter()
                    .copied()
                    .filter(|&t| ws.tabs.iter().any(|id| id == t))
                    .collect();
                let collapsed = collapsed(&group.key);
                GroupHeader {
                    title,
                    count: tabs.len(),
                    collapsed,
                    attention: group.key == GroupKey::NeedsAttention,
                    folder: matches!(group.key, GroupKey::Folder(_)),
                    status: collapsed
                        .then(|| {
                            TabStatus::summary(
                                tabs.iter().map(|&t| self.tab_shown(t, now).pane_status),
                            )
                        })
                        .flatten(),
                    drop_target: target == Some(g),
                    fade: 1.0,
                }
            })
            .collect()
    }
}

/// tab 栏和侧栏用的颜色（网格上方那一条不画底色，见 `tabbar::build`）：窗口失焦时底色换成
/// `chrome_inactive_bg`，像原生
/// 标题栏那样降低和内容区的反差：浅色主题变淡，深色主题变暗（kelp-shell.md §8.5）。tab 的
/// 文字颜色不变。
pub(super) fn chrome_colors(ui: &UiColors, focused: bool) -> UiColors {
    let mut colors = ui.clone();
    if !focused {
        colors.tab_bar_bg = ui.chrome_inactive_bg;
    }
    colors
}
