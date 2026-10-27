use super::*;
use crate::remote::{self, Error, Operation};
use crate::remote_direct::{Event, Message, Peer, ShareRequest};
use crate::remote_publish::Subscription;
use kelp_remote::{
    Server,
    wire::{self, AckStatus, Request, Response},
};
use kelp_term::input::{InputReceipt, InputStatus};

impl Session {
    /// 显式启用共享；配对材料仅通过返回值交给本地调用者。默认不监听网络。
    pub fn start_remote_direct(
        &mut self,
        bind: std::net::SocketAddr,
        host: &str,
    ) -> std::io::Result<kelp_remote::Pairing> {
        if self.direct.server.is_some() {
            return Err(std::io::Error::new(
                std::io::ErrorKind::AlreadyExists,
                "remote sharing is already running",
            ));
        }
        if host.is_empty() || host.len() > 253 || host.chars().any(char::is_whitespace) {
            return Err(std::io::Error::new(
                std::io::ErrorKind::InvalidInput,
                "invalid advertised host",
            ));
        }
        self.direct.instance = remote::id();
        let server = Server::start(
            bind,
            crate::remote_direct::proxy(
                self.direct.instance,
                self.main_tx.clone(),
                self.direct.revocations.clone(),
            ),
        )?;
        let pairing = server.pairing(host.to_owned());
        self.direct.server = Some(server);
        Ok(pairing)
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

    pub(super) fn direct_share(&mut self, request: ShareRequest) {
        let starting = matches!(request.action, kelp_ipc::RemoteShare::Start { .. });
        let result = match request.action {
            kelp_ipc::RemoteShare::Start { bind, host } => bind
                .parse()
                .map_err(|_| "invalid bind address".to_owned())
                .and_then(|bind| {
                    self.start_remote_direct(bind, &host)
                        .map_err(|e| e.to_string())
                })
                .and_then(|pair| {
                    serde_json::to_value(pair).map_err(|_| "could not create pairing".to_owned())
                }),
            kelp_ipc::RemoteShare::Stop => {
                self.stop_remote_direct();
                Ok(serde_json::json!({"stopped":true}))
            }
        };
        let started = starting && result.is_ok();
        let value = result.unwrap_or_else(|error| serde_json::json!({"error":error}));
        if request.reply.send(value).is_err() && started {
            self.stop_remote_direct();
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
                    self.direct.peers.insert(id, Peer::new(id, c, responses));
                    self.direct.catalog_at = Some(Instant::now());
                }
                Err(_) => responses.close(),
            },
            Event::Disconnected(id) => {
                if let Some(peer) = self.direct.peers.remove(&id) {
                    let _ = self.remote_disconnect(peer.connection);
                }
            }
            Event::Request(incoming) => {
                if incoming.responses.is_closed() {
                    return;
                }
                // 先取出peer，Session方法就不与连接表借用重叠。Incoming的容量票据处理后释放。
                if let Some(mut peer) = self.direct.peers.remove(&incoming.peer) {
                    let id = incoming.request.id();
                    if let Err(error) = self.direct_request(&mut peer, &incoming.request) {
                        let _ = peer.responses.send(Response::Error {
                            id: Some(id),
                            code: format!("{error:?}"),
                            message: "The request could not be completed.".into(),
                        });
                    }
                    self.direct.peers.insert(incoming.peer, peer);
                } else {
                    incoming.responses.close();
                }
            }
        }
    }

    fn direct_request(&mut self, peer: &mut Peer, request: &Request) -> Result<(), Error> {
        let id = request.id();
        let now = Instant::now();
        match request {
            Request::Hello { .. } => return Err(Error::InvalidInput),
            Request::Catalog { .. } => {
                peer.catalog = self.direct_catalog(peer.connection)?;
                peer.responses
                    .send(Response::Catalog {
                        id,
                        terminals: peer.catalog.clone(),
                    })
                    .map_err(|_| Error::Closed)?;
            }
            Request::Watch { terminal, rows, .. } => {
                if peer.views.len() >= 8 || *rows == 0 || *rows > 256 {
                    return Err(Error::Limit);
                }
                let terminal = PaneId::from_raw(*terminal);
                let pane = self.panes.get(terminal).ok_or(Error::MissingTerminal)?;
                let mut probe = kelp_core::RenderSnapshot::default();
                if pane
                    .core()
                    .lock()
                    .read_view(
                        kelp_core::ViewRequest {
                            start: kelp_core::ViewStart::Live,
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
                )
                .map_err(|_| Error::Closed);
                match subscription {
                    Ok(subscription) => {
                        peer.views
                            .insert(view.0, (view, terminal.get(), subscription));
                    }
                    Err(e) => {
                        let _ = self.remote_unwatch(peer.connection, view);
                        return Err(e);
                    }
                }
            }
            Request::Unwatch { view, .. } => {
                let (handle, terminal, subscription) =
                    peer.views.remove(view).ok_or(Error::MissingView)?;
                drop(subscription);
                peer.responses.remove_view(*view);
                self.remote_unwatch(peer.connection, handle)?;
                if !peer.views.values().any(|(_, t, _)| *t == terminal) {
                    peer.leases.remove(&terminal);
                    self.direct.revocations.remove(peer.id, terminal);
                }
                send_ok(peer, id)?;
            }
            Request::Acquire {
                view,
                cols,
                rows,
                cell_width,
                cell_height,
                ..
            } => {
                let (handle, terminal, _) = peer.views.get(view).ok_or(Error::MissingView)?;
                let terminal = *terminal;
                if peer.acquiring.len() >= 64 {
                    peer.responses.close();
                    return Err(Error::Limit);
                }
                let (lease, receipt) = self.remote_acquire(
                    peer.connection,
                    *handle,
                    geometry(*cols, *rows, *cell_width, *cell_height),
                    now,
                )?;
                peer.leases.insert(terminal, lease);
                peer.acquiring.push((terminal, lease, receipt));
                self.direct.revocations.add(
                    peer.id,
                    terminal,
                    self.panes
                        .get(PaneId::from_raw(terminal))
                        .unwrap()
                        .remote_cancel_handle(),
                    &peer.responses,
                );
                peer.responses
                    .send(Response::Control {
                        id,
                        terminal,
                        lease: lease.0,
                    })
                    .map_err(|_| Error::Closed)?;
                self.direct.catalog_at = Some(now);
            }
            Request::Renew {
                terminal, lease, ..
            } => {
                let lease = check_lease(peer, *terminal, *lease)?;
                self.remote_renew(peer.connection, PaneId::from_raw(*terminal), lease, now)?;
                send_ok(peer, id)?;
            }
            Request::Release {
                terminal, lease, ..
            } => {
                let lease = check_lease(peer, *terminal, *lease)?;
                self.remote_release(peer.connection, PaneId::from_raw(*terminal), lease, now)?;
                peer.leases.remove(terminal);
                self.direct.revocations.remove(peer.id, *terminal);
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
                let lease = check_lease(peer, *terminal, *lease)?;
                if peer.pending.len() >= 64 {
                    peer.responses.close();
                    return Err(Error::Limit);
                }
                let receipt = self.remote_operate(
                    peer.connection,
                    PaneId::from_raw(*terminal),
                    lease,
                    *seq,
                    Operation::Resize(geometry(*cols, *rows, *cell_width, *cell_height)),
                    now,
                )?;
                send_receipt(peer, id, receipt)?;
            }
            Request::Input {
                terminal,
                lease,
                seq,
                input,
                ..
            } => {
                let lease = check_lease(peer, *terminal, *lease)?;
                if peer.pending.len() >= 64 {
                    peer.responses.close();
                    return Err(Error::Limit);
                }
                let key;
                let op = match input {
                    wire::Input::Text { text } => Operation::Text(text),
                    wire::Input::Paste { text } => Operation::Paste(text),
                    wire::Input::Focus { focused } => Operation::Focus(*focused),
                    wire::Input::Key { key: name, mods } => {
                        key = named_key(name, *mods).inspect_err(|_| peer.responses.close())?;
                        Operation::Tap(&key)
                    }
                };
                let receipt = self.remote_operate(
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

    fn direct_catalog(&self, connection: remote::Connection) -> Result<Vec<wire::Terminal>, Error> {
        self.remote_catalog(connection).map(|list| {
            list.into_iter()
                .map(|t| {
                    let (owner, device, connected) = match t.owner {
                        remote::Owner::Local => (wire::Owner::Local, None, true),
                        remote::Owner::Unowned => (wire::Owner::Unowned, None, false),
                        remote::Owner::Remote { device, connected } => {
                            (wire::Owner::Remote, Some(device), connected)
                        }
                    };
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
                    }
                })
                .collect()
        })
    }

    pub(super) fn direct_tick(&mut self, now: Instant) {
        if self.direct.peers.is_empty() {
            self.direct.catalog_at = None;
            return;
        }
        let publish_catalog = self.direct.catalog_at.is_none_or(|t| t <= now);
        let mut peers = std::mem::take(&mut self.direct.peers);
        for peer in peers.values_mut() {
            peer.acquiring.retain(|(terminal, lease, receipt)| {
                match receipt.status() {
                    InputStatus::Accepted { .. } => true,
                    InputStatus::Written { .. } => false,
                    _ => {
                        // 初始resize失败也不能留下一个声称已成功接管的租约。
                        if self
                            .remote_release(
                                peer.connection,
                                PaneId::from_raw(*terminal),
                                *lease,
                                now,
                            )
                            .is_ok()
                        {
                            peer.leases.remove(terminal);
                            self.direct.revocations.remove(peer.id, *terminal);
                            let _ = peer.responses.send(Response::Error {
                                id: None,
                                code: "AcquireFailed".into(),
                                message: "The terminal size could not be applied.".into(),
                            });
                        }
                        false
                    }
                }
            });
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
                    peer.leases.remove(&terminal);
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
                && let Ok(catalog) = self.direct_catalog(peer.connection)
                && catalog != peer.catalog
            {
                peer.catalog = catalog;
                let _ = peer.responses.send(Response::Catalog {
                    id: 0,
                    terminals: peer.catalog.clone(),
                });
            }
        }
        self.direct.peers = peers;
        if publish_catalog {
            self.direct.catalog_at = Some(now + Duration::from_secs(1));
        }
    }
    pub(super) fn direct_deadline(&self) -> Option<Instant> {
        let receipts = self
            .direct
            .peers
            .values()
            .any(|p| !p.pending.is_empty() || !p.acquiring.is_empty())
            .then(|| Instant::now() + Duration::from_millis(8));
        self.direct.catalog_at.into_iter().chain(receipts).min()
    }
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
fn check_lease(peer: &Peer, terminal: u64, value: u64) -> Result<remote::Lease, Error> {
    peer.leases
        .get(&terminal)
        .copied()
        .filter(|l| l.0 == value)
        .ok_or(Error::StaleLease)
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
fn named_key(name: &str, mods: u8) -> Result<kelp_core::KeyEvent, Error> {
    use kelp_core::{Key, KeyEvent, KeyLocation, KeyState, Modifiers, NamedKey};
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
