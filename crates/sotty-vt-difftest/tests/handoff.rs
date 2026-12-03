//! 升级交接：导出 → 导入以后，终端和原来的一样（`sotty_vt::handoff`）。
//!
//! 每个用例查三件事：再导出一次的字节和第一次一样；导入以后屏幕、scrollback、图片和摆放和原来的一样；
//! 两边再喂同一段输出，屏幕、图片、应答和事件也一样。再在字节流中间切开交接（解析到一半的序列），结果
//! 要和一口气喂完的一样；切在图片传输中间时那张图按约定丢掉，这种切点跳过，个数打印出来。

mod common;

use sotty_core::{
    ImageFormat, ImagePolicy, PixelRect, RenderSnapshot, TermEvent, TerminalCore, ViewportScroll,
};
use sotty_vt::{KittyImageInfo, KittyPlacementInfo};
use sotty_vt_difftest::{Reference, sotty::Sotty};

const SCROLLBACK: usize = 10 << 20;

/// 交接以后接着喂的：再来一遍同样的输入，加上一个光标位置查询。
fn tail(input: &[u8]) -> Vec<u8> {
    let mut t = input.to_vec();
    t.extend_from_slice(b"\r\nafter \x1b[31mred\x1b[m\x1b[6n");
    t
}

/// 画到屏幕上的一张图（快照里的 `ImagePlacement`），不含 `ImageId`：导入以后图片换了新的 id。
#[derive(Debug, PartialEq)]
struct Drawn {
    format: ImageFormat,
    size: (u32, u32),
    data: Vec<u8>,
    at: (i32, i32),
    offset_px: (u16, u16),
    size_px: (u32, u32),
    cells: (u16, u16),
    src: PixelRect,
    z: i32,
}

fn drawn(k: &mut Sotty) -> Vec<Drawn> {
    let mut snap = RenderSnapshot::default();
    k.terminal().snapshot_full(&mut snap);
    snap.images
        .iter()
        .map(|p| Drawn {
            format: p.image.format,
            size: (p.image.width, p.image.height),
            data: p.image.data.to_vec(),
            at: (p.row, p.col),
            offset_px: p.offset_px,
            size_px: p.size_px,
            cells: (p.cols, p.rows),
            src: p.src,
            z: p.z,
        })
        .collect()
}

/// 屏幕、scrollback、图片、应答和事件（应答和事件取走）。
#[derive(Debug, PartialEq)]
struct Seen {
    dump: sotty_vt_difftest::Dump,
    history: Vec<sotty_vt_difftest::Line>,
    images: Vec<KittyImageInfo>,
    placements: Vec<KittyPlacementInfo>,
    drawn: Vec<Drawn>,
    replies: Vec<u8>,
    events: Vec<TermEvent>,
}

fn seen(k: &mut Sotty) -> Seen {
    let dump = k.dump();
    let history = k.history_lines();
    let mut images = k.terminal().kitty_images();
    images.sort_by_key(|i| i.id);
    let placements = k.terminal().kitty_placements();
    let drawn = drawn(k);
    let mut replies = Vec::new();
    k.terminal().take_replies(&mut replies);
    let mut events = Vec::new();
    k.terminal().drain_events(&mut events);
    Seen {
        dump,
        history,
        images,
        placements,
        drawn,
        replies,
        events,
    }
}

/// 喂 `input`，交接，再喂 `rest`；另一个不交接，一口气喂。两边最后看到的要一样。切在图片传输中间时
/// （导出报告里丢了 APC 或者分块传输）那张图按约定丢掉，结果不比，返回 false。
fn check_cut(name: &str, cols: u16, rows: u16, input: &[u8], cut: usize, rest: &[u8]) -> bool {
    let mut a = Sotty::new(cols, rows, SCROLLBACK);
    let mut b = Sotty::new(cols, rows, SCROLLBACK);
    a.feed(input);
    b.feed(&input[..cut]);
    // 交接之前的应答和事件：旧进程已经交出去了。
    seen(&mut b);
    let (bytes, report) = b.handoff();
    assert_eq!(b.export(), bytes, "{name} @ {cut}: 再导出一次，字节不一样");
    if report.apc || report.transfers > 0 {
        return false;
    }
    b.feed(&input[cut..]);
    a.feed(rest);
    b.feed(rest);
    let (sa, sb) = (seen(&mut a), seen(&mut b));
    // 交接之前已经交出去的应答，`a` 这边还没取：只比后面的部分。
    assert!(
        sa.replies.ends_with(&sb.replies),
        "{name} @ {cut}: 应答不一样\n一口气：{:?}\n交接：{:?}",
        String::from_utf8_lossy(&sa.replies),
        String::from_utf8_lossy(&sb.replies)
    );
    assert_eq!(sa.dump, sb.dump, "{name} @ {cut}: 屏幕不一样");
    assert_eq!(sa.history, sb.history, "{name} @ {cut}: scrollback 不一样");
    assert_eq!(sa.images, sb.images, "{name} @ {cut}: 图片不一样");
    assert_eq!(sa.placements, sb.placements, "{name} @ {cut}: 摆放不一样");
    assert_eq!(sa.drawn, sb.drawn, "{name} @ {cut}: 画出来的图不一样");
    true
}

/// 导出 → 导入：字节、屏幕一样，再喂同一段输出也一样。
fn check_round_trip(name: &str, cols: u16, rows: u16, input: &[u8]) {
    let mut a = Sotty::new(cols, rows, SCROLLBACK);
    let mut b = Sotty::new(cols, rows, SCROLLBACK);
    a.feed(input);
    b.feed(input);
    let before = seen(&mut a);
    let mut b_before = seen(&mut b);
    let (bytes, _) = b.handoff();
    assert_eq!(b.export(), bytes, "{name}: 再导出一次，字节不一样");
    let after = seen(&mut b);
    // 导入以后屏幕、scrollback 一样；应答和事件交接前已经取走了。
    b_before.replies.clear();
    b_before.events.clear();
    assert_eq!(before.dump, after.dump, "{name}: 导入以后屏幕不一样");
    assert_eq!(
        before.history, after.history,
        "{name}: 导入以后 scrollback 不一样"
    );
    assert_eq!(before.images, after.images, "{name}: 导入以后图片不一样");
    assert_eq!(
        before.placements, after.placements,
        "{name}: 导入以后摆放不一样"
    );
    assert_eq!(
        before.drawn, after.drawn,
        "{name}: 导入以后画出来的图不一样"
    );
    assert!(
        after.replies.is_empty() && after.events.is_empty(),
        "{name}"
    );
    let rest = tail(input);
    a.feed(&rest);
    b.feed(&rest);
    let (sa, sb) = (seen(&mut a), seen(&mut b));
    assert_eq!(sa, sb, "{name}: 交接以后再喂同一段，结果不一样");
}

#[test]
fn cases_survive_a_handoff() {
    for &(name, input) in common::CASES {
        check_round_trip(name, common::COLS, common::ROWS, input);
    }
}

/// 每个字节位置都切一次：转义序列、OSC、UTF-8 字符解析到一半时交接。
#[test]
fn cases_survive_a_handoff_at_every_byte() {
    for &(name, input) in common::CASES {
        for cut in 0..=input.len() {
            assert!(check_cut(
                name,
                common::COLS,
                common::ROWS,
                input,
                cut,
                b"\x1b[6n"
            ));
        }
    }
}

/// kitty 图片的用例（和 libghostty 对照的那一套）：图片、直接摆放、虚拟摆放、按号码、分块、删除……
/// 再喂一遍同样的输入，id 的分配（最小空闲 id、终端分配的 id）和应答也要一样。
fn graphics_inputs() -> Vec<(String, String)> {
    let mut all: Vec<(String, String)> = common::graphics_cases()
        .into_iter()
        .map(|(n, s)| (n.to_owned(), s))
        .collect();
    all.extend(common::graphics_delete_cases());
    all
}

#[test]
fn graphics_cases_survive_a_handoff() {
    for (name, input) in graphics_inputs() {
        check_round_trip(&name, 40, 10, input.as_bytes());
    }
}

/// 切在图片的各处：开头 256 个字节每个都切，每条 APC 结束的地方切，后面再均匀取 64 个切点。切在 APC
/// 中间、分块之间的丢掉那张图，不比（`check_cut`）；每个用例至少比到开头、结尾和每条 APC 之后
/// （分块传输进行中的除外）。
#[test]
fn graphics_cases_survive_a_handoff_at_many_bytes() {
    let (mut compared, mut skipped) = (0, 0);
    for (name, input) in graphics_inputs() {
        let input = input.as_bytes();
        let n = input.len();
        let ends = (2..=n).filter(|&i| &input[i - 2..i] == b"\x1b\\");
        let mut cuts: Vec<usize> = (0..=n.min(256))
            .chain(ends)
            .chain((1..=64).map(|i| n * i / 64))
            .collect();
        cuts.sort_unstable();
        cuts.dedup();
        let mut here = 0;
        for cut in cuts {
            if check_cut(&name, 40, 10, input, cut, b"\x1b[6n") {
                here += 1;
            } else {
                skipped += 1;
            }
        }
        assert!(here >= 2, "{name}：只比到 {here} 个切点");
        compared += here;
    }
    eprintln!("比了 {compared} 个切点，切在图片传输中间跳过 {skipped} 个");
}

/// 交接以后接着 resize：交接前后各做一次。
#[test]
fn resize_cases_survive_a_handoff() {
    for &(name, input, sizes, after) in common::RESIZE_CASES {
        for handoff_at in 0..=sizes.len() {
            let mut a = Sotty::new(common::COLS, common::ROWS, SCROLLBACK);
            let mut b = Sotty::new(common::COLS, common::ROWS, SCROLLBACK);
            a.feed(input);
            b.feed(input);
            for (i, &(cols, rows)) in sizes.iter().enumerate() {
                if i == handoff_at {
                    b.handoff();
                }
                a.resize(cols, rows);
                b.resize(cols, rows);
            }
            if handoff_at == sizes.len() {
                b.handoff();
            }
            a.feed(after);
            b.feed(after);
            let (sa, sb) = (seen(&mut a), seen(&mut b));
            assert_eq!(sa.dump, sb.dump, "{name}，第 {handoff_at} 次 resize 前交接");
            assert_eq!(
                sa.history, sb.history,
                "{name}，第 {handoff_at} 次 resize 前交接"
            );
        }
    }
}

/// vt-bench 的负载（各取前 4 MiB）：200×50，scrollback 写过好几页、带样式、宽字符、TUI 的光标移动。
/// 找不到负载时跳过。
#[test]
fn vt_bench_workloads_survive_a_handoff() {
    let dir = std::env::var_os("SOTTY_VT_BENCH_DATA")
        .map(std::path::PathBuf::from)
        .unwrap_or_else(|| {
            std::path::PathBuf::from(env!("CARGO_MANIFEST_DIR"))
                .join("../../experiments/vt-bench/data")
        });
    if !dir.join("a_ascii.vt").exists() {
        eprintln!("跳过：找不到 vt-bench 负载（设置 SOTTY_VT_BENCH_DATA）");
        return;
    }
    for w in ["a_ascii", "b_sgr", "c_cjk", "d_tui", "e_scroll", "f_sgr16"] {
        let data = std::fs::read(dir.join(format!("{w}.vt"))).unwrap();
        let input = &data[..data.len().min(4 << 20)];
        check_round_trip(w, 200, 50, input);
        // 16 个切点，散开在整段里，不落在同一种字节上。
        for i in 1..=16 {
            let cut = input.len() * i / 17 + i * 7;
            check_cut(w, 200, 50, input, cut.min(input.len()), b"\x1b[6n");
        }
    }
}

/// 用户正在翻历史时交接：视口停在原处，之后来了新输出也一样。
#[test]
fn scrolled_viewport_survives_a_handoff() {
    let mut input = Vec::new();
    for i in 0..200 {
        input.extend_from_slice(format!("line {i}\r\n").as_bytes());
    }
    for scroll in [ViewportScroll::Lines(3), ViewportScroll::Top] {
        let mut a = Sotty::new(common::COLS, common::ROWS, SCROLLBACK);
        let mut b = Sotty::new(common::COLS, common::ROWS, SCROLLBACK);
        for k in [&mut a, &mut b] {
            k.feed(&input);
            k.scroll_viewport(scroll);
        }
        b.handoff();
        assert_eq!(a.viewport_top(), b.viewport_top(), "{scroll:?}");
        assert_eq!(a.dump(), b.dump(), "{scroll:?}");
        a.feed(b"more\r\nmore\r\n");
        b.feed(b"more\r\nmore\r\n");
        assert_eq!(a.viewport_top(), b.viewport_top(), "{scroll:?} 之后");
        assert_eq!(a.dump(), b.dump(), "{scroll:?} 之后");
    }
}

/// scrollback 到了上限、在修剪的时候交接：之后修剪掉的行和不交接时一样（每页记的账交过去了）。
/// 先写满整行都是超链接的行，页的旁表长得很大；修剪下来的页回到池子里，再拿来写普通的行时旁表的容量
/// 还在，记的账比导入以后新建的页大。压缩关、开各一次。
#[test]
fn pruning_after_a_handoff_keeps_the_same_rows() {
    let linked = |from: usize, to: usize| {
        let mut v = Vec::new();
        for i in from..to {
            v.extend_from_slice(
                format!("\x1b]8;;https://e.com/{i}\x07{:0200}\x1b]8;;\x07\r\n", i).as_bytes(),
            );
        }
        v
    };
    let plain = |from: usize, to: usize| {
        let mut v = Vec::new();
        for i in from..to {
            v.extend_from_slice(
                format!(
                    "\x1b[38;5;{}m{i:06}\x1b[m e\u{301} {}\r\n",
                    i % 200,
                    "x".repeat(i % 150)
                )
                .as_bytes(),
            );
        }
        v
    };
    for compress in [false, true] {
        let mut a = Sotty::new(200, 50, 2 << 20);
        let mut b = Sotty::new(200, 50, 2 << 20);
        for k in [&mut a, &mut b] {
            k.terminal().set_compress_all(compress);
            k.feed(&linked(0, 3000));
            k.feed(&plain(0, 3000));
        }
        b.handoff();
        b.terminal().set_compress_all(compress);
        for k in [&mut a, &mut b] {
            k.feed(&plain(3000, 9000));
        }
        let (ha, hb) = (a.history_lines(), b.history_lines());
        assert!(
            ha.len() < 6000,
            "压缩 {compress}：没有修剪，{} 行",
            ha.len()
        );
        assert_eq!(ha.len(), hb.len(), "压缩 {compress}：留下的行数不一样");
        assert_eq!(ha, hb, "压缩 {compress}");
    }
}

/// 一个 40×10 的终端，摆好一张 RGBA、一张 PNG 和一个虚拟摆放加一行 Unicode placeholder。
fn with_images() -> Sotty {
    let mut k = Sotty::new(40, 10, SCROLLBACK);
    let png = sotty_vt_difftest::png::encode(4, 2, 4, &common::rgba(4, 2));
    k.feed(
        format!(
            "{}{}\x1b[5;1H{}\x1b[38;5;3m{ph}{ph}{ph}{ph}\x1b[m",
            common::apc("a=T,f=32,s=3,v=2,i=1", &common::rgba(3, 2)),
            common::apc("a=T,f=100,i=2,p=7,z=-3", &png),
            common::apc("a=T,U=1,f=32,s=2,v=2,i=3,c=4,r=1", &common::rgba(2, 2)),
            ph = '\u{10EEEE}',
        )
        .as_bytes(),
    );
    k
}

/// 导入以后每张图换了新的 `ImageId`（渲染端按它缓存纹理，新进程从头解码），数据和原来的一样；
/// Unicode placeholder 换算出的摆放也在。
#[test]
fn imported_images_get_new_ids() {
    let mut k = with_images();
    let mut snap = RenderSnapshot::default();
    k.terminal().snapshot_full(&mut snap);
    let before: Vec<_> = snap
        .images
        .iter()
        .map(|p| (p.image.id, p.image.data.clone()))
        .collect();
    assert_eq!(
        before.len(),
        3,
        "两张直接摆放加一段 placeholder：{before:?}"
    );
    k.handoff();
    let mut snap = RenderSnapshot::default();
    k.terminal().snapshot_full(&mut snap);
    assert_eq!(snap.images.len(), before.len());
    for (p, (old_id, old_data)) in snap.images.iter().zip(&before) {
        assert_ne!(p.image.id, *old_id, "导入以后还用旧的 ImageId");
        assert_eq!(p.image.data, *old_data);
    }
    let mut ids: Vec<_> = snap.images.iter().map(|p| p.image.id).collect();
    ids.sort();
    ids.dedup();
    assert_eq!(ids.len(), 3, "三张图三个不同的 ImageId");
}

/// 新进程的上限照样管：宽高超过新上限的图连同摆放丢掉；导入以后宿主设更小的字节上限，照常淘汰。
#[test]
fn images_over_the_new_limits_are_dropped() {
    let mut k = Sotty::new(40, 10, SCROLLBACK);
    k.terminal().set_image_policy(ImagePolicy {
        max_dimension: 9000,
        ..ImagePolicy::default()
    });
    k.feed(
        format!(
            "{}{}",
            common::apc("a=T,f=32,s=8193,v=1,i=1", &common::rgba(8193, 1)),
            common::apc("a=T,f=32,s=2,v=2,i=2", &common::rgba(2, 2)),
        )
        .as_bytes(),
    );
    let ids = |k: &mut Sotty| {
        let mut v: Vec<u32> = k.terminal().kitty_images().iter().map(|i| i.id).collect();
        v.sort();
        v
    };
    assert_eq!(ids(&mut k), [1, 2]);
    k.handoff();
    assert_eq!(ids(&mut k), [2], "超过 8192 的图没丢");
    assert!(
        k.terminal()
            .kitty_placements()
            .iter()
            .all(|p| p.image_id == 2)
    );
    k.terminal().set_image_policy(ImagePolicy {
        max_total_bytes: 1,
        ..ImagePolicy::default()
    });
    assert!(ids(&mut k).is_empty(), "字节上限没管住导入的图");
}
