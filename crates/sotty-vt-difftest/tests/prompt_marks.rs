//! OSC 133 的行标记和"光标在不在提示符上"：sotty-vt 对照 libghostty（`GHOSTTY_ROW_DATA_SEMANTIC_PROMPT`、
//! `GHOSTTY_TERMINAL_DATA_CURSOR_AT_PROMPT`）。⌘K 靠后者决定是整屏清空、让 shell 重画提示符，还是
//! 只删光标以上的行；判断错了，宿主会往正在跑的命令里写 ^L。每一步之后都比较全部行的标记和光标的
//! 判断，每组最后再真的调一次 `clear_to_start`，看结果和 libghostty 的判断是否一致。
//!
//! 用例最早是复查员写的探针（review17）。

#![cfg(feature = "ghostty")]

use sotty_core::{ClearOutcome, TerminalCore};
use sotty_vt_difftest::ghostty::{Ghostty, Scrollback};
use sotty_vt_difftest::sotty::Sotty;
use sotty_vt_difftest::{Compare, Reference, diff_with_history};

const COLS: u16 = 20;
const ROWS: u16 = 6;

const A: &str = "\x1b]133;A\x07";
const B: &str = "\x1b]133;B\x07";
const C: &str = "\x1b]133;C\x07";
const D: &str = "\x1b]133;D;0\x07";
const I: &str = "\x1b]133;I\x07";

enum Step {
    Feed(String),
    Resize(u16, u16),
}

fn f(s: impl Into<String>) -> Step {
    Step::Feed(s.into())
}

/// 跑一组用例，返回和 libghostty 不一致的地方。
fn run(name: &str, steps: &[Step]) -> Vec<String> {
    let mut k = Sotty::new(COLS, ROWS, 1 << 20);
    let mut g = Ghostty::new(COLS, ROWS, Scrollback::Bytes(1 << 20));
    let mut rows = ROWS;
    let mut diffs = Vec::new();
    for (i, step) in steps.iter().enumerate() {
        match step {
            Step::Feed(s) => {
                k.feed(s.as_bytes());
                g.feed(s.as_bytes());
            }
            &Step::Resize(c, r) => {
                k.resize(c, r);
                g.resize(c, r);
                rows = r;
            }
        }
        let km: Vec<_> = (0..rows).map(|y| k.prompt_row(y)).collect();
        let gm: Vec<_> = (0..rows).map(|y| g.prompt_row(y)).collect();
        let (ka, ga) = (k.terminal().cursor_at_prompt(), g.cursor_at_prompt());
        // 光标位置也比：133;L、A 的 fresh-line 只体现在光标上。
        let (kc, gc) = (k.dump().cursor, g.dump().cursor);
        if km != gm || ka != ga || kc != gc {
            diffs.push(format!(
                "[{name}] 第 {i} 步：sotty 光标 {kc:?} 在提示符上 {ka} 行 {km:?}；libghostty 光标 {gc:?} 在提示符上 {ga} 行 {gm:?}"
            ));
        }
        // 屏幕和 scrollback 也逐格比：ED 2 在提示符上会把屏幕推进 scrollback。
        if let Some(d) = diff_with_history(&mut k, &mut g, Compare::default()).first() {
            diffs.push(format!("[{name}] 第 {i} 步：{d}"));
        }
    }
    let at_prompt = g.cursor_at_prompt();
    let outcome = k.terminal().clear_to_start();
    let expect = match (k.dump().alt_screen, at_prompt) {
        (true, _) => ClearOutcome::Ignored,
        (false, true) => ClearOutcome::ClearedAtPrompt,
        (false, false) => ClearOutcome::Cleared,
    };
    if outcome != expect {
        diffs.push(format!(
            "[{name}] clear_to_start 是 {outcome:?}，libghostty 在提示符上 {at_prompt}"
        ));
    }
    diffs
}

#[test]
fn prompt_marks_match_libghostty() {
    let x25 = "x".repeat(25);
    let p20 = "p".repeat(20);
    let fill: String = (0..8).map(|i| format!("o{i}\r\n")).collect();
    let cases: Vec<(&str, Vec<Step>)> = vec![
        (
            "zsh 一轮",
            vec![
                f(format!("out\r\n{A}$ {B}")),
                f("ls"),
                f("\r\n"),
                f(C),
                f("a b\r\n"),
                f(D),
                f(format!("{A}$ {B}")),
            ],
        ),
        (
            "fish：换行后 C 落在第 0 列，命令还没输出",
            vec![f(format!("{A}$ {B}sleep 9")), f("\r\n"), f(C)],
        ),
        (
            "C 在提示符行 x>0",
            vec![f(format!("{A}$ {B}ls{C}")), f("\r\n")],
        ),
        (
            "回到提示符行第 0 列再 C",
            vec![f(format!("{A}$ ls")), f(format!("\r{C}")), f("out")],
        ),
        (
            "输入折行后 C（x>0 在续行上）",
            vec![f(format!("{A}$ {B}{x25}")), f(C), f("\r\n"), f("out\r\n")],
        ),
        (
            "输入折行后换行 C 第 0 列",
            vec![f(format!("{A}$ {B}{x25}")), f("\r\n"), f(C), f("out\r\n")],
        ),
        (
            "两行提示符",
            vec![
                f(format!("{A}line1\r\n> {B}ls")),
                f("\r\n"),
                f(C),
                f("out\r\n"),
            ],
        ),
        (
            "两行提示符，没有 B",
            vec![f(format!("{A}line1\r\n> ")), f("ls\r\n"), f(C)],
        ),
        (
            "提示符正好写满一行",
            vec![f(format!("{A}{p20}")), f(format!("{B}ls")), f("\r\n"), f(C)],
        ),
        (
            "空回车",
            vec![
                f(format!("{A}$ {B}")),
                f("\r\n"),
                f(C),
                f(D),
                f(format!("{A}$ {B}")),
            ],
        ),
        (
            "Ctrl-C：不发 C，直接 D 再 A",
            vec![
                f(format!("{A}$ {B}abc")),
                f("^C\r\n"),
                f(D),
                f(format!("{A}$ {B}")),
            ],
        ),
        (
            "只发 B 不发 A",
            vec![f(format!("out\r\n{B}ls")), f("\r\n"), f(C)],
        ),
        (
            "提示符区里 CUP 到没有标记的行",
            vec![f(format!("{A}$ \x1b[4;3H")), f(format!("{B}ls"))],
        ),
        (
            "屏幕底部换行滚屏",
            vec![
                f(fill.clone()),
                f(format!("{A}$ {B}ls")),
                f("\r\n"),
                f(C),
                f("a\r\nb\r\nc\r\n"),
            ],
        ),
        (
            "提示符在底部，输入换行滚屏（PS2）",
            vec![
                f(fill.clone()),
                f(format!("{A}$ {B}for x")),
                f("\r\n"),
                f("> do"),
                f("\r\n"),
                f(C),
                f("o\r\n"),
            ],
        ),
        (
            "滚动区内换行",
            vec![
                f(format!("\x1b[2;4r\x1b[4;1H{A}$ {B}ls")),
                f("\r\n"),
                f(C),
                f("o\r\n"),
                f("\x1b[r"),
            ],
        ),
        (
            "滚动区内：输入时换行（续行在区内滚动）",
            vec![
                f(format!("\x1b[2;4r\x1b[4;1H{A}$ {B}a")),
                f("\r\n"),
                f("b\r\n"),
                f(C),
            ],
        ),
        (
            "IND / NEL 在输入里",
            vec![f(format!("{A}$ {B}a\x1bDb\x1bEc")), f(C)],
        ),
        (
            "133;P;k=s 续行",
            vec![
                f(format!("{A}$ {B}for x")),
                f("\r\n"),
                f(format!("\x1b]133;P;k=s\x07> {B}do")),
                f("\r\n"),
                f(C),
            ],
        ),
        // 133;I：输入区到行尾就结束，换行后回到输出，不标续行；软折行不算行尾。
        (
            "133;I 回车后命令在跑",
            vec![f(format!("{A}$ {I}ls")), f("\r\n"), f("out\r\n")],
        ),
        (
            "133;I 回车后还没有输出",
            vec![f(format!("{A}$ {I}sleep 9")), f("\r\n")],
        ),
        (
            "133;I 输入折行",
            vec![f(format!("{A}$ {I}{x25}")), f("\r\n")],
        ),
        ("133;I 后 IND", vec![f(format!("{A}$ {I}a\x1bDb"))]),
        ("133;I 后 NEL", vec![f(format!("{A}$ {I}a\x1bEb"))]),
        (
            "133;I 再 B：换回到 C 才结束的输入区",
            vec![f(format!("{A}$ {I}{B}ls")), f("\r\n"), f(C)],
        ),
        (
            "133;I 屏幕底部回车滚屏",
            vec![
                f(fill.clone()),
                f(format!("{A}$ {I}ls")),
                f("\r\n"),
                f("o\r\n"),
            ],
        ),
        // DECRC 不恢复语义区：光标回到没有标记的行上，还在输入区里。
        (
            "输出里 DECSC，输入里 DECRC",
            vec![f("out\x1b7\r\n"), f(format!("{A}$ {B}ls")), f("\x1b8")],
        ),
        (
            "B 的输入区里 DECSC，换成 I 以后 DECRC 再回车",
            vec![f(format!("{A}$ {B}\x1b7{I}\x1b[3;1H\x1b8ls")), f("\r\n")],
        ),
        // 133;A 先 fresh-line，提示符标在新的一行上。
        ("输出没换行就 A", vec![f("out"), f(format!("{A}$ {B}"))]),
        // 133;L 只做 fresh-line；133;N 当成 A；P 和 A 的 k=c、k=s 把光标行标成续行。用例来自复查员的
        // review19 探针。
        ("133;L", vec![f("out"), f("\x1b]133;L\x07"), f("x")]),
        (
            "133;N",
            vec![f("out"), f("\x1b]133;N\x07$ "), f(format!("{B}ls\r\n"))],
        ),
        (
            "A;k=s 当续行提示符",
            vec![
                f(format!("{A}$ {B}for\r\n")),
                f("\x1b]133;A;k=s\x07> "),
                f(format!("{B}do")),
            ],
        ),
        ("A;k=c", vec![f("\x1b]133;A;k=c\x07> ")]),
        // P 换回提示符，I 的"到行尾结束"随之失效，换行后还在提示符上。
        (
            "I 后 P;k=s 再换行",
            vec![f(format!("{A}$ {I}ls\x1b]133;P;k=s\x07> ")), f("\r\n")],
        ),
        ("P 后换行", vec![f("\x1b]133;P\x07$ "), f("\r\n"), f(C)]),
        (
            "alt 屏",
            vec![
                f(format!("{A}$ {B}vim")),
                f("\r\n"),
                f(C),
                f("\x1b[?1049h"),
                f("x\r\ny\r\n"),
                f("\x1b[?1049l"),
            ],
        ),
        (
            "在输入时进 alt 屏",
            vec![f(format!("{A}$ {B}ab")), f("\x1b[?1049h\r\n"), f("q\r\n")],
        ),
        (
            "CUP 回到旧续行上输出",
            vec![f(format!("{A}line1\r\n> {B}ls\r\n{C}out")), f("\x1b[2;5H")],
        ),
        (
            "ED 2 后光标回到旧续行",
            vec![
                f(format!("{A}line1\r\n> {B}ls\r\n{C}")),
                f("\x1b[2J\x1b[2;1H"),
                f("\x1b[H\x1b[2J"),
            ],
        ),
        (
            "EL 2 擦掉续行",
            vec![
                f(format!("{A}line1\r\n> {B}ls\r\n{C}")),
                f("\x1b[2;1H\x1b[2K"),
            ],
        ),
        // 只改行数不 reflow，现在就一致。
        (
            "续行时 resize 变矮",
            vec![f(format!("{fill}{A}$ {B}{x25}")), Step::Resize(20, 3), f(C)],
        ),
        // 命令字母后面跟着别的字符（不是 `;`）：libghostty 整条忽略。
        ("133;A 后面跟 $ 和空格", vec![f("\x1b]133;A$ \x07x")]),
        ("133;A 后面跟字母", vec![f("\x1b]133;Ax\x07x")]),
        (
            "133;B 后面跟空格",
            vec![f("\x1b]133;B \x07"), f(x25.clone())],
        ),
        (
            "133;C 后面跟字母",
            vec![f(format!("{A}$ {B}ls")), f("\x1b]133;Cx\x07"), f("\r\n")],
        ),
        ("133;L 带选项", vec![f("ab\x1b]133;L;x\x07")]),
        // 合法的写法：分号后面的选项为空。
        ("133;A 后面只有分号", vec![f("\x1b]133;A;\x07$ ")]),
    ];
    check(&cases);
}

/// 改列数之后的行标记要跟着 reflow 走。libghostty 变宽时把 133;A 的行和续行合成一行，合出来的行标成
/// 续行而不是提示符；sotty 的 reflow 跟它一样。
#[test]
fn prompt_marks_after_resize_match_libghostty() {
    let x25 = "x".repeat(25);
    let cases: Vec<(&str, Vec<Step>)> = vec![
        (
            "续行时 resize 变窄",
            vec![f(format!("{A}$ {B}{x25}")), Step::Resize(10, 6), f(C)],
        ),
        (
            "续行时 resize 变宽",
            vec![f(format!("{A}$ {B}{x25}")), Step::Resize(40, 6), f(C)],
        ),
    ];
    check(&cases);
}

fn check(cases: &[(&str, Vec<Step>)]) {
    let diffs: Vec<String> = cases
        .iter()
        .flat_map(|(name, steps)| run(name, steps))
        .collect();
    assert!(
        diffs.is_empty(),
        "和 libghostty 不一致：\n{}",
        diffs.join("\n")
    );
}
