use super::*;
use crate::remote::{self, Error, Operation};
use crate::remote_direct::{Catalog, Chat, Event, Message, Peer, Preview, ShareRequest};
use crate::remote_publish::{MirrorUse, Subscription};
use sotty_remote::wire::{self, AckStatus, Request, Response};
use sotty_term::input::{InputReceipt, InputStatus};

impl Session {
    /// 同 `sotty remote start`（[`Session::share_custom`]），配对材料经返回值交给调用者。身份
    /// 要当场读得到（内存存储）；还在后台读时返回 WouldBlock。
    pub fn start_remote_direct(
        &mut self,
        bind: std::net::SocketAddr,
        host: &str,
    ) -> std::io::Result<sotty_remote::Pairing> {
        let (tx, rx) = mpsc::channel();
        self.share_custom(bind, host.to_owned(), tx);
        let value = rx.try_recv().map_err(|_| {
            std::io::Error::new(
                std::io::ErrorKind::WouldBlock,
                "the pairing is still loading",
            )
        })?;
        if let Some(error) = value.get("error").and_then(serde_json::Value::as_str) {
            return Err(std::io::Error::other(error.to_owned()));
        }
        serde_json::from_value(value).map_err(std::io::Error::other)
    }

    pub fn stop_remote_direct(&mut self) {
        self.direct.instance = remote::id();
        self.direct.server = None;
        let peers = std::mem::take(&mut self.direct.peers);
        for (_, peer) in peers {
            peer.responses.close();
            self.direct.revocations.disconnected(peer.id);
            let _ = self.remote_disconnect(peer.connection);
        }
        self.direct.catalog_at = None;
    }

    /// `remote.share`（IPC）。Start 用持久身份，监听上了才回复（[`Session::share_custom`]）；
    /// 回复发不出去（CLI 已经超时走了）时停掉共享。Stop 和面板的 Stop 一样。
    pub(super) fn direct_share(&mut self, request: ShareRequest) {
        match request.action {
            sotty_ipc::RemoteShare::Start { bind, host } => match bind.parse() {
                Ok(bind) => self.share_custom(bind, host, request.reply),
                Err(_) => {
                    let _ = request
                        .reply
                        .send(serde_json::json!({"error": "invalid bind address"}));
                }
            },
            sotty_ipc::RemoteShare::Stop => {
                self.share_stop();
                let _ = request.reply.send(serde_json::json!({"stopped": true}));
            }
        }
    }

    pub(super) fn direct_message(&mut self, message: Message) {
        if message.instance != self.direct.instance || self.direct.server.is_none() {
            match message.event {
                Event::Connected(_, _, r) => r.close(),
                Event::Request(r) => r.responses.close(),
                Event::Disconnected(_) => {}
            }
            return;
        }
        match message.event {
            Event::Connected(_, _, responses) if responses.is_closed() => {}
            Event::Connected(id, device, responses) => match self.remote_open(&device) {
                Ok(c) => {
                    self.direct
                        .peers
                        .insert(id, Peer::new(id, device, c, responses));
                    self.direct.catalog_at = Some(Instant::now());
                }
                Err(_) => responses.close(),
            },
            Event::Disconnected(id) => {
                if let Some(peer) = self.direct.peers.remove(&id) {
                    let _ = self.remote_disconnect(peer.connection);
                }
            }
            Event::Request(mut incoming) => {
                if incoming.responses.is_closed() {
                    return;
                }
                // tab 请求的在途名额跟着它的回复走，回复写出去才让出。
                let mut slot = incoming.take_tab_slot();
                // 先取出peer，Session方法就不与连接表借用重叠。Incoming的容量票据处理后释放。
                if let Some(mut peer) = self.direct.peers.remove(&incoming.peer) {
                    let id = incoming.request.id();
                    if let Err(error) = self.direct_request(&mut peer, &incoming.request, &mut slot)
                    {
                        let _ = peer.responses.send_after_write(
                            Response::Error {
                                id: Some(id),
                                code: format!("{error:?}"),
                                message: "The request could not be completed.".into(),
                            },
                            slot.take(),
                        );
                    }
                    self.direct.peers.insert(incoming.peer, peer);
                } else {
                    incoming.responses.close();
                }
            }
        }
    }

    fn direct_request(
        &mut self,
        peer: &mut Peer,
        request: &Request,
        slot: &mut Option<sotty_remote::TabSlot>,
    ) -> Result<(), Error> {
        let id = request.id();
        let now = Instant::now();
        match request {
            Request::Hello { .. } => return Err(Error::InvalidInput),
            Request::Catalog { .. } => {
                let groups = self.direct_groups();
                peer.catalog = self.direct_catalog(peer.connection, &groups)?;
                peer.responses
                    .send(catalog_response(
                        id,
                        &peer.catalog,
                        self.instance_catalog_control(peer.connection),
                    ))
                    .map_err(|_| Error::Closed)?;
            }
            // 网络线程直接回复，不会送到这里。
            Request::Font { .. } => return Err(Error::Unsupported),
            Request::NewTab { .. } | Request::CloseTab { .. } => {
                self.direct_tab_op(peer, request, slot.take(), now)
            }
            Request::Watch { terminal, rows, .. } => {
                if peer.views.len() >= 8 || *rows == 0 || *rows > 256 {
                    return Err(Error::Limit);
                }
                let terminal = PaneId::from_raw(*terminal);
                let pane = self.panes.get(terminal).ok_or(Error::MissingTerminal)?;
                let mut probe = sotty_core::RenderSnapshot::default();
                if pane
                    .core()
                    .lock()
                    .read_view(
                        sotty_core::ViewRequest {
                            start: sotty_core::ViewStart::Live,
                            rows: 1,
                        },
                        &mut probe,
                    )
                    .is_none()
                {
                    return Err(Error::Unsupported);
                }
                let view = self.remote_watch(peer.connection, terminal)?;
                let pane = self.panes.get(terminal).ok_or(Error::MissingTerminal)?;
                // 可靠watching先入队，worker随后才允许发布第一帧。
                peer.responses
                    .send(Response::Watching { id, view: view.0 })
                    .map_err(|_| Error::Closed)?;
                let subscription = Subscription::start(
                    pane.core().clone(),
                    pane.wakeup.remote_signal(),
                    view.0,
                    *rows,
                    peer.responses.clone(),
                );
                self.direct_subscribed(peer, view, terminal, subscription)?;
            }
            Request::Mirror {
                terminal,
                replica,
                from,
                ..
            } => {
                if peer.views.len() >= 8 {
                    return Err(Error::Limit);
                }
                let terminal = PaneId::from_raw(*terminal);
                let pane = self.panes.get(terminal).ok_or(Error::MissingTerminal)?;
                // 副本和这个终端的内核是同一份源码才重放得出同样的状态。
                if pane.core().lock().replica_version() != Some(replica.as_str()) {
                    return Err(Error::Unsupported);
                }
                let view = self.remote_watch(peer.connection, terminal)?;
                let pane = self.panes.get(terminal).ok_or(Error::MissingTerminal)?;
                // 可靠的 watching 先入队，同一条队列里的 mirror 都排在它后面。
                peer.responses
                    .send(Response::Watching { id, view: view.0 })
                    .map_err(|_| Error::Closed)?;
                let uses = MirrorUse::get(&mut self.direct.mirrors, terminal.get(), pane.core());
                let subscription = Subscription::mirror(
                    pane.core().clone(),
                    pane.wakeup.remote_signal(),
                    view.0,
                    *from,
                    uses,
                    peer.responses.clone(),
                );
                self.direct_subscribed(peer, view, terminal, subscription)?;
            }
            // view 可能刚关掉，确认晚到了：不回错。
            Request::MirrorAck { view, seq, .. } => {
                if let Some((_, _, subscription)) = peer.views.get(view) {
                    subscription.ack(*seq);
                }
            }
            Request::Unwatch { view, .. } if peer.chats.remove(view).is_some() => {
                peer.responses.remove_view(*view);
                send_ok(peer, id)?;
            }
            Request::Unwatch { view, .. } => {
                let (handle, _, subscription) =
                    peer.views.remove(view).ok_or(Error::MissingView)?;
                drop(subscription);
                peer.responses.remove_view(*view);
                self.remote_unwatch(peer.connection, handle)?;
                send_ok(peer, id)?;
            }
            Request::Acquire { .. } => {
                let lease = self.remote_acquire_instance(peer.connection, now)?;
                peer.lease = Some(lease);
                for (terminal, pane) in self.panes.iter() {
                    self.direct.revocations.add(
                        peer.id,
                        terminal.get(),
                        pane.remote_cancel_handle(),
                        &peer.responses,
                    );
                }
                peer.responses
                    .send(Response::Control { id, lease: lease.0 })
                    .map_err(|_| Error::Closed)?;
                self.direct.catalog_at = Some(now);
            }
            Request::Renew { lease, .. } => {
                let lease = check_lease(peer, *lease)?;
                self.remote_renew_instance(peer.connection, lease, now)?;
                send_ok(peer, id)?;
            }
            Request::Release { lease, .. } => {
                let lease = check_lease(peer, *lease)?;
                self.remote_release_instance(peer.connection, lease, now)?;
                peer.lease = None;
                self.direct.revocations.disconnected(peer.id);
                self.direct.catalog_at = Some(now);
                send_ok(peer, id)?;
            }
            Request::Resize {
                terminal,
                lease,
                seq,
                cols,
                rows,
                cell_width,
                cell_height,
                ..
            } => {
                let lease = check_lease(peer, *lease)?;
                if peer.pending.len() >= 64 {
                    peer.responses.close();
                    return Err(Error::Limit);
                }
                let receipt = self.remote_operate_instance(
                    peer.connection,
                    PaneId::from_raw(*terminal),
                    lease,
                    *seq,
                    Operation::Resize(geometry(*cols, *rows, *cell_width, *cell_height)),
                    now,
                )?;
                send_receipt(peer, id, receipt)?;
            }
            Request::Type {
                terminal, input, ..
            } => {
                let pane = self
                    .panes
                    .get(PaneId::from_raw(*terminal))
                    .ok_or(Error::MissingTerminal)?;
                let typed = match input {
                    wire::Input::Text { text } => pane.commit_text(text),
                    // 只有 Mac 自己在控制时才写得进去（和 `Pane` 里的判断一样）。
                    wire::Input::Paste { text } => {
                        pane.paste(text);
                        pane.control.local
                    }
                    wire::Input::Key { key, mods } => {
                        let mut key = named_key(key, *mods)?;
                        let pressed = pane.key(&key);
                        key.state = sotty_core::KeyState::Release;
                        pane.key(&key) || pressed
                    }
                    wire::Input::Focus { .. } | wire::Input::Wheel { .. } => {
                        return Err(Error::InvalidInput);
                    }
                };
                if !typed {
                    return Err(Error::Busy);
                }
                send_ok(peer, id)?;
            }
            // 粘贴和回车分两次写：同一次写进去时 agent 可能把回车当成粘贴的一部分，消息留在输入框里没发。
            Request::Say { terminal, text, .. } => {
                let pane = self
                    .panes
                    .get(PaneId::from_raw(*terminal))
                    .ok_or(Error::MissingTerminal)?;
                if !pane.control.local {
                    return Err(Error::Busy);
                }
                pane.paste(text);
                if self.chat_agent(PaneId::from_raw(*terminal), now)
                    == Some(sotty_agents::AgentKind::Codex)
                {
                    self.direct.codex_said.push((
                        *terminal,
                        text.clone(),
                        std::time::SystemTime::now(),
                    ));
                }
                // 回车按下去才回 ok：手机等到这时再发下一条，两条不会粘在一个输入框里。
                self.direct
                    .says
                    .push((now + say_settle(text), *terminal, peer.id, id));
            }
            Request::Screen { terminal, .. } => {
                let text = self
                    .screen_text(PaneId::from_raw(*terminal))
                    .ok_or(Error::Unsupported)?;
                peer.responses
                    .send(Response::Screen { id, text })
                    .map_err(|_| Error::Closed)?;
            }
            // 认的是 Mac 现在画面上的菜单：手机按的那个已经不在了（在 Mac 上选过、换了一个），一个键也不按。
            Request::Answer {
                terminal,
                prompt,
                option,
                ..
            } => {
                let pane_id = PaneId::from_raw(*terminal);
                let menu = self
                    .screen_prompt(pane_id, now)
                    .filter(|menu| menu.key() == *prompt && (*option as usize) < menu.options.len())
                    .ok_or(Error::PromptChanged)?;
                let pane = self.panes.get(pane_id).ok_or(Error::MissingTerminal)?;
                if !pane.control.local {
                    return Err(Error::Busy);
                }
                for press in menu.presses(*option as usize) {
                    match press {
                        sotty_agents::prompt::Press::Text(text) => {
                            pane.commit_text(&text);
                        }
                        sotty_agents::prompt::Press::Key(name) => {
                            let mut key = named_key(name, 0)?;
                            pane.key(&key);
                            key.state = sotty_core::KeyState::Release;
                            pane.key(&key);
                        }
                    }
                }
                // 画面很快会变：下一次发 catalog 时重新看菜单。
                self.direct.catalog_at = Some(now);
                send_ok(peer, id)?;
            }
            Request::Chat { terminal, .. } => {
                if peer.chats.len() >= 4 {
                    return Err(Error::Limit);
                }
                self.chat_agent(PaneId::from_raw(*terminal), now)
                    .ok_or(Error::MissingChat)?;
                let view = peer.next_chat;
                peer.next_chat += 1;
                peer.responses
                    .send(Response::Watching { id, view })
                    .map_err(|_| Error::Closed)?;
                let mut chat = Chat {
                    terminal: *terminal,
                    session: String::new(),
                    reader: None,
                    prompt: None,
                };
                self.follow_chat(&mut chat, view, &peer.responses, now);
                // 会话或者记录还没有：先告诉手机现在是空的，不让它一直等第一批。
                if chat.reader.is_none() {
                    peer.responses
                        .send(Response::Chat {
                            view,
                            reset: true,
                            entries: Vec::new(),
                        })
                        .map_err(|_| Error::Closed)?;
                }
                self.send_prompt(&mut chat, view, &peer.responses, now);
                peer.chats.insert(view, chat);
            }
            Request::Input {
                terminal,
                lease,
                seq,
                input,
                ..
            } => {
                let lease = check_lease(peer, *lease)?;
                if peer.pending.len() >= 64 {
                    peer.responses.close();
                    return Err(Error::Limit);
                }
                let key;
                let op = match input {
                    wire::Input::Text { text } => Operation::Text(text),
                    wire::Input::Paste { text } => Operation::Paste(text),
                    wire::Input::Focus { focused } => Operation::Focus(*focused),
                    wire::Input::Wheel { lines, col, row } => Operation::Wheel(
                        *lines,
                        sotty_core::ViewPoint {
                            row: *row,
                            col: *col,
                        },
                    ),
                    wire::Input::Key { key: name, mods } => {
                        key = named_key(name, *mods).inspect_err(|_| peer.responses.close())?;
                        Operation::Tap(&key)
                    }
                };
                let receipt = self.remote_operate_instance(
                    peer.connection,
                    PaneId::from_raw(*terminal),
                    lease,
                    *seq,
                    op,
                    now,
                )?;
                send_receipt(peer, id, receipt)?;
            }
        }
        Ok(())
    }

    /// watching 已经入队以后，记下 view 的订阅；订阅起不来就撤掉这个 view。
    fn direct_subscribed(
        &mut self,
        peer: &mut Peer,
        view: remote::View,
        terminal: PaneId,
        subscription: std::io::Result<Subscription>,
    ) -> Result<(), Error> {
        match subscription {
            Ok(subscription) => {
                peer.views
                    .insert(view.0, (view, terminal.get(), subscription));
                Ok(())
            }
            Err(_) => {
                let _ = self.remote_unwatch(peer.connection, view);
                Err(Error::Closed)
            }
        }
    }

    /// 每个窗口现在的侧栏分组，按侧栏的规则现算（[`Session::sidebar_groups`]）。不用上一帧画出来
    /// 的组：被遮挡的窗口不画帧，那份组会停在旧状态上，和 catalog 里的状态对不上。不分组的窗口
    /// 没有。另外按文件夹分组的规则推出 catalog 的 `folders`（[`Session::folder_groups`]），
    /// 侧栏按什么分组都给。只在有连接时调。
    pub(super) fn direct_groups(&mut self) -> DirectGroups {
        let sidebar: HashMap<WindowId, Vec<crate::groups::Group>> = self
            .windows
            .ids()
            .into_iter()
            .filter_map(|win| Some((win, self.sidebar_groups(win)?)))
            .collect();
        let mut folders: Vec<Arc<std::path::Path>> = Vec::new();
        for win in self.window_order() {
            let groups = match sidebar.get(&win) {
                Some(groups) if self.group_by == GroupBy::Folder => groups.clone(),
                _ => self.folder_groups(win),
            };
            for group in groups {
                if let GroupKey::Folder(root) = group.key
                    && !folders.contains(&root)
                {
                    folders.push(root);
                }
            }
        }
        DirectGroups { sidebar, folders }
    }

    pub(super) fn direct_catalog(
        &self,
        connection: remote::Connection,
        groups: &DirectGroups,
    ) -> Result<Catalog, Error> {
        let now = Instant::now();
        let (tabs, rects) = self.direct_tabs(now, groups);
        let order: HashMap<PaneId, (usize, [f64; 4])> = rects
            .into_iter()
            .enumerate()
            .map(|(i, (pane, rect))| (pane, (i, rect)))
            .collect();
        let mut list = self.remote_catalog(connection)?;
        // 按 tab 的顺序、tab 里按 pane 树的顺序；不在任何窗口里的排在最后。
        list.sort_by_key(|t| {
            (
                order.get(&t.terminal).map_or(usize::MAX, |o| o.0),
                t.terminal,
            )
        });
        let terminals = list
            .into_iter()
            .map(|t| {
                let (owner, device, connected) = match t.owner {
                    remote::Owner::Local => (wire::Owner::Local, None, true),
                    remote::Owner::Unowned => (wire::Owner::Unowned, None, false),
                    remote::Owner::Remote { device, connected } => {
                        (wire::Owner::Remote, Some(device), connected)
                    }
                };
                let status = self.phone_status(t.terminal, now);
                wire::Terminal {
                    terminal: t.terminal.get(),
                    tab: t.tab.get(),
                    title: t.title,
                    cwd: t.cwd.map(|p| p.to_string_lossy().into_owned()),
                    cols: t.size.cols,
                    rows: t.size.rows,
                    owner,
                    device,
                    connected,
                    exited: t.exited,
                    rect: order.get(&t.terminal).map_or([0.0, 0.0, 1.0, 1.0], |o| o.1),
                    status,
                    agent: self.panes.get(t.terminal).and_then(|p| {
                        p.saved_agent()
                            .map(|r| r.agent.name().to_owned())
                            .or_else(|| p.agent_status(now)?.agent.map(|k| agent_name(&k)))
                    }),
                    preview: self
                        .direct
                        .previews
                        .get(&t.terminal.get())
                        .and_then(|p| p.shown.clone()),
                }
            })
            .collect();
        let fonts = self
            .direct
            .server
            .as_ref()
            .map(|s| s.fonts().list())
            .unwrap_or_default();
        let home = self.home_dir();
        let (folders, folder_dirs) = direct_folders(&groups.folders, home.as_deref());
        Ok(Catalog {
            home: home.is_some(),
            terminals,
            tabs,
            fonts,
            folders,
            folder_dirs,
        })
    }

    /// 所有窗口的 tab（窗口按最近成为 key window 的顺序），以及每个 pane 在所属 tab 布局里的
    /// 归一化矩形（按 tab、pane 树的顺序）。标题、状态、bypass 和 tab 条用同一套计算
    /// （[`Session::tab_title`]、[`Session::tab_shown`]）；分组是 [`Session::direct_groups`] 现算的。
    fn direct_tabs(
        &self,
        now: Instant,
        groups: &DirectGroups,
    ) -> (Vec<wire::Tab>, Vec<(PaneId, [f64; 4])>) {
        let home = self.home_dir();
        let mut tabs = Vec::new();
        let mut rects = Vec::new();
        let mut layout = Layout::default();
        for (window_index, win) in self.window_order().into_iter().enumerate() {
            let Some(ws) = self.windows.get(win) else {
                continue;
            };
            let groups = groups.sidebar.get(&win);
            let titles = groups.map(|g| crate::groups::titles(g, home.as_deref()));
            let params = ws.view.as_ref().map_or(
                LayoutParams {
                    area: Rect::new(0.0, 0.0, 800.0, 600.0),
                    scale: 1.0,
                    divider: SPLIT_DIVIDER,
                    min: (1.0, 1.0),
                },
                layout_params,
            );
            for (index, tab) in ws.tabs.iter().enumerate() {
                let shown = self.tab_shown(tab, now);
                let group = groups.zip(titles.as_ref()).and_then(|(groups, titles)| {
                    let g = groups.iter().position(|g| g.tabs.contains(&tab))?;
                    Some(wire::Group {
                        key: group_key(&groups[g].key),
                        title: titles[g].clone(),
                    })
                });
                tabs.push(wire::Tab {
                    tab: tab.get(),
                    window: win.0,
                    window_index: window_index as u32,
                    index: index as u32,
                    active: ws.tabs.active() == Some(tab),
                    title: self.tab_title(tab),
                    group,
                    focused: self.panes.focused_id(tab).map(PaneId::get),
                    status: shown.status.map(wire_status),
                    bypass: shown.bypass,
                });
                if let Some(tree) = self.panes.tree(tab) {
                    tree.layout_all(&params, &mut layout);
                    rects.extend(normalized(&layout.panes));
                }
            }
        }
        (tabs, rects)
    }

    /// 窗口从前到后：最近成为 key window 的在前，从没成为过的按打开顺序排在后面。
    pub(super) fn window_order(&self) -> Vec<WindowId> {
        let mut order: Vec<WindowId> = self
            .key_order
            .iter()
            .copied()
            .filter(|&w| self.windows.get(w).is_some())
            .collect();
        for win in self.windows.ids() {
            if !order.contains(&win) {
                order.push(win);
            }
        }
        order
    }

    pub(super) fn direct_tick(&mut self, now: Instant) {
        let (due, waiting) = std::mem::take(&mut self.direct.says)
            .into_iter()
            .partition(|&(at, ..)| at <= now);
        self.direct.says = waiting;
        for (_, terminal, peer, id) in due {
            if let Some(pane) = self.panes.get(PaneId::from_raw(terminal)) {
                let mut enter = named_key("Enter", 0).expect("Enter is a key name");
                pane.key(&enter);
                enter.state = sotty_core::KeyState::Release;
                pane.key(&enter);
            }
            if let Some(peer) = self.direct.peers.get(&peer) {
                let _ = send_ok(peer, id);
            }
        }
        if self.direct.peers.is_empty() {
            self.direct.catalog_at = None;
            // 没人看就不跟着读；重连时从记录末尾重新打开，不在主线程上补读这段时间写的全部内容。
            self.direct.previews.clear();
            return;
        }
        let publish_catalog = self.direct.catalog_at.is_none_or(|t| t <= now);
        if publish_catalog {
            self.direct
                .revocations
                .retain_terminals(&self.panes.iter().map(|(id, _)| id.get()).collect());
        }
        let groups = if publish_catalog {
            self.direct_groups()
        } else {
            DirectGroups::default()
        };
        if publish_catalog {
            self.match_codex_said(now);
            self.refresh_previews(now);
        }
        let mut peers = std::mem::take(&mut self.direct.peers);
        for peer in peers.values_mut() {
            // 终端关了就退订；agent 换了会话（/clear、resume）或者记录刚写出来，就跟上。
            if publish_catalog {
                peer.chats.retain(|view, chat| {
                    if self.panes.get(PaneId::from_raw(chat.terminal)).is_some() {
                        self.follow_chat(chat, *view, &peer.responses, now);
                        self.send_prompt(chat, *view, &peer.responses, now);
                        return true;
                    }
                    peer.responses.remove_view(*view);
                    let _ = peer.responses.send(Response::Error {
                        id: None,
                        code: "MissingTerminal".into(),
                        message: "The terminal has closed.".into(),
                    });
                    false
                });
            }
            peer.pending.retain(|(id, receipt)| {
                let status = receipt.status();
                if matches!(status, InputStatus::Accepted { .. }) {
                    return true;
                }
                let _ = peer.responses.send(ack(*id, status));
                false
            });
            let gone: Vec<_> = peer
                .views
                .iter()
                .filter(|(_, (_, terminal, _))| {
                    self.panes.get(PaneId::from_raw(*terminal)).is_none()
                })
                .map(|(v, _)| *v)
                .collect();
            for view in gone {
                if let Some((_, terminal, subscription)) = peer.views.remove(&view) {
                    drop(subscription);
                    self.direct.revocations.remove(peer.id, terminal);
                }
                peer.responses.remove_view(view);
                let _ = peer.responses.send(Response::Error {
                    id: None,
                    code: "MissingTerminal".into(),
                    message: "The terminal has closed.".into(),
                });
            }
            if publish_catalog
                && let Ok(catalog) = self.direct_catalog(peer.connection, &groups)
                && (catalog != peer.catalog
                    || peer.catalog_control.as_ref()
                        != Some(&self.instance_catalog_control(peer.connection)))
            {
                peer.catalog = catalog;
                peer.catalog_control = Some(self.instance_catalog_control(peer.connection));
                let _ = peer.responses.send(catalog_response(
                    0,
                    &peer.catalog,
                    self.instance_catalog_control(peer.connection),
                ));
            }
        }
        self.direct.peers = peers;
        if publish_catalog {
            self.direct.catalog_at = Some(now + Duration::from_secs(1));
            if let Some(server) = &self.direct.server {
                self.direct
                    .fonts
                    .refresh(&self.config.font.family, server.fonts(), now);
            }
        }
    }
    /// 主目录（`$HOME`）。新 tab 没有来源时的目录、catalog 的 Home 和分组标题都按它；测试里换成
    /// [`Session::test_home`]。
    pub(super) fn home_dir(&self) -> Option<PathBuf> {
        #[cfg(test)]
        if let Some(home) = &self.test_home {
            return home.clone();
        }
        std::env::var_os("HOME").map(PathBuf::from)
    }
    pub(super) fn direct_deadline(&self) -> Option<Instant> {
        let receipts = self
            .direct
            .peers
            .values()
            .any(|p| !p.pending.is_empty())
            .then(|| Instant::now() + Duration::from_millis(8));
        let says = self.direct.says.iter().map(|&(at, ..)| at);
        self.direct
            .catalog_at
            .into_iter()
            .chain(receipts)
            .chain(says)
            .min()
    }

    /// 这个终端里能读聊天的 agent：Claude Code 或 Codex。
    fn chat_agent(&self, terminal: PaneId, now: Instant) -> Option<sotty_agents::AgentKind> {
        use sotty_agents::{AgentKind, resume::Agent};
        let pane = self.panes.get(terminal)?;
        let kind = match pane.saved_agent().map(|r| r.agent) {
            Some(Agent::Claude) => AgentKind::Claude,
            Some(Agent::Codex) => AgentKind::Codex,
            Some(Agent::Agy) => return None,
            None => pane.agent_status(now)?.agent?,
        };
        matches!(kind, AgentKind::Claude | AgentKind::Codex).then_some(kind)
    }

    /// 这个终端里 agent 现在的会话：按 agent 自己报的（会话文件、打开的 rollout），/clear、
    /// resume 之后也是新的那个；新版 Codex 报不出来时用手机发的消息对上的那个。
    fn chat_session(
        &self,
        terminal: PaneId,
        now: Instant,
    ) -> Option<(sotty_agents::AgentKind, String)> {
        let kind = self.chat_agent(terminal, now)?;
        let session = match self.panes.get(terminal)?.saved_agent() {
            Some(saved) => saved.session.clone(),
            None => self.direct.codex_sessions.get(&terminal.get())?.clone(),
        };
        Some((kind, session))
    }

    /// 在 Codex 的记录里找手机刚发的消息，找到就记下那个终端的会话；一分钟还没找到就算了。
    fn match_codex_said(&mut self, now: Instant) {
        const WAIT: Duration = Duration::from_secs(60);
        let codex = |s: &Self, terminal: u64| {
            s.chat_agent(PaneId::from_raw(terminal), now) == Some(sotty_agents::AgentKind::Codex)
        };
        let gone: Vec<u64> = self
            .direct
            .codex_sessions
            .keys()
            .copied()
            .filter(|t| !codex(self, *t))
            .collect();
        for terminal in gone {
            self.direct.codex_sessions.remove(&terminal);
        }
        if self.direct.codex_said.is_empty() {
            return;
        }
        let Some(home) = self.home_dir() else {
            return;
        };
        for (terminal, text, at) in std::mem::take(&mut self.direct.codex_said) {
            match sotty_agents::transcript::codex_session_with(&text, at, &home) {
                Some(session) if codex(self, terminal) => {
                    self.direct.codex_sessions.insert(terminal, session);
                }
                None if at.elapsed().is_ok_and(|waited| waited < WAIT) => {
                    self.direct.codex_said.push((terminal, text, at));
                }
                _ => {}
            }
        }
    }

    /// 让聊天 view 跟上终端里现在的会话：换了会话先停掉旧的读、让手机清空；记录写出来了就开始读。
    fn follow_chat(
        &self,
        chat: &mut Chat,
        view: u64,
        responses: &sotty_remote::Responses,
        now: Instant,
    ) {
        let Some((kind, session)) = self.chat_session(PaneId::from_raw(chat.terminal), now) else {
            return;
        };
        if session != chat.session {
            if chat.reader.take().is_some() {
                let _ = responses.send(Response::Chat {
                    view,
                    reset: true,
                    entries: Vec::new(),
                });
            }
            chat.session = session;
        }
        if chat.reader.is_none()
            && let Some(path) = self
                .home_dir()
                .and_then(|home| sotty_agents::transcript::locate(&kind, &chat.session, &home))
        {
            chat.reader = Subscription::chat(path, kind, view, responses.clone()).ok();
        }
    }
    /// 终端现在屏幕上的文字。
    fn screen_text(&self, terminal: PaneId) -> Option<String> {
        let pane = self.panes.get(terminal)?;
        let mut snap = sotty_core::RenderSnapshot::default();
        {
            let core = pane.core().lock();
            let rows = core.grid_size().map_or(24, |s| s.rows);
            let _ = core.read_view(
                sotty_core::ViewRequest {
                    start: sotty_core::ViewStart::Live,
                    rows,
                },
                &mut snap,
            )?;
        }
        Some(crate::view_text::visible_text(&snap))
    }

    /// agent 在等人选的时候（tab 上是 blocked）画面上的菜单。
    fn screen_prompt(&self, terminal: PaneId, now: Instant) -> Option<sotty_agents::prompt::Prompt> {
        let blocked = matches!(
            self.panes.get(terminal)?.tab_status(now),
            Some(TabStatus::Blocked(_))
        );
        blocked
            .then(|| sotty_agents::prompt::parse(&self.screen_text(terminal)?))
            .flatten()
    }

    /// 手机上的状态。Claude 一轮结束 60 秒后的 idle_prompt 也记成 Blocked(Question)，画面上却没有
    /// 菜单：手机上只有真有菜单的才算等人回答，这种按做完了报。
    fn phone_status(&self, terminal: PaneId, now: Instant) -> Option<wire::Status> {
        let pane = self.panes.get(terminal)?;
        let status = pane.tab_status(now)?;
        let idle = status == TabStatus::Blocked(Some(sotty_agents::BlockedReason::Question))
            && pane
                .agent_status(now)
                .is_some_and(|s| s.agent == Some(sotty_agents::AgentKind::Claude))
            && self.screen_prompt(terminal, now).is_none();
        Some(if idle {
            wire::Status::Done
        } else {
            wire_status(status)
        })
    }

    /// 菜单变了（出现、换了、没了）就告诉这个聊天 view。
    fn send_prompt(
        &self,
        chat: &mut Chat,
        view: u64,
        responses: &sotty_remote::Responses,
        now: Instant,
    ) {
        let prompt = self
            .screen_prompt(PaneId::from_raw(chat.terminal), now)
            .map(|menu| wire::Prompt {
                key: menu.key(),
                title: menu.title,
                question: menu.question,
                body: menu.body,
                options: menu
                    .options
                    .into_iter()
                    .map(|c| wire::Choice {
                        label: c.label,
                        hint: c.hint,
                    })
                    .collect(),
            });
        if prompt != chat.prompt {
            chat.prompt = prompt.clone();
            let _ = responses.send(Response::Prompt { view, prompt });
        }
    }

    /// 列表上每个 agent 终端最后一条消息：跟着它的会话记录往下读，每次只读新写的。记录第一次
    /// 打开时只读尾部一小段，一次最多打开几个，不让主线程卡一下。
    fn refresh_previews(&mut self, now: Instant) {
        use sotty_agents::transcript::{Entry, Tail};
        const OPEN_PER_TICK: usize = 4;
        // Claude Code 的记录里夹着很大的请求原文，太少就读不到最后一条消息。
        const FIRST_BYTES: u64 = 1 << 20;
        const RETRY: Duration = Duration::from_secs(10);
        let Some(home) = self.home_dir() else {
            return;
        };
        let sessions: HashMap<u64, (sotty_agents::AgentKind, String)> = self
            .panes
            .iter()
            .filter_map(|(id, _)| Some((id.get(), self.chat_session(id, now)?)))
            .collect();
        let previews = &mut self.direct.previews;
        previews.retain(|t, p| sessions.get(t).is_some_and(|(_, s)| *s == p.session));
        let mut opened = 0;
        for (terminal, (kind, session)) in sessions {
            let preview = previews.entry(terminal).or_insert_with(|| Preview {
                session,
                tail: None,
                checked: None,
                shown: None,
            });
            let entries = match &mut preview.tail {
                Some((_, tail)) => tail.read().ok(),
                None if opened < OPEN_PER_TICK
                    && preview.checked.is_none_or(|t| now >= t + RETRY) =>
                {
                    opened += 1;
                    preview.checked = Some(now);
                    sotty_agents::transcript::locate(&kind, &preview.session, &home)
                        .and_then(|path| {
                            let (tail, entries) =
                                Tail::open(&path, kind, 64, FIRST_BYTES).ok()?;
                            preview.tail = Some((path, tail));
                            Some(entries)
                        })
                }
                None => continue,
            };
            let Some(entries) = entries else {
                // 记录被重写了：下次从头找。
                preview.tail = None;
                continue;
            };
            // 最后一条消息；读到的这段里没有消息（一直在调工具）时，第一次打开用最后一次工具调用。
            let message = entries.iter().rev().find_map(|e| match e {
                Entry::User { text, .. } => Some((text.clone(), false)),
                Entry::Agent(text) => Some((text.clone(), true)),
                _ => None,
            });
            let last = message.or_else(|| {
                preview.shown.is_none().then(|| {
                    entries.iter().rev().find_map(|e| match e {
                        Entry::Tool(tool) => Some((format!("{} {}", tool.name, tool.detail), true)),
                        _ => None,
                    })
                })?
            });
            let at = preview
                .tail
                .as_ref()
                .and_then(|(path, _)| std::fs::metadata(path).ok()?.modified().ok())
                .and_then(|t| t.duration_since(std::time::UNIX_EPOCH).ok())
                .map_or(0, |d| d.as_secs());
            if let Some((text, from_agent)) = last {
                preview.shown = Some(wire::Preview {
                    text: preview_line(&text),
                    from_agent,
                    at,
                });
            } else if let Some(shown) = &mut preview.shown {
                shown.at = at;
            }
        }
    }
}

/// 列表上一行：第一行有字的，去掉 Markdown 的标题、引用、列表记号和行内的代码、粗体记号。
fn preview_line(text: &str) -> String {
    let line = text
        .lines()
        .map(|l| l.trim().trim_start_matches(['#', '>', '-', '*', ' ']))
        .find(|l| !l.is_empty())
        .unwrap_or("")
        .replace("**", "")
        .replace('`', "");
    match line.char_indices().nth(160) {
        Some((cut, _)) => format!("{}…", &line[..cut]),
        None => line,
    }
}

/// 现算的分组（[`Session::direct_groups`]）。
#[derive(Default)]
pub(super) struct DirectGroups {
    /// 窗口 → 现在的侧栏分组；不分组的窗口没有。
    sidebar: HashMap<WindowId, Vec<crate::groups::Group>>,
    /// 按文件夹分组的项目根：窗口从前到后，窗口里按侧栏的组序，去重。
    folders: Vec<Arc<std::path::Path>>,
}

/// catalog 最多列几个文件夹，含最后的 Home。
pub(super) const MAX_FOLDERS: usize = 32;

/// 主目录不是哪个 tab 的文件夹分组时，`folders` 最后那项的 key。`new_tab` 对主目录一直认它和
/// `folder:<主目录>` 两种 key（[`Catalog::home`]、[`is_home_group_key`]）：主目录成为或者不再是分组、
/// key 换了以后，按旧 catalog 发的请求也找得到。
pub(super) const HOME_KEY: &str = "home";

/// `key` 是不是主目录 `home` 成为文件夹分组时的 key（`folder:<主目录>`，[`group_key`]）。按路径
/// 的组成部分比：写法带结尾斜杠或者中间 `.` 的 key 也认。两边都按 key 的规则替换过非 UTF-8 的
/// 字节再比。
pub(super) fn is_home_group_key(key: &str, home: &std::path::Path) -> bool {
    key.strip_prefix("folder:").is_some_and(|path| {
        std::path::Path::new(path) == std::path::Path::new(&*home.to_string_lossy())
    })
}

/// catalog 的 `folders` 和对应的目录：项目根按 `roots` 的顺序，最多 [`MAX_FOLDERS`] - 1 个，
/// key 与按文件夹分组时 `tabs[].group.key` 相同，标题按侧栏的规则（重名的往上加目录，这里在
/// 所有窗口的项目根之间区分）；最后是主目录，标题 Home。没有 `HOME` 时不列。项目根就是主目录
/// （在 ~ 里、上面没有 .git 的 tab）时不单列，最后那项的 key 换成这个分组的 key，`tabs[].group.key`
/// 总能对上 `folders` 里的一项；否则 key 是 [`HOME_KEY`]。
///
/// 主目录按组成部分比（`$HOME` 结尾的斜杠不算）。是分组时 key、路径和目录都用那个项目根，不用
/// `$HOME` 的原样写法；不是分组时去掉结尾的斜杠和中间的 `.`，和它当分组时的 key、路径一样。
pub(super) fn direct_folders(
    roots: &[Arc<std::path::Path>],
    home: Option<&std::path::Path>,
) -> (Vec<wire::Folder>, Vec<Arc<std::path::Path>>) {
    let mut keys = HashSet::new();
    let home_root = home.and_then(|home| roots.iter().find(|root| ***root == *home));
    let roots: Vec<Arc<std::path::Path>> = roots
        .iter()
        .filter(|root| Some(&***root) != home)
        // 非 UTF-8 的路径替换以后可能撞 key；撞了只留第一个，key 才能对回唯一的目录。
        .filter(|root| keys.insert(group_key(&GroupKey::Folder((*root).clone()))))
        .take(MAX_FOLDERS - 1)
        .cloned()
        .collect();
    let titles = crate::groups::folder_titles(&roots, home);
    let mut folders: Vec<wire::Folder> = roots
        .iter()
        .zip(titles)
        .map(|(root, title)| wire::Folder {
            key: group_key(&GroupKey::Folder(root.clone())),
            title,
            path: root.to_string_lossy().into_owned(),
        })
        .collect();
    let mut dirs = roots;
    if let Some(home) = home {
        let (key, home) = match home_root {
            Some(root) => (group_key(&GroupKey::Folder(root.clone())), root.clone()),
            None => (
                HOME_KEY.into(),
                Arc::from(home.components().collect::<std::path::PathBuf>()),
            ),
        };
        folders.push(wire::Folder {
            key,
            title: "Home".into(),
            path: home.to_string_lossy().into_owned(),
        });
        dirs.push(home);
    }
    (folders, dirs)
}

fn catalog_response(id: u64, catalog: &Catalog, control: wire::HostControl) -> Response {
    Response::Catalog {
        id,
        terminals: catalog.terminals.clone(),
        control,
        tabs: catalog.tabs.clone(),
        fonts: catalog.fonts.clone(),
        folders: catalog.folders.clone(),
    }
}

fn wire_status(status: TabStatus) -> wire::Status {
    match status {
        TabStatus::Working => wire::Status::Working,
        TabStatus::Blocked(_) => wire::Status::Blocked,
        TabStatus::Done => wire::Status::Done,
        TabStatus::DoneSeen => wire::Status::DoneSeen,
        TabStatus::Error => wire::Status::Error,
    }
}

/// 分组的不透明 key：同一种分组方式里同组的 tab 相同。
fn group_key(key: &crate::groups::GroupKey) -> String {
    use crate::groups::GroupKey;
    match key {
        GroupKey::NeedsAttention => "needs_attention".into(),
        GroupKey::Working => "working".into(),
        GroupKey::Other => "other".into(),
        GroupKey::Folder(root) => format!("folder:{}", root.to_string_lossy()),
    }
}

/// 布局里 pane 的矩形按它们的外接矩形归一化到 0–1，保留 4 位小数。
pub(super) fn normalized(panes: &[(PaneId, Rect)]) -> Vec<(PaneId, [f64; 4])> {
    let edges = |r: &Rect| {
        let [x, y, w, h] = [r.x, r.y, r.w, r.h].map(f64::from);
        (x, y, x + w, y + h)
    };
    let (x0, y0, x1, y1) = panes.iter().fold(
        (f64::MAX, f64::MAX, f64::MIN, f64::MIN),
        |(x0, y0, x1, y1), (_, r)| {
            let (a, b, c, d) = edges(r);
            (x0.min(a), y0.min(b), x1.max(c), y1.max(d))
        },
    );
    let (w, h) = (x1 - x0, y1 - y0);
    let round = |v: f64| ((v * 10_000.0).round() / 10_000.0).clamp(0.0, 1.0);
    panes
        .iter()
        .map(|(pane, r)| {
            let (a, b, c, d) = edges(r);
            let rect = if w > 0.0 && h > 0.0 {
                [
                    round((a - x0) / w),
                    round((b - y0) / h),
                    round((c - a) / w),
                    round((d - b) / h),
                ]
            } else {
                [0.0, 0.0, 1.0, 1.0]
            };
            (*pane, rect)
        })
        .collect()
}

fn geometry(cols: u16, rows: u16, cell_width: u16, cell_height: u16) -> GridSize {
    GridSize {
        cols: if cols > 512 || rows > 256 || usize::from(cols) * usize::from(rows) > 16384 {
            0
        } else {
            cols
        },
        rows,
        cell_width_px: cell_width,
        cell_height_px: cell_height,
    }
}
fn check_lease(peer: &Peer, value: u64) -> Result<remote::Lease, Error> {
    peer.lease.filter(|l| l.0 == value).ok_or(Error::StaleLease)
}
fn send_ok(peer: &Peer, id: u64) -> Result<(), Error> {
    peer.responses
        .send(Response::Ack {
            id,
            status: AckStatus::Ok,
            written: 0,
        })
        .map_err(|_| Error::Closed)
}
fn ack(id: u64, status: InputStatus) -> Response {
    let (status, written) = match status {
        InputStatus::Accepted { written } => (AckStatus::Accepted, written),
        InputStatus::Written { bytes } => (AckStatus::Written, bytes),
        InputStatus::Canceled => (AckStatus::Canceled, 0),
        InputStatus::Partial { written } => (AckStatus::Partial, written),
        InputStatus::Failed { written } | InputStatus::Transferred { written, .. } => {
            (AckStatus::Failed, written)
        }
    };
    Response::Ack {
        id,
        status,
        written,
    }
}
fn send_receipt(peer: &mut Peer, id: u64, receipt: InputReceipt) -> Result<(), Error> {
    let status = receipt.status();
    peer.responses
        .send(ack(id, status))
        .map_err(|_| Error::Closed)?;
    if matches!(status, InputStatus::Accepted { .. }) {
        peer.pending.push((id, receipt));
    }
    Ok(())
}
fn named_key(name: &str, mods: u8) -> Result<sotty_core::KeyEvent, Error> {
    use sotty_core::{Key, KeyEvent, KeyLocation, KeyState, Modifiers, NamedKey};
    let key = if name.chars().count() == 1 {
        Key::Char(name.chars().next().unwrap())
    } else {
        Key::Named(match name {
            "Enter" => NamedKey::Enter,
            "Tab" => NamedKey::Tab,
            "Backspace" => NamedKey::Backspace,
            "Escape" => NamedKey::Escape,
            "ArrowUp" => NamedKey::ArrowUp,
            "ArrowDown" => NamedKey::ArrowDown,
            "ArrowLeft" => NamedKey::ArrowLeft,
            "ArrowRight" => NamedKey::ArrowRight,
            "Home" => NamedKey::Home,
            "End" => NamedKey::End,
            "PageUp" => NamedKey::PageUp,
            "PageDown" => NamedKey::PageDown,
            "Delete" => NamedKey::Delete,
            _ => return Err(Error::InvalidInput),
        })
    };
    if mods > 15 {
        return Err(Error::InvalidInput);
    }
    let mut modifiers = Modifiers::empty();
    for (bit, flag) in [
        (1, Modifiers::SHIFT),
        (2, Modifiers::ALT),
        (4, Modifiers::CTRL),
        (8, Modifiers::SUPER),
    ] {
        if mods & bit != 0 {
            modifiers |= flag;
        }
    }
    Ok(KeyEvent {
        logical: key,
        unmodified: key,
        base_layout: None,
        location: KeyLocation::Standard,
        state: KeyState::Press,
        mods: modifiers,
        text: None,
    })
}

fn agent_name(kind: &sotty_agents::AgentKind) -> String {
    use sotty_agents::AgentKind;
    match kind {
        AgentKind::Claude => "claude".into(),
        AgentKind::Codex => "codex".into(),
        AgentKind::Agy => "agy".into(),
        AgentKind::Other(app) => app.clone(),
    }
}

/// 粘贴以后等多久再按回车：agent 收下粘贴要时间，长消息按大约每毫秒 1 KB 多等一点。
fn say_settle(text: &str) -> Duration {
    Duration::from_millis(500 + text.len() as u64 / 1024)
}
