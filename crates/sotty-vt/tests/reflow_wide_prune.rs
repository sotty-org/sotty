//! 变宽时先跳过注定被修剪的行（`PageList::doomed_rows`），跳过的行数是估出来的，只能估少：估多了
//! 留下的行就比"全写完再修剪"少。行尾带 spacer head 的折行行最容易估多（spacer head 不写进输出），
//! 自查时 21 列的汉字行拉到 40 列，多修剪了四成。

use std::time::{Duration, Instant};

use sotty_core::{GridSize, Identity, Palette, TermConfig, TerminalCore};
use sotty_vt::Terminal;

fn size(cols: u16) -> GridSize {
    GridSize {
        cols,
        rows: 10,
        cell_width_px: 8,
        cell_height_px: 16,
    }
}

/// 21 列下灌满 `line` 一行一行的内容，拉到 40 列，返回留下的历史行数。
fn widen(line: &str, limit: usize) -> usize {
    let mut t = Terminal::new(TermConfig {
        size: size(21),
        scrollback_bytes: limit,
        palette: Palette::xterm(),
        identity: Identity {
            name: "Sotty".into(),
            version: "0.1.0".into(),
        },
        clipboard: Default::default(),
        sync_timeout: Duration::from_secs(1),
    });
    let chunk = format!("{line}\r\n").repeat(1000);
    let now = Instant::now();
    for _ in 0..50 {
        t.advance(chunk.as_bytes(), now);
    }
    t.resize(size(40));
    t.history()
}

/// 20 个汉字在 21 列下是"10 个汉字加 spacer head"折到下一行，40 列下正好一行；40 个 ASCII 字符在两种
/// 宽度下的字节一样，两边留下的行数应该差不到一页（40 列一页 1500 行）。
#[test]
fn wide_lines_keep_as_many_rows_as_narrow_ones() {
    let limit = 4_000_000;
    let (cjk, ascii) = (
        widen(&"中".repeat(20), limit),
        widen(&"a".repeat(40), limit),
    );
    assert!(cjk + 1500 > ascii, "汉字留下 {cjk} 行，ASCII {ascii} 行");
}
