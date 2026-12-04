//! 交接格式（`sotty_vt::handoff`）：固定样本和坏数据。
//!
//! `tests/data/handoff-v<N>.bin` 是 [`sample`] 在格式版本 N 下导出的字节。格式一变（包括压缩页的编码），
//! 当前版本的样本就对不上，这条测试挂：这时把 `VERSION` 加一，设 `SOTTY_VT_BLESS_HANDOFF=1` 只跑
//! `export_matches_the_fixture` 写出新版本的样本（别的测试同时在读它），旧版本的样本留着，`OLDEST` 到
//! `VERSION` 之间每个版本都要读得进来。

use std::alloc::{GlobalAlloc, Layout, System};
use std::cell::Cell;
use std::io::Cursor;
use std::path::PathBuf;
use std::time::{Duration, Instant};

use sotty_core::{GridSize, Identity, Palette, TermConfig, TerminalCore};
use sotty_vt::Terminal;
use sotty_vt::handoff::{ImportError, OLDEST, VERSION};

/// 记本线程在 [`largest_allocation`] 期间单次分配的最大字节数。超过 1 GiB 的分配直接拒绝（返回 null，
/// 进程中止），不让坏数据的测试真的去要几十 GiB。
struct Largest;

thread_local! {
    static WATCHING: Cell<bool> = const { Cell::new(false) };
    static LARGEST: Cell<usize> = const { Cell::new(0) };
}

const REFUSE: usize = 1 << 30;

fn watched(size: usize) -> bool {
    // try_with：线程退出时 TLS 已经销毁，分配器仍可能被调用。
    let on = WATCHING.try_with(Cell::get).unwrap_or(false);
    if on {
        let _ = LARGEST.try_with(|l| l.set(l.get().max(size)));
    }
    on && size > REFUSE
}

// SAFETY: 只在 System 的分配前后记数；拒绝时返回 null，是 GlobalAlloc 允许的失败。
unsafe impl GlobalAlloc for Largest {
    unsafe fn alloc(&self, layout: Layout) -> *mut u8 {
        if watched(layout.size()) {
            return std::ptr::null_mut();
        }
        // SAFETY: 原样转给 System。
        unsafe { System.alloc(layout) }
    }

    unsafe fn alloc_zeroed(&self, layout: Layout) -> *mut u8 {
        if watched(layout.size()) {
            return std::ptr::null_mut();
        }
        // SAFETY: 原样转给 System。
        unsafe { System.alloc_zeroed(layout) }
    }

    unsafe fn dealloc(&self, ptr: *mut u8, layout: Layout) {
        // SAFETY: 原样转给 System。
        unsafe { System.dealloc(ptr, layout) }
    }

    unsafe fn realloc(&self, ptr: *mut u8, layout: Layout, new_size: usize) -> *mut u8 {
        if watched(new_size) {
            return std::ptr::null_mut();
        }
        // SAFETY: 原样转给 System。
        unsafe { System.realloc(ptr, layout, new_size) }
    }
}

#[global_allocator]
static ALLOC: Largest = Largest;

/// 跑 `f`，返回它期间本线程单次分配的最大字节数。
fn largest_allocation(f: impl FnOnce()) -> usize {
    LARGEST.with(|l| l.set(0));
    WATCHING.with(|w| w.set(true));
    f();
    WATCHING.with(|w| w.set(false));
    LARGEST.with(Cell::get)
}

fn config(cols: u16, rows: u16) -> TermConfig {
    TermConfig {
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
            version: "0.1.0".into(),
        },
        clipboard: Default::default(),
        sync_timeout: Duration::from_secs(3600),
    }
}

/// kitty 图片命令：`ESC _ G <control> ; <base64(payload)> ESC \`。
fn apc(control: &str, payload: &[u8]) -> String {
    const T: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
    let mut b64 = String::new();
    for c in payload.chunks(3) {
        let n = (c[0] as u32) << 16
            | (*c.get(1).unwrap_or(&0) as u32) << 8
            | *c.get(2).unwrap_or(&0) as u32;
        for i in 0..4 {
            b64.push(if i <= c.len() {
                T[(n >> (18 - 6 * i) & 63) as usize] as char
            } else {
                '='
            });
        }
    }
    format!("\x1b_G{control};{b64}\x1b\\")
}

/// 只有文件头的 PNG：内核只读宽高，解码在渲染端。
fn png_header(w: u32, h: u32) -> Vec<u8> {
    let mut v = b"\x89PNG\r\n\x1a\n\0\0\0\x0dIHDR".to_vec();
    v.extend_from_slice(&w.to_be_bytes());
    v.extend_from_slice(&h.to_be_bytes());
    v.extend_from_slice(&[8, 6, 0, 0, 0, 0, 0, 0, 0]);
    v
}

/// 图片：RGBA 直接摆放（带摆放 id、偏移、裁剪、z）、只有号码没摆放的 RGB、PNG、虚拟摆放加一行
/// Unicode placeholder。
fn images() -> String {
    format!(
        "{}{}{}{}{}\x1b[38;5;7m{ph}{ph}{ph}\x1b[m",
        apc("a=T,f=32,s=2,v=2,i=5,p=3,X=2,Y=1,z=-4,C=1", &[9; 16]),
        apc("a=t,f=24,s=1,v=1,I=9", &[1, 2, 3]),
        apc("a=T,f=100,i=6,c=2,r=1,C=1", &png_header(3, 1)),
        apc("a=t,f=32,s=1,v=1,i=7", &[4; 4]),
        apc("a=p,U=1,i=7,c=3,r=1", &[]),
        ph = '\u{10EEEE}',
    )
}

/// 尽量多地用到导出的字段：几页压着的历史、样式、宽字符、组合字符、超链接、标题和标题栈、cwd、
/// 改过的调色板、模式、tab stop、滚动区、保存的光标、字符集、提示符标记、进度、两个屏幕上的图片，
/// 主屏停在行尾等着换行，切到 alt 屏，最后留半条 CSI 在解析器里。
fn sample() -> Terminal {
    let mut t = Terminal::new(config(200, 10));
    t.set_compress_all(true);
    let now = Instant::now();
    let mut input = Vec::new();
    for i in 0..700 {
        input.extend_from_slice(format!("\x1b[38;5;{}mline {i}\x1b[m\r\n", i % 256).as_bytes());
    }
    input.extend_from_slice(
        "\x1b]2;sample\x07\x1b]1;icon\x07\x1b[22;0t\x1b]2;pushed\x07\
         \x1b]7;file://host/tmp/dir\x07\x1b]4;3;rgb:12/34/56\x07\x1b]10;rgb:aa/bb/cc\x07\
         \x1b[?2004h\x1b[?1h\x1b[3g\x1b[5G\x1bH\x1b[20G\x1bH\x1b[2;8r\x1b[4;6H\x1b7\
         \x1b(0qqq\x1b(B\x1b]133;A\x07$ \x1b]133;B\x07\x1b]9;4;1;42\x07\
         \x1b[1;3;4:3;58:2::1:2:3;38:2::200:100:50m宽字 e\u{301} \
         \x1b]8;id=x;https://example.com/a\x07link\x1b]8;;\x07\x1b[m\r\n"
            .as_bytes(),
    );
    input.extend_from_slice(images().as_bytes());
    input.extend_from_slice(b"\r\n");
    input.extend_from_slice(&[b'w'; 200]);
    input.extend_from_slice(b"\x1b[?1049halt screen\x1b[2;3H");
    input.extend_from_slice(apc("a=p,i=5,C=1", &[]).as_bytes());
    input.extend_from_slice(b"\x1b[3");
    t.advance(&input, now);
    t
}

fn export(t: &Terminal) -> Vec<u8> {
    let mut out = Vec::new();
    t.export_state(&mut out).unwrap();
    out
}

fn import(bytes: &[u8]) -> Result<Terminal, ImportError> {
    Terminal::import_state(&mut Cursor::new(bytes), config(80, 24))
}

fn fixture(version: u32) -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR")).join(format!("tests/data/handoff-v{version}.bin"))
}

/// 当前版本导出的字节和样本一样。
#[test]
fn export_matches_the_fixture() {
    let bytes = export(&sample());
    let path = fixture(VERSION);
    if std::env::var_os("SOTTY_VT_BLESS_HANDOFF").is_some() {
        std::fs::write(&path, &bytes).unwrap();
    }
    let Ok(saved) = std::fs::read(&path) else {
        panic!(
            "没有 {}：新版本的样本要设 SOTTY_VT_BLESS_HANDOFF=1 写出来",
            path.display()
        );
    };
    assert!(
        saved == bytes,
        "导出的字节和 {} 不一样：改了格式就把 VERSION 加一，写出新样本，旧样本留着",
        path.display()
    );
}

/// 还认的每个版本的样本都读得进来，读进来以后再导出，和现在导出的样本一样。
#[test]
fn every_readable_version_imports() {
    let want = export(&sample());
    for version in OLDEST..=VERSION {
        let saved = std::fs::read(fixture(version)).unwrap();
        let t = import(&saved).unwrap_or_else(|e| panic!("版本 {version}：{e}"));
        assert!(export(&t) == want, "版本 {version}：导入以后再导出不一样");
    }
}

/// 版本号在 magic 后面，u32 小端。
fn with_version(bytes: &[u8], version: u32) -> Vec<u8> {
    let mut b = bytes.to_vec();
    b[8..12].copy_from_slice(&version.to_le_bytes());
    b
}

#[test]
fn unknown_versions_are_refused() {
    let bytes = export(&sample());
    for v in [OLDEST - 1, VERSION + 1, u32::MAX] {
        assert!(
            matches!(import(&with_version(&bytes, v)), Err(ImportError::Version(got)) if got == v),
            "版本 {v}"
        );
    }
    let mut b = bytes.clone();
    b[0] = b'X';
    assert!(matches!(import(&b), Err(ImportError::Magic)));
    assert!(matches!(
        import(&[]),
        Err(ImportError::Io(_)) | Err(ImportError::Magic)
    ));
}

/// 小一点的终端：坏数据的测试每个字节都要试一遍。
fn small() -> Vec<u8> {
    let mut t = Terminal::new(config(20, 4));
    t.advance(
        format!(
            "\x1b]2;t\x07\x1b[1;31mab\x1b]8;;u\x07宽\x1b]8;;\x07\x1b[m\r\nc\r\nd\r\n{}{}{}\x1b[38;5;2m{ph}\x1b[m\r\nf\x1b]9;4;1;5\x07\x1b[",
            apc("a=T,f=32,s=1,v=1,i=1,p=1", &[1, 2, 3, 4]),
            apc("a=t,f=24,s=1,v=1,i=2,q=1", &[5, 6, 7]),
            apc("a=p,U=1,i=2,c=1,r=1,q=1", &[]),
            ph = '\u{10EEEE}',
        )
        .as_bytes(),
        Instant::now(),
    );
    export(&t)
}

/// 每个长度截断都返回 Err，不 panic。
#[test]
fn truncated_state_is_refused() {
    let bytes = small();
    for len in 0..bytes.len() {
        assert!(import(&bytes[..len]).is_err(), "截到 {len} 字节");
    }
    assert!(import(&bytes).is_ok());
}

/// 改掉 `bytes` 里从 `step` 开始每隔 `step` 个字节中的一个：可以读进来也可以 Err，不 panic，读进来的话
/// 终端能接着用。
fn flip_every(bytes: &[u8], step: usize) {
    for i in (12..bytes.len()).step_by(step) {
        for flip in [0x01, 0x80, 0xff] {
            let mut b = bytes.to_vec();
            b[i] ^= flip;
            if let Ok(mut t) = import(&b) {
                t.advance(b"x\r\n\x1b[6n\x1b[2J", Instant::now());
                t.resize(GridSize {
                    cols: 7,
                    rows: 3,
                    cell_width_px: 8,
                    cell_height_px: 16,
                });
                let mut out = Vec::new();
                t.export_state(&mut out).unwrap();
            }
        }
    }
}

#[test]
fn flipped_bytes_do_not_panic() {
    flip_every(&small(), 1);
}

/// 样本里有压着的页，每 7 个字节改一个。
#[test]
fn flipped_bytes_in_packed_pages_do_not_panic() {
    flip_every(&export(&sample()), 7);
}

/// 读到结束标签就停：状态嵌在交接消息中间，后面的字节留给调用方。
#[test]
fn import_stops_at_the_end_tag() {
    let mut bytes = small();
    let len = bytes.len();
    bytes.extend_from_slice(b"rest");
    let mut r = Cursor::new(&bytes[..]);
    Terminal::import_state(&mut r, config(80, 24)).unwrap();
    assert_eq!(r.position(), len as u64);
}

/// 段的长度是坏的（声明 16 GiB，后面只有几个字节）：按实际读到的分配，返回 Err。以前按声明的长度先
/// 分配，一次要 16 GiB。
#[test]
fn bad_section_length_does_not_allocate_it() {
    let mut b = export(&sample())[..12].to_vec();
    b.push(1); // TERM
    let mut len = (1u64 << 34) - 1;
    while len >= 0x80 {
        b.push(len as u8 | 0x80);
        len >>= 7;
    }
    b.push(len as u8);
    b.extend_from_slice(b"short");
    let mut result = None;
    let largest = largest_allocation(|| result = Some(import(&b).is_err()));
    assert_eq!(result, Some(true));
    assert!(largest < 1 << 20, "按声明的长度分配了 {largest} 字节");
}

/// LEB128。
fn leb(mut v: u64, out: &mut Vec<u8>) {
    while v >= 0x80 {
        out.push(v as u8 | 0x80);
        v >>= 7;
    }
    out.push(v as u8);
}

/// 屏幕尺寸是坏的（65535×65535），其余照常：新终端的尺寸夹到上限，和导出的对不上，返回 Err，不按
/// 65535×65535 分配。改的是一份完整导出里 TERM 段开头的列数、行数。
#[test]
fn oversized_screen_is_refused() {
    let good = export(&sample());
    assert_eq!(good[12], 1, "第一段是 TERM");
    let (mut len, mut at) = (0u64, 13);
    for shift in (0..).step_by(7) {
        len |= u64::from(good[at] & 0x7f) << shift;
        at += 1;
        if good[at - 1] < 0x80 {
            break;
        }
    }
    let body = &good[at..at + len as usize];
    // 200 列、10 行。
    assert_eq!(body[..3], [0xc8, 0x01, 0x0a]);
    let mut new_body = vec![0xff, 0xff, 0x03, 0xff, 0xff, 0x03];
    new_body.extend_from_slice(&body[3..]);
    let mut b = good[..13].to_vec();
    leb(new_body.len() as u64, &mut b);
    b.extend_from_slice(&new_body);
    b.extend_from_slice(&good[at + len as usize..]);
    let mut result = None;
    let largest = largest_allocation(|| result = Some(import(&b)));
    assert!(
        matches!(
            result,
            Some(Err(ImportError::Corrupt("screen size out of range")))
        ),
        "{:?}",
        result.map(|r| r.map(|_| ()))
    );
    assert!(largest < 1 << 20, "分配了 {largest} 字节");
}

/// 视口顶行和整屏：先滚到最上面看一眼，再回到底部看一眼。
fn top_and_screen(t: &mut Terminal) -> (sotty_core::Row, Vec<sotty_core::Row>) {
    use sotty_core::{RenderSnapshot, ViewportScroll};
    let mut snap = RenderSnapshot::default();
    t.scroll_viewport(ViewportScroll::Top);
    t.snapshot(&mut snap);
    let top = snap.rows[0].clone();
    let mut snap = RenderSnapshot::default();
    t.scroll_viewport(ViewportScroll::Bottom);
    t.snapshot(&mut snap);
    (top, snap.rows)
}

#[test]
fn recent_export_keeps_whole_lines_and_the_screen() {
    // 每条逻辑行 '#' 开头、软换行成三行，整页丢弃时多半会切在一条的中间。
    let mut t = Terminal::new(config(80, 24));
    for i in 0..3000 {
        t.advance(
            format!("#{i} {}\r\n", "x".repeat(200)).as_bytes(),
            Instant::now(),
        );
    }
    let mut out = Vec::new();
    t.export_recent(&mut out, 500).unwrap();
    let mut recent = import(&out).unwrap();
    assert!(recent.history() >= 500 && recent.history() < t.history());
    assert!(out.len() < export(&t).len() / 4);
    let (top, screen) = top_and_screen(&mut recent);
    assert_eq!(top.cells[0].ch, '#', "顶行是半截的逻辑行");
    assert_eq!(screen, top_and_screen(&mut t).1);
}
