//! 共享给 iPhone 时在哪些地址上监听、配对里写什么 host（`docs/design/remote-qr-pairing.md` §4）。
//!
//! Swift 报网络环境（LocalHostName、主网卡名，[`NetworkEnv`]），Rust 自己用 getifaddrs 列地址
//! （[`interfaces`]），交给纯函数 [`classify`] 分类。只绑所选网络的具体地址，不绑 `0.0.0.0`。
use std::net::{IpAddr, Ipv4Addr};

/// 局域网最多监听（和写进配对的）几个地址。超过的照网卡顺序丢掉，二维码不至于太密。
pub const MAX_LAN_ADDRESSES: usize = 4;

/// 隧道、AirDrop、虚拟机和网络共享的网卡：手机连不到，或者不该开放。
const EXCLUDED_PREFIXES: &[&str] = &[
    "utun", "ipsec", "ppp", "awdl", "llw", "bridge", "vmnet", "anpi", "ap",
];

/// Swift 报来的网络环境（`sotty_app_set_network`）。不合格的项当作没有。
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct NetworkEnv {
    /// `SCDynamicStoreCopyLocalHostName`，不带 ".local"。已经查过是合法的 DNS 标签。
    pub local_host_name: Option<String>,
    /// `State:/Network/Global/IPv4` 的 PrimaryInterface，例如 "en0"。
    pub primary_interface: Option<String>,
}

impl NetworkEnv {
    /// `{"local_host_name": "…" | null, "primary_interface": "…" | null}`。解析不了时两项都是 None。
    pub fn parse(json: Option<&str>) -> NetworkEnv {
        let value: serde_json::Value = json
            .and_then(|j| serde_json::from_str(j).ok())
            .unwrap_or_default();
        let text = |key: &str| value.get(key).and_then(serde_json::Value::as_str);
        NetworkEnv {
            local_host_name: text("local_host_name")
                .filter(|n| dns_label(n))
                .map(str::to_owned),
            primary_interface: text("primary_interface")
                .filter(|n| interface_name(n))
                .map(str::to_owned),
        }
    }
}

/// 一个 DNS 标签：1–63 个字母、数字或连字符，不以连字符开头或结尾。
fn dns_label(name: &str) -> bool {
    (1..=63).contains(&name.len())
        && name.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'-')
        && !name.starts_with('-')
        && !name.ends_with('-')
}

/// 网卡名：1–15 个字母或数字（IFNAMSIZ 是 16，含结尾的 0）。
fn interface_name(name: &str) -> bool {
    (1..16).contains(&name.len()) && name.bytes().all(|b| b.is_ascii_alphanumeric())
}

/// getifaddrs 的一项：一块网卡上的一个地址。
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Interface {
    pub name: String,
    /// IFF_UP 和 IFF_RUNNING 都有。
    pub running: bool,
    pub loopback: bool,
    pub point_to_point: bool,
    pub addr: IpAddr,
}

/// 两种网络现在能用的地址。
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Available {
    /// 局域网的候选，主网卡的在前，最多 [`MAX_LAN_ADDRESSES`] 个。
    pub lan: Vec<Ipv4Addr>,
    /// Tailscale 的 100.x（同一块网卡上有 `fd7a:115c:a1e0::/48` 地址时才算）。
    pub tailscale: Option<Ipv4Addr>,
}

/// 分类。局域网：UP 且 RUNNING、不是回环也不是点对点、名字不在 [`EXCLUDED_PREFIXES`] 里的网卡上的
/// 10/8、172.16/12、192.168/16（不要 169.254/16：没有 DHCP 时的自分配地址，换一次就变）。
/// `primary` 网卡的排在前面，其余按 getifaddrs 的顺序。
///
/// Tailscale：网卡上有 `fd7a:115c:a1e0::/48`（Tailscale 自己的 ULA），取同一网卡上的
/// `100.64.0.0/10`。只有 100.64/10 不算：别的 VPN 也用这一段。
pub fn classify(interfaces: &[Interface], primary: Option<&str>) -> Available {
    let lan_ok = |i: &Interface| {
        i.running
            && !i.loopback
            && !i.point_to_point
            && !EXCLUDED_PREFIXES.iter().any(|p| i.name.starts_with(p))
    };
    let mut lan: Vec<Ipv4Addr> = Vec::new();
    let primary_first = interfaces
        .iter()
        .filter(|i| primary == Some(i.name.as_str()))
        .chain(
            interfaces
                .iter()
                .filter(|i| primary != Some(i.name.as_str())),
        );
    for i in primary_first {
        if let IpAddr::V4(v4) = i.addr
            && lan_ok(i)
            && v4.is_private()
            && !lan.contains(&v4)
            && lan.len() < MAX_LAN_ADDRESSES
        {
            lan.push(v4);
        }
    }
    let tailscale = interfaces
        .iter()
        .filter(|i| i.running && i.addr.is_ipv6() && tailscale_ula(i.addr))
        .find_map(|tun| {
            interfaces.iter().find_map(|i| match i.addr {
                IpAddr::V4(v4) if i.name == tun.name && cgnat(v4) => Some(v4),
                _ => None,
            })
        });
    Available { lan, tailscale }
}

fn tailscale_ula(addr: IpAddr) -> bool {
    match addr {
        IpAddr::V6(v6) => {
            let s = v6.segments();
            s[0] == 0xfd7a && s[1] == 0x115c && s[2] == 0xa1e0
        }
        IpAddr::V4(_) => false,
    }
}

/// 100.64.0.0/10。
fn cgnat(v4: Ipv4Addr) -> bool {
    let [a, b, ..] = v4.octets();
    a == 100 && (64..128).contains(&b)
}

/// 配对里怎么写局域网的地址：有 LocalHostName 时 host 是 `<name>.local`，`addresses` 带全部候选
/// （主网卡的在前），`.local` 解析不了时手机按顺序试；没有时 host 是第一个候选，不带 `addresses`。
/// `lan` 不能是空的。
pub fn lan_host(local_host_name: Option<&str>, lan: &[Ipv4Addr]) -> (String, Vec<String>) {
    match local_host_name {
        Some(name) => (
            format!("{name}.local"),
            lan.iter().map(Ipv4Addr::to_string).collect(),
        ),
        None => (
            lan.first().map(Ipv4Addr::to_string).unwrap_or_default(),
            Vec::new(),
        ),
    }
}

/// 本机所有网卡上的地址（getifaddrs）。只要 IPv4 和 IPv6，别的地址族跳过。
#[cfg(unix)]
pub fn interfaces() -> Vec<Interface> {
    let mut out = Vec::new();
    let mut head: *mut libc::ifaddrs = std::ptr::null_mut();
    // SAFETY: getifaddrs 成功时把链表写进 head，用完 freeifaddrs。
    if unsafe { libc::getifaddrs(&mut head) } != 0 {
        log::debug!("getifaddrs failed: {}", std::io::Error::last_os_error());
        return out;
    }
    let mut next = head;
    while !next.is_null() {
        // SAFETY: 链表在 freeifaddrs 之前有效。
        let entry = unsafe { &*next };
        next = entry.ifa_next;
        if entry.ifa_addr.is_null() || entry.ifa_name.is_null() {
            continue;
        }
        // SAFETY: ifa_addr 不是空的，按 sa_family 读对应的结构。
        let addr = unsafe {
            match i32::from((*entry.ifa_addr).sa_family) {
                libc::AF_INET => {
                    let sin = &*(entry.ifa_addr as *const libc::sockaddr_in);
                    IpAddr::V4(Ipv4Addr::from(u32::from_be(sin.sin_addr.s_addr)))
                }
                libc::AF_INET6 => {
                    let sin6 = &*(entry.ifa_addr as *const libc::sockaddr_in6);
                    IpAddr::V6(std::net::Ipv6Addr::from(sin6.sin6_addr.s6_addr))
                }
                _ => continue,
            }
        };
        // SAFETY: ifa_name 是以 0 结尾的字符串。
        let name = unsafe { std::ffi::CStr::from_ptr(entry.ifa_name) }
            .to_string_lossy()
            .into_owned();
        let flags = entry.ifa_flags as libc::c_int;
        out.push(Interface {
            name,
            running: flags & libc::IFF_UP != 0 && flags & libc::IFF_RUNNING != 0,
            loopback: flags & libc::IFF_LOOPBACK != 0,
            point_to_point: flags & libc::IFF_POINTOPOINT != 0,
            addr,
        });
    }
    // SAFETY: head 是 getifaddrs 给的。
    unsafe { libc::freeifaddrs(head) };
    out
}

#[cfg(not(unix))]
pub fn interfaces() -> Vec<Interface> {
    Vec::new()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn up(name: &str, addr: &str) -> Interface {
        Interface {
            name: name.into(),
            running: true,
            loopback: false,
            point_to_point: false,
            addr: addr.parse().unwrap(),
        }
    }
    fn v4(s: &str) -> Ipv4Addr {
        s.parse().unwrap()
    }

    #[test]
    fn lan_takes_private_ipv4_on_ordinary_interfaces() {
        let mut lo = up("lo0", "127.0.0.1");
        lo.loopback = true;
        let mut down = up("en5", "192.168.9.9");
        down.running = false;
        let mut p2p = up("en7", "10.7.7.7");
        p2p.point_to_point = true;
        let list = [
            lo,
            up("en0", "192.168.1.20"),
            up("en0", "fe80::1"),
            up("en0", "8.8.8.8"),
            up("en1", "169.254.3.4"),
            up("en2", "172.16.0.5"),
            up("en3", "172.32.0.5"),
            up("utun3", "10.8.0.2"),
            up("ipsec0", "10.9.0.2"),
            up("ppp0", "10.10.0.2"),
            up("awdl0", "10.11.0.2"),
            up("llw0", "10.12.0.2"),
            up("bridge100", "192.168.64.1"),
            up("vmnet8", "172.16.12.1"),
            up("anpi0", "10.13.0.2"),
            up("ap1", "10.14.0.2"),
            down,
            p2p,
            up("en4", "10.0.0.9"),
        ];
        let got = classify(&list, Some("en0"));
        assert_eq!(
            got.lan,
            [v4("192.168.1.20"), v4("172.16.0.5"), v4("10.0.0.9")]
        );
        assert_eq!(got.tailscale, None);
    }

    #[test]
    fn the_primary_interface_comes_first_and_the_list_is_capped() {
        let list = [
            up("en1", "10.0.0.1"),
            up("en1", "10.0.0.1"),
            up("en2", "10.0.0.2"),
            up("en3", "10.0.0.3"),
            up("en0", "192.168.1.20"),
            up("en4", "10.0.0.4"),
            up("en5", "10.0.0.5"),
        ];
        let got = classify(&list, Some("en0"));
        assert_eq!(
            got.lan,
            [
                v4("192.168.1.20"),
                v4("10.0.0.1"),
                v4("10.0.0.2"),
                v4("10.0.0.3")
            ]
        );
        // 主网卡不在候选里（或者不知道）时按原来的顺序。
        let got = classify(&list, Some("utun4"));
        assert_eq!(got.lan[0], v4("10.0.0.1"));
        assert_eq!(classify(&list, None).lan[0], v4("10.0.0.1"));
    }

    #[test]
    fn tailscale_needs_its_ula_and_takes_the_ipv4_of_the_same_interface() {
        let mut tun = up("utun4", "100.101.102.103");
        tun.point_to_point = true;
        let mut ula = up("utun4", "fd7a:115c:a1e0::1234");
        ula.point_to_point = true;
        let other_vpn = up("utun2", "100.96.0.7");
        let list = [
            other_vpn.clone(),
            tun.clone(),
            ula.clone(),
            up("en0", "192.168.1.20"),
        ];
        let got = classify(&list, Some("en0"));
        assert_eq!(got.tailscale, Some(v4("100.101.102.103")));
        assert_eq!(got.lan, [v4("192.168.1.20")], "tunnels are never LAN");
        // 只有 100.64/10（别的 VPN、或者 tailnet 关了 IPv6）：不算。
        assert_eq!(
            classify(&[other_vpn.clone(), tun.clone()], None).tailscale,
            None
        );
        // ULA 在另一块网卡上：那块网卡没有 100.x，不算。
        let mut elsewhere = ula.clone();
        elsewhere.name = "utun9".into();
        assert_eq!(classify(&[tun.clone(), elsewhere], None).tailscale, None);
        // 网卡停了。
        let mut stopped = ula;
        stopped.running = false;
        assert_eq!(classify(&[tun, stopped], None).tailscale, None);
        assert!(!cgnat(v4("100.128.0.1")) && !cgnat(v4("100.63.255.255")));
    }

    #[test]
    fn lan_host_prefers_local_host_name_and_falls_back_to_the_ip() {
        let lan = [v4("192.168.1.20"), v4("10.0.0.9")];
        assert_eq!(
            lan_host(Some("HenrydeMacBook-Pro"), &lan),
            (
                "HenrydeMacBook-Pro.local".to_owned(),
                vec!["192.168.1.20".to_owned(), "10.0.0.9".to_owned()]
            )
        );
        assert_eq!(lan_host(None, &lan), ("192.168.1.20".to_owned(), vec![]));
    }

    #[test]
    fn network_env_keeps_only_valid_names() {
        let env = NetworkEnv::parse(Some(
            r#"{"local_host_name": "HenrydeMacBook-Pro", "primary_interface": "en0"}"#,
        ));
        assert_eq!(env.local_host_name.as_deref(), Some("HenrydeMacBook-Pro"));
        assert_eq!(env.primary_interface.as_deref(), Some("en0"));
        for bad in ["", "-a", "a-", "a b", "a.local", &"a".repeat(64)] {
            let json = serde_json::json!({ "local_host_name": bad }).to_string();
            assert_eq!(
                NetworkEnv::parse(Some(&json)).local_host_name,
                None,
                "{bad:?}"
            );
        }
        assert_eq!(NetworkEnv::parse(Some("not json")), NetworkEnv::default());
        assert_eq!(NetworkEnv::parse(None), NetworkEnv::default());
        let json = r#"{"local_host_name": null, "primary_interface": "en0/../x"}"#;
        assert_eq!(NetworkEnv::parse(Some(json)), NetworkEnv::default());
    }

    #[cfg(unix)]
    #[test]
    fn getifaddrs_lists_loopback() {
        let list = interfaces();
        assert!(
            list.iter()
                .any(|i| i.loopback && i.addr == IpAddr::V4(Ipv4Addr::LOCALHOST)),
            "{list:?}"
        );
    }
}
