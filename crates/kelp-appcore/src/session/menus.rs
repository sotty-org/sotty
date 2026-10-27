use super::*;

impl Session {
    /// 在 tab（或它的 ×）上右键：弹 tab 菜单，不切换过去。返回 false 表示没点在 tab 上。
    pub(super) fn tab_context_menu(&mut self, win: WindowId, pos: (f64, f64)) -> bool {
        let Some(Hit::Tab(i) | Hit::Close(i)) = self.tab_bar_hit(win, pos) else {
            return false;
        };
        let Some(tab) = self.windows.get(win).and_then(|w| w.tabs.get(i)) else {
            return false;
        };
        self.open_tab_menu(win, tab, pos)
    }

    /// 弹 `tab` 的菜单，`pos` 见 [`Session::pop_up_context_menu`]。
    pub(super) fn open_tab_menu(&mut self, win: WindowId, tab: TabId, pos: (f64, f64)) -> bool {
        let Some(ws) = self.windows.get(win) else {
            return false;
        };
        let facts = Facts {
            has_selection: false,
            others: ws.tabs.len() > 1,
            after: !ws.tabs.after(tab).is_empty(),
            splits: false,
            group_by: self.group_by,
        };
        let items = context_menu::tab_menu(self.tab_placement(win));
        self.pop_up_context_menu(win, ContextTarget::Tab(tab), &items, facts, pos)
    }

    /// 在 tab 栏的空白处右键：弹挪 tab 栏的两项，侧栏里还有 Group Tabs。返回 false 表示不在 tab
    /// 栏里。栏里的按钮（+、侧栏开关、角落的重启按钮）没有自己的菜单，右键也是这一份。
    pub(super) fn bar_context_menu(&mut self, win: WindowId, pos: (f64, f64)) -> bool {
        let in_strip = self.windows.view(win).is_some_and(|w| {
            let (x, y) = Self::logical(w, pos);
            chrome::contains(w.chrome.tab_strip, x, y)
        });
        if !in_strip {
            return false;
        }
        self.open_bar_menu(win, pos)
    }

    /// 弹 tab 栏空白处的菜单，`pos` 见 [`Session::pop_up_context_menu`]。
    pub(super) fn open_bar_menu(&mut self, win: WindowId, pos: (f64, f64)) -> bool {
        let items = context_menu::bar_menu(self.tab_placement(win));
        let facts = Facts {
            group_by: self.group_by,
            ..Facts::default()
        };
        self.pop_up_context_menu(win, ContextTarget::TabBar, &items, facts, pos)
    }

    /// 按下侧栏顶上的分组按钮：在按钮左下角弹三种分组方式。选了以后和右键菜单里的 Group Tabs
    /// 一样走 [`Session::context_command`]。
    pub(super) fn open_group_menu(&mut self, win: WindowId) {
        let Some(ws) = self.windows.get(win) else {
            return;
        };
        let Some(w) = ws.view.as_ref() else {
            return;
        };
        let b = ws.tab_layout(w).group;
        if b.w <= 0.0 {
            return;
        }
        let pos = (f64::from(b.x) * w.scale, f64::from(b.y + b.h) * w.scale);
        let facts = Facts {
            group_by: self.group_by,
            ..Facts::default()
        };
        let items = context_menu::group_menu();
        self.pop_up_context_menu(win, ContextTarget::TabBar, &items, facts, pos);
    }

    /// tab 栏里右键：在 tab 上是 tab 菜单，空白处是 tab 栏菜单。
    pub(super) fn chrome_context_menu(&mut self, win: WindowId, pos: (f64, f64)) -> bool {
        self.tab_context_menu(win, pos) || self.bar_context_menu(win, pos)
    }

    /// 在终端区域右键：弹 Copy / Paste / Select All、分屏两项和 Move Pane to New Tab，指针下有链接时加上
    /// 链接的两项。右键先把焦点切到按下的 pane（`split_press`），菜单里的项都作用在它上面。
    pub(super) fn grid_context_menu(
        &mut self,
        win: WindowId,
        pos: (f64, f64),
        has_selection: bool,
    ) -> bool {
        let Some(tab) = self.active_tab(win) else {
            return false;
        };
        let link = self
            .link_under(win, pos)
            .and_then(|(id, l)| Some(self.panes.get(id)?.with_base(l)));
        let items = context_menu::grid_menu(link.as_ref().map(|l| {
            if l.is_path() {
                context_menu::LinkMenu::Path
            } else {
                context_menu::LinkMenu::Link
            }
        }));
        let facts = Facts {
            has_selection,
            splits: self.panes.tree(tab).is_some_and(|tree| tree.len() > 1),
            ..Facts::default()
        };
        self.pop_up_context_menu(win, ContextTarget::Grid { tab, link }, &items, facts, pos)
    }

    /// 在指针处弹右键菜单（前端派发 [`WindowEffect::PopupMenu`] 时推到这一轮事件处理之后再弹，
    /// 不在这里转嵌套的 run loop、也不持有内核锁）。`pos` 是物理像素。返回 false 表示这个平台还没有
    /// 右键菜单，这次按下照常处理。
    pub(super) fn pop_up_context_menu(
        &mut self,
        win: WindowId,
        target: ContextTarget,
        items: &[crate::spec::MenuItemSpec],
        facts: Facts,
        pos: (f64, f64),
    ) -> bool {
        #[cfg(target_os = "macos")]
        if let Some(w) = self.windows.view(win) {
            let at = (pos.0 / w.scale, pos.1 / w.scale);
            self.effects.push_window(
                w.id,
                WindowEffect::PopupMenu {
                    items: items.to_vec(),
                    at,
                    facts,
                },
            );
            self.context_target = Some((win, target));
            // 菜单接管鼠标，正在进行的手势收不到松开了：现在就结束。
            self.end_mouse_gesture(win, self.active_pane_id(win));
            if let Some(ws) = self.windows.get_mut(win) {
                ws.tab_drag = None;
                ws.pressed_close = None;
            }
            self.sync_thumbnail();
            self.redraw(win);
            return true;
        }
        let _ = (win, target, items, facts, pos);
        false
    }

    /// 右键菜单的项被选中。被点的 tab 已经关掉了（菜单开着时程序退出）就什么也不做。
    pub(super) fn context_command(&mut self, id: crate::spec::CommandId) {
        // 窗口放掉时目标一起清掉（菜单开着时窗口被关），迟到的选择落到这里丢掉。
        let Some((win, target)) = self.context_target.take() else {
            debug!("context menu item {id} chosen with no menu open; dropped");
            return;
        };
        let Some(item) = context_menu::item(id) else {
            return;
        };
        debug!("context menu {item:?}");
        // 挪 tab 栏、换分组方式不看点在哪个 tab 上，那个 tab 关掉了也照做。
        if let Some(placement) = context_menu::placement(item) {
            self.move_tabs(placement);
            return;
        }
        if let Some(by) = context_menu::group_by(item) {
            self.set_group_by(by);
            return;
        }
        match target {
            ContextTarget::TabBar => {}
            ContextTarget::Tab(tab) => {
                let Some(ws) = self
                    .windows
                    .get(win)
                    .filter(|w| w.tabs.iter().any(|t| t == tab))
                else {
                    return;
                };
                match tab_menu_action(item, tab) {
                    Some(TabMenuAction::OpenAfter(tab)) => self.open_tab_in(win, Some(tab), None),
                    Some(TabMenuAction::Rename(tab)) => self.begin_rename(tab),
                    Some(TabMenuAction::Close(tab)) => self.close_tab_asking(tab),
                    Some(TabMenuAction::CloseOthers(tab)) => {
                        let ids = ws.tabs.others(tab);
                        self.close_tabs(win, ids, crate::closing::CloseMany::Others);
                    }
                    Some(TabMenuAction::CloseAfter(tab)) => {
                        let ids = ws.seen_after(tab);
                        let kind = if self.tabs_vertical(win) {
                            crate::closing::CloseMany::Below
                        } else {
                            crate::closing::CloseMany::ToTheRight
                        };
                        self.close_tabs(win, ids, kind);
                    }
                    None => {}
                }
            }
            ContextTarget::Grid { tab, link } => {
                if self.active_tab(win) != Some(tab) {
                    return;
                }
                // 右键在网格上按下时焦点已经切到被点的 pane，命令作用在焦点 pane 上就是它。
                if let Some(action) = grid_menu_action(item) {
                    self.perform(win, action);
                    return;
                }
                match (item, link) {
                    (Item::OpenLink | Item::OpenFile, Some(link)) => self.open_hovered(win, &link),
                    (Item::CopyLink | Item::CopyPath, Some(link)) => {
                        self.host.clipboard_write(link.target().to_owned());
                    }
                    _ => {}
                }
            }
        }
    }

    /// 双击 tab、右键菜单的 Rename Tab：在 tab 标题上叠一个输入框就地改名，预填现在显示的
    /// 标题并全选。清空后提交是恢复程序设的标题（[`Session::renamed`]）。
    ///
    /// 结束方式和 Finder 一样：Return 提交，Esc 取消；点了别处（[`Session::mouse_button`]）、
    /// 执行命令（[`Session::perform`]）、切 tab、窗口失焦、标题挪了位置（窗口 resize、侧栏、
    /// tab 增减），都由这边提交（[`Session::commit_renames`]）；tab 被关掉时直接丢掉。正在改
    /// 别的 tab 时先提交那一个。标题只露出一部分（滚出了视野）时先把 tab 滚到完整露出来，
    /// 和切换 tab 时一样；还是看不全（侧栏收起了、矮得放不下一行）就不开始。侧栏还在滑、或者
    /// 拖到了待收起时 tab 不画在最终的位置上（[`Session::sliding_chrome`]），输入框对不上，下一帧
    /// 也会因为标题挪了位置被提交，也不开始。
    pub(super) fn begin_rename(&mut self, tab: TabId) {
        let Some(win) = self.windows.of_tab(tab) else {
            return;
        };
        self.commit_renames(win);
        if self.sliding_chrome(win, Instant::now()).is_some() {
            return;
        }
        let Some(prefill) = self.panes.focused(tab).map(|p| p.title.clone()) else {
            return;
        };
        let Some(i) = self
            .windows
            .get(win)
            .and_then(|w| w.tabs.iter().position(|t| t == tab))
        else {
            return;
        };
        self.sync_tab_scroll(win);
        let Some(ws) = self.windows.get_mut(win) else {
            return;
        };
        let count = ws.tabs.len();
        let pointer = ws.pointer;
        let tabs = &ws.tabs;
        let Some(w) = ws.view.as_mut() else {
            return;
        };
        let rows = sidebar_rows(w, tabs);
        let scroll = tabbar::reveal_rows(
            &w.chrome,
            rows.as_deref(),
            &w.group_labels,
            count,
            i,
            w.tab_scroll,
        );
        if scroll != w.tab_scroll {
            w.tab_scroll = scroll;
            // 指针下面换了一个 tab。
            w.tab_hover = None;
            if let Some(pos) = pointer {
                self.hover(win, pos);
            }
        }
        let Some(ws) = self.windows.get(win) else {
            return;
        };
        let Some(w) = ws.view.as_ref() else {
            return;
        };
        let layout = ws.arranged_tab_layout(w, self.torn_tab(ws));
        let Some(rect) = ws
            .title_rect(&layout, tab)
            .filter(|r| r.w > 0.0 && visible_in(layout.area, *r))
        else {
            return;
        };
        let active = ws.tabs.active() == Some(tab);
        self.inline_edit_id += 1;
        let id = self.inline_edit_id;
        let Some(w) = self.windows.view_mut(win) else {
            return;
        };
        w.renames.push(Renaming {
            id,
            tab,
            prefill: prefill.clone(),
            rect,
            ending: false,
        });
        self.effects.push_window(
            w.id,
            WindowEffect::BeginInlineEdit {
                id,
                rect,
                font_size: tabbar::TITLE_PT,
                font_weight: tabbar::title_font_weight(active),
                text: prefill,
            },
        );
        self.redraw(win);
    }

    /// 从这边提交 `win` 上正在进行的就地改名。结果照常经主线程队列回来
    /// （[`MainMsg::InlineEditEnded`]），那时才改名；已经在提交的不再发。
    pub(super) fn commit_renames(&mut self, win: WindowId) {
        let Some(w) = self.windows.view_mut(win) else {
            return;
        };
        for r in w.renames.iter_mut().filter(|r| !r.ending) {
            r.ending = true;
            self.effects.push_window(
                w.id,
                WindowEffect::EndInlineEdit {
                    id: r.id,
                    keep: true,
                },
            );
        }
    }

    /// `win` 里的 `tab` 要关了：它的就地改名丢掉，前端移走输入框、不回报。
    pub(super) fn discard_renames(&mut self, win: WindowId, tab: TabId) {
        let Some(w) = self.windows.view_mut(win) else {
            return;
        };
        let effects = &mut self.effects;
        w.renames.retain(|r| {
            let keep = r.tab != tab;
            if !keep {
                effects.push_window(
                    w.id,
                    WindowEffect::EndInlineEdit {
                        id: r.id,
                        keep: false,
                    },
                );
            }
            keep
        });
    }

    /// 就地改名结束了：提交就改名，取消什么也不做。编号对不上的（tab 关掉时丢掉的那次）不算。
    pub(super) fn inline_edit_ended(&mut self, id: u64, text: Option<String>) {
        // 按编号找是哪个窗口的。窗口已经放掉了、或者编辑已经丢掉了：迟到的结果丢掉（不打原文）。
        let Some((win, i)) = self.windows.iter().find_map(|ws| {
            let i = ws.view.as_ref()?.renames.iter().position(|r| r.id == id)?;
            Some((ws.id, i))
        }) else {
            debug!("inline edit {id} ended after it or its window went away; dropped");
            return;
        };
        let Some(w) = self.windows.view_mut(win) else {
            return;
        };
        let r = w.renames.remove(i);
        if let Some(name) = text {
            self.renamed(r.tab, &name, &r.prefill);
        }
        self.redraw(win);
    }

    pub(super) fn renamed(&mut self, tab: TabId, name: &str, prefill: &str) {
        let Some(pane) = self.panes.focused(tab) else {
            return;
        };
        if keeps_program_title(pane.custom_title(), prefill, name) {
            return;
        }
        self.rename_tab(tab, Some(name));
    }

    /// 打开链接：要先问的（[`LinkAction::Confirm`]）在 `win` 上问过再开。
    pub(super) fn open_link(&mut self, win: WindowId, uri: &str) {
        if let LinkAction::Confirm { scheme } = link_action(uri) {
            let spec = confirm_spec("Open this link?", confirm_detail(uri, &scheme), "Open");
            self.ask(Some(win), Pending::OpenLink(uri.to_owned()), spec);
        } else {
            launch_link(uri);
        }
    }

    /// ⌘点击、右键菜单打开指针下的链接。OSC 8 的照旧按 URI 处理；认出来的路径，和指向清单里
    /// 扩展名的本机 `file://` 网址（`docs/design/url-detect.md` §8 P5），用默认 app 打开。
    pub(super) fn open_hovered(&mut self, win: WindowId, link: &HoveredLink) {
        let home = std::env::var_os("HOME").map(PathBuf::from);
        match link {
            HoveredLink::Osc8(l) => self.open_link(win, &l.uri),
            HoveredLink::Detected(l) => match detected_open(l, home.as_deref()) {
                DetectedOpen::Path(path) => self.open_path(win, path),
                DetectedOpen::Link => self.open_link(win, &l.target),
                DetectedOpen::Refuse => warn!("refused to open a detected path"),
            },
        }
    }

    /// 用默认 app 打开本机的普通文件（§8 P4）。是符号链接就先问：LaunchServices 按链接最终指向的
    /// 文件选 app，一个叫 `a.png` 的链接可能指向脚本。目录（哪怕叫 `x.png`）、最终指向的不是普通
    /// 文件的都不开。用户点了才 lstat，这时弹权限框可以接受。日志不写路径原文。
    pub(super) fn open_path(&mut self, win: WindowId, path: PathBuf) {
        match std::fs::symlink_metadata(&path) {
            Ok(meta) if meta.file_type().is_symlink() => match std::fs::canonicalize(&path) {
                Ok(target) if target.is_file() => {
                    let detail = symlink_detail(&path, &target);
                    let spec = confirm_spec("Open this symbolic link?", detail, "Open");
                    self.ask(Some(win), Pending::OpenPath(path), spec);
                }
                Ok(_) => warn!("refused to open a symbolic link that doesn't point to a file"),
                Err(err) => warn!("can't open a detected path: {err}"),
            },
            Ok(meta) if meta.is_file() => launch_path(&path),
            Ok(_) => warn!("refused to open a detected path that isn't a file"),
            // 相对路径接错了目录、文件已经删了：左下角说一声（§9.5），只写文件名。
            Err(err) if err.kind() == std::io::ErrorKind::NotFound => {
                let name = path.file_name().unwrap_or(path.as_os_str());
                let name = display_uri(&name.to_string_lossy(), 80);
                self.show_status_notice(win, format!("Kelp couldn't find {name}."));
            }
            Err(err) => warn!("can't open a detected path: {err}"),
        }
    }

    /// 在状态条上显示一句提示，[`STATUS_NOTICE_SHOWN`] 以后消失（`window_timers`）。
    pub(super) fn show_status_notice(&mut self, win: WindowId, text: String) {
        let Some(w) = self.windows.view_mut(win) else {
            return;
        };
        w.status_notice = Some((text, Instant::now() + STATUS_NOTICE_SHOWN));
        self.redraw(win);
    }
}

/// 认出来的链接打开时走哪条路（[`Session::open_hovered`]）。
#[derive(Debug, PartialEq, Eq)]
pub(super) enum DetectedOpen {
    /// 本机文件，用默认 app 打开（[`Session::open_path`]）。
    Path(PathBuf),
    /// 网址，和 OSC 8 一样交给 [`link_action`]。
    Link,
    /// `~/` 开头但不知道 home 在哪，相对路径不知道接在哪个目录上，或者扩展名不在清单里。
    Refuse,
}

pub(super) fn detected_open(
    link: &crate::url_detect::DetectedLink,
    home: Option<&std::path::Path>,
) -> DetectedOpen {
    use crate::url_detect::{LinkKind, has_open_extension, path_for_open};
    match link.kind {
        // 展开以后不是绝对路径的（`HOME` 是相对的）由 `launch_path` 拦下。扩展名在识别时查过，这里
        // 按展开、去掉行号以后的路径再查一次：识别结果和屏上的字对不上时，不能让别的文字（比如
        // 一个 `.app`）当路径交给 open。
        LinkKind::Path => match path_for_open(&link.target, home, link.base.as_deref()) {
            Some(path) if path.to_str().is_some_and(has_open_extension) => DetectedOpen::Path(path),
            _ => DetectedOpen::Refuse,
        },
        // 只有本机的（host 为空或 localhost，解码后没有 NUL，见 `file_path`）、以清单里的扩展名结尾的
        // `file://` 才当路径；别的 `file://` 照旧在 Finder 里显示。
        LinkKind::Url => match link.target.split_once(':') {
            Some((scheme, rest)) if scheme.eq_ignore_ascii_case("file") => file_path(rest)
                .filter(|p| p.to_str().is_some_and(has_open_extension))
                .map_or(DetectedOpen::Link, DetectedOpen::Path),
            _ => DetectedOpen::Link,
        },
    }
}

/// 打开符号链接前的确认框正文：路径和它最终指向的文件（链接套链接时是最后一个，清理过的），再
/// 说明为什么要问。
fn symlink_detail(path: &std::path::Path, target: &std::path::Path) -> String {
    let mut lines = vec![
        display_uri(&path.to_string_lossy(), 300),
        format!("Points to: {}", display_uri(&target.to_string_lossy(), 300)),
    ];
    lines.push(String::new());
    lines.push(
        "The app that opens it is chosen by the file it points to, not by its name.".to_owned(),
    );
    lines.join("\n")
}

pub(super) fn tab_menu_action(item: Item, clicked: TabId) -> Option<TabMenuAction> {
    Some(match item {
        Item::NewTab | Item::DuplicateTab => TabMenuAction::OpenAfter(clicked),
        Item::RenameTab => TabMenuAction::Rename(clicked),
        Item::CloseTab => TabMenuAction::Close(clicked),
        Item::CloseOtherTabs => TabMenuAction::CloseOthers(clicked),
        Item::CloseTabsAfter => TabMenuAction::CloseAfter(clicked),
        Item::Copy
        | Item::Paste
        | Item::SelectAll
        | Item::OpenLink
        | Item::CopyLink
        | Item::OpenFile
        | Item::CopyPath
        | Item::MoveTabsTop
        | Item::MoveTabsLeft
        | Item::MoveTabsRight
        | Item::MovePaneToNewTab
        | Item::SplitRight
        | Item::SplitDown
        | Item::GroupTabs(_) => {
            return None;
        }
    })
}

/// 终端区右键菜单里不看链接的几项对应的命令。
pub(super) fn grid_menu_action(item: Item) -> Option<Action> {
    Some(match item {
        Item::Copy => Action::Copy,
        Item::Paste => Action::Paste,
        Item::SelectAll => Action::SelectAll,
        Item::SplitRight => Action::Split(SplitDir::Right),
        Item::SplitDown => Action::Split(SplitDir::Down),
        Item::MovePaneToNewTab => Action::MovePaneToNewTab,
        _ => return None,
    })
}

/// 就地改名原样提交了程序设的标题：不算起名字，否则之后程序再改标题就不跟着变了。
/// `prefill` 是预填的 `pane.title`，已经是 [`crate::tabbar::display_title`] 处理过的样子；
/// `name` 按存名字时的同一个函数处理后再比（`Pane::set_custom_title`），两边才一致。
pub(super) fn keeps_program_title(custom: Option<&str>, prefill: &str, name: &str) -> bool {
    custom.is_none() && crate::tabbar::display_title(name) == prefill
}

/// `r` 整个在 `area`（tab 栏露出来的区域）里面。
pub(super) fn visible_in(area: Rect, r: Rect) -> bool {
    r.x >= area.x && r.y >= area.y && r.x + r.w <= area.x + area.w && r.y + r.h <= area.y + area.h
}

pub(super) fn link_action(uri: &str) -> LinkAction {
    let Some((scheme, rest)) = uri.split_once(':') else {
        return LinkAction::Refuse;
    };
    // RFC 3986：scheme = ALPHA *( ALPHA / DIGIT / "+" / "-" / "." )
    let valid = scheme
        .chars()
        .next()
        .is_some_and(|c| c.is_ascii_alphabetic())
        && scheme
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || "+-.".contains(c));
    if !valid {
        return LinkAction::Refuse;
    }
    let scheme = scheme.to_ascii_lowercase();
    match scheme.as_str() {
        "http" | "https" if authority(rest).is_none() => LinkAction::Refuse,
        // 没有 userinfo、`\`、非 ASCII 或百分号编码的 host，才直接打开。
        "http" | "https" if web_link_concern(rest).is_none() => LinkAction::Open,
        "file" => file_path(rest).map_or(LinkAction::Refuse, LinkAction::Reveal),
        _ => LinkAction::Confirm { scheme },
    }
}

pub(super) fn authority(rest: &str) -> Option<Authority<'_>> {
    let after = rest.strip_prefix("//")?;
    // 浏览器（WHATWG URL）把 http(s) 里的 `\` 当成 `/`，所以它也是 authority 的结束。
    let end = after.find(['/', '?', '#', '\\']).unwrap_or(after.len());
    let auth = &after[..end];
    // userinfo 和 host 用最后一个 @ 分开（RFC 3986 里 host 不能含 @）。
    let (userinfo, host) = match auth.rsplit_once('@') {
        Some((user, host)) => (Some(user), host),
        None => (None, auth),
    };
    (!host.is_empty()).then_some(Authority { userinfo, host })
}

/// RFC 3986 意义上的 authority 里出现了 `\`。`https://evil.example\@github.com/` 看起来是
/// github.com，浏览器却会去 evil.example。
pub(super) fn authority_has_backslash(rest: &str) -> bool {
    rest.strip_prefix("//").is_some_and(|after| {
        let end = after.find(['/', '?', '#']).unwrap_or(after.len());
        after[..end].contains('\\')
    })
}

/// 不能直接打开的 http(s) 地址的原因。
pub(super) fn web_link_concern(rest: &str) -> Option<&'static str> {
    let auth = authority(rest)?;
    if authority_has_backslash(rest) {
        Some("backslash")
    } else if auth.userinfo.is_some() {
        Some("userinfo")
    } else if !auth.host.is_ascii() || auth.host.contains('%') {
        Some("host")
    } else {
        None
    }
}

/// 确认框的说明文字：scheme、host 各占一行（host 用 punycode 显示），然后是完整（清理过的）
/// URI，最后说明为什么要确认。
pub(super) fn confirm_detail(uri: &str, scheme: &str) -> String {
    use crate::sanitize::display_host;

    let rest = uri.split_once(':').map_or("", |(_, rest)| rest);
    let auth = authority(rest);
    let host = auth.as_ref().map(|a| display_host(a.host));
    let mut lines = vec![format!("Scheme: {scheme}")];
    if let Some(host) = &host {
        lines.push(format!("Host: {}", display_uri(host, 120)));
    }
    lines.push(String::new());
    lines.push(display_uri(uri, 300));
    lines.push(String::new());
    let goes_to = host
        .as_deref()
        .map(|h| display_uri(h, 120))
        .unwrap_or_default();
    lines.push(match (web_link_concern(rest), &auth) {
        (Some("backslash"), _) => format!(
            "The address contains a backslash, which browsers read as a slash. This link goes to {goes_to}."
        ),
        (Some("userinfo"), Some(Authority { userinfo: Some(user), .. })) => format!(
            "The text before \"@\" ({}) is a user name, not the site. This link goes to {goes_to}.",
            display_uri(user, 80)
        ),
        (Some("host"), _) => format!(
            "The host name uses non-ASCII or encoded characters, which can imitate another site. It is shown above as {goes_to}."
        ),
        _ => format!("It will be handed to the app registered for \"{scheme}:\" links."),
    });
    lines.join("\n")
}

/// `file://[localhost]/path` 里的本机路径，百分号编码已解开。别的主机、相对路径、解码失败都返回 None。
pub(super) fn file_path(rest: &str) -> Option<std::path::PathBuf> {
    use std::os::unix::ffi::OsStrExt;

    let after_slashes = rest.strip_prefix("//")?;
    let (host, path) = after_slashes.split_at(after_slashes.find('/')?);
    if !(host.is_empty() || host.eq_ignore_ascii_case("localhost")) {
        return None;
    }
    let path = path.split(['?', '#']).next().unwrap_or(path);
    let bytes = percent_decode(path)?;
    if bytes.contains(&0) {
        return None;
    }
    Some(std::path::PathBuf::from(std::ffi::OsStr::from_bytes(
        &bytes,
    )))
}

pub(super) fn percent_decode(s: &str) -> Option<Vec<u8>> {
    let mut out = Vec::with_capacity(s.len());
    let mut bytes = s.bytes();
    while let Some(b) = bytes.next() {
        if b == b'%' {
            let hi = (bytes.next()? as char).to_digit(16)?;
            let lo = (bytes.next()? as char).to_digit(16)?;
            out.push((hi * 16 + lo) as u8);
        } else {
            out.push(b);
        }
    }
    Some(out)
}
