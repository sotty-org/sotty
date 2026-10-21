//! 设置窗口（`docs/design/settings-window.md`）的状态和逻辑。界面在 kelp-settings-ui（SwiftUI），
//! 只负责画；显示什么、改了以后写什么都在这里决定。

mod import;

pub use import::{Effect, ImportPage};
