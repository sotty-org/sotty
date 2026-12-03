//! sotty-render 的集成测试合成一个二进制：每个二进制第一次启动要 0.1–0.35 s（测试审计）。
//! `idle.rs` 按整个进程算 CPU，`surface_view.rs` 要在主线程跑（harness = false），这两个单独留在
//! `tests/`。

mod cell_height;
mod chrome_layer;
mod contrast;
mod cursor_blink;
mod find_highlight;
mod golden;
mod gpu_errors;
mod gpu_timing;
mod image;
mod image_vt;
mod links;
mod nerd_icons;
mod offscreen;
mod resize;
mod review;
mod scale;
mod scroll;
mod splits;
mod surface_layer;
mod text_blink;
mod theme;
mod transparent;
mod ui;

/// 预编辑，簇和宽度用 sotty-vt 量（mode 2027 开着），和 appcore 填 `clusters` 的方式一样。
fn preedit(text: &str, cursor: Option<(usize, usize)>) -> sotty_render::Preedit {
    use sotty_core::{ClipboardPolicy, GridSize, Identity, Palette, TermConfig, TerminalCore};
    let mut term = sotty_vt::Terminal::new(TermConfig {
        size: GridSize {
            cols: 80,
            rows: 4,
            cell_width_px: 8,
            cell_height_px: 16,
        },
        scrollback_bytes: 0,
        palette: Palette::xterm(),
        identity: Identity {
            name: "Sotty".into(),
            version: "0".into(),
        },
        clipboard: ClipboardPolicy::default(),
        sync_timeout: std::time::Duration::from_millis(150),
    });
    term.advance(b"\x1b[?2027h", std::time::Instant::now());
    let mut clusters = Vec::new();
    term.measure_text(text, &mut clusters);
    sotty_render::Preedit {
        text: text.into(),
        cursor,
        clusters,
    }
}
