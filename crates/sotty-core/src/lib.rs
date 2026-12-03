//! Sotty 各 crate 之间的接口。
//!
//! 内核（sotty-vt，或联调期的 alacritty 后端）、渲染（sotty-render）和应用（Swift 外壳经 sotty-ffi）
//! 只通过这里的类型交互，互相不直接依赖。设计依据见 `docs/design/` 下的三份草案，
//! 取舍记录见 `docs/design/sotty-core.md`。

pub mod color;
pub mod event;
pub mod grid;
pub mod image;
pub mod input;
pub mod search;
pub mod snapshot;
mod terminal;

pub use color::{Appearance, Color, ColorKind, Palette, Rgb};
pub use event::{
    AgentState, BlockedKind, ClipboardKind, NotifySource, ProgramStatus, ProgressState,
    StatusChange, TermEvent,
};
pub use grid::{Cell, CellExtra, CellFlags, HyperlinkId, Row, RowFlags, TextRange, UnderlineStyle};
pub use image::{
    ImageData, ImageFormat, ImageId, ImageLayer, ImagePlacement, ImagePolicy, PixelRect,
};
pub use input::{
    Key, KeyEvent, KeyLocation, KeyState, Modifiers, MouseButton, MouseEvent, MouseEventKind,
    NamedKey, PasteRisk, paste_risk,
};
pub use search::{FindOutcome, GridPos, SearchMatch, SearchQuery, SearchSpace};
pub use snapshot::{
    CursorShape, CursorSnapshot, Damage, RenderSnapshot, RowBits, Screen, SelectionSpan, ViewPoint,
    Viewport,
};
pub use terminal::{
    ClearOutcome, ClipboardPolicy, CompressStep, GridSize, HitInfo, Hyperlink, Identity, MAX_COLS,
    MAX_ROWS, MirrorFrame, Modes, MouseTracking, REPLICA_VERSION, SelectOp, SelectionKind,
    SemanticZone, TermConfig, TerminalCore, TextCluster, ViewRead, ViewRequest, ViewStart,
    ViewportScroll, new_terminal_id,
};
