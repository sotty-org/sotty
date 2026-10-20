//! 内核自己的单元测试：应答和事件。屏幕内容的正确性由 kelp-vt-difftest 对照 libghostty 验证。

use std::time::{Duration, Instant};

use kelp_core::{GridSize, Identity, Palette, RenderSnapshot, TermConfig, TermEvent, TerminalCore};

use super::Terminal;

fn term() -> Terminal {
    Terminal::new(config())
}

fn config() -> TermConfig {
    TermConfig {
        size: GridSize {
            cols: 20,
            rows: 5,
            cell_width_px: 9,
            cell_height_px: 18,
        },
        scrollback_bytes: 1 << 20,
        palette: Palette::xterm(),
        identity: Identity {
            name: "Kelp".into(),
            version: "0.1.0".into(),
        },
        clipboard: Default::default(),
        sync_timeout: Duration::from_millis(100),
    }
}

fn replies(t: &mut Terminal, input: &str) -> String {
    t.advance(input.as_bytes(), Instant::now());
    let mut out = Vec::new();
    t.take_replies(&mut out);
    String::from_utf8(out).unwrap()
}

#[test]
fn device_attributes_and_version() {
    let mut t = term();
    assert_eq!(replies(&mut t, "\x1b[c"), "\x1b[?62;22;52c");
    assert_eq!(replies(&mut t, "\x1b[>c"), "\x1b[>1;10;0c");
    assert_eq!(replies(&mut t, "\x1b[>q"), "\x1bP>|Kelp 0.1.0\x1b\\");
}

#[test]
fn cursor_position_report() {
    let mut t = term();
    assert_eq!(replies(&mut t, "\x1b[3;7H\x1b[6n"), "\x1b[3;7R");
    assert_eq!(replies(&mut t, "\x1b[?6n"), "\x1b[?3;7R");
    // DECOM：行号相对滚动区。
    assert_eq!(
        replies(&mut t, "\x1b[2;4r\x1b[?6h\x1b[2;1H\x1b[6n"),
        "\x1b[2;1R"
    );
    assert_eq!(replies(&mut t, "\x1b[5n"), "\x1b[0n");
}

#[test]
fn decrqm() {
    let mut t = term();
    assert_eq!(replies(&mut t, "\x1b[?2026$p"), "\x1b[?2026;2$y");
    assert_eq!(
        replies(&mut t, "\x1b[?2026h\x1b[?2026$p\x1b[?2026l"),
        "\x1b[?2026;1$y"
    );
    assert_eq!(replies(&mut t, "\x1b[?1016$p"), "\x1b[?1016;2$y");
    assert_eq!(replies(&mut t, "\x1b[?2031h\x1b[?2031$p"), "\x1b[?2031;1$y");
    assert_eq!(replies(&mut t, "\x1b[?7$p"), "\x1b[?7;1$y");
    assert_eq!(
        replies(&mut t, "\x1b[?1049h\x1b[?1049$p\x1b[?1049l"),
        "\x1b[?1049;1$y"
    );
    assert_eq!(replies(&mut t, "\x1b[?9999$p"), "\x1b[?9999;0$y");
    assert_eq!(replies(&mut t, "\x1b[4$p"), "\x1b[4;2$y");
}

#[test]
fn window_size_reports() {
    let mut t = term();
    assert_eq!(replies(&mut t, "\x1b[16t"), "\x1b[6;18;9t");
    assert_eq!(replies(&mut t, "\x1b[14t"), "\x1b[4;90;180t");
    assert_eq!(replies(&mut t, "\x1b[18t"), "\x1b[8;5;20t");
    t.resize(GridSize {
        cols: 30,
        rows: 6,
        cell_width_px: 10,
        cell_height_px: 20,
    });
    assert_eq!(
        replies(&mut t, "\x1b[16t\x1b[18t"),
        "\x1b[6;20;10t\x1b[8;6;30t"
    );
}

/// Claude Code 启动时的探测序列（docs/research/recordings-2026-10-20.md）：kitty graphics 的
/// APC 查询不应答，DA1 照常应答，顺序和查询一致。
#[test]
fn claude_probe_sequence() {
    let mut t = term();
    let probe = "\x1b[?2026$p\x1b_Gi=31,s=1,v=1,a=q,t=d,f=24;AAAA\x1b\\\x1b[16t\x1b[?1016$p\x1b[c";
    assert_eq!(
        replies(&mut t, probe),
        "\x1b[?2026;2$y\x1b[6;18;9t\x1b[?1016;2$y\x1b[?62;22;52c"
    );
}

#[test]
fn title_and_bell_events() {
    let mut t = term();
    t.advance(
        b"\x1b]0;\xe2\xa0\xb9 sandbox\x07\x07\x1b]2;win\x1b\\",
        Instant::now(),
    );
    let mut ev = Vec::new();
    t.drain_events(&mut ev);
    ev.retain(|e| !matches!(e, TermEvent::Damage));
    assert_eq!(
        ev,
        [
            TermEvent::IconTitle("⠹ sandbox".into()),
            TermEvent::Title("⠹ sandbox".into()),
            TermEvent::Bell,
            TermEvent::Title("win".into()),
        ]
    );
    assert_eq!(t.title(), "win");
}

#[test]
fn sync_output_holds_snapshot_until_esu_or_timeout() {
    let mut t = term();
    let now = Instant::now();
    let mut snap = RenderSnapshot::default();
    t.snapshot(&mut snap);
    snap.damage.clear();
    t.advance(b"\x1b[?2026hframe", now);
    t.snapshot(&mut snap);
    assert!(snap.sync_held);
    assert!(snap.damage.is_empty());
    t.advance(b"\x1b[?2026l", now);
    t.snapshot(&mut snap);
    assert!(!snap.sync_held);
    assert_eq!(snap.rows[0].cells[0].ch, 'f');

    // 超时：没有 ESU，tick 到点后放行。
    t.advance(b"\x1b[?2026hmore", now);
    assert_eq!(t.tick(now), Some(now + Duration::from_millis(100)));
    assert_eq!(t.tick(now + Duration::from_millis(100)), None);
    t.snapshot(&mut snap);
    assert!(!snap.sync_held);
}

#[test]
fn scroll_is_reported_in_damage() {
    let mut t = term();
    let mut snap = RenderSnapshot::default();
    t.snapshot(&mut snap);
    snap.damage.clear();
    t.advance(b"\x1b[5;1Ha\r\nb\r\nc", Instant::now());
    t.snapshot(&mut snap);
    assert_eq!(snap.damage.scroll_up, 2);
    assert_eq!(snap.damage.rows.iter().collect::<Vec<_>>(), [2, 3, 4]);
    let col0: String = snap.rows.iter().map(|r| r.cells[0].ch).collect();
    assert_eq!(col0, "  abc");
}

/// 回归（M1 审查阻塞问题 1）：一个格子挂无限多组合字符会让快照的文本长度超出 u16 而 panic，
/// 内存也不受上限约束。
#[test]
fn grapheme_cluster_length_is_capped() {
    let mut t = term();
    let mut input = b"a".to_vec();
    for _ in 0..32768 {
        input.extend_from_slice("\u{301}".as_bytes());
    }
    t.advance(&input, Instant::now());
    let mut snap = RenderSnapshot::default();
    t.snapshot(&mut snap);
    let row = &snap.rows[0];
    let cluster = row.grapheme(&row.cells[0]).unwrap();
    assert_eq!(
        cluster.chars().count(),
        crate::storage::MAX_GRAPHEME_CODEPOINTS
    );
    assert!(cluster.starts_with("a\u{301}"));
}
