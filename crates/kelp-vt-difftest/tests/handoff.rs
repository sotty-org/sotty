//! 升级交接：导出 → 导入以后，终端和原来的一样（`kelp_vt::handoff`）。
//!
//! 每个用例查三件事：再导出一次的字节和第一次一样；导入以后屏幕、scrollback 和原来的一样；两边再喂
//! 同一段输出，屏幕、应答和事件也一样。再在字节流中间切开交接（解析到一半的序列），结果要和一口气喂完
//! 的一样。用到 kitty 图片的用例第一阶段不交图片，跳过，个数打印出来。

mod common;

use kelp_core::{TermEvent, TerminalCore};
use kelp_vt_difftest::{Reference, kelp::Kelp};

const SCROLLBACK: usize = 10 << 20;

/// 交接以后接着喂的：再来一遍同样的输入，加上一个光标位置查询。
fn tail(input: &[u8]) -> Vec<u8> {
    let mut t = input.to_vec();
    t.extend_from_slice(b"\r\nafter \x1b[31mred\x1b[m\x1b[6n");
    t
}

fn uses_images(input: &[u8]) -> bool {
    input.windows(3).any(|w| w == b"\x1b_G")
}

/// 屏幕、scrollback、应答和事件（应答和事件取走）。
#[derive(Debug, PartialEq)]
struct Seen {
    dump: kelp_vt_difftest::Dump,
    history: Vec<kelp_vt_difftest::Line>,
    replies: Vec<u8>,
    events: Vec<TermEvent>,
}

fn seen(k: &mut Kelp) -> Seen {
    let dump = k.dump();
    let history = k.history_lines();
    let mut replies = Vec::new();
    k.terminal().take_replies(&mut replies);
    let mut events = Vec::new();
    k.terminal().drain_events(&mut events);
    Seen {
        dump,
        history,
        replies,
        events,
    }
}

/// 喂 `input`，交接，再喂 `rest`；另一个不交接，一口气喂。两边最后看到的要一样。
fn check_cut(name: &str, cols: u16, rows: u16, input: &[u8], cut: usize, rest: &[u8]) {
    let mut a = Kelp::new(cols, rows, SCROLLBACK);
    let mut b = Kelp::new(cols, rows, SCROLLBACK);
    a.feed(input);
    b.feed(&input[..cut]);
    // 交接之前的应答和事件：旧进程已经交出去了。
    seen(&mut b);
    let (bytes, report) = b.handoff();
    assert_eq!(b.export(), bytes, "{name} @ {cut}: 再导出一次，字节不一样");
    assert_eq!(report.images + report.placements, 0, "{name}");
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
}

/// 导出 → 导入：字节、屏幕一样，再喂同一段输出也一样。
fn check_round_trip(name: &str, cols: u16, rows: u16, input: &[u8]) {
    let mut a = Kelp::new(cols, rows, SCROLLBACK);
    let mut b = Kelp::new(cols, rows, SCROLLBACK);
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
    let mut skipped = Vec::new();
    for &(name, input) in common::CASES {
        if uses_images(input) {
            skipped.push(name);
            continue;
        }
        check_round_trip(name, common::COLS, common::ROWS, input);
    }
    eprintln!("跳过（kitty 图片）{} 条：{skipped:?}", skipped.len());
}

/// 每个字节位置都切一次：转义序列、OSC、UTF-8 字符解析到一半时交接。
#[test]
fn cases_survive_a_handoff_at_every_byte() {
    for &(name, input) in common::CASES {
        if uses_images(input) {
            continue;
        }
        for cut in 0..=input.len() {
            check_cut(name, common::COLS, common::ROWS, input, cut, b"\x1b[6n");
        }
    }
}

/// 交接以后接着 resize：交接前后各做一次。
#[test]
fn resize_cases_survive_a_handoff() {
    for &(name, input, sizes, after) in common::RESIZE_CASES {
        if uses_images(input) {
            continue;
        }
        for handoff_at in 0..=sizes.len() {
            let mut a = Kelp::new(common::COLS, common::ROWS, SCROLLBACK);
            let mut b = Kelp::new(common::COLS, common::ROWS, SCROLLBACK);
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
    let dir = std::env::var_os("KELP_VT_BENCH_DATA")
        .map(std::path::PathBuf::from)
        .unwrap_or_else(|| {
            std::path::PathBuf::from(env!("CARGO_MANIFEST_DIR"))
                .join("../../experiments/vt-bench/data")
        });
    if !dir.join("a_ascii.vt").exists() {
        eprintln!("跳过：找不到 vt-bench 负载（设置 KELP_VT_BENCH_DATA）");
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
