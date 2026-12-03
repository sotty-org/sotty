//! kitty graphics：sotty-vt 对照 libghostty。比较应答、图片仓库（id、number、宽高）、摆放
//! （位置、像素尺寸、覆盖格数、源矩形、z）和光标位置，不比较像素。

#![cfg(feature = "ghostty")]

mod common;

use common::*;
use sotty_core::TerminalCore;
use sotty_vt::{KittyImageInfo, KittyPlacementInfo};
use sotty_vt_difftest::ghostty::{Ghostty, Scrollback, install_png_decoder};
use sotty_vt_difftest::sotty::Sotty;

const COLS: u16 = 40;
const ROWS: u16 = 10;

struct State {
    replies: String,
    images: Vec<KittyImageInfo>,
    placements: Vec<KittyPlacementInfo>,
    cursor: (u16, u16),
}

fn run(input: &str) -> (State, State) {
    let mut k = Sotty::new(COLS, ROWS, 1 << 20);
    let mut g = Ghostty::new(COLS, ROWS, Scrollback::Bytes(1 << 20));
    g.resize_px(COLS, ROWS, 8, 16);
    g.set_kitty_storage_limit(320 << 20);
    use sotty_vt_difftest::Reference;
    k.feed(input.as_bytes());
    g.feed(input.as_bytes());

    let t = k.terminal();
    let mut out = Vec::new();
    t.take_replies(&mut out);
    let (kx, ky, _) = t.cursor_state();
    let sotty = State {
        replies: String::from_utf8_lossy(&out).into_owned(),
        images: t.kitty_images(),
        placements: t.kitty_placements(),
        cursor: (kx, ky),
    };

    let mut ids: Vec<u32> = (1..=40).chain(2_147_483_640..=2_147_483_660).collect();
    ids.extend(sotty.images.iter().map(|i| i.id));
    let placements = g.kitty_placements();
    ids.extend(placements.iter().map(|p| p.image_id));
    let dump = g.dump();
    let ghostty = State {
        replies: String::from_utf8_lossy(&g.take_replies()).into_owned(),
        images: g.kitty_images(ids),
        placements,
        cursor: (dump.cursor.col, dump.cursor.row),
    };
    (sotty, ghostty)
}

#[test]
fn kitty_graphics_matches_libghostty() {
    install_png_decoder();
    let mut all: Vec<(String, String)> = graphics_cases()
        .into_iter()
        .map(|(n, s)| (n.to_string(), s))
        .collect();
    all.extend(graphics_delete_cases());
    let mut failures = Vec::new();
    for (name, input) in &all {
        let (k, g) = run(input);
        let mut diffs = Vec::new();
        if k.replies != g.replies {
            diffs.push(format!(
                "应答 sotty={:?} ghostty={:?}",
                k.replies, g.replies
            ));
        }
        if k.images != g.images {
            diffs.push(format!(
                "仓库 sotty={:?}\n      ghostty={:?}",
                k.images, g.images
            ));
        }
        if k.placements != g.placements {
            diffs.push(format!(
                "摆放 sotty={:?}\n      ghostty={:?}",
                k.placements, g.placements
            ));
        }
        if k.cursor != g.cursor {
            diffs.push(format!("光标 sotty={:?} ghostty={:?}", k.cursor, g.cursor));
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
    use sotty_core::GridSize;
    use sotty_vt_difftest::Reference;
    let mut k = Sotty::new(COLS, ROWS, 1 << 20);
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
