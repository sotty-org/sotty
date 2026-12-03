//! 无障碍的查询（`docs/design/macos-accessibility.md` §2、§7.2）：按范围、按点在活动 pane 的快照和
//! 网格之间换算，文本、光标和选区由 [`ViewText::a11y_view`] 给，不经过 Session；tab 条和侧栏上
//! 的元素（[`Session::a11y_chrome`]）和对它们的动作（[`Session::a11y_perform`]）。

use std::sync::atomic::AtomicU64;

use super::*;

/// tab 条和侧栏上 VoiceOver 要的东西（sotty.h 的 `sotty_window_a11y_chrome`），坐标是逻辑 pt。
#[derive(Clone, Debug, PartialEq)]
pub struct A11yChrome {
    /// 侧栏（含收起的侧栏）。tab 在上方时为 false。
    pub vertical: bool,
    /// 整条 tab 栏或整条侧栏；侧栏收起时为 None。
    pub bar: Option<Rect>,
    /// 终端区（所有 pane 和分隔线）。
    pub grid: Rect,
    /// 按画出来的顺序。
    pub items: Vec<A11yItem>,
}

impl A11yChrome {
    /// sotty.h 的 `sotty_window_a11y_chrome` 给的 JSON。带组名，不写日志。
    pub fn to_json(&self) -> String {
        let rect = |r: Rect| [r.x, r.y, r.w, r.h];
        let items: Vec<_> = self
            .items
            .iter()
            .map(|item| {
                let mut o = serde_json::Map::new();
                o.insert("kind".into(), item.kind().into());
                if let A11yItem::Tab { .. }
                | A11yItem::Group { .. }
                | A11yItem::TakeControl { .. } = item
                {
                    o.insert("id".into(), item.id().into());
                }
                o.insert("rect".into(), rect(item.rect()).into());
                match item {
                    A11yItem::Tab { visible, .. } => {
                        o.insert("visible".into(), (*visible).into());
                    }
                    A11yItem::Group {
                        visible, expanded, ..
                    } => {
                        o.insert("visible".into(), (*visible).into());
                        o.insert("expanded".into(), (*expanded).into());
                    }
                    _ => {}
                }
                if let Some(label) = item.label() {
                    o.insert("label".into(), label.into());
                }
                if let Some(value) = item.value() {
                    o.insert("value".into(), value.into());
                }
                if let Some(help) = item.help() {
                    o.insert("help".into(), help.into());
                }
                serde_json::Value::Object(o)
            })
            .collect();
        serde_json::json!({
            "orientation": if self.vertical { "vertical" } else { "horizontal" },
            "bar": self.bar.map(rect),
            "grid": rect(self.grid),
            "items": items,
        })
        .to_string()
    }
}

/// chrome 上的一个元素。种类的编号是 sotty.h 的 `SOTTY_A11Y_ITEM_*`（[`A11yItem::kind`]）。
#[derive(Clone, PartialEq)]
pub enum A11yItem {
    TakeControl {
        id: PaneId,
        rect: Rect,
        help: String,
    },
    Tab {
        id: TabId,
        rect: Rect,
        visible: bool,
    },
    /// 侧栏的组标题，或者 tab 在上方时的组标签。
    Group {
        id: u64,
        rect: Rect,
        visible: bool,
        expanded: bool,
        /// "组名, N tabs, 状态"。组名可能是项目的文件夹名，不写日志。
        label: String,
    },
    NewTab {
        rect: Rect,
    },
    SidebarToggle {
        rect: Rect,
        /// 侧栏收起着（按下是展开）。
        collapsed: bool,
    },
    GroupMenu {
        rect: Rect,
        by: GroupBy,
    },
    /// 角落里的重启按钮。
    Restart {
        rect: Rect,
        /// 和 tooltip 一样（[`UpdateInfo::tooltip`]）。
        help: String,
    },
    /// 角落里的共享图标。
    Share {
        rect: Rect,
        /// 和 tooltip 一样（`remote_share::icon_tooltip`）。可能带手机给的设备名，Debug 只给字节数。
        help: String,
    },
}

// 组的 label 只给字节数：组名可能是项目的文件夹名。A11yChrome 的 Debug 经过这里，也不带原文。
impl std::fmt::Debug for A11yItem {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            A11yItem::TakeControl { id, rect, .. } => f
                .debug_struct("TakeControl")
                .field("id", id)
                .field("rect", rect)
                .finish(),
            A11yItem::Tab { id, rect, visible } => f
                .debug_struct("Tab")
                .field("id", id)
                .field("rect", rect)
                .field("visible", visible)
                .finish(),
            A11yItem::Group {
                id,
                rect,
                visible,
                expanded,
                label,
            } => f
                .debug_struct("Group")
                .field("id", id)
                .field("rect", rect)
                .field("visible", visible)
                .field("expanded", expanded)
                .field("label_bytes", &label.len())
                .finish(),
            A11yItem::NewTab { rect } => f.debug_struct("NewTab").field("rect", rect).finish(),
            A11yItem::SidebarToggle { rect, collapsed } => f
                .debug_struct("SidebarToggle")
                .field("rect", rect)
                .field("collapsed", collapsed)
                .finish(),
            A11yItem::GroupMenu { rect, by } => f
                .debug_struct("GroupMenu")
                .field("rect", rect)
                .field("by", by)
                .finish(),
            A11yItem::Restart { rect, help } => f
                .debug_struct("Restart")
                .field("rect", rect)
                .field("help", help)
                .finish(),
            A11yItem::Share { rect, help } => f
                .debug_struct("Share")
                .field("rect", rect)
                .field("help_bytes", &help.len())
                .finish(),
        }
    }
}

impl A11yItem {
    pub const TAB: u8 = 0;
    pub const GROUP: u8 = 1;
    pub const NEW_TAB: u8 = 2;
    pub const SIDEBAR_TOGGLE: u8 = 3;
    pub const GROUP_MENU: u8 = 4;
    pub const RESTART: u8 = 5;
    pub const TAKE_CONTROL: u8 = 6;
    pub const SHARE: u8 = 7;

    pub fn kind(&self) -> u8 {
        match self {
            A11yItem::Tab { .. } => Self::TAB,
            A11yItem::Group { .. } => Self::GROUP,
            A11yItem::NewTab { .. } => Self::NEW_TAB,
            A11yItem::SidebarToggle { .. } => Self::SIDEBAR_TOGGLE,
            A11yItem::GroupMenu { .. } => Self::GROUP_MENU,
            A11yItem::Restart { .. } => Self::RESTART,
            A11yItem::TakeControl { .. } => Self::TAKE_CONTROL,
            A11yItem::Share { .. } => Self::SHARE,
        }
    }

    /// sotty.h 里的 id：tab 的编号、组的编号；按钮是 0。
    pub fn id(&self) -> u64 {
        match self {
            A11yItem::Tab { id, .. } => id.get(),
            A11yItem::TakeControl { id, .. } => id.get(),
            A11yItem::Group { id, .. } => *id,
            _ => 0,
        }
    }

    pub fn rect(&self) -> Rect {
        match self {
            A11yItem::Tab { rect, .. }
            | A11yItem::Group { rect, .. }
            | A11yItem::NewTab { rect }
            | A11yItem::SidebarToggle { rect, .. }
            | A11yItem::GroupMenu { rect, .. }
            | A11yItem::Restart { rect, .. }
            | A11yItem::Share { rect, .. }
            | A11yItem::TakeControl { rect, .. } => *rect,
        }
    }

    /// VoiceOver 读的名字（title-style，不带快捷键）。tab 的名字由前端照 TABS_CHANGED 拼，这里是
    /// None。
    pub fn label(&self) -> Option<&str> {
        match self {
            A11yItem::Tab { .. } => None,
            A11yItem::Group { label, .. } => Some(label),
            A11yItem::NewTab { .. } => Some("New Tab"),
            A11yItem::SidebarToggle {
                collapsed: true, ..
            } => Some("Show Sidebar"),
            A11yItem::SidebarToggle { .. } => Some("Hide Sidebar"),
            A11yItem::GroupMenu { .. } => Some(tabbar::GROUP_TABS_TOOLTIP),
            A11yItem::Restart { .. } => Some("Restart Sotty"),
            A11yItem::Share { .. } => Some("Share to iPhone"),
            A11yItem::TakeControl { .. } => Some("Take Back Control"),
        }
    }

    /// VoiceOver 停一会儿以后读的说明（sentence-style）：重启按钮、共享图标和各自的 tooltip 一样。
    pub fn help(&self) -> Option<&str> {
        match self {
            A11yItem::Restart { help, .. }
            | A11yItem::Share { help, .. }
            | A11yItem::TakeControl { help, .. } => Some(help),
            _ => None,
        }
    }

    /// 分组按钮的值：现在的分组方式，和菜单项同名。
    pub fn value(&self) -> Option<&'static str> {
        match self {
            A11yItem::GroupMenu { by, .. } => Some(context_menu::group_by_title(*by)),
            _ => None,
        }
    }
}

/// VoiceOver 对一个元素做的动作（sotty.h 的 `sotty_a11y_action_e`）。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum A11yAction {
    Press,
    Close,
    ShowMenu,
    ScrollToVisible,
}

impl A11yAction {
    pub fn from_raw(raw: u8) -> Option<Self> {
        Some(match raw {
            0 => A11yAction::Press,
            1 => A11yAction::Close,
            2 => A11yAction::ShowMenu,
            3 => A11yAction::ScrollToVisible,
            _ => return None,
        })
    }
}

/// 组的编号，所有窗口共用一个计数器，号不重复用。
fn next_group_id() -> u64 {
    static NEXT: AtomicU64 = AtomicU64::new(1);
    NEXT.fetch_add(1, Ordering::Relaxed)
}

/// 组标题、组标签的无障碍名字："Needs Attention, 3 tabs, Waiting for you"。状态只在画面上显示时
/// 有（收起时），用 tab 的状态说明的第一行。
fn group_label(header: &GroupHeader) -> String {
    let tabs = if header.count == 1 { "tab" } else { "tabs" };
    let mut label = format!("{}, {} {tabs}", header.title, header.count);
    if let Some(status) = header.status {
        let line = status.tooltip(false).lines().next().unwrap_or_default();
        label.push_str(", ");
        label.push_str(line);
    }
    label
}

/// `r` 和 `area` 沿排列方向有没有重叠（露出了一部分也算看得见）。
fn shows_in(r: Rect, area: Rect, vertical: bool) -> bool {
    let (a, b, lo, hi) = if vertical {
        (r.y, r.y + r.h, area.y, area.y + area.h)
    } else {
        (r.x, r.x + r.w, area.x, area.x + area.w)
    };
    b > lo && a < hi
}

impl View {
    /// 组刷新以后（`refresh_groups`）：现在的组没号的发新号，不在了的组丢掉它的号。
    pub(super) fn renumber_a11y_groups(&mut self) {
        let Some((by, groups)) = &self.groups else {
            self.a11y_group_ids.clear();
            return;
        };
        let mut ids = HashMap::with_capacity(groups.len());
        for g in groups {
            let key = (*by, g.key.clone());
            let id = self.a11y_group_ids.get(&key).copied();
            ids.insert(key, id.unwrap_or_else(next_group_id));
        }
        self.a11y_group_ids = ids;
    }
}

impl Session {
    /// `[loc, loc + len)` 在视图里的外框，物理像素，原点在视图左上角（网格的 padding、tab 栏都已经
    /// 算在里面）。`stamp` 是 [`ViewText::a11y_view`] 给的。快照换过、范围超出文本、那个 pane 不在
    /// 活动 tab 里（放大时被藏起来）时 None。
    pub fn a11y_range_rect(
        &self,
        win: WindowId,
        stamp: u64,
        loc: usize,
        len: usize,
    ) -> Option<(f64, f64, f64, f64)> {
        let (pane, layout) = self.windows.get(win)?.view_text.a11y_layout(stamp)?;
        let (rows, cols) = layout.cells(loc, len)?;
        let g = self.pane_geom(win, pane)?;
        let (cw, ch) = (f64::from(g.cell.0), f64::from(g.cell.1));
        Some((
            f64::from(g.origin.0) + f64::from(cols.start) * cw,
            f64::from(g.origin.1) + f64::from(rows.start) * ch,
            f64::from(cols.end - cols.start) * cw,
            f64::from(rows.end - rows.start) * ch,
        ))
    }

    /// 视图里一点（物理像素）落在文本的哪个下标上。网格外的点贴到最近的格子。`stamp` 和 None 的
    /// 情况同 [`Session::a11y_range_rect`]。
    pub fn a11y_index_at(&self, win: WindowId, stamp: u64, pos: (f64, f64)) -> Option<usize> {
        let (pane, layout) = self.windows.get(win)?.view_text.a11y_layout(stamp)?;
        let g = self.pane_geom(win, pane)?;
        Some(layout.index_at(cell_clamped(pos, g.origin, g.cell, g.grid).0))
    }
}

impl Session {
    /// tab 条和侧栏上现在的元素，按画出来的顺序（sotty.h 的 `sotty_window_a11y_chrome`）。按上一帧
    /// 排好的组和不算拖动的布局：栏里拖动排序时 tab 在原位。窗口不在、正在关或还没有视图时 None。
    pub fn a11y_chrome(&self, win: WindowId) -> Option<A11yChrome> {
        if self.closing(win) {
            return None;
        }
        let ws = self.windows.get(win)?;
        let w = ws.view.as_ref()?;
        let layout = ws.tab_layout(w);
        let vertical = w.chrome.placement != TabPlacement::Top;
        let mut items = Vec::new();
        // 遮罩上的收回按钮：VoiceOver 读按钮的标题，说明读遮罩上的每一行字。
        if let Some(mask) = self.instance_mask() {
            items.push(A11yItem::TakeControl {
                id: self.active_pane_id(win).unwrap_or(PaneId::from_raw(0)),
                rect: crate::remote_chrome::button(w.chrome.grid, &mask),
                help: mask.spoken(),
            });
        } else if let Some(tree) = ws.tabs.active().and_then(|tab| self.panes.tree(tab)) {
            let mut panes = crate::pane_tree::Layout::default();
            tree.layout(&layout_params(w), &mut panes);
            for (id, rect) in panes.panes {
                if let Some(notice) = self.panes.get(id).and_then(Pane::control_notice) {
                    let mask = crate::remote_chrome::Mask::compact(notice);
                    items.push(A11yItem::TakeControl {
                        id,
                        rect: crate::remote_chrome::button(rect, &mask),
                        help: mask.spoken(),
                    });
                }
            }
        }
        let shown = |r: Rect| r.w > 0.0 && r.h > 0.0;
        let mut buttons = Vec::new();
        if shown(layout.toggle) {
            buttons.push(A11yItem::SidebarToggle {
                rect: layout.toggle,
                collapsed: layout.collapsed,
            });
        }
        if shown(layout.plus) {
            buttons.push(A11yItem::NewTab { rect: layout.plus });
        }
        // 竖排时开关和加号在头部，排在 tab 前面；横排时加号跟在最后一个 tab 后面。
        buttons.sort_by(|a, b| a.rect().x.total_cmp(&b.rect().x));
        if vertical {
            items.append(&mut buttons);
        }
        if layout.collapsed {
            items.append(&mut buttons);
            return Some(A11yChrome {
                vertical,
                bar: None,
                grid: w.chrome.grid,
                items,
            });
        }
        if shown(layout.group) {
            items.push(A11yItem::GroupMenu {
                rect: layout.group,
                by: self.group_by,
            });
        }
        let rows = sidebar_rows(w, &ws.tabs)
            .unwrap_or_else(|| (0..ws.tabs.len()).map(tabbar::Row::Tab).collect());
        let headers = self.group_headers(ws, Instant::now());
        for row in rows {
            match row {
                tabbar::Row::Tab(i) => {
                    let (Some(id), Some(r)) = (ws.tabs.get(i), layout.tabs.get(i)) else {
                        continue;
                    };
                    items.push(A11yItem::Tab {
                        id,
                        rect: r.tab,
                        visible: shows_in(r.tab, layout.area, vertical),
                    });
                }
                tabbar::Row::Header(g) => {
                    let (Some((by, groups)), Some(header), Some(&rect)) =
                        (w.groups.as_ref(), headers.get(g), layout.headers.get(g))
                    else {
                        continue;
                    };
                    let Some(&id) = groups
                        .get(g)
                        .and_then(|group| w.a11y_group_ids.get(&(*by, group.key.clone())))
                    else {
                        continue;
                    };
                    items.push(A11yItem::Group {
                        id,
                        rect,
                        visible: shows_in(rect, layout.area, vertical),
                        expanded: !header.collapsed,
                        label: group_label(header),
                    });
                }
            }
        }
        items.append(&mut buttons);
        // 角落排在最后：上方布局时它在最右，footer 在侧栏最下面，和画的顺序一致。角落里从左到右：
        // 重启按钮，共享图标。
        if let Some(update) = self.update.as_ref().filter(|_| shown(layout.restart)) {
            items.push(A11yItem::Restart {
                rect: layout.restart,
                help: update.tooltip(),
            });
        }
        if shown(layout.share)
            && let Some(help) = self.share_tooltip()
        {
            items.push(A11yItem::Share {
                rect: layout.share,
                help,
            });
        }
        Some(A11yChrome {
            vertical,
            bar: Some(layout.bar),
            grid: w.chrome.grid,
            items,
        })
    }

    /// VoiceOver 对 chrome 上一个元素的动作（sotty.h 的 `sotty_window_a11y_perform`），和点了一样。
    /// 按现在的 [`Session::a11y_chrome`] 找；挂着 sheet、找不到、这一项不支持这个动作时返回 false，
    /// 记 debug（只记种类、编号和动作）。
    pub fn a11y_perform(&mut self, win: WindowId, kind: u8, id: u64, action: A11yAction) -> bool {
        // 和拖放一样：挂着 sheet（确认框）时不动 tab，免得新的确认顶掉还没答的那个。
        if self.sheet_shown(win) {
            debug!("a11y_perform: a sheet is up");
            return false;
        }
        let item = self.a11y_chrome(win).and_then(|c| {
            c.items
                .into_iter()
                .find(|item| item.kind() == kind && item.id() == id)
        });
        let Some(item) = item else {
            debug!("a11y_perform: no item {kind}/{id}");
            return false;
        };
        let done = match (&item, action) {
            (A11yItem::TakeControl { id, .. }, A11yAction::Press) => {
                self.take_local_control(*id).is_ok()
            }
            (A11yItem::Tab { id, .. }, A11yAction::Press) => {
                self.tab_select(win, *id);
                true
            }
            (A11yItem::Tab { id, .. }, A11yAction::Close) => {
                self.close_tab_asking(*id);
                true
            }
            (A11yItem::Tab { id, rect, .. }, A11yAction::ShowMenu) => {
                let scale = self.windows.view(win).map_or(1.0, |w| w.scale);
                let pos = (
                    f64::from(rect.x) * scale,
                    f64::from(rect.y + rect.h) * scale,
                );
                self.open_tab_menu(win, *id, pos)
            }
            (A11yItem::Group { id, .. }, A11yAction::Press) => {
                match self.a11y_group_index(win, *id) {
                    Some(g) => {
                        self.toggle_group(win, g);
                        true
                    }
                    None => false,
                }
            }
            (A11yItem::NewTab { .. }, A11yAction::Press) => {
                self.open_tab(win);
                true
            }
            (A11yItem::SidebarToggle { .. }, A11yAction::Press) => {
                self.toggle_sidebar(win);
                true
            }
            (A11yItem::GroupMenu { .. }, A11yAction::Press | A11yAction::ShowMenu) => {
                self.open_group_menu(win);
                true
            }
            (A11yItem::Restart { .. }, A11yAction::Press) => {
                self.restart_requested(Some(win));
                true
            }
            (A11yItem::Share { .. }, A11yAction::Press) => {
                self.share_icon_pressed();
                true
            }
            (
                A11yItem::Tab { rect, .. } | A11yItem::Group { rect, .. },
                A11yAction::ScrollToVisible,
            ) => {
                self.a11y_reveal(win, *rect);
                true
            }
            _ => false,
        };
        if !done {
            debug!("a11y_perform: {kind}/{id} does not take {action:?}");
        }
        done
    }

    /// 编号是 `id` 的组现在是第几个（`View::groups`）。
    fn a11y_group_index(&self, win: WindowId, id: u64) -> Option<usize> {
        let w = self.windows.view(win)?;
        let (by, groups) = w.groups.as_ref()?;
        groups
            .iter()
            .position(|g| w.a11y_group_ids.get(&(*by, g.key.clone())) == Some(&id))
    }

    /// 把 tab 条或侧栏平移到 `rect`（按现在的布局）整个露出来，和滚轮滚过去一样记下平移量。
    fn a11y_reveal(&mut self, win: WindowId, rect: Rect) {
        self.sync_tab_scroll(win);
        let Some(ws) = self.windows.get(win) else {
            return;
        };
        let Some(w) = ws.view.as_ref() else {
            return;
        };
        let area = ws.tab_layout(w).area;
        let vertical = w.chrome.placement != TabPlacement::Top;
        let (start, len, lo, avail) = if vertical {
            (rect.y, rect.h, area.y, area.h)
        } else {
            (rect.x, rect.w, area.x, area.w)
        };
        // 放不下整个时对齐开头。
        let delta = if start < lo || len > avail {
            start - lo
        } else if start + len > lo + avail {
            start + len - (lo + avail)
        } else {
            return;
        };
        let rows = sidebar_rows(w, &ws.tabs);
        let scroll = tabbar::scrolled_rows(
            &w.chrome,
            rows.as_deref(),
            &w.group_labels,
            ws.tabs.len(),
            w.tab_scroll,
            delta,
        );
        let Some(w) = self.windows.view_mut(win) else {
            return;
        };
        w.tab_scroll = scroll;
        self.redraw(win);
    }
}
