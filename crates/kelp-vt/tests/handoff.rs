//! 交接格式（`kelp_vt::handoff`）：固定样本和坏数据。
//!
//! `tests/data/handoff-v<N>.bin` 是 [`sample`] 在格式版本 N 下导出的字节。格式一变（包括压缩页的编码），
//! 当前版本的样本就对不上，这条测试挂：这时把 `VERSION` 加一，设 `KELP_VT_BLESS_HANDOFF=1` 跑一次写出
//! 新版本的样本，旧版本的样本留着，`OLDEST` 到 `VERSION` 之间每个版本都要读得进来。

use std::io::Cursor;
use std::path::PathBuf;
use std::time::{Duration, Instant};

use kelp_core::{GridSize, Identity, Palette, TermConfig, TerminalCore};
use kelp_vt::Terminal;
use kelp_vt::handoff::{ImportError, OLDEST, VERSION};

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
            name: "Kelp".into(),
            version: "0.1.0".into(),
        },
        clipboard: Default::default(),
        sync_timeout: Duration::from_secs(3600),
    }
}

/// 尽量多地用到导出的字段：几页压着的历史、样式、宽字符、组合字符、超链接、标题和标题栈、cwd、
/// 改过的调色板、模式、tab stop、滚动区、保存的光标、字符集、提示符标记、进度，主屏停在行尾等着
/// 换行，切到 alt 屏，最后留半条 CSI 在解析器里。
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
    input.extend_from_slice(&[b'w'; 200]);
    input.extend_from_slice(b"\x1b[?1049halt screen\x1b[2;3H\x1b[3");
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
    if std::env::var_os("KELP_VT_BLESS_HANDOFF").is_some() {
        std::fs::write(&path, &bytes).unwrap();
    }
    let Ok(saved) = std::fs::read(&path) else {
        panic!(
            "没有 {}：新版本的样本要设 KELP_VT_BLESS_HANDOFF=1 写出来",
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
        "\x1b]2;t\x07\x1b[1;31mab\x1b]8;;u\x07宽\x1b]8;;\x07\x1b[m\r\nc\r\nd\r\ne\r\nf\x1b]9;4;1;5\x07\x1b["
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
