use std::path::Path;
use std::time::{Duration, Instant};

use sotty_core::{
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
    assert!(paths("/tmp/a.rs /tmp/b /tmp/.png").is_empty());
    assert_eq!(paths("a/b.png ./c.png x~/d.png"), ["a/b.png", "./c.png"]);
    assert!(paths("ratio 3/4.png").is_empty());
}

/// 相对路径（§9.5）：`./`、`../` 开头的，中间带 `/` 的。开头前面的字符和绝对路径一样要在边界上。
#[test]
fn relative_paths_need_a_slash_and_a_boundary() {
    assert_eq!(
        paths("wrote ./out.png and ../notes.md, see docs/shot.png."),
        ["./out.png", "../notes.md", "docs/shot.png"]
    );
    assert_eq!(paths("(.cache/a.png)"), [".cache/a.png"]);
    assert_eq!(paths("--out=build/r.html"), ["build/r.html"]);
    assert_eq!(paths("\"docs/my shot.png\""), ["docs/my shot.png"]);
    assert_eq!(paths("'My Docs/a.png'"), ["My Docs/a.png"]);
    assert_eq!(paths("截图：out/a.png。"), ["out/a.png"]);
    assert_eq!(paths("v1.2/a.png _x/a.png"), ["v1.2/a.png", "_x/a.png"]);
    assert_eq!(paths("café/menu.png ~a/b.png"), ["café/menu.png"]);
    // 光名字不认（Q2）
    assert!(paths("README.md package.json shot.png ./").is_empty());
    // 第一段全是数字的（比例、日期）
    assert!(paths("ratio 3/4.png on 10/27.log").is_empty());
    // 带 `~`、`:` 的，`-` 开头的，不在边界上的
    assert!(paths("x~/d.png host:dir/a.png foo.bar:x/a.png user@host:x/a.png").is_empty());
    assert_eq!(paths("-d/a.png x-d/a.png"), ["x-d/a.png"]);
    assert_eq!(paths("my-dir/a.png"), ["my-dir/a.png"]);
    // 带能当路径开头前面的字符的：认后面的绝对路径
    assert_eq!(
        paths("f(/tmp/a.png) k=/tmp/b.png"),
        ["/tmp/a.png", "/tmp/b.png"]
    );
    assert_eq!(
        paths("x(/tmp/a.png y[/tmp/b.png z{/tmp/c.png"),
        ["/tmp/a.png", "/tmp/b.png", "/tmp/c.png"]
    );
    // 不带引号、目录名带空格的绝对路径：空格后面那段不当相对路径
    assert!(paths("/Users/me/Library/Application Support/x/a.json").is_empty());
    // 代价：前一个词是没认出来的绝对路径时，后面的相对路径也不认
    assert!(paths("cp /tmp/build docs/a.png").is_empty());
    assert_eq!(paths("cp /tmp/build  docs/a.png"), ["docs/a.png"]);
    // `\ ` 在第一个 `/` 前面
    assert_eq!(paths("open My\\ Docs/a.png"), ["My\\ Docs/a.png"]);
    assert_eq!(
        paths("cp /tmp/a.png docs/a.png"),
        ["/tmp/a.png", "docs/a.png"]
    );
    // 网址里的不另认
    assert_eq!(
        found("https://example.com/docs/a.png", true),
        [("https://example.com/docs/a.png", LinkKind::Url)]
    );
    assert_eq!(
        found(
            "https://a.b/x.png /tmp/c.png https://d.e/f/g.png docs/h.png",
            true
        ),
        [
            ("https://a.b/x.png", LinkKind::Url),
            ("/tmp/c.png", LinkKind::Path),
            ("https://d.e/f/g.png", LinkKind::Url),
            ("docs/h.png", LinkKind::Path),
        ]
    );
    // 网址里 `=`、`(` 后面像路径的也不另认
    assert_eq!(
        found("https://a.b/?next=/tmp/x.png&f=(docs/y.png)", true),
        [("https://a.b/?next=/tmp/x.png&f=(docs/y.png)", LinkKind::Url)]
    );
}

/// 只有相对路径要接目录：`/`、`~/` 开头的和网址不算。
#[test]
fn only_relative_paths_need_a_base() {
    let link = |kind, target: &str| DetectedLink {
        id: 1,
        kind,
        target: target.into(),
        base: None,
    };
    assert!(link(LinkKind::Path, "docs/a.png").is_relative());
    assert!(link(LinkKind::Path, "./a.png:3").is_relative());
    assert!(!link(LinkKind::Path, "/tmp/a.png").is_relative());
    assert!(!link(LinkKind::Path, "~/a.png").is_relative());
    assert!(!link(LinkKind::Url, "https://a.b/c.png").is_relative());
}

/// 行号（§9.4）：`:行`、`:行:列` 算在链接里，grep -n 的正文不算；打开时去掉。
#[test]
fn line_numbers_after_a_path() {
    assert_eq!(
        paths("src/a.md:12 /tmp/b.log:3:7 ./c.txt:9: done"),
        ["src/a.md:12", "/tmp/b.log:3:7", "./c.txt:9"]
    );
    assert_eq!(paths("notes/a.md:12:TODO fix"), ["notes/a.md:12"]);
    assert_eq!(paths("logs/a.log:4:5:正文"), ["logs/a.log:4:5"]);
    assert_eq!(paths("~/a.md:1"), ["~/a.md:1"]);
    // 冒号后面不是数字的不算行号，整段也就不是路径
    assert_eq!(paths("docs/a.md:x /tmp/a.png:"), ["/tmp/a.png"]);
    // 第一个前面是扩展名、后面是数字的冒号才算
    assert_eq!(paths("a/b.md:12:c.md:3"), ["a/b.md:12"]);
    assert_eq!(paths("/x:1/a.md:3"), ["/x:1/a.md:3"]);
    assert_eq!(without_line("src/a.md:12"), "src/a.md");
    assert_eq!(without_line("src/a.md:12:3"), "src/a.md");
    assert_eq!(without_line("src/a.md"), "src/a.md");
    assert_eq!(without_line("src/a.md:x"), "src/a.md:x");
    assert_eq!(without_line("/x/a:1.png"), "/x/a:1.png");
    assert_eq!(without_line("/x/a.md:1.png"), "/x/a.md:1.png");
}

/// 10-27 加的音视频、纯文本和数据（§8 P1），大小写不论。
#[test]
fn media_text_and_data_types_are_listed() {
    for ext in [
        "mp4", "mov", "m4v", "mp3", "m4a", "wav", "md", "txt", "log", "csv", "json", "TXT",
    ] {
        assert_eq!(
            paths(&format!("see /x/y.{ext}")),
            [format!("/x/y.{ext}")],
            "{ext}"
        );
    }
}

/// 默认 app 打开就会运行代码、安装东西、导入数据，或者跳到任意网址的类型，不认。
#[test]
fn types_that_run_or_install_are_not_listed() {
    for ext in [
        "app",
        "command",
        "tool",
        "sh",
        "zsh",
        "py",
        "rb",
        "pl",
        "js",
        "jar",
        "scpt",
        "applescript",
        "workflow",
        "shortcut",
        "terminal",
        "pkg",
        "mpkg",
        "dmg",
        "webloc",
        "inetloc",
        "fileloc",
        "url",
        "mobileconfig",
        "ics",
        "vcf",
        "docm",
        "xlsm",
    ] {
        assert!(!has_open_extension(&format!("/x/y.{ext}")), "{ext}");
    }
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
    let home = Some(Path::new("/Users/me"));
    assert_eq!(
        path_for_open("~/My\\ Pictures/a.png", home, None).unwrap(),
        Path::new("/Users/me/My Pictures/a.png")
    );
    assert_eq!(
        path_for_open("/tmp/a.png", home, None).unwrap(),
        Path::new("/tmp/a.png")
    );
}

/// 打开时：行号去掉，相对路径接到 base 上，缺了 home、base 的打不开。
#[test]
fn path_for_open_strips_lines_and_joins_relative_paths() {
    let home = Some(Path::new("/Users/me"));
    let base = Some(Path::new("/w/p"));
    let open = |t| path_for_open(t, home, base);
    assert_eq!(open("./a\\ b.png:3").unwrap(), Path::new("/w/p/./a b.png"));
    assert_eq!(open("../n.md").unwrap(), Path::new("/w/p/../n.md"));
    assert_eq!(open("docs/a.md:12:3").unwrap(), Path::new("/w/p/docs/a.md"));
    assert_eq!(open("~/a.md:1").unwrap(), Path::new("/Users/me/a.md"));
    assert_eq!(open("/t/a.md:1").unwrap(), Path::new("/t/a.md"));
    assert_eq!(path_for_open("docs/a.md", home, None), None);
    assert_eq!(path_for_open("~/a.md", None, base), None);
    assert_eq!(
        path_for_open("/t/a.md", None, None).unwrap(),
        Path::new("/t/a.md")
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
    // 相对路径的第一个词还没有 `/` 就碰到硬换行
    assert_eq!(
        paths(&format!("see docs{j}/a.png")),
        [format!("docs{j}/a.png")]
    );
    assert_eq!(urls(&format!("https://a.b/c{j}d")), ["https://a.b/c"]);
}

#[test]
fn byte_classes_match_the_char_rules() {
    for x in 0u8..0x80 {
        let c = char::from(x);
        let class = BYTES[usize::from(x)];
        let start = c.is_ascii_alphanumeric() || matches!(c, '/' | '~' | '_' | '.');
        assert_eq!(class & START != 0, start, "{x:#x}");
        assert_eq!(class & BAIL != 0, matches!(c, '/' | '\\' | JOIN), "{x:#x}");
        assert_eq!(class & STOP != 0, is_stop(c) && c != JOIN, "{x:#x}");
        assert_eq!(class & WIDE, 0, "{x:#x}");
    }
    assert!((0x80..=0xff).all(|x| BYTES[x] == WIDE));
}

// ---- 缓存，喂真的 sotty-vt 快照 ----

fn terminal(cols: u16, rows: u16) -> sotty_vt::Terminal {
    sotty_vt::Terminal::new(TermConfig {
        size: GridSize {
            cols,
            rows,
            cell_width_px: 8,
            cell_height_px: 16,
        },
        scrollback_bytes: 1 << 20,
        palette: Palette::xterm(),
        identity: Identity {
            name: "Sotty".into(),
            version: "0".into(),
        },
        clipboard: ClipboardPolicy::default(),
        sync_timeout: Duration::from_millis(150),
    })
}

struct Screen {
    term: sotty_vt::Terminal,
    snap: RenderSnapshot,
    below: BelowViewport,
    cache: LinkCache,
}

impl Screen {
    fn new(cols: u16, rows: u16) -> Self {
        Self {
            term: terminal(cols, rows),
            snap: RenderSnapshot::default(),
            below: BelowViewport::default(),
            cache: LinkCache::default(),
        }
    }

    /// 和 Pane 一样：取快照、紧接着拷视口下面的行，再认
    fn feed(&mut self, bytes: &str) -> bool {
        self.term.advance(bytes.as_bytes(), Instant::now());
        self.term.snapshot(&mut self.snap);
        self.below.refresh(&self.term, &self.snap);
        let changed = self.cache.update(&self.snap, self.below.rows(), true);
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
    s.cache.update(&s.snap, &[], false);
    let texts: Vec<_> = s.links().into_iter().map(|(t, ..)| t).collect();
    assert_eq!(texts, ["https://a.b"]);
    // 换回本地，整份重算。
    assert!(s.cache.update(&s.snap, &[], true));
    assert_eq!(s.links().len(), 2);
}

#[test]
fn nothing_is_scanned_without_damage() {
    let mut s = Screen::new(40, 5);
    s.feed("https://a.b\r\nline two");
    assert!(s.cache.rows_scanned() > 0);
    // 只是光标闪烁、悬停变了：快照没有 damage。
    s.term.snapshot(&mut s.snap);
    assert!(!s.cache.update(&s.snap, &[], true));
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
    // 回看历史时视口钉在原来的行上，新的输出不改看得见的内容，sotty-vt 照样报 full。
    s.term.advance(b"\r\n6", Instant::now());
    s.term.snapshot(&mut s.snap);
    assert!(s.snap.damage.full);
    assert!(!s.cache.update(&s.snap, &[], true));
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
    full.update(&snap, s.below.rows(), true);
    assert_eq!(s.links(), links_of(&full, &s.snap));
    // 视口下面那几段也一样（id 两边各编各的，不比）
    let below = |c: &LinkCache| -> Vec<_> {
        c.below_spans
            .iter()
            .map(|l| (l.row, l.start_col, l.end_col, l.kind, l.hash))
            .collect()
    };
    assert_eq!(below(&s.cache), below(&full));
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
    // 把点修掉。快照的约定允许下移（scroll_up < 0），sotty-vt 现在不报，这里手动转快照。
    let mut s = Screen::new(20, 3);
    s.feed("x\r\nhttps://abcdefghijk.com/x");
    assert_eq!(s.links()[0].2, [(1, 0, 19), (2, 0, 4)]);
    s.snap.scroll_rows(-1);
    s.snap.rows[0].reset(20);
    assert_eq!(s.snap.damage.scroll_up, -1);
    s.cache.update(&s.snap, &[], true);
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
    assert!(s.cache.update(&s.snap, &[], false));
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
        full.update(&snap, s.below.rows(), true);
        assert_eq!(s.links(), links_of(&full, &s.snap), "step {step}");
    }
}

/// 回看历史时视口最后一行是折开的路径的前半截，扩展名在视口下面：拷来的行补上以后照样认出来，
/// 只在视口里的那一段染色，打开用完整的路径。link 后面再写 `after` 行，视口往回 `after + 1` 行
fn history_with_a_cut_link(link: &str, after: usize) -> Screen {
    let mut s = Screen::new(40, 4);
    let mut out = String::new();
    for i in 0..20 {
        out.push_str(&format!("l{i}\r\n"));
    }
    // link 折成两行：视口往回 after + 1 行时，最后一行是 link 的第一行
    out.push_str(link);
    for i in 0..after {
        out.push_str(&format!("\r\nt{i}"));
    }
    s.feed(&out);
    s.term
        .scroll_viewport(ViewportScroll::Lines(after as i32 + 1));
    s.feed("");
    s
}

#[test]
fn a_path_cut_by_the_bottom_edge_is_completed_from_below() {
    let path = "/private/tmp/claude-501/run/screenshots/e18sk.png";
    let s = history_with_a_cut_link(path, 6);
    assert!(!s.below.rows().is_empty());
    // 文字是完整的，段只有视口里那一行
    assert_eq!(
        s.links(),
        [(path.to_owned(), LinkKind::Path, vec![(3, 0, 39)])]
    );
    let link = s
        .cache
        .link_at(&s.snap, ViewPoint { row: 3, col: 5 })
        .unwrap();
    assert_eq!(&*link.target, path);
    // 不补的话认不出来
    let mut bare = LinkCache::default();
    bare.update(&s.snap, &[], true);
    assert_eq!(bare.spans().count(), 0);
    assert_matches_full_rescan(&s);
}

#[test]
fn a_url_cut_by_the_bottom_edge_opens_in_full() {
    let url = "https://example.com/aaaaaaaaaa/bbbbbbbbbb/cccccccccc";
    let mut s = history_with_a_cut_link(url, 6);
    let link = s
        .cache
        .link_at(&s.snap, ViewPoint { row: 3, col: 5 })
        .unwrap();
    assert_eq!(&*link.target, url);
    assert_eq!(s.cache.spans().count(), 1, "视口下面那段不交给渲染端");
    // 整份重算：id 不变，也不算变了
    let id = link.id;
    let mut snap = s.snap.clone();
    snap.damage.mark_full();
    assert!(!s.cache.update(&snap, s.below.rows(), true));
    let again = s
        .cache
        .link_at(&s.snap, ViewPoint { row: 3, col: 5 })
        .unwrap();
    assert_eq!((again.id, &*again.target), (id, url));
    // 回到底部：下面没有行了
    s.term.scroll_viewport(ViewportScroll::Bottom);
    s.feed("");
    assert!(s.below.rows().is_empty());
}

/// 视口没动、要拷的行都在历史里：沿用上次拷的，不再拷。拿另一个内容不同、视口位置一样的终端来
/// 刷新，沿用的话拿到的还是原来的行。要拷的行伸进了屏幕（还会变）时每次都拷。
/// 40 列要拷 2048 / 40 + 1 = 52 行
#[test]
fn rows_below_are_copied_again_only_when_they_can_change() {
    let a = "/private/tmp/claude-501/run/screenshots/e18sk.png";
    let b = "/private/tmp/claude-501/run/screenshots/zzzzz.png";
    // 往回 52 行：要拷的 52 行正好都在历史里
    let (s, other) = (
        history_with_a_cut_link(a, 51),
        history_with_a_cut_link(b, 51),
    );
    let mut below = BelowViewport::default();
    below.refresh(&s.term, &s.snap);
    let first = below.rows().to_vec();
    assert_eq!(first.len(), 52);
    below.refresh(&other.term, &other.snap);
    assert_eq!(below.rows(), first.as_slice(), "视口没动，沿用");
    let mut moved = other.snap.clone();
    moved.viewport.top += 1;
    below.refresh(&other.term, &moved);
    assert_ne!(below.rows(), first.as_slice(), "视口动了，重新拷");

    let (s, other) = (history_with_a_cut_link(a, 6), history_with_a_cut_link(b, 6));
    below.refresh(&s.term, &s.snap);
    let first = below.rows().to_vec();
    below.refresh(&other.term, &other.snap);
    assert_ne!(below.rows(), first.as_slice(), "伸进了屏幕，重新拷");
}

/// 快照没有 damage、只有视口下面的行变了（屏幕上接着的那截被改写）：最后一组照样重算
#[test]
fn a_change_below_the_viewport_alone_rescans_the_last_group() {
    let mut s = history_with_a_cut_link("/private/tmp/claude-501/run/screenshots/e18sk.png", 6);
    let other = history_with_a_cut_link("/private/tmp/claude-501/run/screenshots/zzzzz.png", 6);
    assert!(s.snap.damage.is_empty());
    assert!(s.cache.update(&s.snap, other.below.rows(), true));
    assert_eq!(
        s.links(),
        [(
            "/private/tmp/claude-501/run/screenshots/zzzzz.png".to_owned(),
            LinkKind::Path,
            vec![(3, 0, 39)]
        )]
    );
    assert!(
        !s.cache.update(&s.snap, other.below.rows(), true),
        "没变就不算"
    );
}

/// 和被切开的链接同一组、整个在视口下面的链接：看不见，不认
#[test]
fn links_wholly_below_the_viewport_are_dropped() {
    let url = "https://example.com/aaaaaaaaaa/bbbbbbbbbb/cccccccccc";
    let s = history_with_a_cut_link(&format!("{url} https://example.org/z"), 6);
    assert_eq!(
        s.links(),
        [(url.to_owned(), LinkKind::Url, vec![(3, 0, 39)])]
    );
    assert_eq!(s.cache.below_spans.len(), 1);
    assert_matches_full_rescan(&s);
}

/// 行数变了（改了窗口大小），旧的链接一个不剩：也算变了
#[test]
fn losing_every_link_to_a_row_count_change_is_a_change() {
    let mut s = Screen::new(30, 3);
    s.feed("https://a.b");
    let mut snap = s.snap.clone();
    snap.rows.truncate(2);
    snap.rows[0].reset(30);
    snap.damage.mark_full();
    assert!(s.cache.update(&snap, &[], true));
    assert_eq!(s.cache.spans().count(), 0);
}

/// 视口在底部、最后一行没字：不拷视口下面的行
#[test]
fn rows_below_are_not_copied_at_the_bottom_or_after_a_blank_row() {
    let mut s = Screen::new(40, 4);
    let mut out = String::new();
    for i in 0..60 {
        out.push_str(&format!("l{i}\r\n"));
    }
    s.feed(&out);
    // 在底部：最后一行是空的光标行，换成有字的也不拷
    s.snap.rows[3].cells[0].ch = 'x';
    let mut below = BelowViewport::default();
    below.refresh(&s.term, &s.snap);
    assert_eq!((below.rows().len(), below.key), (0, None));
    // 回看历史、最后一行是空行（l30 后面那段由 \r\n 隔开，每行都有字，所以造一个空行）
    s.feed("\r\n\r\n");
    for i in 0..10 {
        s.feed(&format!("m{i}\r\n"));
    }
    s.term.scroll_viewport(ViewportScroll::Lines(11));
    s.feed("");
    assert!(s.snap.rows[3].cells.iter().all(blank), "最后一行是空行");
    below.refresh(&s.term, &s.snap);
    assert_eq!((below.rows().len(), below.key), (0, None));
}

/// 内容下移，视口最后一行那截被切开的链接移出了视口：视口下面那几段也要跟着清掉（快照的约定允许
/// 下移，sotty-vt 现在不报，这里手动转快照）
#[test]
fn scrolling_down_drops_the_pieces_below_the_viewport() {
    let mut s = history_with_a_cut_link("/private/tmp/claude-501/run/screenshots/e18sk.png", 6);
    assert_eq!(s.cache.below_spans.len(), 1);
    s.snap.scroll_rows(-1);
    s.snap.rows[0].reset(40);
    s.cache.update(&s.snap, s.below.rows(), true);
    s.snap.damage.clear();
    assert!(s.links().is_empty());
    assert_matches_full_rescan(&s);
}
