//! 共享给 iPhone 的状态（`docs/design/remote-qr-pairing.md` §9）：要哪个网络、在哪个阶段、配对
//! 身份、地址和面板。状态机本身在 `session/remote_share.rs`，这里是不碰 Session 的部分：类型、
//! 文案和后台保存。
use std::net::SocketAddr;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex, mpsc};
use std::time::{Duration, Instant};

use crate::main_queue::MainSender;
use crate::remote_net::{Available, NetworkEnv};
use crate::remote_store::{IdentityStore, LoadError, MemoryStore, Stored};
use crate::session::MainMsg;
use crate::state_file::{RemoteNetwork, RemoteTable};
use crate::tabbar::ShareLook;

/// 网络环境报了变化以后等多久再重新列地址：一次换网常常连着报好几次。
pub const RESCAN_DELAY: Duration = Duration::from_millis(300);

/// 第一次监听时从这个端口起找空闲的，最多试 [`PORT_TRIES`] 个（9237–9246）。
pub const FIRST_PORT: u16 = 9237;
pub const PORT_TRIES: u16 = 10;

/// 要在哪个网络上共享。Custom 是 `sotty remote start` 开的：按命令行给的地址，不记、不恢复。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Network {
    Lan,
    Tailscale,
    Custom,
}

impl Network {
    pub fn name(self) -> &'static str {
        match self {
            Network::Lan => "lan",
            Network::Tailscale => "tailscale",
            Network::Custom => "custom",
        }
    }

    /// 面板上能选的两个。
    pub fn from_panel(name: &str) -> Option<Network> {
        match name {
            "lan" => Some(Network::Lan),
            "tailscale" => Some(Network::Tailscale),
            _ => None,
        }
    }

    pub fn pref(self) -> Option<RemoteNetwork> {
        match self {
            Network::Lan => Some(RemoteNetwork::Lan),
            Network::Tailscale => Some(RemoteNetwork::Tailscale),
            Network::Custom => None,
        }
    }

    pub fn from_pref(network: RemoteNetwork) -> Network {
        match network {
            RemoteNetwork::Lan => Network::Lan,
            RemoteNetwork::Tailscale => Network::Tailscale,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Phase {
    /// 不监听。
    Off,
    /// 在读配对身份（钥匙串可能在等用户授权）。
    Loading,
    /// 要共享，但这个网络现在没有地址。不监听，不换网络；地址出现自动开始。
    Waiting,
    Listening,
    /// 端口被占、身份读不了、绑不上。
    Error,
}

impl Phase {
    pub fn name(self) -> &'static str {
        match self {
            Phase::Off => "off",
            Phase::Loading => "loading",
            Phase::Waiting => "waiting",
            Phase::Listening => "listening",
            Phase::Error => "error",
        }
    }
}

/// 面板上显示的一句话和下面的说明（sentence-style）。
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Notice {
    pub message: String,
    pub detail: Option<String>,
}

impl Notice {
    fn new(message: impl Into<String>, detail: Option<&str>) -> Notice {
        Notice {
            message: message.into(),
            detail: detail.map(str::to_owned),
        }
    }

    pub fn off() -> Notice {
        Notice::new("Choose how your iPhone reaches this Mac.", None)
    }

    pub fn waiting(network: Network) -> Notice {
        match network {
            Network::Tailscale => Notice::new(
                "Tailscale isn't connected.",
                Some(
                    "Connect to Tailscale on this Mac. Sharing starts when it connects. \
                     If Tailscale is on, make sure IPv6 is enabled for this tailnet.",
                ),
            ),
            Network::Lan | Network::Custom => Notice::new(
                "No local network found.",
                Some("Connect this Mac to Wi-Fi or Ethernet."),
            ),
        }
    }

    pub fn port_in_use(port: u16) -> Notice {
        Notice::new(
            format!("Port {port} is in use by another app."),
            Some("Quit the other app, or reset the pairing to choose another port."),
        )
    }

    pub fn no_free_port(first: u16) -> Notice {
        Notice::new(
            format!(
                "Ports {first} to {} are all in use.",
                first.saturating_add(PORT_TRIES - 1)
            ),
            Some("Quit the apps using them, then choose the network again."),
        )
    }

    pub fn bind_failed() -> Notice {
        Notice::new(
            "Sotty couldn't start sharing.",
            Some("Choose the network again to retry."),
        )
    }

    pub fn read_failed(keychain: bool) -> Notice {
        Notice::new(
            if keychain {
                "Sotty couldn't read the pairing from the keychain."
            } else {
                "Sotty couldn't read the pairing."
            },
            Some("Choose the network again to retry, or reset the pairing."),
        )
    }

    pub fn save_failed(keychain: bool) -> Notice {
        Notice::new(
            if keychain {
                "Sotty couldn't save the pairing to the keychain."
            } else {
                "Sotty couldn't save the pairing."
            },
            Some("The pairing works until Sotty quits."),
        )
    }

    pub fn loading(keychain: bool) -> Option<Notice> {
        keychain.then(|| Notice::new("Waiting for keychain access.", None))
    }

    pub fn command_line() -> Notice {
        Notice::new("Started from the command line.", None)
    }
}

/// `sotty remote start` 给的地址和配对里写的 host。
#[derive(Clone, Debug)]
pub struct Custom {
    pub bind: SocketAddr,
    pub host: String,
}

/// 在监听时配对里和面板上写什么。
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Listening {
    pub host: String,
    /// 面板上 Address 下面那行小字。
    pub address: String,
    /// 配对的 `addresses`。
    pub addresses: Vec<String>,
}

/// 身份写回存储：钥匙串可能卡在授权框上，在后台线程写。几次写按顺序排队，只有最后要求的那次
/// 真的写（先要求的线程后拿到锁时不再覆盖新的）。
#[derive(Default)]
pub struct Saver {
    lock: Arc<Mutex<()>>,
    latest: Arc<AtomicU64>,
}

impl Saver {
    /// 不会卡住的存储当场写，返回写没写成；否则交给后台线程，之后经 [`MainMsg::RemoteSaved`]
    /// 回报（带这次的序号），返回 None。
    pub fn save(
        &self,
        store: &Arc<dyn IdentityStore>,
        bytes: Vec<u8>,
        main_tx: &MainSender<MainMsg>,
    ) -> (u64, Option<bool>) {
        let seq = self.latest.fetch_add(1, Ordering::AcqRel) + 1;
        if !store.blocks() {
            return (seq, Some(store.save(&bytes).is_ok()));
        }
        let (store, lock, latest, tx) = (
            store.clone(),
            self.lock.clone(),
            self.latest.clone(),
            main_tx.clone(),
        );
        let spawned = std::thread::Builder::new()
            .name("sotty-remote-save".into())
            .spawn(move || {
                let _turn = lock.lock().unwrap_or_else(|e| e.into_inner());
                if latest.load(Ordering::Acquire) != seq {
                    return;
                }
                let ok = store.save(&bytes).is_ok();
                tx.send(MainMsg::RemoteSaved(seq, ok));
            });
        match spawned {
            Ok(_) => (seq, None),
            Err(_) => (seq, Some(false)),
        }
    }

    pub fn is_latest(&self, seq: u64) -> bool {
        self.latest.load(Ordering::Acquire) == seq
    }
}

/// 共享给 iPhone 的全部状态。服务端本身（`ServerHandle`）和连着的手机在 `remote_direct::Direct`。
pub struct Share {
    pub store: Arc<dyn IdentityStore>,
    /// "在不在共享、用哪个网络"记在状态文件的哪张表里；None 是不记（内存存储）。
    pub table: Option<RemoteTable>,
    pub desired: Option<Network>,
    pub phase: Phase,
    /// error、waiting 时显示的话。
    pub problem: Option<Notice>,
    /// listening 时的提醒（身份没存进去）。
    pub warning: Option<Notice>,
    pub stored: Option<Stored>,
    /// 上次读身份失败了：重新选网络之前不再读（不反复弹授权框）。
    pub load_error: Option<LoadError>,
    /// 后台在读身份，这是那次的编号。
    pub loading: Option<u64>,
    pub generation: u64,
    pub saver: Saver,
    pub env: NetworkEnv,
    pub available: Available,
    /// 网络环境变了，到这个时候重新列地址（[`RESCAN_DELAY`]）。
    pub rescan_at: Option<Instant>,
    pub custom: Option<Custom>,
    /// `sotty remote start` 在等的回复：监听上了（或者失败了）才回。
    pub reply: Option<mpsc::Sender<serde_json::Value>>,
    pub listening: Option<Listening>,
    /// 面板开着：上次交给它的状态，变了才再发。
    pub panel: Option<String>,
    /// 角落里的共享图标上次是什么样子（[`icon_look`]）：变了才重画。
    pub icon: Option<ShareLook>,
    pub first_port: u16,
    /// 测试用：有值时不列本机的网卡，按它算。
    #[cfg(test)]
    pub fake: Option<Available>,
}

impl Default for Share {
    fn default() -> Self {
        Share {
            store: Arc::new(MemoryStore::default()),
            table: None,
            desired: None,
            phase: Phase::Off,
            problem: None,
            warning: None,
            stored: None,
            load_error: None,
            loading: None,
            generation: 0,
            saver: Saver::default(),
            env: NetworkEnv::default(),
            available: Available::default(),
            rescan_at: None,
            custom: None,
            reply: None,
            listening: None,
            panel: None,
            icon: None,
            first_port: FIRST_PORT,
            #[cfg(test)]
            fake: None,
        }
    }
}

/// 只给阶段和网络：身份、地址、设备名都不进日志。
impl std::fmt::Debug for Share {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Share")
            .field("desired", &self.desired)
            .field("phase", &self.phase)
            .field("port", &self.stored.as_ref().and_then(|s| s.port))
            .finish_non_exhaustive()
    }
}

/// 角落里共享图标的样子（§6）：off 时没有图标；在开始、在监听、没有手机连着时暗，有手机连着时
/// 亮；要共享但等网络、出错时用 tab 状态的颜色。
pub fn icon_look(phase: Phase, connected: bool) -> Option<ShareLook> {
    match phase {
        Phase::Off => None,
        Phase::Loading => Some(ShareLook::Idle),
        Phase::Listening if connected => Some(ShareLook::Connected),
        Phase::Listening => Some(ShareLook::Idle),
        Phase::Waiting => Some(ShareLook::Waiting),
        Phase::Error => Some(ShareLook::Error),
    }
}

/// 共享图标的 tooltip，VoiceOver 的 help 也是它（sentence-style）。`devices` 是连着的手机给的设备
/// 名（清理过的），按连上的先后：带设备名，不写日志。off 时没有。
pub fn icon_tooltip(
    phase: Phase,
    network: Option<Network>,
    problem: Option<&Notice>,
    devices: &[String],
) -> Option<String> {
    Some(match phase {
        Phase::Off => return None,
        Phase::Loading => "Starting to share with iPhone.".into(),
        Phase::Listening if devices.is_empty() => {
            "Sharing with iPhone. No iPhone is connected.".into()
        }
        Phase::Listening => format!("Connected to {}.", device_list(devices)),
        Phase::Waiting => match network {
            Some(Network::Tailscale) => "Waiting for Tailscale.".into(),
            _ => "Waiting for a local network.".into(),
        },
        Phase::Error => match problem {
            Some(notice) => format!("Not sharing with iPhone. {}", notice.message),
            None => "Not sharing with iPhone.".into(),
        },
    })
}

/// "A"、"A and B"、"A, B, and C"，和面板的 Status 一样；没给名字的是 "an iPhone"。
fn device_list(names: &[String]) -> String {
    let names: Vec<&str> = names
        .iter()
        .map(|n| if n.is_empty() { "an iPhone" } else { n })
        .collect();
    match names.as_slice() {
        [] => String::new(),
        [one] => (*one).to_owned(),
        [a, b] => format!("{a} and {b}"),
        [rest @ .., last] => format!("{}, and {last}", rest.join(", ")),
    }
}

/// 读身份的结果（后台线程经 [`MainMsg::RemoteIdentity`] 送回来）。
pub type IdentityResult = Result<crate::remote_store::Loaded, LoadError>;

#[cfg(test)]
mod tests {
    use super::*;

    /// 各阶段的图标：off 没有；开始和监听时暗，有手机连着才亮；等网络、出错各用自己的样子。连着
    /// 手机但阶段不是 listening 时按阶段。
    #[test]
    fn the_icon_follows_the_phase_and_the_phones() {
        use ShareLook::*;
        let cases = [
            (Phase::Off, false, None),
            (Phase::Off, true, None),
            (Phase::Loading, false, Some(Idle)),
            (Phase::Listening, false, Some(Idle)),
            (Phase::Listening, true, Some(Connected)),
            (Phase::Waiting, false, Some(Waiting)),
            (Phase::Waiting, true, Some(Waiting)),
            (Phase::Error, false, Some(Error)),
            (Phase::Error, true, Some(Error)),
        ];
        for (phase, connected, look) in cases {
            assert_eq!(icon_look(phase, connected), look, "{phase:?} {connected}");
        }
    }

    /// tooltip 按阶段说，连着的手机按名字列出来（和面板一样），等网络时说等哪个网络，出错时带上
    /// 面板上那句原因。
    #[test]
    fn the_tooltip_says_what_the_sharing_is_doing() {
        let tip = |phase, network, problem: Option<&Notice>, devices: &[&str]| {
            let devices: Vec<String> = devices.iter().map(|d| (*d).to_owned()).collect();
            icon_tooltip(phase, network, problem, &devices)
        };
        let lan = Some(Network::Lan);
        assert_eq!(tip(Phase::Off, None, None, &[]), None);
        assert_eq!(
            tip(Phase::Loading, lan, None, &[]).as_deref(),
            Some("Starting to share with iPhone.")
        );
        assert_eq!(
            tip(Phase::Listening, lan, None, &[]).as_deref(),
            Some("Sharing with iPhone. No iPhone is connected.")
        );
        assert_eq!(
            tip(Phase::Listening, lan, None, &["Henry's iPhone"]).as_deref(),
            Some("Connected to Henry's iPhone.")
        );
        assert_eq!(
            tip(Phase::Listening, lan, None, &["A", "B"]).as_deref(),
            Some("Connected to A and B.")
        );
        assert_eq!(
            tip(Phase::Listening, lan, None, &["A", "", "C"]).as_deref(),
            Some("Connected to A, an iPhone, and C.")
        );
        assert_eq!(
            tip(Phase::Listening, lan, None, &[""]).as_deref(),
            Some("Connected to an iPhone.")
        );
        assert_eq!(
            tip(Phase::Waiting, Some(Network::Tailscale), None, &[]).as_deref(),
            Some("Waiting for Tailscale.")
        );
        assert_eq!(
            tip(Phase::Waiting, lan, None, &[]).as_deref(),
            Some("Waiting for a local network.")
        );
        let busy = Notice::port_in_use(9237);
        assert_eq!(
            tip(Phase::Error, lan, Some(&busy), &[]).as_deref(),
            Some("Not sharing with iPhone. Port 9237 is in use by another app.")
        );
        assert_eq!(
            tip(Phase::Error, lan, None, &[]).as_deref(),
            Some("Not sharing with iPhone.")
        );
    }
}
