//! 读系统剪贴板，给 Cmd+V 用（`docs/research/paste-image.md`）。先 [`clipboard_snapshot`] 看有哪些
//! 类型，再用 `kelp_appcore::paste::choose_and_read` 选来源、只读选中的那一种。
//!
//! macOS 用 NSPasteboard，能读文件、文本和图片。其他平台暂时用 arboard，只报文本。

pub use kelp_appcore::paste::{ClipboardKinds, ClipboardSnapshot, PngError};

#[cfg(target_os = "macos")]
pub use crate::macos::clipboard::{
    clipboard_read_file_urls, clipboard_read_png, clipboard_read_text, clipboard_snapshot,
};

#[cfg(not(target_os = "macos"))]
pub use fallback::{
    clipboard_read_file_urls, clipboard_read_png, clipboard_read_text, clipboard_snapshot,
};

#[cfg(not(target_os = "macos"))]
mod fallback {
    use std::path::PathBuf;

    use super::{ClipboardKinds, ClipboardSnapshot, PngError};

    /// arboard 没有版本号，`change_count` 是 None；只要剪贴板里有文本就报 TEXT。
    pub fn clipboard_snapshot() -> ClipboardSnapshot {
        let kinds = match clipboard_read_text() {
            Some(_) => ClipboardKinds::TEXT,
            None => ClipboardKinds::empty(),
        };
        ClipboardSnapshot {
            change_count: None,
            kinds,
        }
    }

    pub fn clipboard_read_file_urls() -> Vec<PathBuf> {
        Vec::new()
    }

    pub fn clipboard_read_text() -> Option<String> {
        let text = arboard::Clipboard::new().ok()?.get_text().ok()?;
        (!text.is_empty()).then_some(text)
    }

    pub fn clipboard_read_png() -> Result<Option<Vec<u8>>, PngError> {
        Ok(None)
    }
}
