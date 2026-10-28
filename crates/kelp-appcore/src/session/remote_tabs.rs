//! 手机新建、关闭 tab（`remote-direct-wire.md`"v2 扩展：新建和关闭 tab"）。在途和速率的额度
//! 在网络线程执行（kelp-remote 的 `TabGate`），这里只校验、执行和回复；回复带着在途名额，写出去
//! 以后才让出。错误回复不带目录、标题和设备名。
use super::*;
use crate::remote::{self, Error};
use crate::remote_direct::Peer;
use kelp_remote::TabSlot;
use kelp_remote::wire::{Request, Response};

impl Session {
    /// `new_tab` 或 `close_tab`。一定回复（或者在 [`Seed::Remote`] 里等新窗口开好再回复）。
    pub(super) fn direct_tab_op(
        &mut self,
        peer: &Peer,
        request: &Request,
        slot: Option<TabSlot>,
        now: Instant,
    ) {
        match request {
            Request::NewTab {
                id,
                lease,
                folder,
                window,
            } => self.direct_new_tab(peer, *id, *lease, folder, *window, slot, now),
            Request::CloseTab { id, lease, tab } => {
                self.direct_close_tab(peer, *id, *lease, *tab, slot, now)
            }
            _ => reply(peer, failed(request.id()), slot),
        }
    }

    /// 在 `folder` 里开一个 tab，放在窗口最后并切过去。`window` 为 None 时用最前面的终端窗口，
    /// 一个也没有时登记 [`Seed::Remote`] 开一个新窗口（同 New Window），窗口开好时再回复。不把
    /// app 带到前面、不改 key window；新 pane 照常继承实例的控制（[`Session::spawn_pane_as`]）。
    #[allow(clippy::too_many_arguments)]
    fn direct_new_tab(
        &mut self,
        peer: &Peer,
        id: u64,
        lease: u64,
        folder: &str,
        window: Option<u64>,
        slot: Option<TabSlot>,
        now: Instant,
    ) {
        if !self.direct_controls(peer, lease, now) {
            return reply(peer, tab_error(id, "not_controlling"), slot);
        }
        // 只按发给这个连接的 catalog 找目录：客户端给不出路径。
        let Some(dir) = peer
            .catalog
            .folders
            .iter()
            .position(|f| f.key == folder)
            .and_then(|i| peer.catalog.folder_dirs.get(i))
            .filter(|dir| dir.is_dir())
            .map(|dir| dir.to_path_buf())
        else {
            return reply(peer, tab_error(id, "unknown_folder"), slot);
        };
        let open = |s: &Self, win: WindowId| {
            s.windows.get(win).is_some_and(|w| !w.closing) && s.windows.view(win).is_some()
        };
        let win = match window {
            Some(raw) if open(self, WindowId(raw)) => Some(WindowId(raw)),
            Some(_) => return reply(peer, tab_error(id, "unknown_window"), slot),
            None => self.window_order().into_iter().find(|&w| open(self, w)),
        };
        let Some(win) = win else {
            // 没有终端窗口：和 New Window 一样请前端建一个，窗口第一次定下网格时按 seed 开 tab
            // （[`Session::fill_new_window`]），然后回复；seed 没用上时 [`Session::seed_gone`] 回复。
            let seed = RemoteSeed {
                cwd: dir,
                peer: peer.id,
                instance: self.direct.instance,
                request: id,
                slot,
            };
            // 当场开不了（前端不能开新窗口、等着开的窗口太多）时 seed 交回来，这里回复。这个
            // 连接不会还有别的 seed 在等：它占着连接唯一的在途名额。
            if let Err(Seed::Remote(seed)) = self.try_request_window(Seed::Remote(seed)) {
                reply(peer, failed(id), seed.slot);
            }
            return;
        };
        let opened = self.open_tab_placed(win, TabPlace::End, Some(dir));
        if let Some(tab) = opened {
            self.revoke_on_disconnect(peer, tab);
        }
        let response = opened_response(self, id, opened);
        reply(peer, response, slot);
    }

    /// 登记 `tab` 里的 pane：连接断了，网络线程当场撤掉它们排着的输入（`Revocations`）。新 pane
    /// 继承控制时（[`Session::inherit_instance_control`]）按连接表找控制者来登记，但处理这个
    /// 连接的请求时它不在表里，所以手机自己开出来的 pane 在这里补上。
    fn revoke_on_disconnect(&self, peer: &Peer, tab: TabId) {
        let Some(tree) = self.panes.tree(tab) else {
            return;
        };
        for id in tree.panes() {
            if let Some(pane) = self.panes.get(id)
                && pane.control.remote.is_some()
            {
                self.direct.revocations.add(
                    peer.id,
                    id.get(),
                    pane.remote_cancel_handle(),
                    &peer.responses,
                );
            }
        }
    }

    /// 关 `tab`：和 Mac 上关 tab 同一条路径（[`Session::close_tab`]：挂断进程、清掉它的确认和
    /// 改名，窗口最后一个 tab 关掉时窗口按 Mac 的规则一起关），但不问：确认由手机负责。
    fn direct_close_tab(
        &mut self,
        peer: &Peer,
        id: u64,
        lease: u64,
        tab: u64,
        slot: Option<TabSlot>,
        now: Instant,
    ) {
        if !self.direct_controls(peer, lease, now) {
            return reply(peer, tab_error(id, "not_controlling"), slot);
        }
        let tab_id = TabId::from_raw(tab);
        if self.windows.of_tab(tab_id).is_none() {
            return reply(peer, tab_error(id, "unknown_tab"), slot);
        }
        // 先排回复：关掉最后一个窗口的最后一个 tab 时 app 随后退出（Quit 效果在这次调用返回
        // 以后才派发），回复先进了队列。
        reply(peer, Response::TabClosed { id, tab }, slot);
        self.close_tab(tab_id);
    }

    /// `lease` 是这个连接的租约，而且现在凭它控制着整个实例。
    fn direct_controls(&mut self, peer: &Peer, lease: u64, now: Instant) -> bool {
        peer.lease.is_some_and(|l| l.0 == lease)
            && self.holds_instance(peer.connection, remote::Lease(lease), now)
    }

    /// [`Seed::Remote`] 有了结果：`opened` 是新窗口里开出来的 tab，没开成是 None。连接还在、
    /// 还是同一轮共享时回复手机。
    pub(super) fn remote_seed_opened(&mut self, mut seed: RemoteSeed, opened: Option<TabId>) {
        let response = opened_response(self, seed.request, opened);
        if seed.instance != self.direct.instance {
            return;
        }
        if let Some(peer) = self.direct.peers.get(&seed.peer) {
            reply(peer, response, seed.slot.take());
        }
    }
}

/// `new_tab` 的回复：开出来了是 tab 和它的 pane，没开出来（shell 起不来、窗口没开成）是通用
/// 错误。
fn opened_response(session: &Session, id: u64, opened: Option<TabId>) -> Response {
    match opened.and_then(|tab| Some((tab, session.panes.focused_id(tab)?))) {
        Some((tab, pane)) => Response::TabOpened {
            id,
            tab: tab.get(),
            terminal: pane.get(),
        },
        None => failed(id),
    }
}

fn reply(peer: &Peer, response: Response, slot: Option<TabSlot>) {
    // 发不出去时连接已经关了（Responses 自己关的），名额随 slot 丢掉。
    let _ = peer.responses.send_after_write(response, slot);
}

/// 协议定了 code 的错误。message 是固定的英文，不带路径和名字。
fn tab_error(id: u64, code: &'static str) -> Response {
    let message = match code {
        "not_controlling" => "Take control of Kelp before opening or closing tabs.",
        "unknown_folder" => "The folder is not available. Request the catalog again.",
        "unknown_window" => "The window is not open.",
        "unknown_tab" => "The tab is not open.",
        _ => "The request could not be completed.",
    };
    Response::Error {
        id: Some(id),
        code: code.into(),
        message: message.into(),
    }
}

/// 没有专门 code 的失败，和别的请求失败时一样（`direct_message`）。
fn failed(id: u64) -> Response {
    Response::Error {
        id: Some(id),
        code: format!("{:?}", Error::Unsupported),
        message: "The request could not be completed.".into(),
    }
}
