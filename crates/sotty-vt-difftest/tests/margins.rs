//! 左右边距（DECLRMM ?69、DECSLRM `CSI Pl;Pr s`）：sotty-vt 对照 libghostty。手写用例覆盖每个受边距
//! 影响的操作，随机用例从一组片段里拼输入（设边距、打印、光标、滚动、插入删除、DECOM、DECSTR……），
//! 每例结束时比屏幕、光标和 scrollback。种子固定，失败可以复现。
//!
//! alacritty 不支持左右边距，这里只比 libghostty。

#![cfg(feature = "ghostty")]

use sotty_core::TerminalCore;
use sotty_vt_difftest::ghostty::{Ghostty, Scrollback};
use sotty_vt_difftest::sotty::Sotty;
use sotty_vt_difftest::{Compare, Reference, diff_with_history, feed_chunked};

const COLS: u16 = 12;
const ROWS: u16 = 6;

/// 开着 ?69、边距设在第 3–8 列（从 1 开始）。
const ON: &str = "\x1b[?69h\x1b[3;8s";

/// 一屏带编号的内容，搬动以后看得出是哪一格。
const FILL: &str = "\x1b[Habcdefghijkl\r\nmnopqrstuvwx\r\nABCDEFGHIJKL\r\nMNOPQRSTUVWX\r\n012345678901\r\n!@#$%^&*()-=";

fn cases() -> Vec<(&'static str, String)> {
    let c = |name, s: &str| (name, s.to_owned());
    let f = |name, s: &str| (name, format!("{FILL}{ON}{s}"));
    vec![
        // 设置。
        c("slrm_needs_69", "abc\x1b[3;8sX"),
        c(
            "decrqm_69",
            "\x1b[?69$p\x1b[?69h\x1b[?69$p\x1b[?69l\x1b[?69$p",
        ),
        c("slrm_sets_and_homes", "\x1b[3;4Habc\x1b[?69h\x1b[3;8sX"),
        c("slrm_one_param", "\x1b[?69h\x1b[5sX\x1b[1;1H\x1b[20CY"),
        c("slrm_zero_right", "\x1b[?69h\x1b[3;0s\x1b[20CX"),
        c(
            "slrm_invalid_ignored",
            "\x1b[?69h\x1b[3;8s\x1b[5;5sX\x1b[8;3sY",
        ),
        c("slrm_right_past_cols", "\x1b[?69h\x1b[3;99s\x1b[20CX"),
        c(
            "csi_s_saves_without_69",
            "\x1b[2;3Hab\x1b[s\x1b[5;6H\x1b[uX",
        ),
        c(
            "csi_s_with_69_resets_margins",
            "\x1b[?69h\x1b[3;8s\x1b[s\x1b[20CX",
        ),
        c(
            "csi_s_params_without_69",
            "\x1b[2;3H\x1b[3;8s\x1b[5;6H\x1b[uX",
        ),
        c(
            "69_off_resets",
            "\x1b[?69h\x1b[3;8s\x1b[?69l\x1b[1;1H\x1b[20CX",
        ),
        c(
            "decstr_resets",
            "\x1b[?69h\x1b[3;8s\x1b[!p\x1b[?69h\x1b[1;1H\x1b[20CX",
        ),
        c(
            "ris_resets",
            "\x1b[?69h\x1b[3;8s\x1bc\x1b[?69h\x1b[1;1H\x1b[20CX",
        ),
        c(
            "decaln_resets",
            "\x1b[?69h\x1b[3;8s\x1b#8\x1b[1;1H\x1b[20CX",
        ),
        // 打印和折行。
        f("print_wraps_at_right", "\x1b[1;3H0123456789"),
        f("print_from_left_of_margin", "\x1b[2;1H0123456789"),
        f("print_from_right_of_margin", "\x1b[3;10Habcdef"),
        f("print_nowrap_at_right", "\x1b[?7l\x1b[1;3H0123456789"),
        f("print_wide_at_right", "\x1b[1;3H01234中文"),
        f("print_wide_fits", "\x1b[1;3H0123中文"),
        f("print_wide_nowrap", "\x1b[?7l\x1b[1;3H01234中"),
        f("print_wide_right_of_margin", "\x1b[1;11H中文字"),
        f("print_cjk_run", "\x1b[1;3H中文字符中文字符"),
        f("print_scrolls_region", "\x1b[6;3Habcdefghijklmnop"),
        f("print_insert_mode", "\x1b[4h\x1b[2;4Hxy\x1b[4l"),
        f(
            "print_emoji_vs16_at_right",
            "\x1b[1;3H01234\u{2764}\u{fe0f}",
        ),
        f("print_emoji_vs16_mid", "\x1b[1;3H012\u{2764}\u{fe0f}x"),
        f("print_rep", "\x1b[1;3Ha\x1b[10b"),
        // 右边距上放不下的宽字符留下一个默认样式的占位格，带着当时的超链接；清行以后链接也要清掉
        //（复查员在 5902afac 上发现，占位格不推行的 len）。
        c(
            "link_on_margin_spacer_el",
            "\x1b[?69h\x1b[;4s\x1b]8;;http://b\x1b\\中e中\x1b]8;;\x1b\\\x1b[1;1H\x1b[2K",
        ),
        c(
            "link_on_margin_spacer_ed",
            "\x1b[?69h\x1b[;4s\x1b]8;;http://b\x1b\\中e中\x1b]8;;\x1b\\\x1b[2J",
        ),
        c(
            "link_on_margin_spacer_el_after_69l",
            "\x1b[?69h\x1b[;4s\x1b]8;;http://b\x1b\\中e中\x1b]8;;\x1b\\\x1b[?69l\x1b[1;1H\x1b[K",
        ),
        f(
            "print_link",
            "\x1b[1;3H\x1b]8;;http://a\x1b\\0123456789\x1b]8;;\x1b\\",
        ),
        f("print_bg", "\x1b[44m\x1b[1;3H0123456789"),
        // 光标。
        f("cr_inside", "\x1b[2;5H\rX"),
        f("cr_left_of_margin", "\x1b[2;2H\rX"),
        f("cr_right_of_margin", "\x1b[2;11H\rX"),
        f("cr_origin", "\x1b[?6h\x1b[2;1H\rX"),
        f("cuf_stops_at_right", "\x1b[2;4H\x1b[20CX"),
        f("cuf_right_of_margin", "\x1b[2;10H\x1b[20CX"),
        // 不开反向折行时 sotty 的 CUB 停在左边距、libghostty 不停（差异清单 cub-left-margin），开着 ?45 比：
        // 上一行没折行，两边都停在左边距。
        f("cub_stops_at_left_rw45", "\x1b[?45h\x1b[2;6H\x1b[20DX"),
        // 不开反向折行、两边本来就一样的两种：光标在左边距左边（都走到第 1 列）；左边距是 0。
        f("cub_left_of_margin", "\x1b[2;2H\x1b[20DX"),
        f("bs_left_of_margin", "\x1b[2;2H\x08\x08X"),
        (
            "cub_left_margin_zero",
            format!("{FILL}\x1b[?69h\x1b[1;8s\x1b[2;6H\x1b[20DX"),
        ),
        (
            "bs_left_margin_zero",
            format!("{FILL}\x1b[?69h\x1b[1;8s\x1b[2;3H\x08\x08\x08X"),
        ),
        f("cup_origin", "\x1b[?6h\x1b[2;2HX\x1b[1;20HY\x1b[H"),
        f("hpa_origin", "\x1b[?6h\x1b[3GX\x1b[20GY"),
        f("hpr", "\x1b[2;4H\x1b[20aX"),
        f("vpr", "\x1b[2;4H\x1b[20eX"),
        f("cpr_origin", "\x1b[?6h\x1b[2;3H\x1b[6n"),
        f("tab_stops_at_right", "\x1b[1;3H\t\t\tX"),
        f("tab_right_of_margin", "\x1b[1;10H\tX"),
        f("cbt_stops_at_zero", "\x1b[1;10H\x1b[3ZX"),
        f("cbt_origin", "\x1b[?6h\x1b[1;5H\x1b[3ZX"),
        // 滚动。
        f("lf_at_bottom", "\x1b[6;4H\nX"),
        f("lf_at_bottom_outside", "\x1b[6;10H\nX"),
        f("ind_with_top_margin", "\x1b[2;5r\x1b[5;4H\x1bDX"),
        f("ri_at_top", "\x1b[1;4H\x1bMX"),
        f("ri_at_top_outside", "\x1b[1;1H\x1bMX"),
        f("su", "\x1b[2S"),
        f("sd", "\x1b[2T"),
        f("su_whole_region", "\x1b[9S"),
        f("su_with_bg", "\x1b[41m\x1b[S"),
        f("nel_at_bottom", "\x1b[6;4H\x1bEX"),
        // 插入删除行。
        f("il", "\x1b[2;5H\x1b[LX"),
        f("il_many", "\x1b[2;5H\x1b[9L"),
        f("il_outside", "\x1b[2;10H\x1b[LX"),
        f("dl", "\x1b[2;5H\x1b[2MX"),
        f("dl_outside", "\x1b[2;1H\x1b[MX"),
        f("il_in_region", "\x1b[2;4r\x1b[3;5H\x1b[L"),
        // 插入删除字符。
        f("ich", "\x1b[2;4H\x1b[2@"),
        f("ich_many", "\x1b[2;4H\x1b[20@"),
        f("ich_outside", "\x1b[2;10H\x1b[2@"),
        f("dch", "\x1b[2;4H\x1b[2P"),
        f("dch_many", "\x1b[2;4H\x1b[20P"),
        f("dch_outside", "\x1b[2;1H\x1b[2P"),
        f("ech_ignores_margins", "\x1b[2;4H\x1b[20X"),
        f("el_ignores_margins", "\x1b[2;4H\x1b[K"),
        // 宽字符压在边距上。
        (
            "wide_on_left_margin_scrolls",
            format!("\x1b[H\x1b[2J\x1b[2;2H中文字符\x1b[3;2H中文字符{ON}\x1b[2S"),
        ),
        (
            "wide_on_right_margin_scrolls",
            format!("\x1b[H\x1b[2J\x1b[2;1H1中文字符\x1b[3;1H1中文字符{ON}\x1b[T"),
        ),
        (
            "wide_on_right_margin_ich",
            format!("\x1b[H\x1b[2J\x1b[2;1H1中文字符{ON}\x1b[2;4H\x1b[@"),
        ),
        (
            "wide_on_right_margin_dch",
            format!("\x1b[H\x1b[2J\x1b[2;1H1中文字符{ON}\x1b[2;4H\x1b[P"),
        ),
        (
            "wide_on_left_margin_dch",
            format!("\x1b[H\x1b[2J\x1b[2;1H1中文字符{ON}\x1b[2;3H\x1b[P"),
        ),
        (
            "spacer_head_left_margin_low",
            format!("\x1b[H\x1b[2J0123456789a中b{ON}\x1b[1;2s\x1b[S"),
        ),
        c(
            "spacer_head_left_margin_high",
            "\x1b[H\x1b[2J0123456789a中b\x1b[?69h\x1b[4;8s\x1b[S",
        ),
        (
            "grapheme_moves",
            format!("\x1b[H\x1b[2J\x1b[2;3He\u{301}x\u{1f468}\u{200d}\u{1f469}{ON}\x1b[2;3H\x1b[M"),
        ),
        (
            "link_moves",
            format!("\x1b[H\x1b[2J\x1b[2;3H\x1b]8;;http://a\x1b\\abc\x1b]8;;\x1b\\{ON}\x1b[S"),
        ),
        (
            "wrapped_row_keeps_wrap",
            format!("\x1b[H\x1b[2J0123456789abcdef{ON}\x1b[S"),
        ),
        // DECRQSS 报当前的边距。
        f(
            "decrqss_reports_margins",
            "\x1bP$qs\x1b\\\x1b[2;11s\x1bP$qs\x1b\\",
        ),
        // 最后一行是提示符时 ED 2 先把屏幕推进 scrollback（差异清单 ed2-scrollback）：推的时候按整行
        // 推，推完边距还在。
        f(
            "ed2_prompt_push_ignores_margins",
            "\x1b[6;1H\x1b]133;A\x07$ \x1b[2J\x1b[4;4HXYZ\x1bP$qs\x1b\\",
        ),
        // 有 scrollback 的主屏：边距不是整行时不进 scrollback。
        f("lf_no_scrollback_with_margins", "\x1b[6;4H\n\n\nX"),
        // alt screen 上也一样。
        (
            "alt_screen",
            format!("\x1b[?1049h{FILL}{ON}\x1b[6;4H\n\nX\x1b[2;4H\x1b[L"),
        ),
        // 反向折行（?45、?1045）：CUB、BS 退到左边距以后接着退到上一行的右边距。不开反向折行时 sotty
        // 停在左边距、libghostty 走到第 0 列（差异清单 cub-left-margin），这里不比。
        f(
            "rw45_into_wrapped",
            "\x1b[?45h\x1b[1;3Habcdefghij\x08\x08\x08\x08\x08X",
        ),
        f("rw45_stops_unwrapped", "\x1b[?45h\x1b[3;3H\x1b[5D\x08X"),
        f("rw45_pending_wrap", "\x1b[?45h\x1b[2;3Habcdef\x08X"),
        f("rw45_above_top_margin", "\x1b[?45h\x1b[3;5r\x1b[1;3H\x08X"),
        f("rw45_left_of_margin", "\x1b[?45h\x1b[2;2H\x1b[3DX"),
        f("rw1045_top_to_bottom", "\x1b[?1045h\x1b[2;5r\x1b[2;3H\x08X"),
        f("rw1045_many", "\x1b[?1045h\x1b[4;5H\x1b[30DX"),
        f(
            "rw1045_from_row_0",
            "\x1b[?1045h\x1b[3;5r\x1b[1;3H\x1b[30DX",
        ),
        c("rw45_no_margins", "\x1b[?45habcdefghijklmnop\x1b[6DX"),
        c("rw1045_no_margins", "\x1b[?1045hab\r\ncd\x1b[H\x08X"),
        c(
            "rw45_needs_decawm",
            "\x1b[?45habcdefghijklmn\x1b[?7l\x1b[2;1H\x08X",
        ),
    ]
}

fn pair(scrollback: bool) -> (Sotty, Ghostty) {
    (
        Sotty::new(COLS, ROWS, if scrollback { 1 << 20 } else { 0 }),
        Ghostty::new(
            COLS,
            ROWS,
            if scrollback {
                Scrollback::Lines(1000)
            } else {
                Scrollback::Bytes(0)
            },
        ),
    )
}

/// 屏幕、光标、scrollback 之外，每一格的超链接（搬动时跟着格子走）和应答（CPR、DECRQSS）也要一样。
fn compare(k: &mut Sotty, g: &mut Ghostty) -> Vec<String> {
    let mut d: Vec<String> = diff_with_history(k, g, Compare::default())
        .iter()
        .map(|x| x.to_string())
        .collect();
    let dump = g.dump();
    for y in 0..dump.rows {
        for x in 0..dump.cols {
            let (a, b) = (k.hyperlink(x, y), g.hyperlink(x, y));
            if a != b {
                d.push(format!(
                    "({x}, {y}) 的超链接：sotty {a:?}，libghostty {b:?}"
                ));
            }
        }
    }
    let mut a = Vec::new();
    k.terminal().take_replies(&mut a);
    let b = g.take_replies();
    if a != b {
        d.push(format!(
            "应答：sotty {:?}，libghostty {:?}",
            String::from_utf8_lossy(&a),
            String::from_utf8_lossy(&b)
        ));
    }
    d
}

/// 左右边距切开带超链接的宽字符（ac7 的探针 link_wide_margin，抓到过变异"切开的半格留着链接位"）。
/// 随机用例不生成超链接，碰不到这条路径。切开的四格 sotty 去掉链接、libghostty 留着（差异清单
/// margin-split-wide-drops-link），其余的格子、屏幕和应答都要一样；sotty 一侧每次比较都查内部约定。
#[test]
fn link_split_by_margins_matches_ghostty() {
    let input = "\x1b]8;;http://a\x1b\\中中中中\x1b]8;;\x1b\\\x1b[?69h\x1b[4;7s\x1b[1;4H\x1b[L";
    for chunk in [input.len(), 3] {
        let (mut k, mut g) = pair(true);
        feed_chunked(&mut k, input.as_bytes(), chunk);
        g.feed(input.as_bytes());
        let mut d = compare(&mut k, &mut g);
        let split = ["(2, 0)", "(7, 0)", "(3, 1)", "(6, 1)"]
            .map(|at| format!("{at} 的超链接：sotty None，libghostty Some(\"http://a\")"));
        assert!(split.iter().all(|x| d.contains(x)), "切块 {chunk}：{d:?}");
        d.retain(|x| !split.contains(x));
        assert!(d.is_empty(), "切块 {chunk}：{d:?}");
    }
}

/// 每个用例在 DEC 2027 开、关下各跑一遍，sotty 整块喂一遍、按 3 字节切块再喂一遍。
#[test]
fn margin_cases_match_ghostty() {
    let mut failures = String::new();
    for (mode, prefix) in [("2027 开", ""), ("2027 关", "\x1b[?2027l")] {
        for (name, bytes) in cases() {
            let bytes = [prefix.as_bytes(), bytes.as_bytes()].concat();
            for (feed, chunk) in [("整块", bytes.len().max(1)), ("3 字节", 3)] {
                let (mut k, mut g) = pair(true);
                feed_chunked(&mut k, &bytes, chunk);
                g.feed(&bytes);
                let d = compare(&mut k, &mut g);
                if d.is_empty() {
                    continue;
                }
                failures.push_str(&format!("== {name}（{mode}，{feed}）\n"));
                for x in d.iter().take(6) {
                    failures.push_str(&format!("  {x}\n"));
                }
            }
        }
    }
    assert!(failures.is_empty(), "sotty ≠ ghostty：\n{failures}");
}

/// 要特定屏幕尺寸的手写用例：(名字, 列, 行, 输入)。
#[test]
fn sized_margin_cases_match_ghostty() {
    let cases: &[(&str, u16, u16, &str)] = &[
        // 最后一列是上一行折行留下的 spacer head，左边距在第 2 列：SU 搬动以后它不再接着下一行。
        (
            "su_left_margin_2_spacer_head",
            6,
            3,
            "abcde中\x1b[?69h\x1b[2;5s\x1b[S",
        ),
    ];
    let mut failures = String::new();
    for &(name, cols, rows, input) in cases {
        let c = Case {
            cols,
            rows,
            scrollback: true,
            chunk: input.len(),
            pieces: vec![input.to_owned()],
        };
        if let Some(first) = run(&c, &c.pieces).first() {
            failures.push_str(&format!("== {name}\n  {first}\n"));
        }
    }
    assert!(failures.is_empty(), "sotty ≠ ghostty：\n{failures}");
}

/// 随机片段。`MARGIN` 换成一组随机的 DECSLRM 参数（见 `margin`）。
const PIECES: &[&str] = &[
    // 边距。
    "\x1b[?69h",
    "\x1b[?69h",
    "\x1b[?69l",
    "MARGIN",
    "MARGIN",
    "MARGIN",
    "\x1b[s",
    "\x1b[u",
    "\x1b[2;4r",
    "\x1b[r",
    "\x1b[!p",
    // 文字。
    "a",
    "hello",
    "0123456789",
    "abcdefghijklmnopqrstuvwxyz",
    " ",
    "中",
    "中文字符",
    "\x1b[31m",
    "\x1b[44m",
    "\x1b[m",
    "\x1b]8;;http://a\x1b\\link\x1b]8;;\x1b\\",
    "\x1b[3b",
    // 光标。CBT 之前先用 CUF 清掉 pending wrap（差异清单 cbt-pending-wrap）。
    "\r\n",
    "\r",
    "\n",
    "\x1bD",
    "\x1bM",
    "\x1bE",
    "\t",
    "\x1b[C\x1b[Z",
    "\x1b[2I",
    "\x1b[3;5H",
    "\x1b[H",
    "\x1b[6;10H",
    "\x1b[2C",
    "\x1b[9C",
    "\x1b[A",
    "\x1b[B",
    "\x1b[E",
    "\x1b[F",
    "\x1b7",
    "\x1b8",
    // 编辑。
    "\x1b[L",
    "\x1b[2L",
    "\x1b[M",
    "\x1b[3M",
    "\x1b[@",
    "\x1b[3@",
    "\x1b[P",
    "\x1b[2P",
    "\x1b[X",
    "\x1b[S",
    "\x1b[2S",
    "\x1b[T",
    "\x1b[2T",
    "\x1b[K",
    "\x1b[1K",
    "\x1b[J",
    "\x1b[2J",
    // 模式。
    "\x1b[?7h",
    "\x1b[4h",
    "\x1b[4l",
    "\x1b[?1049h",
    "\x1b[?1049l",
];

/// 字符保护和选择性擦除。
const PROTECT: &[&str] = &[
    "\x1b[1\"q",
    "\x1b[0\"q",
    "\x1b[2\"q",
    "\x1bV",
    "\x1bW",
    "\x1b[?J",
    "\x1b[?1J",
    "\x1b[?2J",
    "\x1b[?K",
    "\x1b[?1K",
    "\x1b[?2K",
];

/// XTSAVE、XTRESTORE。不存、不恢复 ?45、?1045（恢复成关以后的左移会落进 cub-left-margin）和 ?2027
/// （没存过就恢复，两边的默认值不一样，差异清单 xtrestore-unsaved-default）。
const XTSAVE: &[&str] = &[
    "\x1b[?6;7;69;1049s",
    "\x1b[?6;7;69;1049r",
    "\x1b[?69s",
    "\x1b[?69r",
];

/// 带零宽码点的片段，DECAWM 关的例子里不用：写满最后一列以后零宽码点挂在哪一格，sotty 和 libghostty
/// 本来就不一样（差异清单 zero-width-at-edge-nowrap）。
const ZERO_WIDTH: &[&str] = &["e\u{301}", "\u{2764}\u{fe0f}", "\u{1f468}\u{200d}\u{1f469}"];

/// 左移（CUB、BS），只在开了反向折行（?45 或 ?1045）的例子里用：不开时 sotty 照 xterm 停在左边距，
/// libghostty 走到第 0 列（差异清单 cub-left-margin）；开了以后两边都看边距。
const LEFT_MOVES: &[&str] = &["\x08", "\x1b[D", "\x1b[3D", "\x1b[20D"];

/// HPA、HPR、VPR，DECOM 开过的例子里不用：libghostty 把行列号加到绝对位置上（差异清单
/// origin-relative-moves）。
const COLUMN_MOVES: &[&str] = &["\x1b[4G", "\x1b[11G", "\x1b[2d", "\x1b[3a", "\x1b[2e"];

/// 一组 DECSLRM 参数：有一个、两个、缺省的，也有无效的。不生成宽 2 列的边距：从右边距右边折行的宽字符
/// 在 libghostty 里光标停在哪要看走的是哪条打印路径（差异清单 wide-wrap-past-right-margin）。
fn margin(rng: &mut Rng, cols: u16) -> String {
    loop {
        let (mut l, mut r) = (rng.below(cols as usize + 2), rng.below(cols as usize + 2));
        let s = match rng.below(4) {
            // `CSI 0 s` 在 ?69 关着时 sotty 当成保存光标（差异清单 csi-0-s），只有一个参数时不生成 0。
            0 => {
                (l, r) = (l.max(1), 0);
                format!("\x1b[{l}s")
            }
            1 => {
                l = 0;
                format!("\x1b[;{r}s")
            }
            _ => format!("\x1b[{l};{r}s"),
        };
        let left = l.max(1);
        let right = if r == 0 {
            cols as usize
        } else {
            r.min(cols as usize)
        };
        if right != left + 1 {
            return s;
        }
    }
}

/// xorshift64*：不需要外部依赖，种子固定。
struct Rng(u64);

impl Rng {
    fn next(&mut self) -> u64 {
        self.0 ^= self.0 >> 12;
        self.0 ^= self.0 << 25;
        self.0 ^= self.0 >> 27;
        self.0.wrapping_mul(0x2545_f491_4f6c_dd1d)
    }

    fn below(&mut self, n: usize) -> usize {
        (self.next() % n as u64) as usize
    }
}

/// 随机用例的个数，默认 3000。`SOTTY_MARGINS_N` 可以改（跑长一点的时候用）。
fn count() -> usize {
    std::env::var("SOTTY_MARGINS_N")
        .ok()
        .and_then(|v| v.parse().ok())
        .unwrap_or(3000)
}

/// 随机用例的种子，默认 0x517e。`SOTTY_MARGINS_SEED`（十进制）可以换。
fn seed() -> u64 {
    std::env::var("SOTTY_MARGINS_SEED")
        .ok()
        .and_then(|v| v.parse().ok())
        .unwrap_or(0x51_7e)
}

/// 随机的一例：尺寸、切块大小和输入（一段段的，方便缩小）。每例先开 ?69、设一组随机边距，再拼 1–60
/// 段。一半的例子主屏没有 scrollback。
struct Case {
    cols: u16,
    rows: u16,
    scrollback: bool,
    chunk: usize,
    pieces: Vec<String>,
}

fn cases_random(n: usize) -> impl Iterator<Item = Case> {
    let mut rng = Rng(seed());
    (0..n).map(move |i| {
        // 至少 3 列：2×1 的屏幕上 REP 会碰到上限（差异清单 rep-cap）。
        let (cols, rows) = (3 + rng.below(15) as u16, 1 + rng.below(8) as u16);
        // 每例要么 DECAWM 关、不写零宽码点，要么相反；要么开 DECOM、不用 HPA 这一组，要么相反。
        let (nowrap, origin) = (rng.below(3) == 0, rng.below(2) == 0);
        let mut pool: Vec<&str> = PIECES.to_vec();
        // 三分之一的例子混进字符保护和选择性擦除：受保护标记要跟着边距里的插入、删除、滚动走。
        if i % 3 == 2 {
            pool.extend(PROTECT);
        }
        // 另外三分之一混进 XTSAVE、XTRESTORE：恢复 ?69、?6 时边距和光标跟着变。
        if i % 3 == 1 {
            pool.extend(XTSAVE);
        }
        pool.extend(if nowrap {
            &["\x1b[?7l"][..]
        } else {
            ZERO_WIDTH
        });
        pool.extend(if origin {
            &["\x1b[?6h", "\x1b[?6l"][..]
        } else {
            COLUMN_MOVES
        });
        let mut pieces = vec!["\x1b[?69h".to_owned(), margin(&mut rng, cols)];
        // DECAWM 一直开着的例子，三分之二开反向折行，加上左移。
        let reverse = if nowrap {
            ""
        } else {
            ["", "\x1b[?45h", "\x1b[?1045h"][rng.below(3)]
        };
        if !reverse.is_empty() {
            pieces.push(reverse.into());
            pool.extend(LEFT_MOVES);
        }
        if rng.below(4) == 0 {
            pieces.insert(0, "\x1b[?2027l".into());
        }
        for _ in 0..1 + rng.below(60) {
            let p = pool[rng.below(pool.len())];
            pieces.push(if p == "MARGIN" {
                margin(&mut rng, cols)
            } else {
                p.to_owned()
            });
            // DECSTR 关掉反向折行：紧跟着再开，后面的左移才不落进 cub-left-margin。
            if p == "\x1b[!p" && !reverse.is_empty() {
                pieces.push(reverse.into());
            }
        }
        let len: usize = pieces.iter().map(String::len).sum();
        let chunk = if rng.below(2) == 0 {
            len
        } else {
            1 + rng.below(7)
        };
        Case {
            cols,
            rows,
            scrollback: i % 2 == 0,
            chunk,
            pieces,
        }
    })
}

/// 跑一例，返回差异。
fn run(c: &Case, pieces: &[String]) -> Vec<String> {
    let input = pieces.concat();
    let mut k = Sotty::new(c.cols, c.rows, if c.scrollback { 1 << 20 } else { 0 });
    let mut g = Ghostty::new(
        c.cols,
        c.rows,
        if c.scrollback {
            Scrollback::Lines(1000)
        } else {
            Scrollback::Bytes(0)
        },
    );
    feed_chunked(&mut k, input.as_bytes(), c.chunk.min(input.len().max(1)));
    g.feed(input.as_bytes());
    compare(&mut k, &mut g)
}

#[test]
fn random_margins_match_ghostty() {
    let mut failures = Vec::new();
    let (n, seed) = (count(), seed());
    for (i, c) in cases_random(n).enumerate() {
        sotty_vt_difftest::watchdog::case(seed, i);
        if let Some(first) = run(&c, &c.pieces).first() {
            failures.push(format!(
                "#{i} {}x{} 切块 {} {:?}\n  {first}",
                c.cols,
                c.rows,
                c.chunk,
                c.pieces.concat()
            ));
            if failures.len() >= 10 {
                break;
            }
        }
    }
    assert!(
        failures.is_empty(),
        "{n} 例里 sotty ≠ ghostty：\n{}",
        failures.join("\n")
    );
}

/// 排查用：`SOTTY_MARGINS_CASE=<编号>` 指定的随机例子，一段段删到不能再删、两边仍然不一样为止，打印
/// 最后的输入和差异。
#[test]
#[ignore]
fn shrink_random_margin_case() {
    let Some(i) = std::env::var("SOTTY_MARGINS_CASE")
        .ok()
        .and_then(|v| v.parse::<usize>().ok())
    else {
        return;
    };
    let c = cases_random(i + 1).last().unwrap();
    let mut pieces = c.pieces.clone();
    assert!(!run(&c, &pieces).is_empty(), "#{i} 两边一样");
    loop {
        let before = pieces.len();
        let mut j = 0;
        while j < pieces.len() {
            let mut fewer = pieces.clone();
            fewer.remove(j);
            if run(&c, &fewer).is_empty() {
                j += 1;
            } else {
                pieces = fewer;
            }
        }
        if pieces.len() == before {
            break;
        }
    }
    let d = run(&c, &pieces);
    panic!(
        "#{i} {}x{} 切块 {} scrollback {} {:?}\n{}",
        c.cols,
        c.rows,
        c.chunk,
        c.scrollback,
        pieces.concat(),
        d.join("\n")
    );
}

/// 排查用：`SOTTY_MARGINS_PROBE=列x行:输入`（输入里的 `\e` 换成 ESC），打印两边的屏幕和光标。
#[test]
#[ignore]
fn probe_margin_input() {
    let Ok(v) = std::env::var("SOTTY_MARGINS_PROBE") else {
        return;
    };
    let (size, input) = v.split_once(':').unwrap();
    let (c, r) = size.split_once('x').unwrap();
    let (cols, rows) = (c.parse().unwrap(), r.parse().unwrap());
    let input = input.replace("\\e", "\x1b");
    let mut k = Sotty::new(cols, rows, 1 << 20);
    let mut g = Ghostty::new(cols, rows, Scrollback::Lines(1000));
    k.feed(input.as_bytes());
    g.feed(input.as_bytes());
    let (a, b) = (k.dump(), g.dump());
    panic!(
        "sotty {:?}\n{}\nlibghostty {:?}\n{}\n{}",
        a.cursor,
        a.text(),
        b.cursor,
        b.text(),
        compare(&mut k, &mut g).join("\n")
    );
}
