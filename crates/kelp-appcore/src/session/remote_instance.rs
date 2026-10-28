//! 一份实例租约管理所有pane的输入权限，内容订阅和终端尺寸各自独立。
use super::*;
use crate::remote::{self, Connection, Error, Lease, Operation, RemoteControl};
use kelp_remote::wire;
use kelp_term::input::InputReceipt;

impl Session {
    pub fn remote_acquire_instance(
        &mut self,
        connection: Connection,
        now: Instant,
    ) -> Result<Lease, Error> {
        self.remote_tick(now);
        let device = self
            .remote
            .connections
            .get(&connection)
            .ok_or(Error::MissingConnection)?
            .clone();
        if self.remote.instance.is_some() || !self.remote.controlled.is_empty() {
            return Err(Error::Busy);
        }
        let control = RemoteControl::new(connection, device, now);
        let lease = control.lease;
        for (_, pane) in self.panes.iter_mut() {
            prepare(pane, &control);
        }
        self.remote.instance = Some(control);
        self.remote.instance_unowned = false;
        let ids: Vec<_> = self.panes.iter().map(|(id, _)| id).collect();
        self.remote.controlled.extend(ids.iter().copied());
        for id in ids {
            self.control_changed(id);
        }
        Ok(lease)
    }

    pub fn remote_renew_instance(
        &mut self,
        connection: Connection,
        lease: Lease,
        now: Instant,
    ) -> Result<(), Error> {
        self.remote_tick(now);
        self.check_instance(connection, lease)?;
        let deadline = now + remote::LEASE_TIME;
        let mut valid = true;
        for (_, pane) in self.panes.iter_mut() {
            valid &= pane.control.authority.set_deadline(Some(deadline));
            if let Some(r) = pane.control.remote.as_mut() {
                r.deadline = deadline;
            }
        }
        if !valid {
            self.release_instance_control();
            return Err(Error::StaleLease);
        }
        self.remote.instance.as_mut().unwrap().deadline = deadline;
        Ok(())
    }

    pub fn remote_operate_instance(
        &mut self,
        connection: Connection,
        terminal: PaneId,
        lease: Lease,
        seq: u64,
        operation: Operation<'_>,
        now: Instant,
    ) -> Result<InputReceipt, Error> {
        self.remote_tick(now);
        self.check_instance(connection, lease)?;
        let control = self.remote.instance.as_ref().unwrap();
        if seq <= control.sequence {
            return control.previous(seq);
        }
        if control.sequence.checked_add(1) != Some(seq) {
            return Err(Error::OutOfOrder);
        }
        let result = (|| {
            if !self
                .remote
                .views
                .values()
                .any(|&(c, p)| c == connection && p == terminal)
            {
                return Err(Error::MissingView);
            }
            let pane = self.panes.get(terminal).ok_or(Error::MissingTerminal)?;
            let local_sequence = pane
                .control
                .remote
                .as_ref()
                .ok_or(Error::StaleLease)?
                .sequence
                + 1;
            self.remote_operate(connection, terminal, lease, local_sequence, operation, now)
        })();
        self.remote
            .instance
            .as_mut()
            .unwrap()
            .record(seq, result.clone());
        result
    }

    pub fn remote_release_instance(
        &mut self,
        connection: Connection,
        lease: Lease,
        now: Instant,
    ) -> Result<(), Error> {
        self.remote_tick(now);
        self.check_instance(connection, lease)?;
        self.release_instance_control();
        Ok(())
    }

    /// `connection` 现在凭 `lease` 控制着整个实例（过期、被收回、断线都不算）。
    pub(super) fn holds_instance(
        &mut self,
        connection: Connection,
        lease: Lease,
        now: Instant,
    ) -> bool {
        self.remote_tick(now);
        self.check_instance(connection, lease).is_ok()
    }

    fn check_instance(&self, connection: Connection, lease: Lease) -> Result<(), Error> {
        if !self.remote.connections.contains_key(&connection) {
            return Err(Error::MissingConnection);
        }
        self.remote
            .instance
            .as_ref()
            .filter(|r| r.connection == connection && r.lease == lease && r.connected)
            .map(|_| ())
            .ok_or(Error::StaleLease)
    }

    pub(super) fn release_instance_control(&mut self) {
        self.remote.instance = None;
        self.remote.instance_unowned = true;
        let ids: Vec<_> = self.panes.iter().map(|(id, _)| id).collect();
        for (_, pane) in self.panes.iter_mut() {
            pane.unown();
        }
        self.remote.controlled.clear();
        for id in ids {
            self.control_changed(id);
        }
        self.direct.catalog_at = Some(Instant::now());
    }

    pub(super) fn take_local_instance_control(&mut self) {
        self.remote.instance = None;
        self.remote.instance_unowned = false;
        let ids: Vec<_> = self.panes.iter().map(|(id, _)| id).collect();
        for (_, pane) in self.panes.iter_mut() {
            pane.restore_local_control();
        }
        self.remote.controlled.clear();
        for id in ids {
            self.control_changed(id);
        }
        self.direct.catalog_at = Some(Instant::now());
    }

    /// 所有生产创建路径都经过spawn_pane_as，在pane暴露给本地输入前继承控制域。
    pub(super) fn inherit_instance_control(&mut self, id: PaneId, pane: &mut Pane) {
        if let Some(control) = &self.remote.instance {
            prepare(pane, control);
            self.remote.controlled.insert(id);
            if let Some(peer) = self
                .direct
                .peers
                .values()
                .find(|p| p.connection == control.connection)
            {
                self.direct.revocations.add(
                    peer.id,
                    id.get(),
                    pane.remote_cancel_handle(),
                    &peer.responses,
                );
            }
        } else if self.remote.instance_unowned {
            pane.unown();
        }
    }

    /// 整个 Kelp 被控制、或者实例租约放掉以后谁也没在控制时，网格区顶部控制条上的说明。
    pub(super) fn instance_notice(&self) -> Option<crate::remote_chrome::Notice> {
        let owner = if let Some(r) = &self.remote.instance {
            remote::Owner::Remote {
                device: r.device.clone(),
                connected: r.connected,
            }
        } else if self.remote.instance_unowned {
            remote::Owner::Unowned
        } else {
            return None;
        };
        crate::remote_chrome::Notice::for_instance(&owner)
    }

    pub(super) fn instance_catalog_control(&self, connection: Connection) -> wire::HostControl {
        if let Some(control) = &self.remote.instance {
            wire::HostControl {
                owner: wire::Owner::Remote,
                device: Some(control.device.clone()),
                connected: control.connected,
                mine: control.connection == connection && control.connected,
            }
        } else {
            wire::HostControl {
                owner: if self.remote.instance_unowned {
                    wire::Owner::Unowned
                } else {
                    wire::Owner::Local
                },
                device: None,
                connected: !self.remote.instance_unowned,
                mine: false,
            }
        }
    }
}

fn prepare(pane: &mut Pane, control: &RemoteControl) {
    pane.cancel_control_input();
    pane.control.authority.set_limit(64 * 1024);
    pane.control.authority.set_deadline(Some(control.deadline));
    pane.control.local = false;
    // 换了一台设备接管：手机看到的范围（框）上写的是现在控制它的设备。
    if pane.control.sized_by.is_some() {
        pane.control.sized_by = Some(control.device.clone());
    }
    let mut inherited =
        RemoteControl::new(control.connection, control.device.clone(), Instant::now());
    inherited.lease = control.lease;
    inherited.deadline = control.deadline;
    inherited.connected = control.connected;
    pane.control.remote = Some(inherited);
    if !control.connected {
        pane.control.authority.permit().revoke_generation();
    }
}
