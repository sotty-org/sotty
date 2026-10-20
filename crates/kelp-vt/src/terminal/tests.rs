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
    // 2031 只记录、通知还没实现，报"不认识"（M1 审查 11）。
    assert_eq!(replies(&mut t, "\x1b[?2031h\x1b[?2031$p"), "\x1b[?2031;0$y");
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

/// 回归（M1 审查阻塞问题 2）：大窗口里一页超过 65535 格，逐格真彩色会把 u16 的样式 id 用完。
#[test]
fn style_table_overflow_falls_back_instead_of_panicking() {
    let mut t = Terminal::new(TermConfig {
        size: GridSize {
            cols: 400,
            rows: 120,
            cell_width_px: 9,
            cell_height_px: 18,
        },
        ..config()
    });
    let mut input = String::new();
    for i in 0u32..70_000 {
        input.push_str(&format!(
            "\x1b[38;2;{};{};{}mx",
            i >> 16,
            (i >> 8) & 255,
            i & 255
        ));
    }
    t.advance(input.as_bytes(), Instant::now());
    let mut snap = RenderSnapshot::default();
    t.snapshot(&mut snap);
    // 不 panic；还装得下的格子保留颜色，装不下的退回默认样式。
    let fgs: Vec<_> = snap
        .rows
        .iter()
        .flat_map(|r| r.cells.iter().map(|c| c.fg))
        .collect();
    assert!(
        fgs.iter()
            .any(|c| matches!(c.kind(), kelp_core::ColorKind::Rgb(_)))
    );
    assert!(
        fgs.iter().filter(|c| c.is_default()).count() > 400,
        "最后写的那些退回了默认样式"
    );
}
fn events(t: &mut Terminal, input: &[u8]) -> Vec<TermEvent> {
    t.advance(input, Instant::now());
    let mut ev = Vec::new();
    t.drain_events(&mut ev);
    ev.retain(|e| !matches!(e, TermEvent::Damage));
    ev
}

#[test]
fn osc_7501_query_matches_terminator_and_precedes_da1() {
    let mut t = term();
    let q = "\x1b]7501;?:states=idle,working,done,blocked,error:kinds=permission,question,auth";
    assert_eq!(
        replies(&mut t, "\x1b]7501;?\x07\x1b[c"),
        format!("{q}\x07\x1b[?62;22;52c")
    );
    assert_eq!(replies(&mut t, "\x1b]7501;?\x1b\\"), format!("{q}\x1b\\"));
}

#[test]
fn osc_7501_reports_from_recordings() {
    use kelp_core::{AgentState, BlockedKind, StatusChange};
    let mut t = term();
    let msg = crate::base64::encode("approve Write: /tmp/hello.py".as_bytes());
    // Claude：BEL 结尾；blocked 带 kind 和 msg。
    let ev = events(
        &mut t,
        format!("\x1b]7501;state=blocked:app=claude-code:kind=permission:msg={msg}\x07").as_bytes(),
    );
    let [TermEvent::ProgramStatus(StatusChange::Set(r))] = &ev[..] else {
        panic!("{ev:?}")
    };
    assert_eq!(
        (r.state, r.kind, r.msg.as_deref()),
        (
            AgentState::Blocked,
            Some(BlockedKind::Permission),
            Some("approve Write: /tmp/hello.py")
        )
    );
    assert_eq!(t.program_status().len(), 1);
    // Codex：ESC \ 结尾；blocked 不带 kind；退出时 state=clear。
    events(&mut t, b"\x1b]7501;state=blocked:app=codex\x1b\\");
    assert_eq!(t.program_status()[0].kind, None);
    assert_eq!(
        events(&mut t, b"\x1b]7501;state=clear\x1b\\"),
        [TermEvent::ProgramStatus(StatusChange::Removed {
            id: String::new()
        })]
    );
    assert!(t.program_status().is_empty());
    // 进行中的状态在 OSC 133;A 时丢掉，done 保留。
    events(
        &mut t,
        b"\x1b]7501;state=working:id=a\x07\x1b]7501;state=done:id=b\x07",
    );
    let ev = events(&mut t, b"\x1b]133;A\x07");
    assert!(
        ev.contains(&TermEvent::ProgramStatus(StatusChange::Removed {
            id: "a".into()
        }))
    );
    assert_eq!(
        t.program_status()
            .iter()
            .map(|r| r.id.as_str())
            .collect::<Vec<_>>(),
        ["b"]
    );
    // RIS 清空。
    assert!(events(&mut t, b"\x1bc").contains(&TermEvent::ProgramStatus(StatusChange::Cleared)));
}

#[test]
fn semantic_prompts() {
    use kelp_core::{SemanticZone, TerminalCore, ViewPoint};
    let mut t = term();
    let ev = events(
        &mut t,
        b"\x1b]133;A\x07$ \x1b]133;B\x07ls\x1b]133;C\x07\r\nout\r\n\x1b]133;D;2\x07",
    );
    assert_eq!(
        ev,
        [
            TermEvent::PromptStart,
            TermEvent::CommandStart,
            TermEvent::CommandFinished { exit_code: Some(2) }
        ]
    );
    let zone = |t: &Terminal, row, col| t.hit_test(ViewPoint { row, col }).zone;
    assert_eq!(zone(&t, 0, 0), Some(SemanticZone::Prompt));
    assert_eq!(zone(&t, 0, 2), Some(SemanticZone::Input));
    assert_eq!(zone(&t, 1, 0), Some(SemanticZone::Output));
    let mut snap = RenderSnapshot::default();
    t.snapshot(&mut snap);
    assert!(snap.rows[0].flags.contains(kelp_core::RowFlags::PROMPT));
    assert!(!snap.rows[1].flags.contains(kelp_core::RowFlags::PROMPT));
}

#[test]
fn hyperlinks() {
    use kelp_core::{TerminalCore, ViewPoint};
    let mut t = term();
    t.advance(
        b"a\x1b]8;id=x;https://example.com/a;b\x1b\\link\x1b]8;;\x1b\\z",
        Instant::now(),
    );
    let mut snap = RenderSnapshot::default();
    t.snapshot(&mut snap);
    let row = &snap.rows[0];
    let ids: Vec<_> = row.cells[..6]
        .iter()
        .map(|c| row.extra(c).and_then(|e| e.hyperlink))
        .collect();
    assert!(ids[0].is_none() && ids[5].is_none());
    assert!(ids[1].is_some() && ids[1..5].iter().all(|i| *i == ids[1]));
    // 同一个链接连续 4 格只占一条 extras 记录（kelp_core::Row::push_extra 合并）。
    assert_eq!(row.extras.len(), 1);
    let hit = t.hit_test(ViewPoint { row: 0, col: 2 });
    assert_eq!(
        hit.hyperlink.unwrap().uri.as_ref(),
        "https://example.com/a;b"
    );
    assert!(t.hit_test(ViewPoint { row: 0, col: 0 }).hyperlink.is_none());
    // 覆盖写之后链接消失。
    t.advance(b"\r\x1b[2Cxx", Instant::now());
    assert!(t.hit_test(ViewPoint { row: 0, col: 2 }).hyperlink.is_none());
}

#[test]
fn clipboard_policy() {
    use kelp_core::{ClipboardKind, TerminalCore};
    let mut t = term();
    assert_eq!(
        events(&mut t, b"\x1b]52;c;aGVsbG8=\x07"),
        [TermEvent::ClipboardStore {
            kind: ClipboardKind::Clipboard,
            data: b"hello".to_vec()
        }]
    );
    // 读取默认关闭。
    assert!(events(&mut t, b"\x1b]52;c;?\x07").is_empty());
    let mut t = Terminal::new(TermConfig {
        clipboard: kelp_core::ClipboardPolicy {
            allow_write: false,
            allow_read: true,
            max_bytes: 4,
        },
        ..config()
    });
    assert!(
        events(&mut t, b"\x1b]52;c;aGVsbG8=\x07").is_empty(),
        "写入被禁止"
    );
    assert_eq!(
        events(&mut t, b"\x1b]52;p;?\x1b\\"),
        [TermEvent::ClipboardLoad {
            kind: ClipboardKind::Primary
        }]
    );
    t.reply_clipboard(ClipboardKind::Primary, b"hi");
    let mut out = Vec::new();
    t.take_replies(&mut out);
    assert_eq!(out, b"\x1b]52;p;aGk=\x1b\\");
}

#[test]
fn color_queries() {
    let mut t = term();
    assert_eq!(
        replies(&mut t, "\x1b]10;?\x07"),
        "\x1b]10;rgb:e5e5/e5e5/e5e5\x07"
    );
    assert_eq!(
        replies(&mut t, "\x1b]11;?\x1b\\"),
        "\x1b]11;rgb:0000/0000/0000\x1b\\"
    );
    assert_eq!(
        replies(&mut t, "\x1b]11;#1e1e2e\x07\x1b]11;?\x07"),
        "\x1b]11;rgb:1e1e/1e1e/2e2e\x07"
    );
    assert_eq!(
        replies(&mut t, "\x1b]111\x07\x1b]11;?\x07"),
        "\x1b]11;rgb:0000/0000/0000\x07"
    );
    assert_eq!(
        replies(&mut t, "\x1b]4;1;?\x07"),
        "\x1b]4;1;rgb:cdcd/0000/0000\x07"
    );
    let mut snap = RenderSnapshot::default();
    t.advance(b"\x1b]4;1;rgb:12/34/56\x07", Instant::now());
    t.snapshot(&mut snap);
    assert_eq!(
        snap.palette.indexed[1],
        kelp_core::Rgb::new(0x12, 0x34, 0x56)
    );
}

#[test]
fn notifications_and_progress() {
    use kelp_core::{NotifySource, ProgressState};
    let mut t = term();
    assert_eq!(
        events(&mut t, b"\x1b]9;4;1;40\x07"),
        [TermEvent::Progress(ProgressState::Set(40))]
    );
    assert_eq!(
        events(
            &mut t,
            b"\x1b]9;done; really\x07\x1b]777;notify;Claude;needs input\x07"
        ),
        [
            TermEvent::Notify {
                title: None,
                body: "done; really".into(),
                source: NotifySource::Osc9
            },
            TermEvent::Notify {
                title: Some("Claude".into()),
                body: "needs input".into(),
                source: NotifySource::Osc777
            },
        ]
    );
    // 收到 OSC 7501 之后，9;4 进度忽略。
    events(&mut t, b"\x1b]7501;state=working\x07");
    assert!(events(&mut t, b"\x1b]9;4;1;50\x07").is_empty());
}

#[test]
fn cwd_from_osc7() {
    let mut t = term();
    assert_eq!(
        events(&mut t, b"\x1b]7;file://mac/Users/me/my%20proj\x1b\\"),
        [TermEvent::Cwd("/Users/me/my proj".into())]
    );
    assert_eq!(t.cwd(), Some("/Users/me/my proj"));
}

#[test]
fn kitty_keyboard_stack() {
    let mut t = term();
    assert_eq!(replies(&mut t, "\x1b[?u"), "\x1b[?0u");
    // Claude 推 5，Codex 推 7；pop 比 push 多也要安全。
    assert_eq!(replies(&mut t, "\x1b[>5u\x1b[>7u\x1b[?u"), "\x1b[?7u");
    assert_eq!(replies(&mut t, "\x1b[<u\x1b[?u"), "\x1b[?5u");
    assert_eq!(replies(&mut t, "\x1b[<1u\x1b[<u\x1b[<u\x1b[?u"), "\x1b[?0u");
    assert_eq!(
        replies(&mut t, "\x1b[=3;1u\x1b[=8;2u\x1b[=1;3u\x1b[?u"),
        "\x1b[?10u"
    );
    // 主屏和 alt screen 各有一个栈。
    assert_eq!(
        replies(&mut t, "\x1b[?1049h\x1b[?u\x1b[>1u\x1b[?1049l\x1b[?u"),
        "\x1b[?0u\x1b[?10u"
    );
    assert_eq!(t.modes().kitty_keyboard, 10);
    // OSC 133;D 兜底重置。
    assert_eq!(replies(&mut t, "\x1b]133;D;0\x07\x1b[?u"), "\x1b[?0u");
    t.advance(b"\x1b[>3u", Instant::now());
    t.on_child_exit();
    assert_eq!(t.modes().kitty_keyboard, 0);
}

#[test]
fn shift_enter_for_claude_and_codex() {
    use kelp_core::{Key, KeyEvent, KeyLocation, KeyState, Modifiers, NamedKey};
    let enter = |mods| KeyEvent {
        logical: Key::Named(NamedKey::Enter),
        unmodified: Key::Named(NamedKey::Enter),
        base_layout: None,
        location: KeyLocation::Standard,
        state: KeyState::Press,
        mods,
        text: None,
    };
    let enc = |t: &Terminal, mods| {
        let mut out = Vec::new();
        t.encode_key(&enter(mods), &mut out);
        String::from_utf8(out).unwrap()
    };
    let mut t = term();
    // 传统模式：回车是 CR，Shift+Enter 用 CSI 27;2;13~ 区分（libghostty 的做法）。
    assert_eq!(enc(&t, Modifiers::empty()), "\r");
    assert_eq!(enc(&t, Modifiers::SHIFT), "\x1b[27;2;13~");
    // Claude Code 推 kitty flags 5，Codex 推 7：Shift+Enter 都是 CSI 13;2u。
    for push in ["\x1b[>5u", "\x1b[>7u"] {
        t.advance(push.as_bytes(), Instant::now());
        assert_eq!(enc(&t, Modifiers::empty()), "\r");
        assert_eq!(enc(&t, Modifiers::SHIFT), "\x1b[13;2u");
        t.advance(b"\x1b[<u", Instant::now());
    }
}

fn select(
    t: &mut Terminal,
    a: (u16, u16),
    b: (u16, u16),
    kind: kelp_core::SelectionKind,
) -> Option<String> {
    use kelp_core::{SelectOp, ViewPoint};
    t.select(SelectOp::Start {
        point: ViewPoint { row: a.0, col: a.1 },
        kind,
    });
    t.select(SelectOp::Update {
        point: ViewPoint { row: b.0, col: b.1 },
    });
    t.selection_text()
}

#[test]
fn selection_text_and_kinds() {
    use kelp_core::SelectionKind::*;
    let mut t = term();
    // 20 列：第一行软换行到第二行；带宽字符和组合字符。
    t.advance(
        "hello wörld foo-bar baz\r\n中文 e\u{301}x  \r\nlast".as_bytes(),
        Instant::now(),
    );
    assert_eq!(
        select(&mut t, (0, 0), (0, 4), Char).as_deref(),
        Some("hello")
    );
    assert_eq!(
        select(&mut t, (0, 12), (1, 2), Char).as_deref(),
        Some("foo-bar baz"),
        "软换行不插换行符"
    );
    assert_eq!(
        select(&mut t, (2, 1), (3, 3), Char).as_deref(),
        Some("文 e\u{301}x\nlast"),
        "行尾空白去掉，宽字符和组合字符完整"
    );
    assert_eq!(
        select(&mut t, (0, 8), (0, 8), Word).as_deref(),
        Some("wörld")
    );
    assert_eq!(
        select(&mut t, (0, 14), (0, 14), Word).as_deref(),
        Some("foo-bar")
    );
    assert_eq!(
        select(&mut t, (1, 1), (1, 1), Line).as_deref(),
        Some("hello wörld foo-bar baz"),
        "选行包括软换行的上一行"
    );
    assert_eq!(
        select(&mut t, (0, 1), (3, 2), Block).as_deref(),
        Some("el\naz\n文\nas"),
        "块选区：第 1–2 列；第 2 行的第 1 列是“中”的后半格"
    );
}

#[test]
fn selection_follows_content_and_expires() {
    use kelp_core::{SelectOp, SelectionKind, ViewPoint};
    let mut t = term();
    t.advance(b"first\r\nsecond", Instant::now());
    assert_eq!(
        select(&mut t, (0, 0), (0, 4), SelectionKind::Char).as_deref(),
        Some("first")
    );
    // 滚动之后选区还是那几个字，视口坐标跟着上移。
    t.advance(b"\r\n3\r\n4\r\n5\r\n6", Instant::now());
    assert_eq!(t.selection_text().as_deref(), Some("first"));
    let mut snap = RenderSnapshot::default();
    t.snapshot(&mut snap);
    assert!(snap.selection.is_none(), "选区已经滚出视口");
    t.advance(b"\x1b[3J", Instant::now());
    assert_eq!(t.selection_text(), None, "所在的行被清掉后选区作废");
    t.select(SelectOp::Start {
        point: ViewPoint { row: 4, col: 0 },
        kind: SelectionKind::Char,
    });
    t.advance(b"\x1b[?1049h", Instant::now());
    assert_eq!(t.selection_text(), None, "切屏后作废");
}

#[test]
fn selection_span_in_snapshot() {
    use kelp_core::{SelectionKind, SelectionSpan, ViewPoint};
    let mut t = term();
    t.advance(b"aaaa\r\nbbbb\r\ncccc", Instant::now());
    select(&mut t, (2, 3), (1, 1), SelectionKind::Char);
    let mut snap = RenderSnapshot::default();
    t.snapshot(&mut snap);
    assert_eq!(
        snap.selection,
        Some(SelectionSpan {
            start: ViewPoint { row: 1, col: 1 },
            end: ViewPoint { row: 2, col: 3 },
            rectangular: false
        })
    );
}

#[test]
fn viewport_stays_on_content_and_jumps_to_prompts() {
    use kelp_core::ViewportScroll;
    let mut t = term();
    let mut text = String::new();
    for i in 0..12 {
        if i % 4 == 0 {
            text.push_str("\x1b]133;A\x07");
        }
        text.push_str(&format!("line{i}\r\n"));
    }
    t.advance(text.as_bytes(), Instant::now());
    let top = |t: &mut Terminal| {
        let mut snap = RenderSnapshot::default();
        t.snapshot(&mut snap);
        snap.rows[0]
            .cells
            .iter()
            .map(|c| c.ch)
            .collect::<String>()
            .trim_end()
            .to_string()
    };
    assert_eq!(top(&mut t), "line8");
    t.scroll_viewport(ViewportScroll::Lines(3));
    assert_eq!(top(&mut t), "line5");
    // 回看时来了新输出：视口不动。
    t.advance(b"more\r\n", Instant::now());
    assert_eq!(top(&mut t), "line5");
    t.scroll_viewport(ViewportScroll::PrevPrompt);
    assert_eq!(top(&mut t), "line4");
    t.scroll_viewport(ViewportScroll::PrevPrompt);
    assert_eq!(top(&mut t), "line0");
    t.scroll_viewport(ViewportScroll::NextPrompt);
    assert_eq!(top(&mut t), "line4");
    t.scroll_viewport(ViewportScroll::NextPrompt);
    assert_eq!(top(&mut t), "line8");
    t.scroll_viewport(ViewportScroll::NextPrompt);
    t.scroll_viewport(ViewportScroll::Bottom);
    assert_eq!(top(&mut t), "line9");
}

#[test]
fn rep_is_capped_and_batched() {
    let mut t = term();
    // 5 行 × 20 列：一次最多重复 100 个。
    let start = Instant::now();
    let mut input = Vec::new();
    for _ in 0..2000 {
        input.extend_from_slice(b"a\x1b[65535b");
    }
    t.advance(&input, Instant::now());
    assert!(
        start.elapsed() < Duration::from_secs(2),
        "REP 不能长时间占锁：{:?}",
        start.elapsed()
    );
    let mut snap = RenderSnapshot::default();
    t.snapshot(&mut snap);
    assert!(
        snap.rows
            .iter()
            .all(|r| r.cells.iter().all(|c| c.ch == 'a'))
    );
}

#[test]
fn unimplemented_modes_report_unrecognized() {
    let mut t = term();
    assert_eq!(replies(&mut t, "\x1b[?2027h\x1b[?2027$p"), "\x1b[?2027;0$y");
    assert_eq!(replies(&mut t, "\x1b[?2031h\x1b[?2031$p"), "\x1b[?2031;0$y");
    assert_eq!(
        replies(&mut t, "\x1b[?1016h\x1b[?1016$p"),
        "\x1b[?1016;1$y",
        "SGR-Pixels 已经实现"
    );
}

#[test]
fn grid_size_is_capped() {
    let mut t = Terminal::new(TermConfig {
        size: GridSize {
            cols: u16::MAX,
            rows: u16::MAX,
            cell_width_px: 1,
            cell_height_px: 1,
        },
        ..config()
    });
    assert_eq!(
        replies(&mut t, "\x1b[18t"),
        format!("\x1b[8;{};{}t", super::MAX_ROWS, super::MAX_COLS)
    );
    t.resize(GridSize {
        cols: 0,
        rows: 0,
        cell_width_px: 1,
        cell_height_px: 1,
    });
    assert_eq!(replies(&mut t, "\x1b[18t"), "\x1b[8;1;2t");
}

#[test]
fn sync_hold_covers_fresh_snapshots_and_ends_on_resize() {
    let mut t = term();
    let now = Instant::now();
    t.advance(b"before\x1b[?2026hhalf-drawn", now);
    // 新快照（source 对不上）在同步期间也不写。
    let mut fresh = RenderSnapshot::default();
    t.snapshot(&mut fresh);
    assert!(fresh.sync_held);
    assert!(fresh.rows.is_empty(), "同步期间不写入画了一半的画面");
    // resize 结束同步，接下来的快照按新尺寸整份写入。
    t.resize(GridSize {
        cols: 30,
        rows: 6,
        cell_width_px: 9,
        cell_height_px: 18,
    });
    assert_eq!(replies(&mut t, "\x1b[?2026$p"), "\x1b[?2026;2$y");
    t.snapshot(&mut fresh);
    assert!(!fresh.sync_held);
    assert_eq!((fresh.cols, fresh.rows_count), (30, 6));
}

/// 回归（M2 审查阻塞问题 1）：超长的 OSC 8 id 参数不进表；表的回收是摊还的，
/// scrollback 里有大量不同链接时不会每来一个新链接都扫一遍所有页。
#[test]
fn hyperlink_table_is_bounded_and_gc_is_amortised() {
    let mut t = Terminal::new(TermConfig {
        scrollback_bytes: 50 << 20,
        ..config()
    });
    let id = "a".repeat(512 << 10);
    for i in 0..20 {
        t.advance(
            format!("\x1b]8;id={id}{i};u\x1b\\x\x1b]8;;\x1b\\").as_bytes(),
            Instant::now(),
        );
    }
    assert_eq!(t.st.links.uri(1), None, "id 参数超过 256 字节的链接被忽略");
    let mut b = Vec::new();
    for i in 0..60_000 {
        b.extend_from_slice(format!("\x1b]8;;u{i}\x1b\\x\x1b]8;;\x1b\\").as_bytes());
        if i % 18 == 17 {
            b.extend_from_slice(b"\r\n");
        }
    }
    for c in b.chunks(65536) {
        t.advance(c, Instant::now());
    }
    // 每次回收后要等表长到存活数的 2 倍：6 万个链接只回收十来次，而不是上万次。
    assert!(
        t.st.links.collections < 20,
        "回收了 {} 次",
        t.st.links.collections
    );
}

/// 回归（M2 审查问题 3）：标题和通知去掉控制字符和 bidi 字符，并限制长度。
#[test]
fn titles_and_notifications_are_sanitised() {
    use kelp_core::NotifySource;
    let mut t = term();
    assert_eq!(
        events(&mut t, "\x1b]9;safe\u{202e}txt.exe\u{85}\x07".as_bytes()),
        [TermEvent::Notify {
            title: None,
            body: "safetxt.exe".into(),
            source: NotifySource::Osc9
        }]
    );
    let long = "标".repeat(1000);
    let ev = events(
        &mut t,
        format!("\x1b]2;a\u{2066}b\u{9b}{long}\x07").as_bytes(),
    );
    let [TermEvent::Title(title)] = &ev[..] else {
        panic!("{ev:?}")
    };
    assert!(title.starts_with("ab标") && title.len() <= 1024);
    let ev = events(
        &mut t,
        "\x1b]777;notify;\u{202e}T;b\u{7f}ody\x07".as_bytes(),
    );
    assert_eq!(
        ev,
        [TermEvent::Notify {
            title: Some("T".into()),
            body: "body".into(),
            source: NotifySource::Osc777
        }]
    );
}
