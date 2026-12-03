//! Session 主线程上的远程入口。传输、认证、编码和快照比较均留在调用方锁外。
use super::*;
use crate::remote::{self, Connection, Error, Lease, Operation, RemoteControl, TerminalInfo};
use sotty_core::{ViewRead, ViewRequest};
use sotty_term::input::InputReceipt;

impl Session {
    /// 仅供已认证的进程内适配器；当前没有网络监听器。重连必须 open 新连接。
    pub fn remote_open(&mut self, device: &str) -> Result<Connection, Error> {
        if self.remote.connections.len() >= remote::MAX_CONNECTIONS {
            return Err(Error::Limit);
        }
        // 不允许设备名控制终端/布局，长度也在收集前限住。
        let name: String = device
            .chars()
            .filter(|c| {
                !c.is_control() && !matches!(*c, '\u{202a}'..='\u{202e}' | '\u{2066}'..='\u{2069}')
            })
            .take(64)
            .collect();
        let name = if name.trim().is_empty() {
            "Remote device".into()
        } else {
            name
        };
        let id = Connection(remote::id());
        self.remote.connections.insert(id, name);
        Ok(id)
    }

    pub fn remote_catalog(&self, connection: Connection) -> Result<Vec<TerminalInfo>, Error> {
        self.remote_connection(connection)?;
        let mut out: Vec<_> = self
            .panes
            .iter()
            .filter_map(|(id, pane)| {
                Some(TerminalInfo {
                    terminal: id,
                    tab: self.panes.tab_of(id)?,
                    title: pane.title.clone(),
                    cwd: pane.cwd(),
                    size: pane.size(),
                    owner: pane.control.owner(),
                    exited: pane.exited.is_some(),
                })
            })
            .collect();
        out.sort_by_key(|info| info.terminal);
        Ok(out)
    }

    pub fn remote_watch(
        &mut self,
        connection: Connection,
        terminal: PaneId,
    ) -> Result<remote::View, Error> {
        self.remote_connection(connection)?;
        if self.panes.get(terminal).is_none() {
            return Err(Error::MissingTerminal);
        }
        if self.remote.views.len() >= remote::MAX_VIEWS {
            return Err(Error::Limit);
        }
        let view = remote::View(remote::id());
        self.remote.views.insert(view, (connection, terminal));
        self.watched_changed(connection);
        Ok(view)
    }

    /// 每个 view 使用自己的输出缓冲；Held 时不可把旧输出当成新范围。关闭 view 后迟到调用失败。
    pub fn remote_read(
        &self,
        connection: Connection,
        view: remote::View,
        request: ViewRequest,
        out: &mut sotty_core::RenderSnapshot,
    ) -> Result<ViewRead, Error> {
        let id = self.remote_view(connection, view)?;
        let pane = self.panes.get(id).ok_or(Error::MissingTerminal)?;
        pane.core()
            .lock()
            .read_view(request, out)
            .ok_or(Error::Unsupported)
    }

    pub fn remote_unwatch(
        &mut self,
        connection: Connection,
        view: remote::View,
    ) -> Result<(), Error> {
        let id = self.remote_view(connection, view)?;
        self.remote.views.remove(&view);
        self.watched_changed(connection);
        if self.remote.instance.is_none()
            && !self
                .remote
                .views
                .values()
                .any(|&(c, p)| c == connection && p == id)
            && let Some(pane) = self.panes.get_mut(id)
            && pane
                .control
                .remote
                .as_ref()
                .is_some_and(|r| r.connection == connection)
        {
            pane.unown();
            self.remote.controlled.remove(&id);
            self.control_changed(id);
        }
        Ok(())
    }

    /// 主线程授予独占控制权；必须先 watch。获得租约后序号从 1 开始。
    /// 返回的 resize receipt 表示初始手机尺寸的排队结果；输入无需等它完成即可继续提交。
    pub fn remote_acquire(
        &mut self,
        connection: Connection,
        view: remote::View,
        size: GridSize,
        now: Instant,
    ) -> Result<(Lease, InputReceipt), Error> {
        self.remote_tick(now);
        if self.remote.instance.is_some() {
            return Err(Error::Busy);
        }
        let id = self.remote_view(connection, view)?;
        valid_size(size)?;
        let device = self
            .remote
            .connections
            .get(&connection)
            .ok_or(Error::MissingConnection)?
            .clone();
        let pane = self.panes.get_mut(id).ok_or(Error::MissingTerminal)?;
        if pane.exited.is_some() {
            return Err(Error::Closed);
        }
        if pane.control.remote.is_some() {
            return Err(Error::Busy);
        }
        // 核验后端能力，不通过普通 snapshot 消费桌面增量。
        let mut probe = sotty_core::RenderSnapshot::default();
        if pane
            .core()
            .lock()
            .read_view(
                ViewRequest {
                    start: sotty_core::ViewStart::Live,
                    rows: 1,
                },
                &mut probe,
            )
            .is_none()
        {
            return Err(Error::Unsupported);
        }
        pane.cancel_control_input();
        pane.control.authority.set_limit(64 * 1024);
        let valid = pane
            .control
            .authority
            .set_deadline(Some(now + remote::LEASE_TIME));
        pane.control.local = false;
        let control = RemoteControl::new(connection, device, now);
        let lease = control.lease;
        pane.control.remote = Some(control);
        self.remote.controlled.insert(id);
        let result = if valid {
            pane.remote_resize(size)
        } else {
            Err(Error::StaleLease)
        };
        if result.is_err() {
            pane.unown();
            self.remote.controlled.remove(&id);
        }
        self.control_changed(id);
        result.map(|receipt| (lease, receipt))
    }

    pub fn remote_renew(
        &mut self,
        connection: Connection,
        terminal: PaneId,
        lease: Lease,
        now: Instant,
    ) -> Result<(), Error> {
        self.remote_tick(now);
        self.remote_check(connection, terminal, lease)?;
        let pane = self.panes.get_mut(terminal).unwrap();
        let deadline = now + remote::LEASE_TIME;
        if !pane.control.authority.set_deadline(Some(deadline)) {
            pane.unown();
            self.remote.controlled.remove(&terminal);
            self.control_changed(terminal);
            return Err(Error::StaleLease);
        }
        pane.control.remote.as_mut().unwrap().deadline = deadline;
        Ok(())
    }

    /// 相同 lease + seq 至多提交一次；缓存淘汰后返回 UnknownOutcome，不重放未知输入。
    /// 合法的下一序号即使超限/无效也消耗，避免后续消息永久被卡住。
    pub fn remote_operate(
        &mut self,
        connection: Connection,
        terminal: PaneId,
        lease: Lease,
        seq: u64,
        operation: Operation<'_>,
        now: Instant,
    ) -> Result<InputReceipt, Error> {
        self.remote_tick(now);
        self.remote_check(connection, terminal, lease)?;
        let pane = self.panes.get_mut(terminal).unwrap();
        let control = pane.control.remote.as_ref().unwrap();
        if seq <= control.sequence {
            return control.previous(seq);
        }
        if control.sequence.checked_add(1) != Some(seq) {
            return Err(Error::OutOfOrder);
        }
        let validation = validate_operation(&operation);
        let key = match &operation {
            Operation::Key(k) if validation.is_ok() => Some((*k).clone()),
            _ => None,
        };
        let focus = match &operation {
            Operation::Focus(f) => Some(*f),
            _ => None,
        };
        let result = validation.and_then(|()| {
            if let Some(key) = &key {
                let pressed = &pane.control.remote.as_ref().unwrap().pressed;
                let held = pressed.iter().any(|k| same_key(k, key));
                if (key.state != sotty_core::KeyState::Press && !held)
                    || (!held && pressed.len() >= 64)
                {
                    return Err(Error::InvalidInput);
                }
            }
            match operation {
                Operation::Resize(size) => pane.remote_resize(size),
                input => pane.remote_input(input),
            }
        });
        if result.is_ok() {
            let r = pane.control.remote.as_mut().unwrap();
            if let Some(key) = key {
                r.pressed.retain(|k| !same_key(k, &key));
                if key.state != sotty_core::KeyState::Release {
                    r.pressed.push(key);
                }
            }
            if let Some(focused) = focus {
                r.focused = focused;
                if !focused {
                    r.pressed.clear();
                }
            }
        }
        pane.control
            .remote
            .as_mut()
            .unwrap()
            .record(seq, result.clone());
        result
    }

    pub fn remote_release(
        &mut self,
        connection: Connection,
        terminal: PaneId,
        lease: Lease,
        now: Instant,
    ) -> Result<(), Error> {
        self.remote_tick(now);
        self.remote_check(connection, terminal, lease)?;
        self.panes.get_mut(terminal).unwrap().unown();
        self.remote.controlled.remove(&terminal);
        self.control_changed(terminal);
        Ok(())
    }

    /// 立即使此连接和其所有操作失效。终端仍保留原尺寸，租约到期才移除设备提示。
    pub fn remote_disconnect(&mut self, connection: Connection) -> Result<(), Error> {
        self.remote
            .connections
            .remove(&connection)
            .ok_or(Error::MissingConnection)?;
        self.remote.views.retain(|_, (c, _)| *c != connection);
        if let Some(control) = self
            .remote
            .instance
            .as_mut()
            .filter(|r| r.connection == connection)
        {
            control.connected = false;
        }
        let mut changed = Vec::new();
        for (id, pane) in self.panes.iter_mut() {
            if let Some(r) = pane
                .control
                .remote
                .as_mut()
                .filter(|r| r.connection == connection)
            {
                r.connected = false;
                pane.cancel_control_input();
                changed.push(id);
            }
        }
        for id in changed {
            self.control_changed(id);
        }
        Ok(())
    }

    pub fn take_local_control(&mut self, terminal: PaneId) -> Result<(), Error> {
        if self.remote.instance.is_some() || self.remote.instance_unowned {
            self.take_local_instance_control();
            return Ok(());
        }
        let pane = self.panes.get_mut(terminal).ok_or(Error::MissingTerminal)?;
        if !pane.control.local {
            pane.restore_local_control();
            self.remote.controlled.remove(&terminal);
            self.control_changed(terminal);
        }
        Ok(())
    }

    pub(super) fn remote_tick(&mut self, now: Instant) {
        if self
            .remote
            .instance
            .as_ref()
            .is_some_and(|r| now >= r.deadline)
        {
            self.release_instance_control();
        }
        // 未启用远程时不扫描终端，也不增加定时唤醒。
        if self.remote.controlled.is_empty() && self.remote.views.is_empty() {
            return;
        }
        let changed: Vec<_> = self
            .remote
            .controlled
            .iter()
            .copied()
            .filter(|id| {
                self.panes.get(*id).is_none_or(|pane| {
                    pane.control
                        .remote
                        .as_ref()
                        .is_none_or(|r| now >= r.deadline || pane.exited.is_some())
                })
            })
            .collect();
        for id in changed {
            if let Some(pane) = self.panes.get_mut(id) {
                pane.unown();
            }
            self.remote.controlled.remove(&id);
            self.control_changed(id);
        }
        let watched = self.phone_pane();
        self.remote
            .views
            .retain(|_, (_, p)| self.panes.get(*p).is_some());
        // 手机在看的终端关了、丢掉了它的 view：遮罩换成这条连接还开着的那个（或者去掉那一行）。
        if self.phone_pane() != watched {
            self.instance_mask_changed();
        }
    }

    pub(super) fn remote_deadline(&self) -> Option<Instant> {
        self.remote
            .controlled
            .iter()
            .filter_map(|id| self.panes.get(*id))
            .filter_map(|p| p.control.remote.as_ref().map(|r| r.deadline))
            .chain(self.remote.instance.as_ref().map(|r| r.deadline))
            .min()
    }

    fn remote_connection(&self, connection: Connection) -> Result<(), Error> {
        self.remote
            .connections
            .contains_key(&connection)
            .then_some(())
            .ok_or(Error::MissingConnection)
    }
    fn remote_view(&self, connection: Connection, view: remote::View) -> Result<PaneId, Error> {
        self.remote_connection(connection)?;
        self.remote
            .views
            .get(&view)
            .filter(|(c, _)| *c == connection)
            .map(|(_, p)| *p)
            .ok_or(Error::MissingView)
    }
    fn remote_check(
        &self,
        connection: Connection,
        terminal: PaneId,
        lease: Lease,
    ) -> Result<(), Error> {
        self.remote_connection(connection)?;
        let pane = self.panes.get(terminal).ok_or(Error::MissingTerminal)?;
        if pane.exited.is_some() {
            return Err(Error::Closed);
        }
        pane.control
            .remote
            .as_ref()
            .filter(|r| r.connection == connection && r.lease == lease && r.connected)
            .map(|_| ())
            .ok_or(Error::StaleLease)
    }
}

fn valid_size(size: GridSize) -> Result<(), Error> {
    if size != size.clamped()
        || size.cell_width_px == 0
        || size.cell_height_px == 0
        || u32::from(size.cols) * u32::from(size.cell_width_px) > u32::from(u16::MAX)
        || u32::from(size.rows) * u32::from(size.cell_height_px) > u32::from(u16::MAX)
    {
        Err(Error::InvalidGeometry)
    } else {
        Ok(())
    }
}

fn validate_operation(operation: &Operation<'_>) -> Result<(), Error> {
    let limit = remote::MAX_INPUT_BYTES;
    match operation {
        Operation::Resize(size) => valid_size(*size),
        Operation::Text(s) | Operation::Paste(s) if s.len() > limit => Err(Error::Limit),
        Operation::Key(k) | Operation::Tap(k) => {
            if k.text.as_ref().is_some_and(|s| s.len() > limit) {
                Err(Error::Limit)
            } else {
                Ok(())
            }
        }
        _ => Ok(()),
    }
}

fn same_key(a: &sotty_core::KeyEvent, b: &sotty_core::KeyEvent) -> bool {
    a.unmodified == b.unmodified && a.location == b.location
}
