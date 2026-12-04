use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{Duration, Instant};

use crate::color::Palette;
use crate::event::{ClipboardKind, ProgramStatus, TermEvent};
use crate::grid::{HyperlinkId, Row};
use crate::image::ImagePolicy;
use crate::input::{KeyEvent, MouseEvent};
use crate::search::{FindOutcome, GridPos, SearchMatch, SearchQuery, SearchSpace};
use crate::snapshot::{CursorShape, RenderSnapshot, ViewPoint};

/// 给每个终端实例分配一个进程内唯一的 id，写进 `RenderSnapshot::source`。
pub fn new_terminal_id() -> u64 {
    static NEXT: AtomicU64 = AtomicU64::new(1);
    NEXT.fetch_add(1, Ordering::Relaxed)
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct GridSize {
    pub cols: u16,
    pub rows: u16,
    /// cell 的物理像素尺寸，用于应答 XTWINOPS 和 SGR-Pixels 鼠标。
    pub cell_width_px: u16,
    pub cell_height_px: u16,
}

/// 网格尺寸的上限。8K 屏、很小的字号大约是 1900 列；再大没有意义，只会让一页的分配失控
/// （65535×65535 要约 34 GB）。
pub const MAX_COLS: u16 = 2048;
pub const MAX_ROWS: u16 = 1024;

impl GridSize {
    /// 夹到内核支持的范围里：列 2..=[`MAX_COLS`]，行 1..=[`MAX_ROWS`]。app 交给内核的
    /// `resize`、交给 PTY 的 TIOCSWINSZ 都用这个结果，两边的行列数才一致。
    pub fn clamped(self) -> GridSize {
        GridSize {
            cols: self.cols.clamp(2, MAX_COLS),
            rows: self.rows.clamp(1, MAX_ROWS),
            ..self
        }
    }
}

/// 内核在 DA2、XTVERSION 里报告的身份。
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Identity {
    pub name: String,
    pub version: String,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ClipboardPolicy {
    pub allow_write: bool,
    pub allow_read: bool,
    /// OSC 52 解码后的上限，超过就整条丢弃。
    pub max_bytes: usize,
}

impl Default for ClipboardPolicy {
    fn default() -> Self {
        Self {
            allow_write: true,
            allow_read: false,
            max_bytes: 1 << 20,
        }
    }
}

#[derive(Clone, Debug)]
pub struct TermConfig {
    pub size: GridSize,
    /// scrollback 按字节限制（不按行数）。
    pub scrollback_bytes: usize,
    pub palette: Palette,
    pub identity: Identity,
    pub clipboard: ClipboardPolicy,
    /// DEC 2026 同步更新的超时。
    pub sync_timeout: Duration,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum MouseTracking {
    #[default]
    Off,
    /// 1000：只报按下和松开。
    Click,
    /// 1002：按住时的移动也报。
    Drag,
    /// 1003：所有移动都报。
    Motion,
}

/// app 需要知道的模式，用来决定事件的去向（比如 Shift 绕过鼠标上报、滚轮是滚视口还是发给程序）。
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Modes {
    pub mouse: MouseTracking,
    pub bracketed_paste: bool,
    pub focus_reporting: bool,
    pub alt_screen: bool,
    /// 1007：alt screen 里滚轮转成方向键。
    pub alternate_scroll: bool,
    /// 当前生效的 kitty 键盘协议 flags。
    pub kitty_keyboard: u8,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ViewportScroll {
    /// 正数往回看历史（视口上移），负数往新内容方向。
    Lines(i32),
    /// 符号含义同 `Lines`。
    Pages(i32),
    Top,
    Bottom,
    /// 跳到上一个 / 下一个 OSC 133 提示符。
    PrevPrompt,
    NextPrompt,
    /// 让这一行（稳定编号，见 [`GridPos`]）出现在视口里：已经在视口里就不动，否则把它滚到视口中间
    /// （到头就停在头上）。搜索跳到匹配用。不支持搜索的内核什么都不做。
    Reveal(u64),
}

/// [`TerminalCore::clear_to_start`]（⌘K）做了什么。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[non_exhaustive]
pub enum ClearOutcome {
    /// 在 alt screen 上，什么都没做：全屏程序自己管屏幕，清掉会让它以为的光标位置和屏幕对不上。
    /// 宿主可以把按键交还给程序。
    Ignored,
    /// 清掉了 scrollback 和光标行以上的行，光标行成了第 0 行。
    Cleared,
    /// 光标在 OSC 133 的提示符或输入区：清掉了 scrollback 和整个屏幕。宿主要往 PTY 写一个 FF
    /// （0x0C），让 shell 重画提示符。
    ClearedAtPrompt,
}

/// 远程副本流里的一帧（[`TerminalCore::mirror_snapshot`]）。流里的位置：输出按字节计，一次改尺寸计 1，
/// Mac 直接改了状态（不进流，断开它）也计 1，`at` 是这一帧开始的位置。快照和改尺寸因此不会落在同一个位置上，副本分得清哪次改尺寸已经在快照里。
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum MirrorFrame {
    /// `advance` 吃进的字节。相连的几次合成一帧。
    Output { at: u64, bytes: Vec<u8> },
    /// `resize` 的尺寸，连同格子的像素：图片占几格、放图以后光标走几行按它算，副本要和宿主一样。
    Resize { at: u64, size: GridSize },
}

impl MirrorFrame {
    pub fn at(&self) -> u64 {
        match self {
            MirrorFrame::Output { at, .. } | MirrorFrame::Resize { at, .. } => *at,
        }
    }

    /// 这一帧之后的位置。
    pub fn end(&self) -> u64 {
        match self {
            MirrorFrame::Output { at, bytes } => at + bytes.len() as u64,
            MirrorFrame::Resize { at, .. } => at + 1,
        }
    }
}

/// [`TerminalCore::compress_step`] 的结果。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum CompressStep {
    /// 压了一页，可能还有能压的。
    Pending,
    /// 没有能压的页了。
    Complete,
    /// 内核不压 scrollback。
    Unsupported,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SelectionKind {
    Char,
    Word,
    Line,
    Block,
}

/// 选区操作，坐标是视口坐标（`Span` 除外）。内核把它换算成自己的位置记录，滚动和 reflow 时选区
/// 跟着内容走。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SelectOp {
    Start {
        point: ViewPoint,
        kind: SelectionKind,
    },
    /// 记下起点，但选区先不生效：单击拖选按下时用，指针移出按下的格子以前不算选中。旧选区照
    /// `Start` 的规矩清掉；起点和 `Start` 的一样跟着内容走（输出、滚动、reflow），所以按下以后
    /// 内容动了，起点仍在按下时指着的那个字上。没生效期间快照里没有选区，`selection_text` 是
    /// None，`has_selection` 是 false。之后的第一个 `Update` 让它生效，从此和 `Start` 之后一样。
    /// 跟不住时（比如 Block 选区遇到列数变化）起点直接丢掉，后面的 `Update` 什么也不做。
    /// `Start` 和 `Clear` 也会丢掉没生效的起点。
    Arm {
        point: ViewPoint,
        kind: SelectionKind,
    },
    Update {
        point: ViewPoint,
    },
    Clear,
    /// 按稳定坐标设一个按字选的选区，两端都包含（关掉查找栏时把当前匹配设成选区）。`layout` 是拿到
    /// 坐标时的 [`SearchSpace::layout`]，和当前的不一样时什么都不做；行已经修剪掉时也什么都不做。
    /// 不支持搜索的内核什么都不做。
    Span {
        start: GridPos,
        end: GridPos,
        layout: u64,
    },
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Hyperlink {
    pub id: HyperlinkId,
    pub uri: Arc<str>,
}

/// OSC 133 划出的语义区。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SemanticZone {
    Prompt,
    Input,
    Output,
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct HitInfo {
    pub hyperlink: Option<Hyperlink>,
    pub zone: Option<SemanticZone>,
}

/// [`TerminalCore::measure_text`] 切出来的一个簇：上屏以后占网格的一格（宽字符两格）。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct TextCluster {
    /// 簇在文字里结束的字节偏移（不含），下一个簇从这里开始。
    pub end: usize,
    /// 上屏以后占几列：0、1、2。只有第一个簇可能是 0（见 `measure_text`）。
    pub width: u8,
}

/// 在当前屏幕中定位视图。稳定行号只在同一屏幕、未发生 reflow/清屏重置时适用。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ViewStart {
    /// 视图底部跟随最新一行，不跟随桌面的滚动位置。
    Live,
    /// 顶行的稳定编号。被裁剪的行向下夹取，超过可读范围的行向上夹取。
    Row(u64),
}

/// 只读视图的范围，不改变 PTY 的行列数。列宽始终使用当前终端列宽。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ViewRequest {
    pub start: ViewStart,
    /// 夹取到 1..=终端行数；大段历史应分批读，避免一次持锁复制任意多行。
    pub rows: u16,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[must_use]
pub enum ViewRead {
    /// 输出是一份完整视图；实际范围见输出的 viewport.top 和 rows_count。
    Ready,
    /// 同步更新尚未提交。除 sync_held 外，输出保持原样（可能还是其他范围/终端的旧内容）。
    /// 调用方必须等待后重读，不能把旧内容当成这次请求的结果。
    Held,
}

/// 终端内核。实现方是 sotty-vt，联调期还有 sotty-term 里的 alacritty 后端。
///
/// 内核本身不带锁，由宿主（sotty-term）放在公平锁里。约定：
/// - PTY 侧每次持锁最多 `advance` 64 KiB，块与块之间放一次锁，避免渲染侧拿锁时被卡住；
/// - 渲染侧持锁时只调用 `snapshot`，建实例等工作放锁后再做；
/// - 内核不在持锁时回调任何东西。应答字节和事件先排队，宿主放锁后再取走处理。
/// - app 线程调用的方法如果产生了应答（目前只有 `reply_clipboard`），宿主要通知 PTY 线程
///   持锁 `take_replies` 一次，保证应答的顺序始终由 PTY 线程决定。
///
/// 时间由调用方传入，这样测试可以确定性回放。
pub trait TerminalCore: Send {
    /// 解析 PTY 输出的字节。
    fn advance(&mut self, bytes: &[u8], now: Instant);
    /// 取走要写回 PTY 的应答（DA、DECRQM、OSC 7501;? 等），按产生顺序排列。
    fn take_replies(&mut self, out: &mut Vec<u8>);
    fn drain_events(&mut self, out: &mut Vec<TermEvent>);
    /// 处理到期的定时器（DEC 2026 超时等），返回下次需要调用的时间。
    fn tick(&mut self, now: Instant) -> Option<Instant>;
    /// 子进程退出：清理 OSC 7501 里 working / blocked 的记录、重置 kitty 键盘栈等。
    fn on_child_exit(&mut self);

    /// 收到的尺寸已经由 app 用 [`GridSize::clamped`] 夹过，内核按原样使用，不得再改行列数：
    /// app 交给 PTY 的 TIOCSWINSZ 用的是同一个值，程序以为的尺寸要和屏幕一致。
    fn resize(&mut self, size: GridSize);
    /// 把变化写进快照，规则见 `snapshot` 模块的文档。
    fn snapshot(&mut self, snap: &mut RenderSnapshot);
    /// 已生效的内核尺寸。支持远程视图的后端应实现，排队 resize 不能冒充已生效。
    fn grid_size(&self) -> Option<GridSize> {
        None
    }

    /// 独立只读视图，不消费桌面的增量状态。不支持此能力的后端返回 None，输出不变。
    fn read_view(&self, _request: ViewRequest, _out: &mut RenderSnapshot) -> Option<ViewRead> {
        None
    }

    /// 把 `out` 换成视口下面接着的最多 `max` 行，格式和快照的行一样（`WRAPPED`、grapheme、超链接），
    /// 复用 `out` 里已有 `Row` 的容量。视口在底部（下面没有行）时 `out` 是空的。回看历史时，认出来的
    /// 网址、路径被视口切开，app 用它把后半截补上（`docs/design/url-detect.md` §6）。
    ///
    /// 持锁调用，紧跟在 `snapshot` 后面，拿到的行和快照接得上。不改任何状态，`compression_activity`
    /// 也不变。每行拷一整行，开销和 `max × cols` 成正比，压着的页要临时解开读；`max` 由调用方定。
    /// 默认实现（不支持回看历史的内核）什么都不给。
    fn rows_below_viewport(&self, _max: usize, out: &mut Vec<Row>) {
        out.clear();
    }

    /// 以下编码方法根据当前模式把输入写进 `out`；当前模式下不该发送时返回 false。
    fn encode_key(&self, event: &KeyEvent, out: &mut Vec<u8>) -> bool;
    /// 输入法提交的文本。
    fn encode_text(&self, text: &str, out: &mut Vec<u8>) -> bool;
    fn encode_mouse(&self, event: &MouseEvent, out: &mut Vec<u8>) -> bool;
    fn encode_focus(&self, focused: bool, out: &mut Vec<u8>) -> bool;
    /// 把输入法的预编辑文字切成簇、算出每个簇的宽度，和这段文字交给 `advance` 以后网格的写法一致：
    /// 按当前的模式（2027 开时按 UAX #29 切簇，关时逐码点），宽度表和网格是同一套。先清空 `out`；
    /// `text` 非空时最后一个簇的 `end == text.len()`，为空时 `out` 也为空。
    ///
    /// - 不占格子的码点（接不上前一个簇的零宽码点、控制字符）并进前一个簇；出现在开头时自成一个宽 0
    ///   的簇。所以只有第一个簇可能宽 0。
    /// - 控制字符一律当作不写字、不动光标。带 Tab、BS、ESC 这类的文字和网格对不上（`"a\tb"` 这里算 2 列，
    ///   网格是 9 列；`"\x1b[31mx"` 算 5 列，网格是 1 列）。输入法的预编辑里没有这类字符。
    /// - `text` 当作单独的一段算，不和光标左边已有的格子连成簇（例如左边是单个 RI、预编辑以 RI 开头，
    ///   上屏后两个会配成一对）。
    /// - 和位置有关的不算：宽字符落在最后一列时折到下一行、DEC 特殊字符集的映射（不改宽度）。
    ///
    /// 要在内核锁里调。app 在预编辑变化时调一次，不是每帧。
    fn measure_text(&self, text: &str, out: &mut Vec<TextCluster>);
    /// 开了 bracketed paste 时加上包裹，并过滤掉文本里的结束标记。
    fn encode_paste(&self, text: &str, out: &mut Vec<u8>);

    fn scroll_viewport(&mut self, scroll: ViewportScroll);
    fn select(&mut self, op: SelectOp);
    fn selection_text(&self) -> Option<String>;
    /// 当前屏幕上搜 `query` 的范围（`live_from` 和查询串的长度有关）。不支持搜索的内核返回 None，
    /// 宿主这时不显示查找栏。
    fn search_space(&self, _query: &SearchQuery<'_>) -> Option<SearchSpace> {
        None
    }
    /// 找出起点落在 `rows`（稳定编号）里的匹配，按位置顺序追加到 `out`。为了跨软换行匹配，会往后多读
    /// 几行，但不报告起点在 `rows` 外面的匹配，所以相邻的块不会重复报，也不会漏报。匹配可以重叠
    /// （"aaa" 里有两处 "aa"），这样怎么分块结果都一样。
    ///
    /// 持锁调用。每次调用的工作量由内核限住：报满 `max_matches` 个匹配，或者扫过的内容到了内核的工作量
    /// 预算，扫完当前这一行就停，返回 `Done { next: Some(下一行) }`，调用方放锁以后从那里接着调。所以
    /// 可以直接把整个要扫的范围传进来，最多多报一行里的匹配。sotty-vt 每次持锁的实测见
    /// `docs/design/sotty-vt-search.md` §4。`layout` 和当前的不一样时什么都不做，返回 `Stale`。
    ///
    /// 默认实现（不支持搜索的内核）什么都不报，返回 `Done { next: None }`，调用方不会因此反复重试。
    fn find(
        &self,
        _query: &SearchQuery<'_>,
        _layout: u64,
        _rows: std::ops::Range<u64>,
        _max_matches: usize,
        _out: &mut Vec<SearchMatch>,
    ) -> FindOutcome {
        FindOutcome::Done { next: None }
    }
    /// 有没有选区，约定和 `selection_text().is_some()` 一致：只选了空白也算有。菜单校验（Copy
    /// 能不能点）这类频繁调用的地方用它，不必把整段选区拼成字符串。默认实现按 `selection_text`
    /// 算，后端应该覆盖成不分配内存的版本。
    fn has_selection(&self) -> bool {
        self.selection_text().is_some()
    }
    fn hit_test(&self, point: ViewPoint) -> HitInfo;

    /// 应答 `TermEvent::ClipboardLoad`。
    fn reply_clipboard(&mut self, kind: ClipboardKind, data: &[u8]);
    /// 设置基础调色板，也是 OSC 4/10/11/12 查询应答的数据来源。调色板变化后，下一次 `snapshot`
    /// 必须报 `damage.full`：渲染端换主题时不会自己让网格失效，整屏重画完全靠这一条。
    ///
    /// 新调色板会清掉程序用 OSC 4/10/11/12 设过的颜色。程序开了 mode 2031 时，生效的颜色或
    /// `appearance` 有变化，内核就推送 `CSI ? 997 ; 1|2 n`。这是在 app 线程上产生的应答，
    /// 调用方取完 `take_replies` 后要发 `PtyMsg::FlushReplies`，不然要等子进程下一次输出才写出去。
    fn set_palette(&mut self, palette: &Palette);
    /// 设置图片功能的限制。不支持图片的后端（比如联调用的 alacritty）可以不实现。
    fn set_image_policy(&mut self, _policy: ImagePolicy) {}
    /// 设置默认的光标形状（用户配置），初始是 `Block`。程序用 DECSCUSR 1–6 设过形状的以程序为准；
    /// DECSCUSR 0、DECSTR、RIS 回到默认形状。程序没设过时立刻生效（热重载），推一次
    /// `TermEvent::CursorShapeChanged`。闪烁不归它管。
    fn set_default_cursor_shape(&mut self, shape: CursorShape);
    /// ⌘K：清掉选区和 scrollback，再按光标的位置清屏，规则见 [`ClearOutcome`]。不是 alt screen 时，
    /// 下一次 `snapshot` 报 `damage.full`。
    fn clear_to_start(&mut self) -> ClearOutcome;

    fn modes(&self) -> Modes;
    /// 当前的 OSC 7501 记录。
    fn program_status(&self) -> &[ProgramStatus];
    fn cwd(&self) -> Option<&str>;
    /// 最近一次被采纳的 OSC 7 里的主机名（`file://host/path` 的 host，百分号编码原样保留）。
    /// 裸绝对路径或空 host（`file:///path`）时是 None。内核不判断是不是本机，这个策略放在 app 里。
    fn cwd_host(&self) -> Option<&str> {
        None
    }
    fn title(&self) -> &str;

    /// scrollback 压缩的活动计数：页结构和视口变了就加（换页、修剪、resize、清 scrollback、解开压着的页、
    /// 视口移动），只改活动区格子的输出不算，`compress_step` 本身也不算。宿主看到它变了，就把空闲计时
    /// 重新开始。不压 scrollback 的内核一直返回 0。
    fn compression_activity(&self) -> u64 {
        0
    }
    /// 空闲时由宿主（PTY 线程）持锁调用，每次最多压一页冷的历史，持锁时间按一页算。返回 `Pending` 时
    /// 宿主放锁以后接着调。
    fn compress_step(&mut self) -> CompressStep {
        CompressStep::Unsupported
    }

    /// 远程副本的快照（`docs/design/remote-replica.md` §3）：把只带最近 `history_rows` 行历史的状态导出到
    /// `snapshot`，返回它在流里的位置。第一次调用时开始记流：之后的 `advance`、`resize` 按顺序记进一段
    /// 最多 `keep` 字节输出的日志，每个副本用 `mirror_read` 从自己的位置读。不支持的内核返回 None。
    fn mirror_snapshot(
        &mut self,
        _snapshot: &mut Vec<u8>,
        _history_rows: usize,
        _keep: usize,
    ) -> Option<u64> {
        None
    }
    /// 从位置 `from` 往后的帧，输出最多 `max_bytes` 字节，追加到 `out`，返回读到的位置。`from` 已经
    /// 被挤出日志（副本落后太多）或者流没开着时返回 None：这个副本要重新取快照。
    fn mirror_read(
        &self,
        _from: u64,
        _out: &mut Vec<MirrorFrame>,
        _max_bytes: usize,
    ) -> Option<u64> {
        None
    }
    /// 不再有副本时停止记流，放掉日志。
    fn mirror_stop(&mut self) {}
    /// 副本的版本：内核源码的哈希。副本报的一样才给它流；不支持副本的内核返回 None。
    fn replica_version(&self) -> Option<&'static str> {
        None
    }
    /// 流的末尾位置和这时副本该有的状态的校验值，副本在同一个位置比对；流没开着、或者正在同步更新
    /// （画面不该看）时返回 None。
    fn mirror_digest(&self) -> Option<(u64, u64)> {
        None
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn grid_size_is_clamped_to_what_kernels_support() {
        let size = |cols, rows| GridSize {
            cols,
            rows,
            cell_width_px: 9,
            cell_height_px: 18,
        };
        assert_eq!(size(80, 24).clamped(), size(80, 24));
        assert_eq!(size(u16::MAX, u16::MAX).clamped(), size(MAX_COLS, MAX_ROWS));
        assert_eq!(size(0, 0).clamped(), size(2, 1));
        assert_eq!(size(1, 5).clamped(), size(2, 5));
    }
}
