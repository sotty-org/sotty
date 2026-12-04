//! 两个 bin 共用的终端配置：和 Sotty 自己建终端时一样（`sotty-appcore/src/setup.rs`）。

#[cfg(feature = "vt")]
pub fn config(cols: u16, rows: u16) -> sotty_core::TermConfig {
    use std::time::Duration;
    sotty_core::TermConfig {
        size: sotty_core::GridSize {
            cols,
            rows,
            cell_width_px: 16,
            cell_height_px: 34,
        },
        scrollback_bytes: 50 << 20,
        palette: sotty_core::Palette::xterm(),
        identity: sotty_core::Identity {
            name: "Sotty".into(),
            version: "0.1.0".into(),
        },
        clipboard: Default::default(),
        sync_timeout: Duration::from_millis(150),
    }
}

#[cfg(feature = "ios")]
pub mod ios;
