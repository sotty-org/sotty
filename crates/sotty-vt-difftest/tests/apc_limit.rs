//! 超长的 kitty graphics APC，对照 libghostty。libghostty 每条 APC 的上限是固定的 65 MiB（`apc.zig` 的
//! `defaultMaxBytes`，C API 改不了），sotty 按图片总上限算（`Graphics::max_apc_bytes`）。这里把 sotty 的
//! 总上限调到 40 MiB（单条上限约 53 MiB），用 70 MiB 的 APC 让两边都超。差异清单 apc-limit-size、
//! apc-oversized-chunk。

#![cfg(feature = "ghostty")]

use sotty_core::{ImagePolicy, TerminalCore};
use sotty_vt_difftest::Reference;
use sotty_vt_difftest::ghostty::{Ghostty, Scrollback};
use sotty_vt_difftest::sotty::Sotty;

/// 应答，和仓库里的图片（id、宽、高）。
type Outcome = (String, Vec<(u32, u32, u32)>);

/// 喂完以后两边的结果，sotty 在前。
fn run(input: &[u8], total: usize) -> [Outcome; 2] {
    let mut k = Sotty::new(40, 10, 1 << 20);
    k.terminal().set_image_policy(ImagePolicy {
        max_total_bytes: total,
        ..Default::default()
    });
    let mut g = Ghostty::new(40, 10, Scrollback::Bytes(1 << 20));
    g.resize_px(40, 10, 8, 16);
    g.set_kitty_storage_limit(total as u64);
    for c in input.chunks(64 << 10) {
        k.feed(c);
        g.feed(c);
    }
    let mut out = Vec::new();
    k.terminal().take_replies(&mut out);
    let images =
        |v: Vec<sotty_vt::KittyImageInfo>| v.iter().map(|i| (i.id, i.width, i.height)).collect();
    [
        (
            String::from_utf8_lossy(&out).into_owned(),
            images(k.terminal().kitty_images()),
        ),
        (
            String::from_utf8_lossy(&g.take_replies()).into_owned(),
            images(g.kitty_images(1..=5)),
        ),
    ]
}

fn apc(control: &str, payload: &[u8]) -> Vec<u8> {
    let mut s = format!("\x1b_G{control};").into_bytes();
    s.extend_from_slice(payload);
    s.extend_from_slice(b"\x1b\\");
    s
}

const BIG: usize = 70 << 20;

/// 一条 APC 两边都超了：都整条静默丢掉，不应答，后面的命令照常。
#[test]
fn an_oversized_apc_is_dropped_silently_on_both_sides() {
    let mut s = apc("a=t,f=32,s=1,v=1,i=1", &vec![b'A'; BIG]);
    s.extend(apc("a=t,f=32,s=1,v=1,i=2", b"AAAAAA=="));
    let [sotty, ghostty] = run(&s, 40 << 20);
    assert_eq!(sotty, ghostty);
    assert_eq!(sotty.0, "\x1b_Gi=2;OK\x1b\\");
}

/// 默认总上限下 sotty 的单条上限（约 427 MiB）比 libghostty 的 65 MiB 大：70 MiB 的 APC，libghostty
/// 丢掉，sotty 照常处理（这里数据和宽高对不上，回 EINVAL）。
#[test]
fn sotty_takes_longer_apcs_by_default() {
    let mut s = apc("a=t,f=32,s=1,v=1,i=1", &vec![b'A'; BIG]);
    s.extend(apc("a=t,f=32,s=1,v=1,i=2", b"AAAAAA=="));
    let [sotty, ghostty] = run(&s, 320 << 20);
    assert_eq!(ghostty.0, "\x1b_Gi=2;OK\x1b\\");
    assert_eq!(
        sotty.0,
        "\x1b_Gi=1;EINVAL: invalid data\x1b\\\x1b_Gi=2;OK\x1b\\"
    );
}

/// 分块传输中间一块超长：libghostty 只丢这一块、传输接着收，剩下的数据刚好够时存下一张缺了一块的图、
/// 回 OK，不够或多了回 EINVAL；sotty 整个传输作废，后面的块当成新的传输（没有宽高）。
#[test]
fn an_oversized_chunk_voids_the_transfer_in_sotty_only() {
    // 32x24 RGBA = 3072 字节 = 4096 个 base64 字符，分两块各 2048。
    let half = vec![b'A'; 2048];
    let mut s = apc("a=t,f=32,s=32,v=24,i=4,m=1", &half);
    s.extend(apc("i=4,m=1", &vec![b'A'; BIG]));
    s.extend(apc("i=4,m=0", &half));
    let [sotty, ghostty] = run(&s, 40 << 20);
    assert_eq!(ghostty, ("\x1b_Gi=4;OK\x1b\\".into(), vec![(4, 32, 24)]));
    assert_eq!(
        sotty,
        ("\x1b_Gi=4;EINVAL: dimensions required\x1b\\".into(), vec![])
    );

    let mut s = apc("a=t,f=32,s=32,v=24,i=5,m=1", &half);
    s.extend(apc("i=5,m=1", &vec![b'A'; BIG]));
    s.extend(apc("i=5,m=1", &half));
    s.extend(apc("i=5,m=0", &half));
    let [sotty, ghostty] = run(&s, 40 << 20);
    assert_eq!(
        ghostty,
        ("\x1b_Gi=5;EINVAL: invalid data\x1b\\".into(), vec![])
    );
    assert_eq!(
        sotty,
        ("\x1b_Gi=5;EINVAL: dimensions required\x1b\\".into(), vec![])
    );
}
