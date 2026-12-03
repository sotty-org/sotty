//! 视口和选区跟着内容走：sotty-vt 对照 libghostty。回看历史时 resize，视口顶行要停在同一段内容上
//! （R-29）；选区的两端和 libghostty 的选区一样换算。每一步之后都比视口顶行、视口里的行、活动区、
//! scrollback 和选区两端。

#![cfg(feature = "ghostty")]

use sotty_core::{SelectOp, SelectionKind, ViewPoint, ViewportScroll};
use sotty_vt_difftest::ghostty::{Ghostty, Scrollback};
use sotty_vt_difftest::sotty::Sotty;
use sotty_vt_difftest::{Compare, Reference, diff_kept_out, diff_view};

const COLS: u16 = 20;
const ROWS: u16 = 6;

enum Step {
    Feed(String),
    Resize(u16, u16),
    Scroll(ViewportScroll),
    /// 在视口的两个位置 (行, 列) 之间建选区，libghostty 那边在同样的位置设选区（不按词、行扩展）。
    Select((u16, u16), (u16, u16), SelectionKind),
    /// 进入（true）或离开 alt screen（1049）。
    Alt(bool),
}

use Step::*;

fn feed(s: impl Into<String>) -> Step {
    Feed(s.into())
}

fn up(n: i32) -> Step {
    Scroll(ViewportScroll::Lines(n))
}

/// 40 行长短不一的内容：有的跨两三行，每 7 行一个空行。
fn content() -> String {
    (0..40)
        .map(|i| match i % 7 {
            3 => "\r\n".to_string(),
            _ => format!("{i:02} {}\r\n", "abcdefghij".repeat(i % 4)),
        })
        .collect()
}

/// 12 行短行，变窄到 3 列也不折行。
fn short_lines() -> String {
    (0..12).map(|i| format!("s{i}\r\n")).collect()
}

/// 一个折成 12 行的提示符，第一行以下都是续行。
fn long_prompt() -> String {
    format!("\x1b]133;A\x07{}", "p".repeat(COLS as usize * 12))
}

/// 每条命令前有 OSC 133 提示符，跳转提示符用。
fn prompts() -> String {
    (0..12)
        .map(|i| format!("\x1b]133;A\x07$ cmd{i}\r\n{}\r\nout\r\n", "x".repeat(i * 3)))
        .collect()
}

/// 跑一组用例，返回和 libghostty 不一致的地方。`kept_out`：最后一步 resize 时 sotty 按光标补行多补了行
/// （差异清单 reflow-keeps-history-out），这一步照 `diff_kept_out` 比。其余用例碰上多补行算失败：两边的
/// 屏幕错开了，后面的步骤比不了，用例测不到原来要测的东西。
fn run(name: &str, steps: &[Step], kept_out: bool) -> Vec<String> {
    let mut k = Sotty::new(COLS, ROWS, 1 << 20);
    let mut g = Ghostty::new(COLS, ROWS, Scrollback::Lines(10_000));
    let mut block = false;
    let mut out = Vec::new();
    for (i, step) in steps.iter().enumerate() {
        match step {
            Feed(s) => {
                k.feed(s.as_bytes());
                g.feed(s.as_bytes());
            }
            &Resize(c, r) => {
                let cols = g.dump().cols;
                k.resize(c, r);
                g.resize(c, r);
                // Block 选区改列数时 sotty 清掉（差异清单 block-selection-cleared-on-cols）。libghostty
                // 那边在 resize 之后清，resize 时选区照样是跟踪点。
                if block && c != cols {
                    g.clear_selection();
                }
            }
            &Scroll(s) => {
                k.scroll_viewport(s);
                g.scroll_viewport(s);
            }
            &Select(a, b, kind) => {
                let top = g.viewport_top();
                let point = |(row, col)| ViewPoint { row, col };
                k.select(SelectOp::Start {
                    point: point(a),
                    kind,
                });
                k.select(SelectOp::Update { point: point(b) });
                let at = |(row, col): (u16, u16)| (top + row as usize, col);
                block = kind == SelectionKind::Block;
                g.select(at(a), at(b), block);
            }
            &Alt(on) => {
                let s = if on { "\x1b[?1049h" } else { "\x1b[?1049l" };
                k.feed(s.as_bytes());
                g.feed(s.as_bytes());
            }
        }
        let n = k.terminal().reflow_kept_out();
        if matches!(step, Resize(..)) && n > 0 {
            let at = format!("[{name}] 第 {i} 步");
            if !kept_out || i + 1 < steps.len() {
                out.push(format!("{at}：sotty 多补了 {n} 行"));
            } else if let Some(e) = diff_kept_out(&mut k, &mut g, n, false) {
                out.push(format!("{at}：{e}"));
            }
            return out;
        }
        for d in diff_view(&mut k, &mut g, Compare::default()).iter().take(3) {
            out.push(format!("[{name}] 第 {i} 步：{d}"));
        }
        let (ks, gs) = (k.selection_ends(), g.selection_ends());
        if ks != gs {
            out.push(format!(
                "[{name}] 第 {i} 步：选区两端 sotty {ks:?}，libghostty {gs:?}"
            ));
        }
    }
    if kept_out {
        out.push(format!("[{name}] sotty 没有多补行"));
    }
    out
}

fn check(cases: &[(&str, Vec<Step>)]) {
    check_with(cases, false);
}

fn check_with(cases: &[(&str, Vec<Step>)], kept_out: bool) {
    let failures: Vec<String> = cases
        .iter()
        .flat_map(|(name, steps)| run(name, steps, kept_out))
        .collect();
    assert!(
        failures.is_empty(),
        "和 libghostty 不一致：\n{}",
        failures.join("\n")
    );
}

/// 回看时 resize 之前和之后都没滚动：这些现在就要一致。
#[test]
fn viewport_without_resize_matches_libghostty() {
    check(&[
        (
            "up_and_back",
            vec![feed(content()), up(10), up(-4), up(-20)],
        ),
        (
            "top_then_down",
            vec![feed(content()), Scroll(ViewportScroll::Top), up(-3)],
        ),
        (
            "pages",
            vec![
                feed(content()),
                Scroll(ViewportScroll::Pages(2)),
                Scroll(ViewportScroll::Pages(-1)),
            ],
        ),
        // 回看时有新输出：视口停在原来的内容上；在顶时还在顶。
        (
            "output_while_up",
            vec![feed(content()), up(5), feed(content())],
        ),
        (
            "output_at_top",
            vec![
                feed(content()),
                Scroll(ViewportScroll::Top),
                feed(content()),
            ],
        ),
        (
            "prompt_jumps",
            vec![
                feed(prompts()),
                Scroll(ViewportScroll::PrevPrompt),
                Scroll(ViewportScroll::PrevPrompt),
                Scroll(ViewportScroll::NextPrompt),
            ],
        ),
        // 跳提示符时续行也算提示符（PromptIterator）：提示符折了 12 行，一直折到屏幕最后一行。往下跳时
        // 跳过续行停在最后一行，它在活动区里，回到底部。
        (
            "next_prompt_continuation_to_bottom",
            vec![
                feed(long_prompt()),
                Scroll(ViewportScroll::Top),
                Scroll(ViewportScroll::NextPrompt),
            ],
        ),
        (
            "prompt_continuation_prev_next",
            vec![
                feed(content() + &long_prompt()),
                Scroll(ViewportScroll::PrevPrompt),
                Scroll(ViewportScroll::NextPrompt),
            ],
        ),
        // 往下找不到提示符：不动。
        (
            "next_prompt_none_below",
            vec![feed(content()), up(10), Scroll(ViewportScroll::NextPrompt)],
        ),
        // 主屏的视口在 alt screen 上不动：在 alt screen 上滚动、ED 3，回到主屏时视口还在原处。
        (
            "through_alt_screen",
            vec![
                feed(content()),
                up(7),
                feed("\x1b[?1049hvim\r\n"),
                up(3),
                feed("\x1b[3J"),
                feed("\x1b[?1049l"),
            ],
        ),
        (
            "top_through_alt_screen",
            vec![
                feed(content()),
                Scroll(ViewportScroll::Top),
                feed("\x1b[?47h\x1b[2J\x1b[?47l"),
            ],
        ),
    ]);
}

/// R-29：回看时变窄、变宽、改行数，视口顶行跟着内容走；落进活动区就回到底部；在顶时还在顶。
#[test]
fn viewport_follows_content_through_resize() {
    check(&[
        ("narrow", vec![feed(content()), up(10), Resize(13, 6)]),
        ("widen", vec![feed(content()), up(10), Resize(37, 6)]),
        (
            "narrow_widen",
            vec![feed(content()), up(15), Resize(9, 6), Resize(31, 6)],
        ),
        (
            "rows_only",
            vec![feed(content()), up(10), Resize(20, 10), Resize(20, 3)],
        ),
        // 视口顶行变宽后落进活动区：回到底部。
        ("into_active", vec![feed(content()), up(2), Resize(60, 6)]),
        (
            "at_top",
            vec![
                feed(content()),
                Scroll(ViewportScroll::Top),
                Resize(13, 6),
                Resize(40, 8),
            ],
        ),
        // libghostty 在 resize 中途也查 pin 有没有落进活动区，落进去就回到底部，之后不再 pin 回去
        // （PL:1523-1532、2943-2949）。变宽同时变矮：reflow 写完时（行数还是旧的）落进去。
        (
            "widen_and_shorten",
            vec![feed(content()), up(1), Resize(37, 3)],
        ),
        (
            "widen_and_shorten_more",
            vec![feed(content()), up(2), Resize(60, 4)],
        ),
        // 变窄同时变高：先改行数，从 scrollback 拉回行时落进去，之后变窄又推回 scrollback。
        (
            "narrow_and_grow",
            vec![feed(content()), up(3), Resize(9, 12)],
        ),
        (
            "narrow_and_grow_less",
            vec![feed(content()), up(2), Resize(11, 9)],
        ),
        // 变窄、光标下面是空行：reflow 写完时不写光标下面的空行，pin 落进活动区；之后按光标补回空行，
        // pin 又回到 scrollback（变异"pin_active 总是 false"和"补完行再判断"都抓到）。scrollback 末尾是
        // 短行：活动区盖住的 scrollback 行折出续行时 sotty 多补行（reflow-keeps-history-out），见
        // `viewport_when_reflow_keeps_history_out`。
        (
            "narrow_blank_below_cursor",
            vec![
                feed(content() + &short_lines() + "\x1b[2J\x1b[Hx"),
                up(3),
                Resize(13, 6),
            ],
        ),
        (
            "narrow_erased_below_cursor",
            vec![
                feed(content() + &short_lines() + "\x1b[3;1H\x1b[J"),
                up(2),
                Resize(13, 6),
            ],
        ),
        // resize 之后的滚动和新输出接着 pin 走。
        (
            "then_scroll_and_output",
            vec![
                feed(content()),
                up(10),
                Resize(13, 6),
                up(-3),
                feed(content()),
            ],
        ),
        (
            "prompt_jump_then_resize",
            vec![
                feed(prompts()),
                Scroll(ViewportScroll::PrevPrompt),
                Scroll(ViewportScroll::PrevPrompt),
                Resize(11, 5),
            ],
        ),
    ]);
}

/// 变窄时 libghostty 的活动区盖住 scrollback 末尾折出来的续行，sotty 按原来那一屏多补行，不把它们拉进
/// 屏幕（差异清单 reflow-keeps-history-out）：除了多补的行两边一样。这些是改之前视口用例的原样输入。
#[test]
fn viewport_when_reflow_keeps_history_out() {
    check_with(
        &[
            (
                "narrow_blank_below_cursor",
                vec![feed(content() + "\x1b[2J\x1b[Hx"), up(3), Resize(13, 6)],
            ),
            (
                "narrow_erased_below_cursor",
                vec![feed(content() + "\x1b[3;1H\x1b[J"), up(2), Resize(13, 6)],
            ),
            (
                "narrow_and_grow_pin_in_history",
                vec![
                    Resize(15, 6),
                    feed("uvwxyz0123456789 \x1b]133;A\x07 \x1b]133;A\x07$"),
                    Resize(27, 1),
                    feed(" e3456789abcdefgh0123456789"),
                    Scroll(ViewportScroll::Pages(2)),
                    Resize(16, 5),
                    Resize(6, 10),
                ],
            ),
        ],
        true,
    );
}

/// 滚动过再回到底部：libghostty 的视口 pin 留在原处，reflow 时那一行照"有跟踪点"处理（§1.2 的推断）。
/// 只有空的续行看得出来：没有跟踪点时它并进上一行，有跟踪点时写一个空格，上一行正好写满新的一行
/// 时就多出一行。
#[test]
fn pin_left_behind_after_returning_to_bottom() {
    // 第 0 行 20 个 a 折到第 1 行，第 1 行擦成空的续行。
    let erased = format!("{}\x1b[2K\r\n{}", "a".repeat(25), content());
    check(&[
        (
            "empty_continuation_pinned",
            vec![
                feed(erased.clone()),
                Scroll(ViewportScroll::Top),
                up(-1),
                Scroll(ViewportScroll::Bottom),
                Resize(10, 6),
            ],
        ),
        (
            "empty_continuation_pinned_while_up",
            vec![
                feed(erased),
                Scroll(ViewportScroll::Top),
                up(-1),
                Resize(10, 6),
            ],
        ),
        (
            "empty_row_pinned",
            // 第 3 行是空行：滚到它在视口顶上，再回到底部，变宽再变窄。
            vec![
                feed(content()),
                up(40),
                up(-7),
                Scroll(ViewportScroll::Bottom),
                Resize(37, 6),
                Resize(9, 6),
            ],
        ),
        (
            "top_then_bottom",
            vec![
                feed(content()),
                up(20),
                Scroll(ViewportScroll::Top),
                Scroll(ViewportScroll::Bottom),
                Resize(9, 6),
            ],
        ),
    ]);
}

/// 选区两端跟着内容走：在内容里、在行尾以后的空白区、跨软换行。
#[test]
fn selection_follows_content_through_resize() {
    use SelectionKind::{Block, Char, Line};
    check(&[
        (
            "in_text",
            vec![
                feed(content()),
                Select((1, 2), (3, 5), Char),
                Resize(13, 6),
                Resize(37, 6),
            ],
        ),
        (
            "in_blank",
            vec![
                feed(content()),
                Select((0, 18), (4, 19), Char),
                Resize(9, 6),
                Resize(30, 6),
            ],
        ),
        (
            "across_wrap",
            vec![
                feed(content()),
                up(6),
                Select((0, 0), (5, 19), Line),
                Resize(11, 6),
            ],
        ),
        (
            "scrolled_out",
            vec![
                feed(content()),
                Select((0, 1), (2, 3), Char),
                feed(content()),
                Resize(13, 6),
            ],
        ),
        (
            "block_rows_only",
            vec![
                feed(content()),
                Select((1, 2), (4, 6), Block),
                Resize(20, 9),
                Resize(20, 4),
            ],
        ),
    ]);
}

/// LF 到滚动区底部时，区内的跟踪点跟着内容上移（libghostty 的 cursorScrollRegionUp）。视口 pin 回到
/// 底部后留在活动区第 1 行的空行上；滚动区 2–4 行往上滚一行，pin 挪到第 0 行，那一行是上一行软换行
/// 接下来的空行。变窄时 pin 所在的行至少写一格，上一行正好写满，于是多出一个空的续行。pin 不挪的话
/// scrollback 少一行（随机差分 random_reflow_selection 发现的）。
#[test]
fn pin_moves_with_region_scroll() {
    // 到 Resize(6, 7) 为止，视口 pin 留在活动区第 1 行上：变窄时 pin 所在的空行留在 scrollback，变高时
    // 拉回两行，它回到活动区。随机差分找到的是一次 Resize(6, 10)，同时变窄、变高时 sotty 多补行，不拉回
    // 这两行（差异清单 reflow-keeps-history-out），所以分两步。
    let prefix = || {
        vec![
            Resize(15, 6),
            feed("uvwxyz0123456789 \x1b]133;A\x07 \x1b]133;A\x07$"),
            Resize(27, 1),
            feed(" e3456789abcdefgh0123456789"),
            Scroll(ViewportScroll::Pages(2)),
            Resize(16, 5),
            Resize(6, 5),
            Resize(6, 7),
        ]
    };
    let then = |s: &str| {
        let mut steps = prefix();
        steps.extend([feed(s), Resize(3, 5)]);
        steps
    };
    check(&[
        (
            "lf_at_region_bottom",
            then("\x1b[3;5H\x1b[T\x1b[?1049h\x1b[2;4r\x1b[?1049l\nhlo"),
        ),
        // IL、DL、SU、SD 在同样的滚动区里转动行，pin 不动（Terminal.zig:3093-3101）。视口这时还停在
        // 回看位置上，pin 挪了的话 resize 之后视口顶行差一行（SU、DL 用变异"所有上移都挪 pin"验证过）。
        (
            "su_keeps_pin",
            then("\x1b[3;5H\x1b[T\x1b[2;4r\x1b[2H\x1b[S"),
        ),
        (
            "dl_keeps_pin",
            then("\x1b[3;5H\x1b[T\x1b[2;4r\x1b[2H\x1b[M"),
        ),
        (
            "sd_keeps_pin",
            then("\x1b[3;5H\x1b[T\x1b[2;4r\x1b[2H\x1b[T"),
        ),
        (
            "il_keeps_pin",
            then("\x1b[3;5H\x1b[T\x1b[2;4r\x1b[2H\x1b[L"),
        ),
    ]);
}

/// 选区和切屏、不 reflow、矩形选区的固定用例。
#[test]
fn selection_fixed_cases() {
    use SelectionKind::{Block, Char};
    check(&[
        // 切屏时清掉切进去的那个屏的选区（libghostty 的 switchScreen，Terminal.zig:4870）：主屏的选区在
        // alt screen 上看不到，回到主屏时清掉。
        (
            "alt_round_trip",
            vec![
                feed(content()),
                Select((1, 2), (3, 5), Char),
                Alt(true),
                Alt(false),
            ],
        ),
        // 主屏的选区在 alt screen 上时照样跟着主屏 resize，回来之后清掉。
        (
            "alt_resize_round_trip",
            vec![
                feed(content()),
                Select((1, 2), (3, 5), Char),
                Alt(true),
                Resize(13, 6),
                Resize(20, 4),
                Alt(false),
            ],
        ),
        // alt screen 上的选区只是 alt screen 的跟踪点：回到主屏后变矮，主屏光标下面的空行照样去掉。
        (
            "selected_on_alt",
            vec![
                feed("a\r\nb"),
                Alt(true),
                feed("x"),
                Select((4, 0), (5, 3), Char),
                Alt(false),
                Resize(20, 3),
                Alt(true),
            ],
        ),
        // DECAWM 关：不 reflow，选区两端的列夹到最后一列。
        (
            "no_reflow_col_clamp",
            vec![
                feed(content()),
                feed("\x1b[?7l"),
                Select((1, 2), (3, 18), Char),
                Resize(10, 6),
            ],
        ),
        // 改列数时清掉的矩形选区也先作为跟踪点参加 resize：变矮时它所在的空行不去掉。
        (
            "block_blank_rows",
            vec![feed("a\r\nb"), Select((3, 0), (5, 4), Block), Resize(15, 3)],
        ),
    ]);
}

/// Block 选区在列数变了时清掉（差异清单 block-selection-cleared-on-cols）：libghostty 保留两个 pin，
/// reflow 后的矩形会选到乱的区域。
#[test]
fn block_selection_cleared_when_cols_change() {
    let mut k = Sotty::new(COLS, ROWS, 1 << 20);
    k.feed(content().as_bytes());
    let point = |row, col| ViewPoint { row, col };
    k.select(SelectOp::Start {
        point: point(1, 2),
        kind: SelectionKind::Block,
    });
    k.select(SelectOp::Update { point: point(4, 6) });
    k.resize(COLS, ROWS + 2);
    assert!(k.selection_ends().is_some(), "只改行数时保留");
    k.resize(COLS - 5, ROWS + 2);
    assert_eq!(k.selection_ends(), None, "改列数时清掉");
}

/// IL、DL、SU、SD 和局部滚动区里的 LF 挪动选区所在的行（差异清单 selection-follows-region-scroll）：
/// sotty 的选区跟着内容走，内容移出那一段、或者选区只有一部分在那一段里时清掉；libghostty 的
/// IL、DL、SU、SD 不动选区，LF 把那一段里的端点跟着内容上移，顶行上的挪到滚动区上面一行。
/// 选区两端的行号是整个屏幕里的行号：scrollback 是第 0–6 行，活动区是第 7–12 行。
#[test]
fn region_scroll_selection_differs_from_libghostty() {
    type Ends = Option<((usize, u16), (usize, u16))>;
    // （名字，选区两端，输入，sotty 之后的两端，libghostty 之后的两端）
    type Case = (&'static str, (usize, usize), &'static str, Ends, Ends);
    let text: String = (0..12).map(|i| format!("line{i}\r\n")).collect::<String>() + "last";
    let cases: [Case; 6] = [
        (
            "IL，两头都在动的那一段里",
            (8, 9),
            "\x1b[1;1H\x1b[L",
            Some(((9, 0), (10, 3))),
            Some(((8, 0), (9, 3))),
        ),
        (
            "SD，两头都在动的那一段里",
            (8, 9),
            "\x1b[T",
            Some(((9, 0), (10, 3))),
            Some(((8, 0), (9, 3))),
        ),
        (
            "DL 把选区推出去",
            (7, 8),
            "\x1b[1;1H\x1b[M",
            None,
            Some(((7, 0), (8, 3))),
        ),
        (
            "一头在 scrollback，IL",
            (5, 9),
            "\x1b[3;1H\x1b[L",
            None,
            Some(((5, 0), (9, 3))),
        ),
        (
            "滚动区夹在选区中间",
            (7, 12),
            "\x1b[2;5r\x1b[3;1H\x1b[L",
            None,
            Some(((7, 0), (12, 3))),
        ),
        (
            "滚动区里 LF，一头在顶行",
            (8, 10),
            "\x1b[2;5r\x1b[5;1H\n",
            None,
            Some(((7, 0), (9, 3))),
        ),
    ];
    for (name, (a, b), input, want_k, want_g) in cases {
        let mut k = Sotty::new(COLS, ROWS, 1 << 20);
        let mut g = Ghostty::new(COLS, ROWS, Scrollback::Lines(10_000));
        k.feed(text.as_bytes());
        g.feed(text.as_bytes());
        k.scroll_viewport(ViewportScroll::Lines(
            (k.viewport_top() as i32 - a as i32).max(0),
        ));
        let top = k.viewport_top();
        let point = |row: usize, col| ViewPoint {
            row: (row - top) as u16,
            col,
        };
        k.select(SelectOp::Start {
            point: point(a, 0),
            kind: SelectionKind::Char,
        });
        k.select(SelectOp::Update { point: point(b, 3) });
        g.select((a, 0), (b, 3), false);
        let before = Some(((a, 0), (b, 3)));
        assert_eq!(k.selection_ends(), before, "{name}：sotty 选好");
        assert_eq!(g.selection_ends(), before, "{name}：libghostty 选好");
        k.feed(input.as_bytes());
        g.feed(input.as_bytes());
        assert_eq!(k.selection_ends(), want_k, "{name}：sotty");
        assert_eq!(g.selection_ends(), want_g, "{name}：libghostty");
    }
}
