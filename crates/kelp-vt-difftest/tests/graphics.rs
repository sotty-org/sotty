//! kitty graphics：kelp-vt 对照 libghostty。比较应答、图片仓库（id、number、宽高）、摆放
//! （位置、像素尺寸、覆盖格数、源矩形、z）和光标位置，不比较像素。

#![cfg(feature = "ghostty")]

use kelp_core::TerminalCore;
use kelp_vt::{KittyImageInfo, KittyPlacementInfo};
use kelp_vt_difftest::ghostty::{Ghostty, Scrollback, install_png_decoder};
use kelp_vt_difftest::kelp::Kelp;
use kelp_vt_difftest::png;

const COLS: u16 = 40;
const ROWS: u16 = 10;

fn b64(bytes: &[u8]) -> String {
    const T: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
    let mut s = String::new();
    for c in bytes.chunks(3) {
        let n = (c[0] as u32) << 16
            | (*c.get(1).unwrap_or(&0) as u32) << 8
            | *c.get(2).unwrap_or(&0) as u32;
        for i in 0..4 {
            if i <= c.len() {
                s.push(T[(n >> (18 - 6 * i) & 63) as usize] as char);
            } else {
                s.push('=');
            }
        }
    }
    s
}

fn apc(control: &str, payload: &[u8]) -> String {
    format!("\x1b_G{control};{}\x1b\\", b64(payload))
}

/// 分块发送：每块 `n` 个 base64 字符，最后一块 m=0。
fn chunked(control: &str, payload: &[u8], n: usize) -> String {
    let text = b64(payload);
    let parts: Vec<&str> = text
        .as_bytes()
        .chunks(n)
        .map(|c| std::str::from_utf8(c).unwrap())
        .collect();
    let mut s = String::new();
    for (k, part) in parts.iter().enumerate() {
        let m = u8::from(k + 1 < parts.len());
        if k == 0 {
            s += &format!("\x1b_G{control},m={m};{part}\x1b\\");
        } else {
            s += &format!("\x1b_Gm={m};{part}\x1b\\");
        }
    }
    s
}

fn rgba(w: u32, h: u32) -> Vec<u8> {
    (0..w * h * 4).map(|i| i as u8).collect()
}

fn rgb(w: u32, h: u32) -> Vec<u8> {
    (0..w * h * 3).map(|i| i as u8).collect()
}

fn cases() -> Vec<(&'static str, String)> {
    let png_rgba = png::encode(20, 30, 4, &rgba(20, 30));
    let png_rgb = png::encode(7, 5, 3, &rgb(7, 5));
    let zlib = miniz_oxide::deflate::compress_to_vec_zlib(&rgba(10, 10), 6);
    let t1 = apc("a=t,f=32,s=10,v=20,i=1", &rgba(10, 20));
    let t2 = apc("a=t,f=24,s=30,v=7,i=2,q=1", &rgb(30, 7));
    vec![
        // 应答排在 DA1 前面由 kelp-vt 自己的测试覆盖：kelp 的 DA1 多报了 52（OSC 52），这里不比。
        (
            "claude 启动探测",
            "\x1b_Gi=31,s=1,v=1,a=q,t=d,f=24;AAAA\x1b\\".into(),
        ),
        (
            "查询不存图",
            format!(
                "{}{}",
                apc("a=q,i=5,f=32,s=2,v=2", &rgba(2, 2)),
                apc("a=p,i=5", &[])
            ),
        ),
        ("RGBA 传输", t1.clone()),
        ("RGB 传输 q=1", t2.clone()),
        (
            "传输并显示",
            format!("\x1b[3;4H{}", apc("a=T,f=32,s=10,v=20,i=3", &rgba(10, 20))),
        ),
        ("q=2 静默", apc("a=T,f=32,s=3,v=3,i=4,q=2", &rgba(3, 3))),
        (
            "分块",
            format!(
                "\x1b[2;2H{}",
                chunked("a=T,f=32,s=16,v=16,i=6", &rgba(16, 16), 100)
            ),
        ),
        (
            "分块中途 q=2",
            chunked("a=t,f=24,s=8,v=8,i=7,q=2", &rgb(8, 8), 64),
        ),
        ("zlib", apc("a=T,f=32,o=z,s=10,v=10,i=8", &zlib)),
        (
            "PNG RGBA",
            format!("\x1b[5;1H{}", apc("a=T,f=100,i=9", &png_rgba)),
        ),
        ("PNG RGB", apc("a=t,f=100,i=10", &png_rgb)),
        (
            "PNG 带 c/r",
            format!(
                "{}{}",
                apc("a=t,f=100,i=9", &png_rgba),
                apc("a=p,i=9,c=5,r=2", &[])
            ),
        ),
        ("只给 c", format!("{t1}{}", apc("a=p,i=1,c=3", &[]))),
        ("只给 r", format!("{t1}{}", apc("a=p,i=1,r=3", &[]))),
        ("c 和 r", format!("{t1}{}", apc("a=p,i=1,c=4,r=1", &[]))),
        (
            "源矩形",
            format!("{t2}{}", apc("a=p,i=2,x=3,y=1,w=10,h=4", &[])),
        ),
        (
            "源矩形越界",
            format!("{t2}{}", apc("a=p,i=2,x=25,y=5,w=10,h=10", &[])),
        ),
        ("偏移", format!("{t1}{}", apc("a=p,i=1,X=5,Y=10", &[]))),
        (
            "z 值",
            format!(
                "{t1}{}{}",
                apc("a=p,i=1,p=1,z=-5", &[]),
                apc("a=p,i=1,p=2,z=-1073741825", &[])
            ),
        ),
        (
            "C=1 不动光标",
            format!("\x1b[4;6H{t1}{}", apc("a=p,i=1,C=1", &[])),
        ),
        (
            "光标在右下角",
            format!("\x1b[10;38H{t2}{}", apc("a=p,i=2", &[])),
        ),
        (
            "同一 (i,p) 替换",
            format!(
                "{t1}{}\x1b[5;5H{}",
                apc("a=p,i=1,p=3", &[]),
                apc("a=p,i=1,p=3", &[])
            ),
        ),
        ("重传替换", format!("{t1}{}{t1}", apc("a=p,i=1", &[]))),
        (
            "图片 number",
            format!(
                "{}{}{}",
                apc("a=t,f=32,s=1,v=1,I=7", &rgba(1, 1)),
                apc("a=t,f=32,s=1,v=1,I=7", &rgba(1, 1)),
                apc("a=p,I=7", &[]),
            ),
        ),
        ("长度不对", apc("a=t,f=32,s=4,v=4,i=11", &rgba(2, 2))),
        ("缺尺寸", apc("a=t,f=32,i=12", &rgba(2, 2))),
        ("不支持的格式", apc("a=t,f=7,s=1,v=1,i=13", &rgba(1, 1))),
        ("文件介质", apc("a=t,t=f,f=100,i=14", b"/etc/passwd")),
        ("临时文件介质", apc("a=t,t=t,f=100,i=15", b"/tmp/x.png")),
        ("共享内存", apc("a=t,t=s,f=32,s=1,v=1,i=16", b"/kelp")),
        ("摆放不存在的图", apc("a=p,i=99", &[])),
        ("没给 i 的摆放", apc("a=p", &[])),
        (
            "i 和 I 同时给",
            apc("a=t,f=32,s=1,v=1,i=1,I=2", &rgba(1, 1)),
        ),
        ("坏 PNG", apc("a=t,f=100,i=17", b"not a png")),
        ("未知 action", apc("a=Q,i=1", &[])),
        (
            "虚拟摆放",
            format!("{t1}{}", apc("a=p,U=1,i=1,c=4,r=2", &[])),
        ),
        (
            "滚动",
            format!("{t1}\x1b[2;1H{}\x1b[10;1H\n\n\n", apc("a=p,i=1", &[])),
        ),
        (
            "滚出视口",
            format!(
                "{t1}\x1b[1;1H{}\x1b[10;1H{}",
                apc("a=p,i=1,C=1", &[]),
                "\n".repeat(12)
            ),
        ),
        ("ED 2", format!("{t1}{}\x1b[2J", apc("a=p,i=1", &[]))),
        ("RIS", format!("{t1}{}\x1bc", apc("a=p,i=1", &[]))),
    ]
}

/// 删除：先摆好几张，再执行一种 d=。
fn delete_cases() -> Vec<(String, String)> {
    // 第 5 张图只传输、从没摆放过：d=A 不删它（只删因为摆放被删掉而不再有摆放的图）。
    let setup = format!(
        "{}{}{}{}\x1b[1;1H{}\x1b[3;5H{}\x1b[5;10H{}\x1b[2;20H{}",
        apc("a=t,f=32,s=10,v=20,i=1,q=2", &rgba(10, 20)),
        apc("a=t,f=32,s=10,v=20,i=2,q=2", &rgba(10, 20)),
        apc("a=t,f=32,s=10,v=20,i=3,I=4,q=2", &rgba(10, 20)),
        apc("a=t,f=32,s=10,v=20,i=5,q=2", &rgba(10, 20)),
        apc("a=p,i=1,p=1,z=1,C=1,q=2", &[]),
        apc("a=p,i=1,p=2,z=2,C=1,q=2", &[]),
        apc("a=p,i=2,z=3,C=1,q=2", &[]),
        apc("a=p,i=3,z=1,C=1,q=2", &[]),
    );
    let mut out = Vec::new();
    for d in [
        "d=a",
        "d=A",
        "d=i,i=1",
        "d=I,i=1",
        "d=i,i=1,p=2",
        "d=I,i=1,p=2",
        "d=n,I=4",
        "d=N,I=4",
        "d=c",
        "d=C",
        "d=p,x=5,y=3",
        "d=P,x=5,y=3",
        "d=x,x=10",
        "d=X,x=10",
        "d=y,y=2",
        "d=Y,y=2",
        "d=z,z=1",
        "d=Z,z=1",
        "d=r,x=1,y=2",
        "d=R,x=1,y=2",
        "",
        "d=q",
    ] {
        out.push((
            format!("删除 {d}"),
            format!(
                "{setup}\x1b[3;5H\x1b_Ga={}{d}\x1b\\",
                if d.is_empty() { "d" } else { "d," }
            ),
        ));
    }
    out
}

struct State {
    replies: String,
    images: Vec<KittyImageInfo>,
    placements: Vec<KittyPlacementInfo>,
    cursor: (u16, u16),
}

fn run(input: &str) -> (State, State) {
    let mut k = Kelp::new(COLS, ROWS, 1 << 20);
    let mut g = Ghostty::new(COLS, ROWS, Scrollback::Bytes(1 << 20));
    g.resize_px(COLS, ROWS, 8, 16);
    g.set_kitty_storage_limit(320 << 20);
    use kelp_vt_difftest::Reference;
    k.feed(input.as_bytes());
    g.feed(input.as_bytes());

    let t = k.terminal();
    let mut out = Vec::new();
    t.take_replies(&mut out);
    let (kx, ky, _) = t.cursor_state();
    let kelp = State {
        replies: String::from_utf8_lossy(&out).into_owned(),
        images: t.kitty_images(),
        placements: t.kitty_placements(),
        cursor: (kx, ky),
    };

    let mut ids: Vec<u32> = (1..=40).chain(2_147_483_640..=2_147_483_660).collect();
    ids.extend(kelp.images.iter().map(|i| i.id));
    let placements = g.kitty_placements();
    ids.extend(placements.iter().map(|p| p.image_id));
    let dump = g.dump();
    let ghostty = State {
        replies: String::from_utf8_lossy(&g.take_replies()).into_owned(),
        images: g.kitty_images(ids),
        placements,
        cursor: (dump.cursor.col, dump.cursor.row),
    };
    (kelp, ghostty)
}

#[test]
fn kitty_graphics_matches_libghostty() {
    install_png_decoder();
    let mut all: Vec<(String, String)> = cases()
        .into_iter()
        .map(|(n, s)| (n.to_string(), s))
        .collect();
    all.extend(delete_cases());
    let mut failures = Vec::new();
    for (name, input) in &all {
        let (k, g) = run(input);
        let mut diffs = Vec::new();
        if k.replies != g.replies {
            diffs.push(format!("应答 kelp={:?} ghostty={:?}", k.replies, g.replies));
        }
        if k.images != g.images {
            diffs.push(format!(
                "仓库 kelp={:?}\n      ghostty={:?}",
                k.images, g.images
            ));
        }
        if k.placements != g.placements {
            diffs.push(format!(
                "摆放 kelp={:?}\n      ghostty={:?}",
                k.placements, g.placements
            ));
        }
        if k.cursor != g.cursor {
            diffs.push(format!("光标 kelp={:?} ghostty={:?}", k.cursor, g.cursor));
        }
        if !diffs.is_empty() {
            failures.push(format!("[{name}]\n    {}", diffs.join("\n    ")));
        }
    }
    assert!(
        failures.is_empty(),
        "{} / {} 个用例不一致：\n{}",
        failures.len(),
        all.len(),
        failures.join("\n")
    );
}

/// 格子像素尺寸变了（字号、缩放）：没给 c/r 的摆放按原图尺寸重算覆盖格数，给了的按新格子尺寸重算像素尺寸。
#[test]
fn placements_follow_cell_size_changes() {
    use kelp_core::GridSize;
    use kelp_vt_difftest::Reference;
    let mut k = Kelp::new(COLS, ROWS, 1 << 20);
    let mut g = Ghostty::new(COLS, ROWS, Scrollback::Bytes(1 << 20));
    g.resize_px(COLS, ROWS, 8, 16);
    g.set_kitty_storage_limit(320 << 20);
    let input = format!(
        "{}{}\x1b[1;10H{}\x1b[1;20H{}\x1b[1;30H{}",
        apc("a=t,f=32,s=10,v=20,i=1,q=2", &rgba(10, 20)),
        apc("a=p,i=1,p=1,C=1,q=2", &[]),
        apc("a=p,i=1,p=2,c=3,r=2,C=1,q=2", &[]),
        apc("a=p,i=1,p=3,c=2,C=1,q=2", &[]),
        apc("a=p,i=1,p=4,r=3,X=3,Y=5,C=1,q=2", &[]),
    );
    k.feed(input.as_bytes());
    g.feed(input.as_bytes());
    for (w, h) in [(8, 16), (11, 23), (5, 9), (8, 16)] {
        k.terminal().resize(GridSize {
            cols: COLS,
            rows: ROWS,
            cell_width_px: w as u16,
            cell_height_px: h as u16,
        });
        g.resize_px(COLS, ROWS, w, h);
        let (kp, gp) = (k.terminal().kitty_placements(), g.kitty_placements());
        assert_eq!(kp.len(), 4);
        assert_eq!(kp, gp, "格子 {w}×{h}");
    }
}
