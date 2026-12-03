//! scrollback 压缩（`docs/design/sotty-vt-compress.md`）：同样的输入喂给两个终端，一个每次 advance 以后把能压的
//! 页全压掉，读出来的东西（快照、查找、选区、超链接、resize 和 ED 3 以后的内容）必须完全一样。

use std::time::Instant;

use sotty_core::{
    CompressStep, GridSize, RenderSnapshot, SearchMatch, SearchQuery, SelectOp, SelectionKind,
    TerminalCore, ViewPoint, ViewportScroll,
};

use super::Terminal;
use super::tests::config;

fn pair(cols: u16, rows: u16, scrollback: usize) -> (Terminal, Terminal) {
    let mut c = config();
    c.size.cols = cols;
    c.size.rows = rows;
    c.scrollback_bytes = scrollback;
    let mut a = Terminal::new(c.clone());
    let mut b = Terminal::new(c);
    // 设了 SOTTY_VT_COMPRESS_ALL 时 a 也会压，要关掉。
    a.set_compress_all(false);
    b.set_compress_all(true);
    (a, b)
}

/// 确定的伪随机输出：样式、宽字符、组合字符、超链接、OSC 133 提示符、超长的软换行行、placeholder 以外
/// 的各种格子都有。
struct Gen(u64);

impl Gen {
    fn next(&mut self) -> u64 {
        self.0 ^= self.0 << 13;
        self.0 ^= self.0 >> 7;
        self.0 ^= self.0 << 17;
        self.0
    }

    fn line(&mut self, i: usize) -> String {
        let mut s = String::new();
        if i.is_multiple_of(17) {
            s.push_str("\x1b]133;A\x07$ \x1b]133;B\x07");
        }
        let words = 1 + self.next() % 12;
        for w in 0..words {
            match self.next() % 9 {
                0 => s.push_str(&format!("\x1b[3{}m", self.next() % 8)),
                1 => s.push_str("\x1b[1;4m"),
                2 => s.push_str("\x1b[0m"),
                3 => s.push_str("中文字"),
                4 => s.push_str("e\u{301}\u{302}"),
                5 => s.push_str(&format!(
                    "\x1b]8;;https://example.com/{}\x07link{w}\x1b]8;;\x07",
                    self.next() % 50
                )),
                6 => s.push_str(&"x".repeat((self.next() % 150) as usize)),
                7 => s.push_str("\x1b[48;2;10;20;30mrgb\x1b[49m"),
                _ => s.push_str(&format!("word{}", self.next() % 1000)),
            }
            s.push(' ');
        }
        if i.is_multiple_of(17) {
            s.push_str("\x1b]133;C\x07");
        }
        s.push_str("\r\n");
        s
    }
}

fn feed(t: &mut Terminal, g: &mut Gen, lines: std::ops::Range<usize>) {
    let mut chunk = String::new();
    for i in lines {
        chunk.push_str(&g.line(i));
        if chunk.len() > 4000 {
            t.advance(chunk.as_bytes(), Instant::now());
            chunk.clear();
        }
    }
    t.advance(chunk.as_bytes(), Instant::now());
}

fn feed_both(a: &mut Terminal, b: &mut Terminal, seed: u64, lines: std::ops::Range<usize>) {
    feed(a, &mut Gen(seed), lines.clone());
    feed(b, &mut Gen(seed), lines);
}

/// 整个屏幕（scrollback 加活动区）一屏一屏地比快照，再比查找。`b` 里必须真有压着的页。
fn assert_same(a: &Terminal, b: &Terminal, what: &str) {
    assert_eq!(a.history(), b.history(), "{what}：历史行数");
    let stats = b.memory_stats();
    assert!(
        stats.packed_pages > 0,
        "{what}：b 里没有压着的页，比不出东西"
    );
    let rows = a.st.rows as usize;
    let (mut sa, mut sb) = (RenderSnapshot::default(), RenderSnapshot::default());
    let total = a.history() + rows;
    // 步长和行数互质：每次落在一屏里不同的位置上。
    for start in (0..total.saturating_sub(rows) + 1).step_by(rows * 5 + 3) {
        a.snapshot_from(start, &mut sa);
        b.snapshot_from(start, &mut sb);
        assert!(sa.rows == sb.rows, "{what}：第 {start} 行起的一屏不一样");
        assert!(
            sa.images == sb.images,
            "{what}：第 {start} 行起的图片不一样"
        );
    }
    for (text, case) in [
        ("word1", true),
        ("LINK", false),
        ("中文", true),
        ("e\u{301}", true),
    ] {
        let q = SearchQuery::new(text, case);
        let (spa, spb) = (a.search_space(&q).unwrap(), b.search_space(&q).unwrap());
        assert_eq!(
            (spa.first, spa.live_from, spa.end),
            (spb.first, spb.live_from, spb.end),
            "{what}：查找范围"
        );
        let find = |t: &Terminal, layout| {
            let mut out: Vec<SearchMatch> = Vec::new();
            let mut from = spa.first;
            while let sotty_core::FindOutcome::Done { next: Some(n) } =
                t.find(&q, layout, from..spa.end, 10_000, &mut out)
            {
                from = n;
            }
            out
        };
        assert_eq!(
            find(a, spa.layout),
            find(b, spb.layout),
            "{what}：查 {text:?}"
        );
    }
    assert_eq!(stats.links, a.memory_stats().links, "{what}：超链接表");
    b.check_invariants(true);
}

/// 压着的页和常驻的页读出来一样：快照、查找；resize（reflow 解一页写一页）、ED 3、修剪以后也一样。
#[test]
fn packed_pages_read_the_same() {
    let (mut a, mut b) = pair(60, 12, 8 << 20);
    feed_both(&mut a, &mut b, 7, 0..6000);
    assert_same(&a, &b, "写满以后");

    for (cols, rows) in [(97, 12), (31, 9), (60, 12)] {
        let size = GridSize {
            cols,
            rows,
            cell_width_px: 9,
            cell_height_px: 18,
        };
        a.resize(size);
        b.resize(size);
        // reflow 写出来的页都是常驻的，再写一点让 b 重新压。
        feed_both(&mut a, &mut b, cols as u64, 0..200);
        assert_same(&a, &b, &format!("改到 {cols}×{rows} 以后"));
    }

    // 继续写到修剪掉一批页，超链接表也回收过。
    feed_both(&mut a, &mut b, 99, 0..20_000);
    assert!(b.st.primary.pages.first_stable() > 0, "没有修剪");
    assert_same(&a, &b, "修剪以后");

    a.advance(b"\x1b[3J", Instant::now());
    b.advance(b"\x1b[3J", Instant::now());
    feed_both(&mut a, &mut b, 5, 0..3000);
    assert_same(&a, &b, "ED 3 以后");
}

/// 回看历史：视口挪进压着的页，快照把那几页解开；选区、复制、hit test 和不压的一样。
#[test]
fn scrolling_into_packed_pages_reads_the_same() {
    let (mut a, mut b) = pair(60, 12, 8 << 20);
    feed_both(&mut a, &mut b, 11, 0..6000);
    let packed = b.memory_stats().packed_pages;
    assert!(packed > 2);
    let (mut sa, mut sb) = (RenderSnapshot::default(), RenderSnapshot::default());
    for t in [&mut a, &mut b] {
        t.scroll_viewport(ViewportScroll::Top);
        t.scroll_viewport(ViewportScroll::Lines(-30));
    }
    let unpacked = b.unpacked_pages();
    a.snapshot(&mut sa);
    b.snapshot(&mut sb);
    assert!(sa.rows == sb.rows, "回看的那一屏不一样");
    assert!(b.unpacked_pages() > unpacked, "视口里压着的页没有解开");
    for row in 0..12 {
        for col in [0, 5, 30, 59] {
            let p = ViewPoint { row, col };
            assert!(a.hit_test(p) == b.hit_test(p), "hit test ({row}, {col})");
        }
    }
    // 按字选：选区跨过视口上面压着的页。
    for t in [&mut a, &mut b] {
        t.select(SelectOp::Start {
            point: ViewPoint { row: 0, col: 3 },
            kind: SelectionKind::Word,
        });
        t.select(SelectOp::Update {
            point: ViewPoint { row: 4, col: 10 },
        });
    }
    assert!(a.selection_text().is_some());
    assert_eq!(a.selection_text(), b.selection_text(), "按字选");
    // 按行选、整屏全选：复制时压着的页解进临时页读。
    for t in [&mut a, &mut b] {
        t.select(SelectOp::Start {
            point: ViewPoint { row: 2, col: 3 },
            kind: SelectionKind::Line,
        });
    }
    assert_eq!(a.selection_text(), b.selection_text(), "按行选");
    let unpacked = b.unpacked_pages();
    // 和宿主的 Select All 一样：滚到顶、按行选起点，滚到底、拖到最后一格。
    for t in [&mut a, &mut b] {
        t.scroll_viewport(ViewportScroll::Top);
        t.select(SelectOp::Start {
            point: ViewPoint { row: 0, col: 0 },
            kind: SelectionKind::Line,
        });
        t.scroll_viewport(ViewportScroll::Bottom);
        t.select(SelectOp::Update {
            point: ViewPoint { row: 11, col: 59 },
        });
    }
    assert_eq!(a.selection_text(), b.selection_text(), "全选");
    assert_eq!(b.unpacked_pages(), unpacked, "复制时解开了页");
    // 按字选，选之前没写过快照：视口里的页还压着，选词要先把那几行解开。
    for t in [&mut a, &mut b] {
        t.scroll_viewport(ViewportScroll::Top);
        t.scroll_viewport(ViewportScroll::Lines(-1500));
    }
    assert!(
        b.st.primary.pages.row_is_packed(b.viewport_top()),
        "视口不在压着的页上"
    );
    for row in [0, 5, 11] {
        for t in [&mut a, &mut b] {
            t.select(SelectOp::Start {
                point: ViewPoint { row, col: 7 },
                kind: SelectionKind::Word,
            });
        }
        assert!(a.selection_text().is_some());
        assert_eq!(
            a.selection_text(),
            b.selection_text(),
            "没写快照时按字选第 {row} 行"
        );
    }
    b.check_invariants(true);
}

/// 一直在底部跟着输出、每次都画：一页也不解开（读的都是活动区和常驻的最后两页）。
#[test]
fn drawing_at_the_bottom_never_unpacks() {
    let (_, mut b) = pair(80, 24, 8 << 20);
    let mut g = Gen(3);
    let mut snap = RenderSnapshot::default();
    for i in 0..8000 {
        b.advance(g.line(i).as_bytes(), Instant::now());
        b.snapshot(&mut snap);
        let _ = b.hit_test(ViewPoint { row: 3, col: 3 });
    }
    assert!(b.memory_stats().packed_pages > 2);
    assert_eq!(b.unpacked_pages(), 0);
}

/// `memory_stats().accounted` 是按上限记的账：压了、解开了都不变，两个终端一样，不超过上限；内核账目
/// （`total()`）压了以后变小。memsoak 拿它判 scrollback 写满了没有。
#[test]
fn accounted_bytes_ignore_packing() {
    let limit = 8 << 20;
    let (mut a, mut b) = pair(80, 24, limit);
    let mut g = Gen(5);
    for i in 0..30_000 {
        let line = g.line(i);
        a.advance(line.as_bytes(), Instant::now());
        b.advance(line.as_bytes(), Instant::now());
    }
    let (sa, sb) = (a.memory_stats(), b.memory_stats());
    assert!(sb.packed_pages > 2);
    assert_eq!(sb.accounted, sa.accounted, "压了改了账");
    assert!(
        sa.accounted <= limit && sa.accounted > limit * 9 / 10,
        "{}",
        sa.accounted
    );
    assert!(sb.total() < sa.total(), "压了以后内核账目没有变小");
    b.scroll_viewport(ViewportScroll::Top);
    b.snapshot(&mut RenderSnapshot::default());
    assert!(b.unpacked_pages() > 0);
    assert_eq!(b.memory_stats().accounted, sa.accounted, "解开改了账");
}

/// `compress_step` 不改活动计数（不然空闲计时被压缩自己一直往后推）；换页、视口移动、解开页都改。
#[test]
fn compress_step_leaves_activity_alone() {
    let mut c = config();
    c.size.cols = 60;
    c.scrollback_bytes = 8 << 20;
    let mut t = Terminal::new(c);
    t.set_compress_all(false);
    let mut g = Gen(5);
    let activity = t.compression_activity();
    feed(&mut t, &mut g, 0..6000);
    assert!(t.compression_activity() > activity, "换页没有算活动");
    let activity = t.compression_activity();
    let mut steps = 0;
    while t.compress_step() {
        steps += 1;
    }
    assert!(steps > 2, "只压了 {steps} 页");
    assert_eq!(t.compression_activity(), activity, "压缩改了活动计数");
    assert!(!t.compress_step(), "压完了还说有");
    // 最后一页和它前面那一页不压（`row_above_active_mut` 会改前面那一页的最后一行），其余全压了。
    let packed = t.st.primary.pages.packed_slots();
    let n = packed.len();
    assert!(packed[..n - 2].iter().all(|&p| p), "{packed:?}");
    assert!(!packed[n - 2] && !packed[n - 1], "{packed:?}");

    t.scroll_viewport(ViewportScroll::Top);
    assert!(t.compression_activity() > activity, "视口移动没有算活动");
    let activity = t.compression_activity();
    let mut snap = RenderSnapshot::default();
    t.snapshot(&mut snap);
    assert!(t.compression_activity() > activity, "解开页没有算活动");
    let activity = t.compression_activity();
    t.snapshot(&mut snap);
    assert_eq!(t.compression_activity(), activity, "什么都没变也算了活动");
}

/// 经过 `TerminalCore`（宿主用的接口）：还有能压的报 `Pending`，压完报 `Complete`；活动计数和
/// `Terminal` 上的一样。
#[test]
fn the_core_interface_reports_pending_until_complete() {
    let mut c = config();
    c.size.cols = 60;
    c.scrollback_bytes = 8 << 20;
    let mut t = Terminal::new(c);
    t.set_compress_all(false);
    feed(&mut t, &mut Gen(5), 0..6000);
    let activity = t.compression_activity();
    let core: &mut dyn TerminalCore = &mut t;
    assert_eq!(core.compression_activity(), activity);
    let mut steps = 0;
    while core.compress_step() == CompressStep::Pending {
        steps += 1;
        assert!(steps < 10_000);
    }
    assert!(steps > 2, "只压了 {steps} 页");
    assert_eq!(core.compress_step(), CompressStep::Complete);
    let packed = t.st.primary.pages.packed_slots();
    assert_eq!(packed.iter().filter(|&&p| !p).count(), 2, "{packed:?}");
}

/// 视口里的行、选区两端所在的页不压。
#[test]
fn viewport_and_selection_ends_stay_resident() {
    let (_, mut t) = pair(60, 12, 8 << 20);
    t.set_compress_all(false);
    feed(&mut t, &mut Gen(13), 0..6000);
    t.scroll_viewport(ViewportScroll::Top);
    t.select(SelectOp::Start {
        point: ViewPoint { row: 1, col: 1 },
        kind: SelectionKind::Char,
    });
    t.scroll_viewport(ViewportScroll::Bottom);
    // 往回翻到最后两页（本来就不压）之前。
    t.scroll_viewport(ViewportScroll::Lines(5000));
    while t.compress_step() {}
    let unpacked = t.unpacked_pages();
    let mut snap = RenderSnapshot::default();
    t.snapshot(&mut snap);
    assert_eq!(t.unpacked_pages(), unpacked, "压了视口里的页");
    let (anchor, _) = t.selection_ends().unwrap();
    assert!(
        !t.st.primary.pages.row_is_packed(anchor.0),
        "压了选区起点所在的页"
    );
    assert!(
        t.st.primary.pages.row_is_packed(anchor.0 + 3000),
        "别的页没压"
    );
}

/// 超链接表被 scrollback 里的链接占满时，放弃最老那一半链接的可点性，压着的页也要放弃（解开、去掉链接、
/// 再压回去），不然腾不出地方，屏幕上的新链接点不了。
#[test]
fn full_link_table_drops_links_in_packed_pages() {
    let (mut a, mut b) = pair(200, 50, 50 << 20);
    let (big, row) = ("u".repeat(8000), "x".repeat(200));
    let mut bytes = Vec::new();
    for i in 0..2100 {
        bytes
            .extend_from_slice(format!("\x1b]8;;{big}{i}\x1b\\{row}\x1b]8;;\x1b\\\r\n").as_bytes());
    }
    for i in 0..300 {
        bytes.extend_from_slice(format!("\x1b]8;;s{i}\x1b\\{row}\x1b]8;;\x1b\\\r\n").as_bytes());
    }
    for t in [&mut a, &mut b] {
        for c in bytes.chunks(65536) {
            t.advance(c, Instant::now());
        }
    }
    assert!(b.memory_stats().packed_pages > 2);
    for i in 0..50 {
        let uri = format!("https://new/{i}");
        for t in [&mut a, &mut b] {
            t.advance(
                format!("\x1b[1;1H\x1b]8;;{uri}\x1b\\y\x1b]8;;\x1b\\").as_bytes(),
                Instant::now(),
            );
        }
        let link = |t: &Terminal| {
            t.hit_test(ViewPoint { row: 0, col: 0 })
                .hyperlink
                .map(|l| l.uri.to_string())
        };
        assert_eq!(link(&a).as_deref(), Some(uri.as_str()));
        assert_eq!(link(&b), link(&a), "第 {i} 个新链接");
    }
    assert_same(&a, &b, "放弃旧链接以后");
}

/// 视口顶行滚到第 `r` 行。
fn at_top(t: &mut Terminal, r: usize) {
    t.scroll_viewport(ViewportScroll::Top);
    t.scroll_viewport(ViewportScroll::Lines(-(r as i32)));
    assert_eq!(t.viewport_top(), r);
}

/// 清掉选区（两端所在的页不压）、回到底部把能压的全压掉，再把视口顶行滚到第 `r` 行，不写快照：`r` 所在的页
/// 和 `packed` 行所在的页都压着。
fn packed_at(t: &mut Terminal, r: usize, packed: usize) {
    t.select(SelectOp::Clear);
    t.scroll_viewport(ViewportScroll::Bottom);
    while t.compress_step() {}
    at_top(t, r);
    let pages = &t.st.primary.pages;
    assert!(
        pages.row_is_packed(r) && pages.row_is_packed(packed),
        "第 {r} 行"
    );
}

/// 每一页第一行的行号，去掉最后两页（不压）。
fn packable_page_starts(t: &Terminal) -> Vec<usize> {
    let starts = t.st.primary.pages.page_starts();
    starts[..starts.len() - 2].to_vec()
}

/// 选词起点在第 0 列，这一行是某页的第一行，上一页压着，选词前没写快照：往前扩要看上一行是不是软换行，
/// 那一行也要先解开（debug 构建里读到压着的页会 panic）。选出来的和不压的一样。
#[test]
fn word_at_column_zero_after_a_packed_page() {
    let (mut a, mut b) = pair(60, 12, 8 << 20);
    feed_both(&mut a, &mut b, 21, 0..6000);
    let starts = packable_page_starts(&b);
    assert!(starts.len() > 3, "{starts:?}");
    let word = |t: &mut Terminal| {
        t.select(SelectOp::Start {
            point: ViewPoint { row: 0, col: 0 },
            kind: SelectionKind::Word,
        });
        t.selection_text()
    };
    for &r in &starts[1..] {
        at_top(&mut a, r);
        packed_at(&mut b, r, r - 1);
        assert_eq!(word(&mut a), word(&mut b), "第 {r} 行");
    }
}

/// 选词终点在某页最后一行，下一页压着：往后扩要看下一行，那一行也要先解开。
#[test]
fn word_forward_before_a_packed_page() {
    let (mut a, mut b) = pair(60, 12, 8 << 20);
    feed_both(&mut a, &mut b, 21, 0..6000);
    let starts = packable_page_starts(&b);
    assert!(starts.len() > 3, "{starts:?}");
    for &next in &starts[1..] {
        let r = next - 1;
        for col in [0, 30, 59] {
            let word = |t: &mut Terminal| {
                t.select(SelectOp::Start {
                    point: ViewPoint { row: 0, col },
                    kind: SelectionKind::Word,
                });
                t.selection_text()
            };
            at_top(&mut a, r);
            packed_at(&mut b, r, next);
            assert_eq!(word(&mut a), word(&mut b), "第 {r} 行第 {col} 列");
        }
    }
}

/// 视口跨过页的边界、或者顶行正好是某页最后一行时：画一帧以后全压，再画一帧不再解开页（视口里的页一页都没
/// 压）。选区两端在不同的页上时，两端所在的页都不压。
#[test]
fn viewports_across_page_edges_stay_resident() {
    let (_, mut t) = pair(60, 12, 8 << 20);
    t.set_compress_all(false);
    feed(&mut t, &mut Gen(17), 0..6000);
    while t.compress_step() {}
    let hist = t.history();
    let mut snap = RenderSnapshot::default();
    let starts = t.st.primary.pages.page_starts();
    assert!(starts.len() > 4, "{starts:?}");
    for &edge in &starts[1..] {
        for r in edge.saturating_sub(12)..=edge.min(hist) {
            at_top(&mut t, r);
            t.snapshot(&mut snap);
            while t.compress_step() {}
            let unpacked = t.unpacked_pages();
            t.snapshot(&mut snap);
            assert_eq!(unpacked, t.unpacked_pages(), "视口顶行 {r}：压了视口里的页");
        }
    }
    for (x, y) in [(5, 4000), (999, 1000), (1000, 2999), (0, 5999)] {
        at_top(&mut t, x);
        t.snapshot(&mut snap);
        t.select(SelectOp::Start {
            point: ViewPoint { row: 0, col: 0 },
            kind: SelectionKind::Char,
        });
        at_top(&mut t, y.min(hist));
        t.snapshot(&mut snap);
        t.select(SelectOp::Update {
            point: ViewPoint { row: 0, col: 3 },
        });
        t.scroll_viewport(ViewportScroll::Bottom);
        while t.compress_step() {}
        let (anchor, head) = t.selection_ends().unwrap();
        assert!(!t.st.primary.pages.row_is_packed(anchor.0), "起点 {x}");
        assert!(!t.st.primary.pages.row_is_packed(head.0), "终点 {y}");
    }
}

/// 视口下面接着的行（`rows_below_viewport`）：压着的页解进临时页读，和不压的终端、和整份快照读出来的
/// 一样；不解开页，也不算活动，不然宿主每帧都以为有活动，空闲压缩永远等不到空闲。
#[test]
fn rows_below_the_viewport_read_packed_pages_without_activity() {
    let (mut a, mut b) = pair(60, 20, 8 << 20);
    feed_both(&mut a, &mut b, 9, 0..6000);
    let mut snap = RenderSnapshot::default();
    for t in [&mut a, &mut b] {
        t.scroll_viewport(ViewportScroll::Lines(2000));
        t.snapshot(&mut snap);
    }
    // 一页 60 000 格，60 列是 1000 行：读 1500 行一定走进视口所在那页后面的、压着的页
    let packed = b.memory_stats().packed_pages;
    assert!(packed > 0);
    let (activity, unpacked) = (b.compression_activity(), b.unpacked_pages());
    // 先放几行别的东西进去：要整个换掉，不是往后加
    let mut below_b = vec![sotty_core::Row::default(); 300];
    b.rows_below_viewport(1500, &mut below_b);
    assert_eq!(
        b.compression_activity(),
        activity,
        "读视口下面的行不该算活动"
    );
    assert_eq!(b.unpacked_pages(), unpacked, "压着的页要解进临时页读");
    assert_eq!(b.memory_stats().packed_pages, packed);
    let mut below_a = Vec::new();
    a.rows_below_viewport(1500, &mut below_a);
    assert_eq!(below_b.len(), 1500);
    assert_eq!(below_a, below_b);
    // 和从视口底下开始的整份快照一样
    let mut full = RenderSnapshot::default();
    for (i, chunk) in below_a.chunks(20).enumerate() {
        a.snapshot_from(a.viewport_top() + 20 * (i + 1), &mut full);
        assert_eq!(chunk, &full.rows[..chunk.len()], "第 {i} 屏");
    }
}

#[test]
fn rows_below_the_viewport_stop_at_the_bottom() {
    let (mut a, _) = pair(40, 10, 1 << 20);
    feed(&mut a, &mut Gen(3), 0..500);
    let mut out = vec![sotty_core::Row::default(); 4];
    a.rows_below_viewport(50, &mut out);
    assert!(out.is_empty(), "在底部时下面没有行");
    a.scroll_viewport(ViewportScroll::Lines(7));
    a.rows_below_viewport(50, &mut out);
    assert_eq!(out.len(), 7, "只有 7 行在视口下面");
    a.rows_below_viewport(3, &mut out);
    assert_eq!(out.len(), 3);
    // alt 屏没有历史
    a.advance(b"\x1b[?1049h", Instant::now());
    a.rows_below_viewport(50, &mut out);
    assert!(out.is_empty());
}

/// 回看历史时来了大量输出、修剪把视口夹住：紧跟在快照后面读，拿到的行照样接得上快照
#[test]
fn rows_below_the_viewport_follow_the_snapshot_after_pruning() {
    let (mut a, mut b) = pair(50, 10, 256 << 10);
    feed_both(&mut a, &mut b, 4, 0..3000);
    let mut snap = RenderSnapshot::default();
    let mut full = RenderSnapshot::default();
    for t in [&mut a, &mut b] {
        t.scroll_viewport(ViewportScroll::Lines(1500));
        t.snapshot(&mut snap);
    }
    feed_both(&mut a, &mut b, 5, 0..3000);
    for t in [&a, &b] {
        assert!(t.history() > 0);
    }
    let mut below = [Vec::new(), Vec::new()];
    for (t, out) in [&mut a, &mut b].into_iter().zip(&mut below) {
        t.snapshot(&mut snap);
        t.rows_below_viewport(15, out);
        t.snapshot_from(t.viewport_top(), &mut full);
        assert_eq!(snap.rows, full.rows, "快照就是视口");
        t.snapshot_from(t.viewport_top() + 10, &mut full);
        assert!(!out.is_empty());
        let k = out.len().min(10);
        assert_eq!(&out[..k], &full.rows[..k]);
    }
    assert_eq!(below[0], below[1]);
}
