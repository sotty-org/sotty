//! 共享给 iPhone 的状态机（`docs/design/remote-qr-pairing.md` §9）。一直监听：开过一次以后每次
//! 启动都按上次的网络和端口监听，直到 Stop。所有变化都收进 [`Session::share_apply`]：它按要的
//! 网络、手里的身份和现在的地址把监听对齐，可以随时重复调。
use super::*;
use crate::remote_net;
use crate::remote_share::{
    Custom, IdentityResult, Listening, Network, Notice, PORT_TRIES, Phase, RESCAN_DELAY,
};
use crate::remote_store::{
    self, DEBUG_FILE, FileStore, IdentityStore, LoadError, MemoryStore, StoreKind, Stored,
};
use crate::state_file::{RemotePrefs, RemoteTable};
use std::net::{IpAddr, SocketAddr};

impl Session {
    /// 配对身份存在哪里（argv_json 的 `remote_store`）。在 [`Session::set_state_path`] 之后、
    /// [`Session::start`] 之前调：文件存储放在状态目录里。
    pub fn set_remote_store(&mut self, kind: StoreKind) {
        let state_dir = self.state_path.as_deref().and_then(std::path::Path::parent);
        let (store, table): (Arc<dyn IdentityStore>, _) = match (kind, state_dir) {
            #[cfg(target_os = "macos")]
            (StoreKind::Keychain, _) => (
                Arc::new(remote_store::KeychainStore),
                Some(RemoteTable::Remote),
            ),
            (StoreKind::File, Some(dir)) => (
                Arc::new(FileStore {
                    path: dir.join(DEBUG_FILE),
                }),
                Some(RemoteTable::RemoteDebug),
            ),
            (StoreKind::Memory, _) => (Arc::new(MemoryStore::default()), None),
            (other, _) => {
                warn!("remote_store {other:?} is not available here; pairing stays in memory");
                (Arc::new(MemoryStore::default()), None)
            }
        };
        self.share.store = store;
        self.share.table = table;
    }

    /// 测试用：换存储和记状态的表（两个 Session 共用一个存储，测"重启"）。
    #[cfg(test)]
    pub(crate) fn set_remote_store_for_test(
        &mut self,
        store: Arc<dyn IdentityStore>,
        table: Option<RemoteTable>,
    ) {
        self.share.store = store;
        self.share.table = table;
    }

    /// 启动时：上次退出时在共享，就按上次的网络开始（后台读身份，不等面板）。
    pub(super) fn share_resume(&mut self) {
        let Some(prefs) = self.share_prefs() else {
            return;
        };
        let (true, Some(network)) = (prefs.sharing, prefs.network) else {
            return;
        };
        self.share.desired = Some(Network::from_pref(network));
        self.share_scan();
        self.share_apply();
    }

    /// 启动时：队列里已经有的网络环境（`sotty_app_set_network` 只发消息）当场用上最后一份，别的
    /// 消息按原来的顺序留到下一轮。不排去抖的重扫：接着的恢复自己扫一次，没在恢复时也不用扫。
    pub(super) fn take_queued_network(&mut self) {
        self.main_queue.take_into(&mut self.main_batch);
        let mut env = None;
        let mut rest = Vec::with_capacity(self.main_batch.len());
        for msg in self.main_batch.drain(..) {
            match msg {
                MainMsg::RemoteNetwork(latest) => env = Some(latest),
                other => rest.push(other),
            }
        }
        self.main_batch = rest;
        if let Some(env) = env {
            self.share.env = env;
        }
    }

    fn share_prefs(&self) -> Option<RemotePrefs> {
        let table = self.share.table?;
        table.get(&state_file::load(self.state_path.as_deref()?))
    }

    /// 写进状态文件（别的表照旧）。写不了只记日志。
    fn save_share_prefs(&self, prefs: RemotePrefs) {
        let (Some(table), Some(path)) = (self.share.table, &self.state_path) else {
            return;
        };
        let mut state = state_file::load(path);
        table.set(&mut state, prefs);
        if let Err(err) = state_file::save(path, &state)
            && !state_file::is_untrusted(&err)
        {
            warn!("could not write {}: {err}", path.display());
        }
    }

    /// `sotty_remote_open`：面板显示了。返回整窗状态。不读钥匙串。
    pub fn remote_panel_open(&mut self) -> String {
        self.share_scan();
        self.share_apply();
        let view = self.share_view();
        self.share.panel = Some(view.clone());
        view
    }

    /// `sotty_remote_event`。没开面板、认不出的事件返回 None。
    pub fn remote_panel_event(&mut self, json: &str) -> Option<String> {
        if self.share.panel.is_none() {
            debug!("sotty_remote_event before sotty_remote_open; ignored");
            return None;
        }
        let event: serde_json::Value = serde_json::from_str(json).ok()?;
        let action = event.get("action").and_then(serde_json::Value::as_str);
        let network = event.get("network").and_then(serde_json::Value::as_str);
        match (action, network.and_then(Network::from_panel)) {
            (Some("select"), Some(network)) => self.share_select(network),
            (Some("stop"), _) => self.share_stop(),
            (Some("reset"), _) => self.share_reset(),
            (Some("refresh"), _) => {
                self.share_scan();
                self.share_apply();
            }
            _ => {
                debug!("sotty_remote_event: unknown event; ignored");
                return None;
            }
        }
        let view = self.share_view();
        self.share.panel = Some(view.clone());
        Some(view)
    }

    /// 点了角落里的共享图标，或者 VoiceOver 按了它：打开面板，和菜单的 Share to iPhone… 一样。
    pub(super) fn share_icon_pressed(&mut self) {
        self.effects.push_app(AppEffect::OpenRemotePanel);
    }

    /// `sotty_remote_close`：不再发状态。不停共享。
    pub fn remote_panel_close(&mut self) {
        self.share.panel = None;
    }

    /// 网络环境变了（`sotty_app_set_network`）：去抖以后重新列地址。
    pub(super) fn share_network(&mut self, env: remote_net::NetworkEnv) {
        self.share.env = env;
        self.share.rescan_at = Some(self.now() + RESCAN_DELAY);
    }

    pub(super) fn share_tick(&mut self, now: Instant) {
        if self.share.rescan_at.is_some_and(|t| t <= now) {
            self.share.rescan_at = None;
            self.share_scan();
            self.share_apply();
        }
        // 共享图标换了样子（开始、停止、手机连上或断开、阶段变了）才重画；出现、消失时角落变了，
        // 同一轮的 relayout_if_changed 重排、重画。没变时什么也不做，不按帧、不定时重画。
        let look = self.share_look();
        if look != self.share.icon {
            self.share.icon = look;
            for win in self.windows.ids() {
                self.redraw(win);
            }
        }
        if self.share.panel.is_some() {
            let view = self.share_view();
            if self.share.panel.as_ref() != Some(&view) {
                self.effects.push_app(AppEffect::RemoteState(view.clone()));
                self.share.panel = Some(view);
            }
        }
    }

    /// 角落里的共享图标（§6）现在的样子。
    pub(super) fn share_look(&self) -> Option<ShareLook> {
        crate::remote_share::icon_look(self.share.phase, !self.direct.peers.is_empty())
    }

    /// 共享图标的 tooltip（VoiceOver 的 help 也用它）。带手机给的设备名，不写日志。
    pub(super) fn share_tooltip(&self) -> Option<String> {
        let mut peers: Vec<_> = self.direct.peers.values().collect();
        peers.sort_by_key(|p| p.id);
        let names: Vec<String> = peers
            .into_iter()
            .map(|p| crate::sanitize::clean(&p.device, 64))
            .collect();
        crate::remote_share::icon_tooltip(
            self.share.phase,
            self.share.desired,
            self.share.problem.as_ref(),
            &names,
        )
    }

    pub(super) fn share_deadline(&self) -> Option<Instant> {
        self.share.rescan_at
    }

    /// 重新列本机的地址。
    fn share_scan(&mut self) {
        #[cfg(test)]
        if let Some(fake) = &self.share.fake {
            self.share.available = fake.clone();
            return;
        }
        self.share.available = remote_net::classify(
            &remote_net::interfaces(),
            self.share.env.primary_interface.as_deref(),
        );
    }

    /// 面板上选了一个网络：开始，或者切过去（重绑，身份不变）。选的就是现在的网络时重试一次，
    /// 包括上次读身份失败了的时候。
    fn share_select(&mut self, network: Network) {
        self.share_fail_reply("remote sharing was switched to the panel");
        self.share.desired = Some(network);
        self.share.custom = None;
        self.share.load_error = None;
        self.save_share_prefs(RemotePrefs {
            sharing: true,
            network: network.pref(),
        });
        self.share_scan();
        self.share_apply();
    }

    /// Stop（面板或 `sotty remote stop`）：不监听，断开所有手机；下次启动也不再监听。
    pub(super) fn share_stop(&mut self) {
        self.share_fail_reply("remote sharing stopped");
        let network = self
            .share
            .desired
            .and_then(Network::pref)
            .or_else(|| self.share_prefs().and_then(|p| p.network));
        self.share.desired = None;
        self.share.custom = None;
        self.save_share_prefs(RemotePrefs {
            sharing: false,
            network,
        });
        self.share_apply();
    }

    /// Reset Pairing：证书和 token 都换，端口重新找；连着的手机立刻断开、收回控制权。退避表随
    /// 旧的服务端一起丢掉。没在共享时只换身份。读身份时、还没有身份时不能用。
    fn share_reset(&mut self) {
        if !self.share_can_reset() {
            debug!("reset pairing while it is not available; ignored");
            return;
        }
        self.stop_remote_direct();
        match Stored::generate() {
            Ok(stored) => {
                self.share.stored = Some(stored);
                self.share.load_error = None;
                self.share.warning = None;
                self.share_save();
            }
            Err(err) => warn!("could not make a new pairing: {err}"),
        }
        self.share_apply();
    }

    fn share_can_reset(&self) -> bool {
        self.share.loading.is_none()
            && (self.share.stored.is_some() || self.share.load_error.is_some())
    }

    /// 把现在的身份写回存储。
    fn share_save(&mut self) {
        let Some(stored) = &self.share.stored else {
            return;
        };
        let (seq, done) = self
            .share
            .saver
            .save(&self.share.store, stored.encode(), &self.main_tx);
        if let Some(ok) = done {
            self.share_saved(seq, ok);
        }
    }

    /// 后台写完了（[`MainMsg::RemoteSaved`]）。只看最后要求的那次。
    pub(super) fn share_saved(&mut self, seq: u64, ok: bool) {
        if !self.share.saver.is_latest(seq) {
            return;
        }
        self.share.warning = (!ok).then(|| Notice::save_failed(self.share.store.is_keychain()));
    }

    /// 后台读完身份了（[`MainMsg::RemoteIdentity`]）。不是最近这次读的丢掉。
    pub(super) fn share_loaded(&mut self, generation: u64, result: IdentityResult) {
        if self.share.loading != Some(generation) {
            return;
        }
        self.share.loading = None;
        self.share_take_load(result);
        self.share_apply();
    }

    fn share_take_load(&mut self, result: IdentityResult) {
        match result {
            Ok(loaded) => {
                self.share.warning =
                    (!loaded.saved).then(|| Notice::save_failed(self.share.store.is_keychain()));
                self.share.stored = Some(loaded.stored);
            }
            Err(err) => self.share.load_error = Some(err),
        }
    }

    /// 开始读身份。不会卡住的存储当场读完，返回 true；否则在后台线程读，返回 false。
    fn share_load(&mut self) -> bool {
        if self.share.loading.is_some() {
            return false;
        }
        let store = self.share.store.clone();
        if !store.blocks() {
            let result = remote_store::load_or_create(&*store);
            self.share_take_load(result);
            return true;
        }
        self.share.generation += 1;
        let generation = self.share.generation;
        let tx = self.main_tx.clone();
        let spawned = std::thread::Builder::new()
            .name("sotty-remote-identity".into())
            .spawn(move || {
                let result = remote_store::load_or_create(&*store);
                tx.send(MainMsg::RemoteIdentity(generation, result));
            });
        match spawned {
            Ok(_) => {
                self.share.loading = Some(generation);
                false
            }
            Err(_) => {
                self.share.load_error = Some(LoadError::Failed);
                true
            }
        }
    }

    /// `sotty remote start`：用同一份持久身份，按命令行的地址监听，host 写命令行给的。不记、不
    /// 恢复。监听上了（或者失败了）才回复：身份可能还在读。
    pub(super) fn share_custom(
        &mut self,
        bind: SocketAddr,
        host: String,
        reply: mpsc::Sender<serde_json::Value>,
    ) {
        if self.share.desired.is_some() {
            let _ = reply.send(serde_json::json!({"error": "remote sharing is already running"}));
            return;
        }
        if host.is_empty() || host.len() > 253 || host.chars().any(char::is_whitespace) {
            let _ = reply.send(serde_json::json!({"error": "invalid advertised host"}));
            return;
        }
        self.share.desired = Some(Network::Custom);
        self.share.custom = Some(Custom { bind, host });
        self.share.load_error = None;
        self.share.reply = Some(reply);
        self.share_apply();
    }

    /// 在等的 `sotty remote start` 回一个错误。
    fn share_fail_reply(&mut self, error: &str) {
        if let Some(reply) = self.share.reply.take() {
            let _ = reply.send(serde_json::json!({ "error": error }));
        }
    }

    /// 命令行开的共享失败了：回错误，回到没在共享。
    fn share_custom_failed(&mut self, error: &str) {
        self.share_fail_reply(error);
        self.share.desired = None;
        self.share.custom = None;
        self.share_apply();
    }

    /// 按要的网络、身份和现在的地址把监听对齐。可以随时重复调：地址没变时什么也不做。
    pub(super) fn share_apply(&mut self) {
        let Some(network) = self.share.desired else {
            if self.direct.server.is_some() {
                self.stop_remote_direct();
            }
            self.share_set(Phase::Off, None, None);
            return;
        };
        if self.share.stored.is_none() {
            if self.share.load_error.is_none() && !self.share_load() {
                let keychain = self.share.store.is_keychain();
                self.share_set(Phase::Loading, Notice::loading(keychain), None);
                return;
            }
            if let Some(err) = self.share.load_error {
                debug!("could not read the pairing: {err:?}");
                if network == Network::Custom {
                    self.share_custom_failed("could not read the pairing");
                    return;
                }
                let notice = Notice::read_failed(self.share.store.is_keychain());
                self.share_set(Phase::Error, Some(notice), None);
                return;
            }
        }
        let ips: Vec<IpAddr> = match network {
            Network::Lan => self
                .share
                .available
                .lan
                .iter()
                .map(|&ip| ip.into())
                .collect(),
            Network::Tailscale => self
                .share
                .available
                .tailscale
                .map(IpAddr::from)
                .into_iter()
                .collect(),
            Network::Custom => self.share.custom.iter().map(|c| c.bind.ip()).collect(),
        };
        if ips.is_empty() {
            // 断开时关监听；已有的连接靠空闲超时收掉。地址回来时自动重新监听，手机不用重扫。
            if let Some(server) = &mut self.direct.server {
                server.set_listeners(&[]);
            }
            self.share_set(Phase::Waiting, Some(Notice::waiting(network)), None);
            return;
        }
        if self.direct.server.is_none() {
            let stored = self.share.stored.as_ref().expect("checked above");
            self.direct.instance = crate::remote::id();
            let started = sotty_remote::Server::start(
                &stored.identity,
                crate::remote_direct::proxy(
                    self.direct.instance,
                    self.main_tx.clone(),
                    self.direct.revocations.clone(),
                ),
            );
            match started {
                Ok(server) => self.direct.server = Some(server),
                Err(err) => {
                    warn!("could not start remote sharing: {err}");
                    return self.share_bind_failed(network, Notice::bind_failed());
                }
            }
        }
        let port = match network {
            Network::Custom => self.share.custom.as_ref().map(|c| c.bind.port()),
            _ => self.share.stored.as_ref().and_then(|s| s.port),
        };
        let bound = match port {
            Some(port) => self.share_bind(&ips, port),
            None => self.share_find_port(&ips),
        };
        if let Err(notice) = bound {
            return self.share_bind_failed(network, notice);
        }
        let listening = match network {
            Network::Lan => {
                let lan = &self.share.available.lan;
                let (host, addresses) =
                    remote_net::lan_host(self.share.env.local_host_name.as_deref(), lan);
                Listening {
                    host,
                    address: lan[0].to_string(),
                    addresses,
                }
            }
            Network::Tailscale => Listening {
                host: ips[0].to_string(),
                address: ips[0].to_string(),
                addresses: Vec::new(),
            },
            Network::Custom => Listening {
                host: self
                    .share
                    .custom
                    .as_ref()
                    .map(|c| c.host.clone())
                    .unwrap_or_default(),
                address: ips[0].to_string(),
                addresses: Vec::new(),
            },
        };
        let notice = (network == Network::Custom).then(Notice::command_line);
        self.share_set(Phase::Listening, notice, Some(listening));
        // 命令行在等：回配对。回不出去（CLI 已经超时走了）就停掉，不留一个没人知道凭据的监听。
        if let Some(reply) = self.share.reply.take() {
            let pairing = self
                .share_pairing()
                .and_then(|p| serde_json::to_value(p).ok());
            let sent = pairing.is_some_and(|p| reply.send(p).is_ok());
            if !sent {
                self.share.desired = None;
                self.share.custom = None;
                self.share_apply();
            }
        }
    }

    fn share_set(&mut self, phase: Phase, problem: Option<Notice>, listening: Option<Listening>) {
        self.share.phase = phase;
        self.share.problem = problem;
        if let Some(server) = &self.direct.server {
            let (host, addresses) = listening
                .as_ref()
                .map(|l| (l.host.clone(), l.addresses.clone()))
                .unwrap_or_default();
            server.set_reach(host, addresses);
        }
        self.share.listening = listening;
    }

    /// 绑不上：命令行开的回错误、回到没在共享；面板开的报错（端口被占时网络一变就再试一次）。
    fn share_bind_failed(&mut self, network: Network, notice: Notice) {
        if let Some(server) = &mut self.direct.server {
            server.set_listeners(&[]);
        }
        if network == Network::Custom {
            return self.share_custom_failed(&notice.message);
        }
        self.share_set(Phase::Error, Some(notice), None);
    }

    /// 在 `ips` 的 `port` 上监听。至少一个绑上了就算成功；全都被占时报端口被占。
    fn share_bind(&mut self, ips: &[IpAddr], port: u16) -> Result<u16, Notice> {
        let server = self.direct.server.as_mut().expect("started above");
        let addrs: Vec<SocketAddr> = ips.iter().map(|&ip| SocketAddr::new(ip, port)).collect();
        let results = server.set_listeners(&addrs);
        let mut in_use = true;
        let mut bound = None;
        for (addr, result) in &results {
            match result {
                Ok(local) => bound = Some(local.port()),
                Err(err) => {
                    debug!("could not listen on {addr}: {err}");
                    in_use &= err.kind() == std::io::ErrorKind::AddrInUse;
                }
            }
        }
        match bound {
            Some(port) => Ok(port),
            None if in_use => Err(Notice::port_in_use(port)),
            None => Err(Notice::bind_failed()),
        }
    }

    /// 第一次监听：从 9237 起找所有地址上都空闲的端口，记进身份存起来。
    fn share_find_port(&mut self, ips: &[IpAddr]) -> Result<u16, Notice> {
        let first = self.share.first_port;
        let server = self.direct.server.as_mut().expect("started above");
        for port in (0..PORT_TRIES).filter_map(|i| first.checked_add(i)) {
            let addrs: Vec<SocketAddr> = ips.iter().map(|&ip| SocketAddr::new(ip, port)).collect();
            if server.set_listeners(&addrs).iter().all(|(_, r)| r.is_ok()) {
                if let Some(stored) = &mut self.share.stored {
                    stored.port = Some(port);
                }
                self.share_save();
                return Ok(port);
            }
        }
        server.set_listeners(&[]);
        Err(Notice::no_free_port(first))
    }

    /// 现在的配对内容（在监听时）。
    fn share_pairing(&self) -> Option<sotty_remote::Pairing> {
        let listening = self.share.listening.as_ref()?;
        let server = self.direct.server.as_ref()?;
        let mut pairing = server.pairing(listening.host.clone());
        pairing.addresses = listening.addresses.clone();
        Some(pairing)
    }

    /// 面板的整窗状态（sotty.h 的 sotty_remote_open）。配对只在 listening 时有；这个函数只在面板
    /// 开着时调。
    fn share_view(&self) -> String {
        let share = &self.share;
        // share_set 只在 listening 时给 Listening，别的阶段这里是 None。
        let listening = share.listening.as_ref();
        let notice = match share.phase {
            Phase::Off => Some(Notice::off()),
            Phase::Listening => share.warning.clone().or_else(|| share.problem.clone()),
            _ => share.problem.clone(),
        };
        let mut devices: Vec<_> = self.direct.peers.values().collect();
        devices.sort_by_key(|p| p.id);
        let devices: Vec<_> = devices
            .into_iter()
            .map(|p| {
                // 按现在谁拿着控制权算，和清单里的 mine 一样：Mac 上收回、租约过期以后手机的
                // `lease` 还留着（只有 Release 清它），不能用它。
                serde_json::json!({
                    "name": crate::sanitize::clean(&p.device, 64),
                    "control": self.instance_catalog_control(p.connection).mine,
                })
            })
            .collect();
        let port = listening.and_then(|_| {
            self.direct
                .server
                .as_ref()
                .and_then(|s| s.local_addrs().first().map(SocketAddr::port))
        });
        let pairing = listening
            .and_then(|_| self.share_pairing())
            .and_then(|p| serde_json::to_string(&p).ok());
        serde_json::json!({
            "network": share.desired.map(Network::name),
            "phase": share.phase.name(),
            "message": notice.as_ref().map(|n| n.message.as_str()),
            "detail": notice.as_ref().and_then(|n| n.detail.as_deref()),
            "host": listening.map(|l| l.host.as_str()),
            "address": listening.map(|l| l.address.as_str()),
            "port": port,
            "available": {
                "lan": !share.available.lan.is_empty(),
                "tailscale": share.available.tailscale.is_some(),
            },
            "devices": devices,
            "can_reset": self.share_can_reset(),
            "can_stop": share.desired.is_some(),
            "pairing": pairing,
        })
        .to_string()
    }
}
