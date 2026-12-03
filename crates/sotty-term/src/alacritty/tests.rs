use std::time::{Duration, Instant};

use sotty_core::{
    CellFlags, ClipboardPolicy, Color, ColorKind, CursorShape, GridSize, Identity, Key, KeyEvent,
    KeyLocation, KeyState, Modifiers, NamedKey, Palette, RenderSnapshot, Rgb, Row, SelectOp,
    SelectionKind, TermConfig, TermEvent, TerminalCore, UnderlineStyle, ViewPoint, ViewportScroll,
};

use super::AlacrittyTerminal;

fn term(cols: u16, rows: u16) -> AlacrittyTerminal {
    AlacrittyTerminal::new(&TermConfig {
        size: GridSize {
            cols,
            rows,
            cell_width_px: 17,
            cell_height_px: 33,
        },
        scrollback_bytes: 1 << 20,
        palette: Palette::xterm(),
        identity: Identity {
            name: "Sotty".into(),
            version: "0.1.0".into(),
        },
        clipboard: ClipboardPolicy::default(),
        sync_timeout: Duration::from_millis(150),
    })
}

fn feed(t: &mut AlacrittyTerminal, s: &str) {
    t.advance(s.as_bytes(), Instant::now());
}

fn text(row: &Row) -> String {
    row.cells
        .iter()
        .map(|c| c.ch)
        .collect::<String>()
        .trim_end()
        .to_owned()
}

fn damaged(s: &RenderSnapshot) -> Vec<usize> {
    s.damage.rows.iter().collect()
}

#[test]
fn first_snapshot_is_full_mirror() {
    let mut t = term(20, 5);
    feed(&mut t, "hello\r\nworld");
    let mut s = RenderSnapshot::default();
    t.snapshot(&mut s);
    assert!(s.damage.full);
    assert_eq!((s.cols, s.rows_count, s.rows.len()), (20, 5, 5));
    assert_eq!(text(&s.rows[0]), "hello");
    assert_eq!(text(&s.rows[1]), "world");
    assert_eq!(s.cursor.point, ViewPoint { row: 1, col: 5 });
    assert!(s.cursor.visible);
}

#[test]
fn wide_char_and_grapheme() {
    let mut t = term(10, 2);
    feed(&mut t, "中e\u{301}x");
    let mut s = RenderSnapshot::default();
    t.snapshot(&mut s);
    let row = &s.rows[0];
    assert_eq!(row.cells[0].ch, '中');
    assert!(row.cells[0].flags.contains(CellFlags::WIDE));
    assert_eq!(row.cells[1].ch, ' ');
    assert!(row.cells[1].flags.contains(CellFlags::WIDE_SPACER));
    assert_eq!(row.cells[2].ch, 'e');
    assert_eq!(row.grapheme(&row.cells[2]), Some("e\u{301}"));
    assert_eq!(row.grapheme(&row.cells[3]), None);
    assert_eq!(row.cells[3].ch, 'x');
}

#[test]
fn wide_char_at_line_end_leaves_leading_spacer() {
    let mut t = term(5, 3);
    feed(&mut t, "abcd中");
    let mut s = RenderSnapshot::default();
    t.snapshot(&mut s);
    assert!(
        s.rows[0].cells[4]
            .flags
            .contains(CellFlags::LEADING_WIDE_SPACER)
    );
    assert_eq!(s.rows[0].cells[4].ch, ' ');
    assert!(s.rows[0].flags.contains(sotty_core::RowFlags::WRAPPED));
    assert_eq!(s.rows[1].cells[0].ch, '中');
}

#[test]
fn damage_accumulates_until_cleared() {
    let mut t = term(10, 6);
    let mut s = RenderSnapshot::default();
    t.snapshot(&mut s);
    s.damage.clear();

    feed(&mut t, "\x1b[3;1Hab");
    t.snapshot(&mut s);
    assert!(!s.damage.full);
    assert!(damaged(&s).contains(&2));
    assert_eq!(text(&s.rows[2]), "ab");

    // 渲染端没吸收（没 clear），下一次快照的变化累加上去
    feed(&mut t, "\x1b[5;1Hcd");
    t.snapshot(&mut s);
    let rows = damaged(&s);
    assert!(rows.contains(&2) && rows.contains(&4), "{rows:?}");
    assert_eq!(text(&s.rows[4]), "cd");

    s.damage.clear();
    assert!(s.damage.is_empty());
    // 没有新输出时，alacritty 只会把光标所在行标脏
    t.snapshot(&mut s);
    assert!(
        damaged(&s)
            .iter()
            .all(|&r| r == s.cursor.point.row as usize)
    );
    // 没标脏的行保持原样
    assert_eq!(text(&s.rows[2]), "ab");
}

#[test]
fn foreign_snapshot_is_rewritten() {
    let mut a = term(10, 3);
    let mut b = term(10, 3);
    feed(&mut a, "from a");
    feed(&mut b, "from b");
    let mut s = RenderSnapshot::default();
    a.snapshot(&mut s);
    s.damage.clear();
    b.snapshot(&mut s);
    assert!(s.damage.full);
    assert_eq!(text(&s.rows[0]), "from b");
}

#[test]
fn colors_flags_and_hyperlink() {
    let mut t = term(20, 2);
    feed(
        &mut t,
        "\x1b[1;31;48;2;1;2;3mX\x1b[0m\x1b[4:3;58;5;9mU\x1b[0m\x1b]8;;https://example.com\x1b\\L\x1b]8;;\x1b\\",
    );
    let mut s = RenderSnapshot::default();
    t.snapshot(&mut s);
    let row = &s.rows[0];
    let x = row.cells[0];
    assert_eq!(x.fg.kind(), ColorKind::Indexed(1));
    assert_eq!(x.bg.kind(), ColorKind::Rgb(Rgb::new(1, 2, 3)));
    assert!(x.flags.contains(CellFlags::BOLD));
    let u = row.cells[1];
    assert_eq!(u.flags.underline(), UnderlineStyle::Curly);
    assert_eq!(row.extra(&u).unwrap().underline_color, Color::indexed(9));
    let link = row
        .extra(&row.cells[2])
        .and_then(|e| e.hyperlink)
        .expect("超链接");
    let hit = t.hit_test(ViewPoint { row: 0, col: 2 });
    let h = hit.hyperlink.expect("hit_test 找到超链接");
    assert_eq!(h.id, link);
    assert_eq!(&*h.uri, "https://example.com");
}

#[test]
fn replies_to_device_and_color_queries() {
    let mut t = term(10, 2);
    feed(&mut t, "\x1b[c\x1b]11;?\x07");
    let mut out = Vec::new();
    t.take_replies(&mut out);
    let out = String::from_utf8(out).unwrap();
    assert!(out.starts_with("\x1b[?"), "{out:?}");
    // xterm 默认背景是黑色
    assert!(out.contains("]11;rgb:0000/0000/0000"), "{out:?}");
}

#[test]
fn palette_change_marks_full() {
    let mut t = term(10, 2);
    let mut s = RenderSnapshot::default();
    t.snapshot(&mut s);
    s.damage.clear();
    feed(&mut t, "\x1b]4;1;rgb:12/34/56\x07");
    t.snapshot(&mut s);
    assert!(s.damage.full);
    assert_eq!(s.palette.indexed[1], Rgb::new(0x12, 0x34, 0x56));
}

#[test]
fn synchronized_output_holds_snapshot() {
    let mut t = term(10, 2);
    let mut s = RenderSnapshot::default();
    t.snapshot(&mut s);
    s.damage.clear();
    let mut events = Vec::new();
    t.drain_events(&mut events);

    feed(&mut t, "\x1b[?2026habc");
    t.drain_events(&mut events);
    assert!(
        !events.contains(&TermEvent::Damage),
        "同步输出期间不应该发 Damage"
    );
    t.snapshot(&mut s);
    assert!(s.sync_held);
    assert_eq!(text(&s.rows[0]), "");

    feed(&mut t, "\x1b[?2026l");
    t.drain_events(&mut events);
    assert!(events.contains(&TermEvent::Damage));
    t.snapshot(&mut s);
    assert!(!s.sync_held);
    assert_eq!(text(&s.rows[0]), "abc");
}

#[test]
fn synchronized_output_times_out() {
    let mut t = term(10, 2);
    feed(&mut t, "\x1b[?2026hxyz");
    let deadline = t.tick(Instant::now()).expect("同步中应当有超时");
    assert!(t.tick(deadline + Duration::from_millis(1)).is_none());
    let mut s = RenderSnapshot::default();
    t.snapshot(&mut s);
    assert_eq!(text(&s.rows[0]), "xyz");
}

#[test]
fn resize_rewrites_snapshot() {
    let mut t = term(10, 3);
    let mut s = RenderSnapshot::default();
    t.snapshot(&mut s);
    s.damage.clear();
    t.resize(GridSize {
        cols: 12,
        rows: 4,
        cell_width_px: 17,
        cell_height_px: 33,
    });
    t.snapshot(&mut s);
    assert!(s.damage.full);
    assert_eq!((s.cols, s.rows_count, s.rows.len()), (12, 4, 4));
}

#[test]
fn scrollback_and_viewport() {
    let mut t = term(10, 4);
    for i in 0..20 {
        feed(&mut t, &format!("line{i}\r\n"));
    }
    let mut s = RenderSnapshot::default();
    t.snapshot(&mut s);
    assert_eq!(text(&s.rows[2]), "line19");
    assert!(s.viewport.history >= 16);

    s.damage.clear();
    t.scroll_viewport(ViewportScroll::Lines(5));
    t.snapshot(&mut s);
    assert_eq!(s.viewport.display_offset, 5);
    assert_eq!(text(&s.rows[2]), "line14");
    assert!(!s.cursor.visible || s.cursor.point.row < 4);

    t.scroll_viewport(ViewportScroll::Bottom);
    t.snapshot(&mut s);
    assert_eq!(s.viewport.display_offset, 0);
    assert_eq!(text(&s.rows[2]), "line19");
}

#[test]
fn selection_in_viewport_coordinates() {
    let mut t = term(20, 3);
    feed(&mut t, "hello world");
    t.select(SelectOp::Start {
        point: ViewPoint { row: 0, col: 0 },
        kind: SelectionKind::Char,
    });
    t.select(SelectOp::Update {
        point: ViewPoint { row: 0, col: 4 },
    });
    assert_eq!(t.selection_text().as_deref(), Some("hello"));
    let mut s = RenderSnapshot::default();
    t.snapshot(&mut s);
    let span = s.selection.expect("选区");
    assert_eq!(
        (span.start, span.end),
        (ViewPoint { row: 0, col: 0 }, ViewPoint { row: 0, col: 4 })
    );
    t.select(SelectOp::Clear);
    t.snapshot(&mut s);
    assert!(s.selection.is_none());
}

/// 往回拖（端点在起点前面）时两头的格子也都算进选区，包括拖过起点再回来，和矩形选区。
#[test]
fn a_backward_drag_includes_both_end_cells() {
    let p = |row, col| ViewPoint { row, col };
    let mut t = term(20, 3);
    feed(&mut t, "hello world\r\nabcde fghij");
    t.select(SelectOp::Start {
        point: p(0, 4),
        kind: SelectionKind::Char,
    });
    t.select(SelectOp::Update { point: p(0, 0) });
    assert_eq!(t.selection_text().as_deref(), Some("hello"));

    t.select(SelectOp::Start {
        point: p(0, 6),
        kind: SelectionKind::Char,
    });
    t.select(SelectOp::Update { point: p(0, 10) });
    assert_eq!(t.selection_text().as_deref(), Some("world"));
    t.select(SelectOp::Update { point: p(0, 0) });
    assert_eq!(t.selection_text().as_deref(), Some("hello w"));

    t.select(SelectOp::Start {
        point: p(1, 3),
        kind: SelectionKind::Block,
    });
    t.select(SelectOp::Update { point: p(0, 1) });
    assert_eq!(t.selection_text().as_deref(), Some("ell\nbcd"));
}

fn key(logical: Key, mods: Modifiers, text: Option<&str>) -> KeyEvent {
    let unmodified = match logical {
        Key::Char(c) => Key::Char(c.to_ascii_lowercase()),
        k => k,
    };
    KeyEvent {
        logical,
        unmodified,
        base_layout: None,
        location: KeyLocation::Standard,
        state: KeyState::Press,
        mods,
        text: text.map(Into::into),
    }
}

fn encode(t: &AlacrittyTerminal, ev: &KeyEvent) -> Vec<u8> {
    let mut out = Vec::new();
    assert!(t.encode_key(ev, &mut out), "{ev:?} 应当产生输入");
    out
}

#[test]
fn key_encoding() {
    let mut t = term(10, 2);
    assert_eq!(
        encode(&t, &key(Key::Char('a'), Modifiers::empty(), Some("a"))),
        b"a"
    );
    assert_eq!(
        encode(&t, &key(Key::Char('c'), Modifiers::CTRL, None)),
        b"\x03"
    );
    assert_eq!(
        encode(&t, &key(Key::Char('b'), Modifiers::ALT, Some("b"))),
        b"\x1bb"
    );
    assert_eq!(
        encode(
            &t,
            &key(Key::Named(NamedKey::ArrowUp), Modifiers::empty(), None)
        ),
        b"\x1b[A"
    );
    assert_eq!(
        encode(
            &t,
            &key(Key::Named(NamedKey::ArrowLeft), Modifiers::CTRL, None)
        ),
        b"\x1b[1;5D"
    );
    assert_eq!(
        encode(&t, &key(Key::Named(NamedKey::Tab), Modifiers::SHIFT, None)),
        b"\x1b[Z"
    );
    assert_eq!(
        encode(
            &t,
            &key(Key::Named(NamedKey::F(5)), Modifiers::empty(), None)
        ),
        b"\x1b[15~"
    );
    assert_eq!(
        encode(
            &t,
            &key(Key::Named(NamedKey::Backspace), Modifiers::empty(), None)
        ),
        b"\x7f"
    );
    // DECCKM 打开后方向键改用 SS3
    feed(&mut t, "\x1b[?1h");
    assert_eq!(
        encode(
            &t,
            &key(Key::Named(NamedKey::ArrowUp), Modifiers::empty(), None)
        ),
        b"\x1bOA"
    );
    let mut release = key(Key::Char('a'), Modifiers::empty(), Some("a"));
    release.state = KeyState::Release;
    assert!(!t.encode_key(&release, &mut Vec::new()));
}

#[test]
fn mouse_focus_and_paste_follow_modes() {
    use sotty_core::{MouseButton, MouseEvent, MouseEventKind};
    let mut t = term(10, 2);
    let click = MouseEvent {
        kind: MouseEventKind::Press(MouseButton::Left),
        point: ViewPoint { row: 1, col: 2 },
        pixel: (0, 0),
        mods: Modifiers::empty(),
    };
    let mut out = Vec::new();
    assert!(!t.encode_mouse(&click, &mut out));
    assert!(!t.encode_focus(true, &mut out));
    t.encode_paste("a\nb", &mut out);
    assert_eq!(out, b"a\rb");

    let mut events = Vec::new();
    t.drain_events(&mut events);
    feed(&mut t, "\x1b[?1000h\x1b[?1006h\x1b[?1004h\x1b[?2004h");
    t.drain_events(&mut events);
    assert!(events.contains(&TermEvent::MouseModeChanged));
    out.clear();
    assert!(t.encode_mouse(&click, &mut out));
    assert_eq!(out, b"\x1b[<0;3;2M");
    out.clear();
    assert!(t.encode_focus(false, &mut out));
    assert_eq!(out, b"\x1b[O");
    out.clear();
    t.encode_paste("x\x1b[201~y", &mut out);
    assert_eq!(out, b"\x1b[200~x[201~y\x1b[201~");
}

/// 复查发现：视口不在底部时 Lines(i32::MAX) 在 debug 构建下让 alacritty 的加法溢出 panic；
/// Pages(i32::MAX) 会逐页循环二十多亿次。现在都夹到 history 以内。
#[test]
fn huge_viewport_scrolls_are_clamped() {
    let mut t = term(10, 4);
    for i in 0..30 {
        feed(&mut t, &format!("line {i}\r\n"));
    }
    let mut snap = RenderSnapshot::default();
    t.snapshot(&mut snap);
    let history = snap.viewport.history;
    assert!(history > 20, "{history}");
    t.scroll_viewport(ViewportScroll::Lines(3));
    t.scroll_viewport(ViewportScroll::Lines(i32::MAX));
    t.snapshot(&mut snap);
    assert_eq!(snap.viewport.display_offset, history);
    t.scroll_viewport(ViewportScroll::Lines(i32::MIN));
    t.snapshot(&mut snap);
    assert_eq!(snap.viewport.display_offset, 0);
    let started = Instant::now();
    t.scroll_viewport(ViewportScroll::Pages(i32::MAX));
    t.scroll_viewport(ViewportScroll::Pages(i32::MIN));
    assert!(
        started.elapsed() < Duration::from_secs(1),
        "{:?}",
        started.elapsed()
    );
    t.snapshot(&mut snap);
    assert_eq!(snap.viewport.display_offset, 0);
}

/// has_selection 不拼字符串，但结果要和 selection_text().is_some() 一致：没有选区、只按下
/// 没拖（空选区）、拖出选区、清掉，各个阶段都对。
#[test]
fn has_selection_agrees_with_selection_text() {
    let mut t = term(20, 3);
    feed(&mut t, "hello world");
    let agree = |t: &AlacrittyTerminal| {
        assert_eq!(t.has_selection(), t.selection_text().is_some());
        t.has_selection()
    };
    assert!(!agree(&t));
    t.select(SelectOp::Start {
        point: ViewPoint { row: 0, col: 0 },
        kind: SelectionKind::Char,
    });
    agree(&t);
    t.select(SelectOp::Update {
        point: ViewPoint { row: 0, col: 4 },
    });
    assert!(agree(&t));
    t.select(SelectOp::Start {
        point: ViewPoint { row: 0, col: 7 },
        kind: SelectionKind::Word,
    });
    assert!(agree(&t));
    t.select(SelectOp::Clear);
    assert!(!agree(&t));
}

/// `SelectOp::Arm` 记下的起点：第一个 Update 之前不画、不复制。按下以后来了输出、滚了视口，
/// 起点还在按下的那个字上；第一个 Update 让它生效。Start 和 Clear 丢掉没生效的起点。
#[test]
fn an_armed_anchor_follows_content_until_the_first_update() {
    let arm = |t: &mut AlacrittyTerminal, row, col| {
        t.select(SelectOp::Arm {
            point: ViewPoint { row, col },
            kind: SelectionKind::Char,
        })
    };
    let update = |t: &mut AlacrittyTerminal, row, col| {
        t.select(SelectOp::Update {
            point: ViewPoint { row, col },
        })
    };
    let shown = |t: &mut AlacrittyTerminal| {
        let mut s = RenderSnapshot::default();
        t.snapshot(&mut s);
        s.selection.is_some()
    };

    // 在 "l1" 上按下，来了两行输出，拖到现在显示 "l4" 的第 2 行。
    let mut t = term(20, 5);
    feed(&mut t, "l0\r\nl1\r\nl2\r\nl3\r\nl4");
    arm(&mut t, 1, 0);
    assert_eq!(t.selection_text(), None);
    assert!(!t.has_selection());
    assert!(!shown(&mut t));
    feed(&mut t, "\r\nl5\r\nl6");
    update(&mut t, 2, 1);
    assert_eq!(t.selection_text().as_deref(), Some("l1\nl2\nl3\nl4"));
    assert!(t.has_selection());
    assert!(shown(&mut t));

    // 在 "l3" 上按下，视口往回滚两行，拖到现在显示 "l4" 的第 4 行。
    let mut t = term(20, 5);
    feed(&mut t, "l0\r\nl1\r\nl2\r\nl3\r\nl4\r\nl5\r\nl6");
    arm(&mut t, 1, 0);
    t.scroll_viewport(ViewportScroll::Lines(2));
    update(&mut t, 4, 1);
    assert_eq!(t.selection_text().as_deref(), Some("l3\nl4"));

    // 哪种选区都一样：起点还没生效时不画、不复制（alacritty 的单个格子的 Char 选区本来就是空的，
    // 整行的不是）。
    for kind in [
        SelectionKind::Line,
        SelectionKind::Block,
        SelectionKind::Word,
    ] {
        t.select(SelectOp::Arm {
            point: ViewPoint { row: 1, col: 0 },
            kind,
        });
        assert_eq!(t.selection_text(), None, "{kind:?}");
        assert!(!t.has_selection(), "{kind:?}");
        assert!(!shown(&mut t), "{kind:?}");
    }

    // Clear 丢掉起点，之后的 Update 什么也不做；Start 换掉起点。
    arm(&mut t, 0, 0);
    t.select(SelectOp::Clear);
    update(&mut t, 1, 1);
    assert_eq!(t.selection_text(), None);
    arm(&mut t, 0, 0);
    t.select(SelectOp::Start {
        point: ViewPoint { row: 1, col: 0 },
        kind: SelectionKind::Char,
    });
    update(&mut t, 1, 1);
    assert_eq!(t.selection_text().as_deref(), Some("l1"));
}

#[test]
fn clear_to_start_drops_scrollback_and_selection() {
    let mut t = term(20, 3);
    feed(&mut t, "1\r\n2\r\n3\r\n4\r\n5");
    t.select(SelectOp::Start {
        point: ViewPoint { row: 0, col: 0 },
        kind: SelectionKind::Line,
    });
    assert!(t.selection_text().is_some());
    assert_eq!(t.clear_to_start(), sotty_core::ClearOutcome::Cleared);
    assert_eq!(t.selection_text(), None);
    let mut s = RenderSnapshot::default();
    t.snapshot(&mut s);
    assert_eq!(s.viewport.history, 0);
    assert_eq!(text(&s.rows[0]), "3");
}

#[test]
fn clear_to_start_ignores_the_alt_screen() {
    let mut t = term(20, 3);
    feed(&mut t, "1\r\n2\r\n3\r\n4\r\n5\x1b[?1049h\x1b[Hfull");
    t.select(SelectOp::Start {
        point: ViewPoint { row: 0, col: 0 },
        kind: SelectionKind::Line,
    });
    assert_eq!(t.clear_to_start(), sotty_core::ClearOutcome::Ignored);
    assert_eq!(t.selection_text().as_deref(), Some("full\n"), "选区还在");
    feed(&mut t, "\x1b[?1049l");
    let mut s = RenderSnapshot::default();
    t.snapshot(&mut s);
    assert_eq!(s.viewport.history, 2, "主屏的 scrollback 也没动");
}

fn cursor_shape(t: &mut AlacrittyTerminal) -> CursorShape {
    let mut s = RenderSnapshot::default();
    t.snapshot(&mut s);
    s.cursor.shape
}

fn drained(t: &mut AlacrittyTerminal) -> Vec<TermEvent> {
    let mut events = Vec::new();
    t.drain_events(&mut events);
    events.retain(|e| !matches!(e, TermEvent::Damage));
    events
}

/// 和 sotty-vt 的 default_cursor_shape_applies_until_program_sets_one 同样的语义（闪烁不比：alacritty
/// 的 DECSCUSR 0 用默认样式的闪烁）。
#[test]
fn default_cursor_shape() {
    use CursorShape::{Bar, Block, Underline};
    let mut t = term(10, 3);
    feed(&mut t, "\x1b]2;title\x07");
    drained(&mut t);
    assert_eq!(cursor_shape(&mut t), Block);
    // 立刻生效，只推 CursorShapeChanged，不重报标题。
    t.set_default_cursor_shape(Bar);
    assert_eq!(drained(&mut t), [TermEvent::CursorShapeChanged]);
    assert_eq!(cursor_shape(&mut t), Bar);
    // 程序设过就以程序为准。
    feed(&mut t, "\x1b[3 q");
    drained(&mut t);
    t.set_default_cursor_shape(Block);
    assert_eq!(drained(&mut t), []);
    assert_eq!(cursor_shape(&mut t), Underline);
    // DECSCUSR 0、RIS 回到默认。
    feed(&mut t, "\x1b[0 q");
    assert_eq!(cursor_shape(&mut t), Block);
    feed(&mut t, "\x1b[5 q\x1bc");
    assert_eq!(cursor_shape(&mut t), Block);
    t.set_default_cursor_shape(Underline);
    assert_eq!(cursor_shape(&mut t), Underline);
}

/// 和 sotty-vt 不同的地方（见 `set_default_cursor_shape` 的注释）：`?12h` 之后改默认形状不生效。
#[test]
fn default_cursor_shape_frozen_by_blink_mode() {
    let mut t = term(10, 3);
    feed(&mut t, "\x1b[?12h");
    t.set_default_cursor_shape(CursorShape::Bar);
    assert_eq!(cursor_shape(&mut t), CursorShape::Block);
}

/// `measure_text` 的总宽和喂进 alacritty 以后光标走的列数一致，簇首尾相接。
#[test]
fn measure_text_matches_the_cursor() {
    let mut t = term(200, 2);
    let mut out = Vec::new();
    let mut s = RenderSnapshot::default();
    for text in [
        "nihao",
        "你好。",
        "e\u{301}",
        "\u{301}a",
        "\u{2764}\u{fe0f}",
        "\u{1f468}\u{200d}\u{1f469}\u{200d}\u{1f467}",
        "\u{1f1e8}\u{1f1f3}",
        "\u{1f44d}\u{1f3fd}",
        "中\u{200d}文",
        "a\x07b",
    ] {
        t.measure_text(text, &mut out);
        let mut start = 0;
        for c in &out {
            assert!(c.end > start && text.is_char_boundary(c.end), "{text:?}");
            start = c.end;
        }
        assert_eq!(start, text.len(), "{text:?}");
        feed(&mut t, &format!("\r\x1b[2K{text}"));
        t.snapshot(&mut s);
        let cols: usize = out.iter().map(|c| c.width as usize).sum();
        assert_eq!(s.cursor.point.col as usize, cols, "{text:?} → {out:?}");
    }
}
