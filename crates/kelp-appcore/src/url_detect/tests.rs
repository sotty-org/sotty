use std::path::Path;
use std::time::{Duration, Instant};

use kelp_core::{
    ClipboardPolicy, GridSize, Identity, Palette, TermConfig, TerminalCore, ViewportScroll,
};

use super::*;

fn found(text: &str, paths: bool) -> Vec<(&str, LinkKind)> {
    let mut out = Vec::new();
    scan(text, paths, &mut out);
    out.iter()
        .map(|f| (&text[f.start..f.end], f.kind))
        .collect()
}

fn urls(text: &str) -> Vec<&str> {
    found(text, true)
        .into_iter()
        .filter(|(_, k)| *k == LinkKind::Url)
        .map(|(t, _)| t)
        .collect()
}

fn paths(text: &str) -> Vec<&str> {
    found(text, true)
        .into_iter()
        .filter(|(_, k)| *k == LinkKind::Path)
        .map(|(t, _)| t)
        .collect()
}

#[test]
fn urls_end_before_trailing_punctuation() {
    assert_eq!(
        urls("官网：https://www.baidu.com。"),
        ["https://www.baidu.com"]
    );
    assert_eq!(urls("see https://a.b/c."), ["https://a.b/c"]);
    assert_eq!(urls("see https://a.b/c?!;:,"), ["https://a.b/c"]);
    assert_eq!(
        urls("x http://x.y/z?q=1&r=2#f, y"),
        ["http://x.y/z?q=1&r=2#f"]
    );
    assert_eq!(urls("“https://a.b/c”"), ["https://a.b/c"]);
    assert_eq!(urls("<https://a.b/c>"), ["https://a.b/c"]);
}

#[test]
fn urls_keep_balanced_brackets() {
    assert_eq!(urls("(https://a.b/c)"), ["https://a.b/c"]);
    assert_eq!(
        urls("(https://en.wikipedia.org/wiki/Rust_(language))"),
        ["https://en.wikipedia.org/wiki/Rust_(language)"]
    );
    assert_eq!(urls("[https://a.b/c]"), ["https://a.b/c"]);
}

#[test]
fn urls_need_a_known_scheme_on_a_boundary() {
    assert!(urls("xhttps://a.b ftp://a.b ssh://h mailto:a@b.c").is_empty());
    assert!(urls("https:// and https://.").is_empty());
    assert!(urls("9https://a.b _http://a.b").is_empty());
    assert_eq!(urls("x-https://a.b"), ["https://a.b"]);
    assert_eq!(urls("HTTPS://A.B/C"), ["HTTPS://A.B/C"]);
    assert_eq!(urls("file:///Users/me/a.txt"), ["file:///Users/me/a.txt"]);
}

#[test]
fn urls_take_non_ascii_letters_and_stop_at_cjk_punctuation() {
    assert_eq!(
        urls("https://zh.wikipedia.org/wiki/中文，后面"),
        ["https://zh.wikipedia.org/wiki/中文"]
    );
    assert_eq!(
        urls("详情：https://例子.测试/路径。"),
        ["https://例子.测试/路径"]
    );
}

#[test]
fn paths_need_a_start_boundary_and_a_listed_extension() {
    let long = "/private/tmp/claude-501/-Users-henrylo-Documents/e18/dusk.png";
    assert_eq!(paths(&format!("- PNG: {long}")), [long]);
    assert_eq!(paths("~/Desktop/a.PNG"), ["~/Desktop/a.PNG"]);
    assert_eq!(paths("截图：/tmp/a.png。"), ["/tmp/a.png"]);
    assert_eq!(paths("`/tmp/a.png`"), ["/tmp/a.png"]);
    assert_eq!(paths("(/tmp/a.png)"), ["/tmp/a.png"]);
    assert_eq!(paths("out=/tmp/r.html, done"), ["/tmp/r.html"]);
    for ext in OPEN_EXTENSIONS {
        assert_eq!(paths(&format!("/x/y.{ext}")).len(), 1, "{ext}");
    }
    assert!(paths("/tmp/a.txt /tmp/b /tmp/.png").is_empty());
    assert!(paths("a/b.png ./c.png x~/d.png").is_empty());
    assert!(paths("ratio 3/4.png").is_empty());
}

#[test]
fn paths_with_spaces_need_quotes_or_escapes() {
    assert!(paths("/Users/me/My Pictures/a.png").is_empty());
    assert_eq!(
        paths("\"/Users/me/Screen Shot 2026-10-27 at 9.00.00.png\""),
        ["/Users/me/Screen Shot 2026-10-27 at 9.00.00.png"]
    );
    assert_eq!(paths("'/tmp/a b.jpg'"), ["/tmp/a b.jpg"]);
    assert_eq!(
        paths("/Users/me/My\\ Pictures/a.png"),
        ["/Users/me/My\\ Pictures/a.png"]
    );
    assert_eq!(
        path_for_open("~/My\\ Pictures/a.png", Path::new("/Users/me")),
        Path::new("/Users/me/My Pictures/a.png")
    );
    assert_eq!(
        path_for_open("/tmp/a.png", Path::new("/Users/me")),
        Path::new("/tmp/a.png")
    );
}

#[test]
fn paths_inside_urls_are_not_found_again_and_remote_finds_none() {
    assert_eq!(
        found("https://a.b/x/y.png", true),
        [("https://a.b/x/y.png", LinkKind::Url)]
    );
    assert_eq!(
        found("see /tmp/a.png and https://a.b", false),
        [("https://a.b", LinkKind::Url)]
    );
}

#[test]
fn a_join_marker_is_crossed_only_by_unfinished_paths() {
    let j = JOIN;
    assert_eq!(
        paths(&format!("/tmp/e18{j}sk.png")),
        [format!("/tmp/e18{j}sk.png")]
    );
    assert_eq!(paths(&format!("/tmp/a.png{j}b.png")), ["/tmp/a.png"]);
    assert_eq!(paths(&format!("/tmp/a.png,{j}b.png")), ["/tmp/a.png"]);
    assert!(paths(&format!("/tmp/e18{j}words here")).is_empty());
    assert_eq!(urls(&format!("https://a.b/c{j}d")), ["https://a.b/c"]);
}

// ---- 缓存，喂真的 kelp-vt 快照 ----

fn terminal(cols: u16, rows: u16) -> kelp_vt::Terminal {
    kelp_vt::Terminal::new(TermConfig {
        size: GridSize {
            cols,
            rows,
            cell_width_px: 8,
            cell_height_px: 16,
        },
        scrollback_bytes: 1 << 20,
        palette: Palette::xterm(),
        identity: Identity {
            name: "Kelp".into(),
            version: "0".into(),
        },
        clipboard: ClipboardPolicy::default(),
        sync_timeout: Duration::from_millis(150),
    })
}

struct Screen {
    term: kelp_vt::Terminal,
    snap: RenderSnapshot,
    cache: LinkCache,
}

impl Screen {
    fn new(cols: u16, rows: u16) -> Self {
        Self {
            term: terminal(cols, rows),
            snap: RenderSnapshot::default(),
            cache: LinkCache::default(),
        }
    }

    fn feed(&mut self, bytes: &str) -> bool {
        self.term.advance(bytes.as_bytes(), Instant::now());
        self.term.snapshot(&mut self.snap);
        let changed = self.cache.update(&self.snap, true);
        self.snap.damage.clear();
        changed
    }

    fn links(&self) -> Vec<Link> {
        links_of(&self.cache, &self.snap)
    }
}

/// (文字, 种类, 每段的 (行, 首列, 末列))，按第一段的位置排。
type Link = (String, LinkKind, Vec<(u16, u16, u16)>);

fn links_of(cache: &LinkCache, snap: &RenderSnapshot) -> Vec<Link> {
    let mut ids: Vec<u32> = Vec::new();
    for s in cache.spans() {
        if !ids.contains(&s.id) {
            ids.push(s.id);
        }
    }
    ids.iter()
        .map(|&id| {
            let pieces: Vec<_> = cache.spans().filter(|s| s.id == id).collect();
            (
                cache.text(snap, id).unwrap(),
                pieces[0].kind,
                pieces
                    .iter()
                    .map(|s| (s.row, s.start_col, s.end_col))
                    .collect(),
            )
        })
        .collect()
}

#[test]
fn soft_wrapped_urls_are_one_link_in_pieces() {
    let mut s = Screen::new(20, 5);
    s.feed("go https://example.com/abcdefghijklmnop end");
    assert_eq!(
        s.links(),
        [(
            "https://example.com/abcdefghijklmnop".to_owned(),
            LinkKind::Url,
            vec![(0, 3, 19), (1, 0, 18)]
        )]
    );
}

#[test]
fn wide_cells_end_a_piece_on_their_second_column() {
    let mut s = Screen::new(40, 2);
    s.feed("https://a.b/中文 x");
    assert_eq!(
        s.links(),
        [(
            "https://a.b/中文".to_owned(),
            LinkKind::Url,
            vec![(0, 0, 15)]
        )]
    );
}

#[test]
fn a_hard_wrapped_path_like_the_agent_list_item_is_joined() {
    // 和用户截图里的形状一样：列表项里的路径写到框的右边，下一行空两格接着写。
    let mut s = Screen::new(60, 6);
    s.feed("- PNG: /private/tmp/claude-501/-Users-henrylo-Documents/e18\r\n  sk.png\r\n");
    assert_eq!(
        s.links(),
        [(
            "/private/tmp/claude-501/-Users-henrylo-Documents/e18sk.png".to_owned(),
            LinkKind::Path,
            vec![(0, 7, 58), (1, 2, 7)]
        )]
    );
}

#[test]
fn hard_wraps_are_not_joined_otherwise() {
    let mut s = Screen::new(40, 10);
    // 下一行开头没有空格；接起来不以扩展名结尾；上一行已经是完整的路径；网址。
    s.feed("/tmp/e18\r\nsk.png\r\n/tmp/x\r\n  more words\r\n/tmp/a.png\r\n  b.png\r\nhttps://a.b/c\r\n  d\r\n");
    let texts: Vec<_> = s.links().into_iter().map(|(t, ..)| t).collect();
    assert_eq!(texts, ["/tmp/a.png", "https://a.b/c"]);
}

#[test]
fn osc8_cells_stop_detection() {
    let mut s = Screen::new(60, 3);
    s.feed("\x1b]8;;https://osc.example/\x1b\\https://shown.example/\x1b]8;;\x1b\\ /tmp/a.png");
    let texts: Vec<_> = s.links().into_iter().map(|(t, ..)| t).collect();
    assert_eq!(texts, ["/tmp/a.png"]);
}

#[test]
fn remote_sessions_find_no_paths() {
    let mut s = Screen::new(40, 3);
    s.term.advance(b"/tmp/a.png https://a.b", Instant::now());
    s.term.snapshot(&mut s.snap);
    s.cache.update(&s.snap, false);
    let texts: Vec<_> = s.links().into_iter().map(|(t, ..)| t).collect();
    assert_eq!(texts, ["https://a.b"]);
    // 换回本地，整份重算。
    assert!(s.cache.update(&s.snap, true));
    assert_eq!(s.links().len(), 2);
}

#[test]
fn nothing_is_scanned_without_damage() {
    let mut s = Screen::new(40, 5);
    s.feed("https://a.b\r\nline two");
    assert!(s.cache.rows_scanned() > 0);
    // 只是光标闪烁、悬停变了：快照没有 damage。
    s.term.snapshot(&mut s.snap);
    assert!(!s.cache.update(&s.snap, true));
    assert_eq!(s.cache.rows_scanned(), 0);
    // 改一行只重算那一组。
    s.feed("\x1b[5;1Hx");
    assert_eq!(s.cache.rows_scanned(), 1);
}

#[test]
fn a_link_keeps_its_id_while_other_rows_of_its_group_change() {
    let mut s = Screen::new(20, 4);
    s.feed("https://a.b/c pad pad pad pad");
    let id = s.cache.at(ViewPoint { row: 0, col: 2 }).unwrap().id;
    // 改的是同一条逻辑行（软换行）的第二行。
    s.feed("\x1b[2;5HZZ");
    assert_eq!(s.cache.at(ViewPoint { row: 0, col: 2 }).unwrap().id, id);
}

#[test]
fn a_link_keeps_its_id_across_full_rewrites_while_viewing_history() {
    let mut s = Screen::new(30, 4);
    s.feed("https://a.b/c\r\n1\r\n2\r\n3\r\n4\r\n5");
    s.term.scroll_viewport(ViewportScroll::Lines(2));
    s.feed("");
    let at = ViewPoint { row: 0, col: 2 };
    let id = s.cache.at(at).unwrap().id;
    // 回看历史时视口钉在原来的行上，新的输出不改看得见的内容，kelp-vt 照样报 full。
    s.term.advance(b"\r\n6", Instant::now());
    s.term.snapshot(&mut s.snap);
    assert!(s.snap.damage.full);
    assert!(!s.cache.update(&s.snap, true));
    s.snap.damage.clear();
    assert_eq!(s.cache.at(at).unwrap().id, id);
}

#[test]
fn same_place_different_text_is_a_new_link() {
    let mut s = Screen::new(30, 3);
    s.feed("https://a.b/c");
    let at = ViewPoint { row: 0, col: 2 };
    let id = s.cache.at(at).unwrap().id;
    s.feed("\x1b[1;13Hd");
    assert_ne!(s.cache.at(at).unwrap().id, id);
}

#[test]
fn link_at_carries_the_text_and_debug_hides_it() {
    let mut s = Screen::new(20, 3);
    s.feed("go https://example.com/abcdefghijklmnop");
    let link = s
        .cache
        .link_at(&s.snap, ViewPoint { row: 1, col: 3 })
        .unwrap();
    assert_eq!(&*link.target, "https://example.com/abcdefghijklmnop");
    assert_eq!(link.kind, LinkKind::Url);
    let debug = format!("{link:?}");
    assert!(!debug.contains("example"), "{debug}");
    assert!(debug.contains("target_bytes: 36"), "{debug}");
    assert!(
        s.cache
            .link_at(&s.snap, ViewPoint { row: 0, col: 0 })
            .is_none()
    );
}

#[test]
fn scrolling_out_the_start_of_a_link_drops_it() {
    let mut s = Screen::new(20, 3);
    s.feed("x\r\nhttps://example.com/abcdefghijklmnop");
    assert_eq!(s.links().len(), 1);
    // 上滚两行：网址的第一行移出视口，剩下那截没有开头。
    s.feed("\r\n\r\n");
    assert!(s.links().is_empty());
}

fn assert_matches_full_rescan(s: &Screen) {
    let mut full = LinkCache::default();
    let mut snap = s.snap.clone();
    snap.damage.mark_full();
    full.update(&snap, true);
    assert_eq!(s.links(), links_of(&full, &s.snap));
}

#[test]
fn breaking_a_hard_join_from_either_row_drops_the_whole_path() {
    let path = "/tmp/claude/e18\r\n  sk.png";
    // 下一行不再空两格：上一行那截也要去掉。
    let mut s = Screen::new(40, 4);
    s.feed(path);
    assert_eq!(s.links().len(), 1);
    s.feed("\x1b[2;1H\x1b[2Ksk.png");
    assert!(s.links().is_empty());
    assert_matches_full_rescan(&s);
    // 上一行清掉：下一行那截也要去掉。
    let mut s = Screen::new(40, 4);
    s.feed(path);
    s.feed("\x1b[1;1H\x1b[2K");
    assert!(s.links().is_empty());
    assert_matches_full_rescan(&s);
    // 先上滚一行再断开：记下的"接着"要跟着转。路径离底部隔两行，新露出的那行扩不到它。
    let mut s = Screen::new(40, 6);
    s.feed("a\r\nb\r\n");
    s.feed(path);
    s.feed("\r\nc\r\nd");
    s.feed("\r\n");
    assert_eq!(s.links()[0].2, [(1, 0, 14), (2, 2, 7)]);
    s.feed("\x1b[3;1H\x1b[2Ksk.png");
    assert!(s.links().is_empty());
    assert_matches_full_rescan(&s);
}

#[test]
fn scrolling_down_out_the_tail_of_a_link_rescans_its_last_row() {
    // 网址的第一行写满 20 列，末尾是点，下一行接着写。内容下移一行，下一行移出视口，剩下的那截要
    // 把点修掉。快照的约定允许下移（scroll_up < 0），kelp-vt 现在不报，这里手动转快照。
    let mut s = Screen::new(20, 3);
    s.feed("x\r\nhttps://abcdefghijk.com/x");
    assert_eq!(s.links()[0].2, [(1, 0, 19), (2, 0, 4)]);
    s.snap.scroll_rows(-1);
    s.snap.rows[0].reset(20);
    assert_eq!(s.snap.damage.scroll_up, -1);
    s.cache.update(&s.snap, true);
    s.snap.damage.clear();
    assert_eq!(
        s.links(),
        [(
            "https://abcdefghijk".to_owned(),
            LinkKind::Url,
            vec![(2, 0, 18)]
        )]
    );
    assert_matches_full_rescan(&s);
}

#[test]
fn update_reports_moved_and_vanished_links() {
    // 滚动把链接挪了一行，没有一行要重算它，也算变了。
    let mut s = Screen::new(30, 3);
    s.feed("x\r\nhttps://a.b\r\nc");
    assert!(s.feed("\r\n"));
    assert_eq!(
        s.cache.at(ViewPoint { row: 0, col: 0 }).unwrap().kind,
        LinkKind::Url
    );
    // 换成远端会话，路径整份没了。
    let mut s = Screen::new(30, 3);
    s.feed("/tmp/a.png");
    assert!(s.cache.update(&s.snap, false));
    assert!(s.links().is_empty());
}

/// 同一串输出，一种每次按 damage 增量更新，一种每次都整份重算，两份必须一样。
#[test]
fn incremental_updates_match_a_full_rescan() {
    let mut s = Screen::new(50, 8);
    let mut seed = 0x2545_F491_4F6C_DD1Du64;
    let mut rand = |n: u64| {
        seed ^= seed << 13;
        seed ^= seed >> 7;
        seed ^= seed << 17;
        seed % n
    };
    let pieces = [
        "see https://api.example.com/v1/items?page=2 ok",
        "官网：https://www.baidu.com。",
        "- PNG: /private/tmp/claude-501/-Users-henrylo/e18",
        "  sk.png",
        "\"/Users/me/Screen Shot 1.png\"",
        "https://example.com/aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa",
        "plain words only",
        "(/tmp/a.png) and ~/b.jpg.",
    ];
    for step in 0..400 {
        let mut out = String::new();
        match rand(6) {
            0 => out.push_str(&format!("\x1b[{};{}H", rand(8) + 1, rand(50) + 1)),
            1 => out.push_str("\r\n"),
            2 => out.push_str("\x1b[2K"),
            _ => {}
        }
        out.push_str(pieces[rand(pieces.len() as u64) as usize]);
        s.feed(&out);
        let mut full = LinkCache::default();
        let mut snap = s.snap.clone();
        snap.damage.mark_full();
        full.update(&snap, true);
        assert_eq!(s.links(), links_of(&full, &s.snap), "step {step}");
    }
}
