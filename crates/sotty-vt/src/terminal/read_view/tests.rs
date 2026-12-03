use std::time::{Duration, Instant};

use sotty_core::{
    RenderSnapshot, Screen, SelectOp, SelectionKind, TerminalCore, ViewPoint, ViewportScroll,
};

use super::{Terminal, ViewRead, ViewRequest, ViewStart};
use crate::terminal::tests::config;

fn feed(t: &mut Terminal, text: &str) {
    t.advance(text.as_bytes(), Instant::now());
}

fn read(t: &Terminal, start: ViewStart, rows: u16) -> RenderSnapshot {
    let mut out = RenderSnapshot::default();
    assert_eq!(
        t.read_view(ViewRequest { start, rows }, &mut out),
        ViewRead::Ready
    );
    out
}

fn text(out: &RenderSnapshot, row: usize) -> String {
    out.rows[row]
        .cells
        .iter()
        .map(|c| c.ch)
        .collect::<String>()
        .trim_end()
        .to_owned()
}

fn history(t: &mut Terminal) {
    for i in 0..30 {
        feed(t, &format!("row-{i:02}\r\n"));
    }
}

fn same_content(a: &RenderSnapshot, b: &RenderSnapshot) {
    assert_eq!(a.rows, b.rows);
    assert_eq!(a.cursor, b.cursor);
    assert_eq!(a.palette, b.palette);
    assert_eq!(a.reverse_video, b.reverse_video);
    assert_eq!(a.screen, b.screen);
    assert_eq!(a.viewport, b.viewport);
    assert_eq!(a.images, b.images);
}

#[test]
fn second_reader_preserves_desktop_damage_and_scroll() {
    let (mut t, mut control) = (Terminal::new(config()), Terminal::new(config()));
    let (mut desktop, mut baseline, mut remote) = (
        RenderSnapshot::default(),
        RenderSnapshot::default(),
        RenderSnapshot::default(),
    );
    t.snapshot(&mut desktop);
    control.snapshot(&mut baseline);
    let request = ViewRequest {
        start: ViewStart::Live,
        rows: 5,
    };
    for i in 0..100 {
        let input = if i % 2 == 0 {
            format!("\x1b[2;1H{i}")
        } else {
            format!("\x1b[5;1H\r\n{i}")
        };
        feed(&mut t, &input);
        feed(&mut control, &input);
        desktop.damage.clear();
        baseline.damage.clear();
        let seq = t.seq;
        for _ in 0..3 {
            assert_eq!(t.read_view(request, &mut remote), ViewRead::Ready);
        }
        assert_eq!(t.seq, seq);
        t.snapshot(&mut desktop);
        control.snapshot(&mut baseline);
        assert!(!desktop.damage.full);
        assert_eq!(desktop.damage, baseline.damage);
        same_content(&desktop, &baseline);
        same_content(&desktop, &remote);
    }
    // 即便调用方误用了缓冲，桌面也必须重建，不能把历史内容当作有效的增量基线。
    assert_eq!(remote.source, (0, 0));
    t.snapshot(&mut remote);
    assert!(remote.damage.full);
}

#[test]
fn history_metadata_and_desktop_selection_are_independent() {
    let (mut t, mut control) = (Terminal::new(config()), Terminal::new(config()));
    history(&mut t);
    history(&mut control);
    for t in [&mut t, &mut control] {
        feed(t, "\x1b[2;1H\x1b_Ga=T,f=24,s=1,v=1,c=1,r=1,i=1;AAAA\x1b\\");
    }
    t.select(SelectOp::Start {
        point: ViewPoint { row: 0, col: 0 },
        kind: SelectionKind::Char,
    });
    t.select(SelectOp::Update {
        point: ViewPoint { row: 0, col: 4 },
    });
    let selection = t.selection_text();
    let top = t.viewport_top();
    let remote = read(&t, ViewStart::Row(0), 5);
    assert_eq!(text(&remote, 0), "row-00");
    assert!(!remote.cursor.visible);
    assert!(remote.images.is_empty());
    assert!(remote.selection.is_none());
    assert!(selection.is_some());
    assert_eq!(t.selection_text(), selection);
    assert_eq!(t.viewport_top(), top);
    control.scroll_viewport(ViewportScroll::Top);
    let mut expected = RenderSnapshot::default();
    control.snapshot(&mut expected);
    same_content(&remote, &expected);
    // 桌面在历史顶部时，独立 Live 读取仍能看见活动区光标和图片。
    t.scroll_viewport(ViewportScroll::Top);
    let live = read(&t, ViewStart::Live, 5);
    assert!(live.cursor.visible);
    assert_eq!(live.images.len(), 1);
    assert_eq!(live.images[0].row, 1);
    assert_eq!(t.viewport_top(), 0);
}

#[test]
fn shorter_view_clamps_range_and_rebases_cursor_and_images() {
    let mut t = Terminal::new(config());
    feed(
        &mut t,
        "\x1b[5;1Htail\x1b[4;1H\x1b_Ga=T,f=24,s=1,v=1,c=1,r=1,i=1;AAAA\x1b\\\x1b[5;3H",
    );
    let out = read(&t, ViewStart::Live, 2);
    assert_eq!(out.rows_count, 2);
    assert_eq!(out.viewport.top, 3);
    assert_eq!(out.viewport.display_offset, 0);
    assert_eq!(text(&out, 1), "tail");
    assert!(out.cursor.visible);
    assert_eq!(out.cursor.point, ViewPoint { row: 1, col: 2 });
    assert_eq!(out.images.len(), 1);
    assert_eq!(out.images[0].row, 0);
    same_content(&out, &read(&t, ViewStart::Row(u64::MAX), 2));
    assert_eq!(read(&t, ViewStart::Live, 0).rows_count, 1);
    assert_eq!(read(&t, ViewStart::Live, u16::MAX).rows_count, 5);
    let top = read(&t, ViewStart::Row(0), 2);
    assert!(!top.cursor.visible);
    assert!(top.images.is_empty());
    assert_eq!(top.viewport.display_offset, 3);
    assert_eq!(top.viewport.history, 3);
    feed(&mut t, "\x1b[?25l");
    assert!(!read(&t, ViewStart::Live, 2).cursor.visible);
    feed(&mut t, "\x1b[1;1H\x1b[?25h");
    assert!(
        !read(&t, ViewStart::Live, 2).cursor.visible,
        "光标在范围上方"
    );
}

#[test]
fn sync_holds_old_or_empty_output_until_commit_timeout_or_resize() {
    let mut t = Terminal::new(config());
    let request = ViewRequest {
        start: ViewStart::Live,
        rows: 5,
    };
    feed(&mut t, "before");
    let mut out = read(&t, request.start, request.rows);
    out.damage.clear();
    let before = out.clone();
    let now = Instant::now();
    t.advance(b"\x1b[?2026h\x1b[Hmiddle", now);
    assert_eq!(t.read_view(request, &mut out), ViewRead::Held);
    same_content(&out, &before);
    assert_eq!(out.damage, before.damage);
    assert!(out.sync_held);
    let mut fresh = RenderSnapshot::default();
    assert_eq!(t.read_view(request, &mut fresh), ViewRead::Held);
    assert!(fresh.rows.is_empty());
    t.advance(b"\x1b[Hafter \x1b[?2026l", now);
    assert_eq!(t.read_view(request, &mut out), ViewRead::Ready);
    assert_eq!(text(&out, 0), "after");
    assert!(!out.sync_held);
    t.advance(b"\x1b[?2026h", now);
    t.tick(now + Duration::from_millis(101));
    assert_eq!(t.read_view(request, &mut out), ViewRead::Ready);
    t.advance(b"\x1b[?2026h", now + Duration::from_millis(102));
    let mut size = config().size;
    size.cols = 10;
    t.resize(size);
    assert_eq!(t.read_view(request, &mut out), ViewRead::Ready);
    assert_eq!(out.cols, 10);
}

#[test]
fn alternate_screen_and_reflow_match_committed_snapshot() {
    let mut t = Terminal::new(config());
    feed(
        &mut t,
        "中文👩‍💻 e\u{301} long primary text wraps onto another row\r\nend",
    );
    for cols in [20, 8, 30, 20] {
        let mut size = config().size;
        size.cols = cols;
        t.resize(size);
        for input in ["", "\x1b[?1049hALT中", "\x1b[?1049l"] {
            feed(&mut t, input);
            let view = read(&t, ViewStart::Live, 5);
            let mut desktop = RenderSnapshot::default();
            t.snapshot(&mut desktop);
            same_content(&view, &desktop);
            if input.contains("1049h") {
                assert_eq!(view.screen, Screen::Alternate);
                assert_eq!(view.viewport.history, 0);
            }
        }
    }
}

#[test]
fn compressed_history_and_pruned_anchors_are_read_without_mutation() {
    let mut cfg = config();
    cfg.size.cols = 60;
    cfg.size.rows = 12;
    cfg.scrollback_bytes = 4 << 20;
    let (mut t, mut control) = (Terminal::new(cfg.clone()), Terminal::new(cfg));
    t.set_compress_all(true);
    control.set_compress_all(false);
    for i in 0..15_000 {
        let line = format!("{i:04} 中文👩‍💻\r\n");
        feed(&mut t, &line);
        feed(&mut control, &line);
    }
    let stats = t.memory_stats();
    assert!(stats.packed_pages > 0);
    let first = t.st.screen().pages.first_stable();
    assert!(first > 0, "实际触发历史裁剪");
    let activity = t.compression_activity();
    let count = t.history();
    for top in (first..first + count as u64).step_by(7) {
        same_content(
            &read(&t, ViewStart::Row(top), 5),
            &read(&control, ViewStart::Row(top), 5),
        );
    }
    let clipped = read(&t, ViewStart::Row(0), 5);
    assert_eq!(clipped.viewport.top, first);
    let expected = format!("{first:04}");
    assert!(text(&clipped, 0).starts_with(&expected));
    assert_eq!(t.memory_stats(), stats);
    assert_eq!(t.compression_activity(), activity);
}

#[test]
fn placeholder_images_follow_requested_rows() {
    let mut t = Terminal::new(config());
    feed(
        &mut t,
        "\x1b_Ga=t,f=24,s=1,v=1,i=42;AAAA\x1b\\\x1b_Ga=p,U=1,i=42,c=1,r=1,q=2\x1b\\",
    );
    feed(
        &mut t,
        "\x1b[4;1H\x1b[38;5;42m\u{10EEEE}\u{0305}\u{0305}\x1b[m",
    );
    let view = read(&t, ViewStart::Live, 2);
    assert_eq!(view.images.len(), 1);
    assert_eq!(view.images[0].row, 0);
    assert!(read(&t, ViewStart::Row(0), 2).images.is_empty());
    feed(&mut t, "\x1b[5;1H\r\n\r\n\r\n\r\n\r\n");
    assert!(read(&t, ViewStart::Live, 5).images.is_empty());
    let historical = read(&t, ViewStart::Row(3), 2);
    assert_eq!(historical.images.len(), 1);
    assert_eq!(historical.images[0].row, 0);
}

#[test]
fn image_crossing_view_top_and_no_scrollback_keep_correct_coordinates() {
    let mut cfg = config();
    cfg.scrollback_bytes = 0;
    let mut t = Terminal::new(cfg);
    for alternate in [false, true] {
        if alternate {
            feed(&mut t, "\x1b[?1049h");
        }
        for _ in 0..20 {
            feed(&mut t, "\r\n");
        }
        feed(
            &mut t,
            "\x1b[3;1H\x1b_Ga=T,f=24,s=1,v=1,c=1,r=3,i=9;AAAA\x1b\\",
        );
        let full = read(&t, ViewStart::Live, 5);
        let short = read(&t, ViewStart::Live, 2);
        assert_eq!(short.viewport.top, full.viewport.top + 3);
        assert_eq!(short.viewport.history, 3);
        assert_eq!(short.images.len(), 1);
        assert_eq!(short.images[0].row, -1);
        assert_eq!(short.images[0].rows, 3);
        assert_eq!(
            read(&t, ViewStart::Row(0), 5).viewport.top,
            full.viewport.top
        );
    }
}
