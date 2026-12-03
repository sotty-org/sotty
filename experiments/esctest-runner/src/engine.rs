//! 被测的内核：sotty-vt，以及验收标准里作基线的 alacritty_terminal（Apache-2.0，普通依赖）。

use std::cell::RefCell;
use std::rc::Rc;
use std::time::{Duration, Instant};

use alacritty_terminal::event::{Event, EventListener, WindowSize};
use alacritty_terminal::grid::Dimensions;
use alacritty_terminal::term::{Config, Term};
use alacritty_terminal::vte::ansi::{Processor, Rgb as AlacRgb};
use sotty_core::{
    Appearance, GridSize, Identity, Palette, Rgb, TermConfig, TermEvent, TerminalCore,
};

/// 格子的像素尺寸，应答 XTWINOPS 14/16 用。
const CELL_PX: (u16, u16) = (10, 20);

/// 两个内核都用的颜色：xterm 的 256 色，前景、背景也用 xterm 的默认值（黑字白底）。esctest 每个测试
/// 开头把 OSC 10、11 设成 `#000`、`#ffffff`，认为 OSC 110、111 恢复出来的就是这两个，和 xterm 一样。
fn palette() -> Palette {
    Palette {
        fg: Rgb::new(0x00, 0x00, 0x00),
        bg: Rgb::new(0xff, 0xff, 0xff),
        appearance: Appearance::Light,
        ..Palette::xterm()
    }
}

pub trait Engine {
    /// 喂进 PTY 读到的字节，把要写回 PTY 的应答追加到 `replies`。
    fn feed(&mut self, bytes: &[u8], replies: &mut Vec<u8>);
}

pub fn new(name: &str, cols: u16, rows: u16) -> Option<Box<dyn Engine>> {
    match name {
        "sotty" => Some(Box::new(Sotty::new(cols, rows))),
        "alacritty" => Some(Box::new(Alacritty::new(cols, rows))),
        _ => None,
    }
}

struct Sotty {
    term: sotty_vt::Terminal,
    events: Vec<TermEvent>,
}

impl Sotty {
    fn new(cols: u16, rows: u16) -> Self {
        let mut term = sotty_vt::Terminal::new(TermConfig {
            size: GridSize {
                cols,
                rows,
                cell_width_px: CELL_PX.0,
                cell_height_px: CELL_PX.1,
            },
            scrollback_bytes: 1 << 20,
            palette: palette(),
            identity: Identity {
                name: "Sotty".into(),
                version: env!("CARGO_PKG_VERSION").into(),
            },
            clipboard: Default::default(),
            sync_timeout: Duration::from_millis(100),
        });
        // esctest 用 DECRQCRA 读回屏幕。算法照 esctest README 给 xterm 的设置（checksumExtension: 23，
        // 配合 --xterm-checksum=334）：不取负、不加属性、不省略空格、用完整码点，空格子按空格算。
        term.set_checksum_reports(true);
        term.set_checksum_default(23);
        Self {
            term,
            events: Vec::new(),
        }
    }
}

impl Engine for Sotty {
    fn feed(&mut self, bytes: &[u8], replies: &mut Vec<u8>) {
        self.term.advance(bytes, Instant::now());
        self.term.take_replies(replies);
        // 事件（响铃、标题……）不处理，只是别让它们越攒越多。
        self.events.clear();
        self.term.drain_events(&mut self.events);
    }
}

struct Size {
    cols: usize,
    rows: usize,
}

impl Dimensions for Size {
    fn total_lines(&self) -> usize {
        self.rows
    }
    fn screen_lines(&self) -> usize {
        self.rows
    }
    fn columns(&self) -> usize {
        self.cols
    }
}

/// 把 alacritty 交给宿主的应答收起来。宿主该答的（颜色、窗口尺寸）照 Alacritty app 的做法答：
/// 颜色用和 sotty 一样的 [`palette`]。剪贴板读取两边都不答。
struct Listener {
    replies: Rc<RefCell<Vec<u8>>>,
    window: WindowSize,
}

impl EventListener for Listener {
    fn send_event(&self, event: Event) {
        let text = match event {
            Event::PtyWrite(s) => s,
            Event::TextAreaSizeRequest(f) => f(self.window),
            Event::ColorRequest(i, f) => {
                let p = palette();
                let c: Rgb = match i {
                    0..=255 => p.indexed[i],
                    256 => p.fg,
                    257 => p.bg,
                    _ => p.cursor.unwrap_or(p.fg),
                };
                f(AlacRgb {
                    r: c.r,
                    g: c.g,
                    b: c.b,
                })
            }
            _ => return,
        };
        self.replies.borrow_mut().extend_from_slice(text.as_bytes());
    }
}

struct Alacritty {
    term: Term<Listener>,
    parser: Processor,
    replies: Rc<RefCell<Vec<u8>>>,
}

impl Alacritty {
    fn new(cols: u16, rows: u16) -> Self {
        let replies = Rc::new(RefCell::new(Vec::new()));
        let listener = Listener {
            replies: replies.clone(),
            window: WindowSize {
                num_lines: rows,
                num_cols: cols,
                cell_width: CELL_PX.0,
                cell_height: CELL_PX.1,
            },
        };
        let size = Size {
            cols: cols as usize,
            rows: rows as usize,
        };
        Self {
            term: Term::new(Config::default(), &size, listener),
            parser: Processor::new(),
            replies,
        }
    }
}

impl Engine for Alacritty {
    fn feed(&mut self, bytes: &[u8], replies: &mut Vec<u8>) {
        self.parser.advance(&mut self.term, bytes);
        replies.append(&mut self.replies.borrow_mut());
    }
}
