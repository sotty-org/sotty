//! XTGETTCAP 的能力表。只答有程序会查的名字和 sotty-vt 真正支持的扩展能力（`docs/research/terminfo.md`
//! §2.3）。xterm-256color 里有的能力，值和它一致；它没有的按 sotty-vt 的实际行为写。不认识的名字不答，
//! 和 libghostty 一样。
//!
//! 故意不答的：`Ss`/`Se`（xterm-256color 的 `Se` 是 `CSI 2 SP q`，sotty-vt 的 `CSI 0 SP q` 是回到默认
//! 形状）；`kbs`（xterm-256color 写 `^H`，sotty-vt 实际发 0x7f）。

use std::fmt::Write;

/// 能力名和值。值为 None 的是布尔能力。带参数的字符串照 terminfo 源码的写法原样回（和 kitty、libghostty
/// 一样）；这里的字符串都带参数。
pub(super) const CAPS: &[(&str, Option<&str>)] = &[
    // 和 sotty-appcore 给子进程设的 TERM 一致（pane.rs 的 `child_env`）。
    ("TN", Some("xterm-256color")),
    ("Co", Some("256")),
    ("colors", Some("256")),
    ("RGB", None),
    ("Tc", None),
    ("setrgbf", Some("\\E[38:2::%p1%d:%p2%d:%p3%dm")),
    ("setrgbb", Some("\\E[48:2::%p1%d:%p2%d:%p3%dm")),
    ("Ms", Some("\\E]52;%p1%s;%p2%s\\007")),
    ("Smulx", Some("\\E[4:%p1%dm")),
    (
        "Setulc",
        Some("\\E[58:2::%p1%{65536}%/%d:%p1%{256}%/%{255}%&%d:%p1%{255}%&%d%;m"),
    ),
    ("Sync", Some("\\E[?2026%?%p1%{1}%-%tl%eh%;")),
    ("indn", Some("\\E[%p1%dS")),
    ("hpa", Some("\\E[%i%p1%dG")),
    // 左右边距（DECLRMM、DECSLRM），照 xterm ctlseqs 写，和 Ghostty 的条目一样。neovim 不查这几个，
    // 它看 DECRQM ?69。
    ("Enmg", Some("\\E[?69h")),
    ("Dsmg", Some("\\E[?69l")),
    ("Clmg", Some("\\E[s")),
    ("Cmg", Some("\\E[%i%p1%d;%p2%ds")),
];

// `reply` 用一个 u32 记答过哪些。
const _: () = assert!(CAPS.len() <= 32);

/// 十六进制大写的能力名 `key` 的应答（`DCS 1 + r 名字 = 值 ST`，名字和值都是十六进制），不认识的、
/// 不是合法十六进制的返回 None。`answered` 记着同一条请求里答过哪些（按 `CAPS` 的下标），答过的
/// 不再答：一条请求的应答最多是整张表各一条（约 1.3 KB），不会被重复的名字放大（libghostty 每个
/// 都答，差异清单 xtgettcap-duplicate-names）。
pub(super) fn reply(key: &[u8], answered: &mut u32) -> Option<String> {
    let name = unhex(key)?;
    let i = CAPS.iter().position(|(n, _)| n.as_bytes() == name)?;
    if *answered & 1 << i != 0 {
        return None;
    }
    *answered |= 1 << i;
    let (_, value) = CAPS[i];
    let key = std::str::from_utf8(key).ok()?;
    let mut s = format!("\x1bP1+r{key}");
    if let Some(value) = value {
        s.push('=');
        for b in value.bytes() {
            _ = write!(s, "{b:02X}");
        }
    }
    s.push_str("\x1b\\");
    Some(s)
}

/// 大写十六进制解码；奇数位或者有别的字符时返回 None。
fn unhex(hex: &[u8]) -> Option<Vec<u8>> {
    if !hex.len().is_multiple_of(2) {
        return None;
    }
    let digit = |c: u8| match c {
        b'0'..=b'9' => Some(c - b'0'),
        b'A'..=b'F' => Some(c - b'A' + 10),
        _ => None,
    };
    hex.chunks(2)
        .map(|p| Some(digit(p[0])? << 4 | digit(p[1])?))
        .collect()
}
