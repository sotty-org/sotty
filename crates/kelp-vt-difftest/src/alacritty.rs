//! alacritty_terminal 0.26 作为参照（Apache-2.0，普通依赖，没有拷贝代码）。

use alacritty_terminal::event::VoidListener;
use alacritty_terminal::grid::Dimensions;
use alacritty_terminal::index::{Column, Line as AlacLine};
use alacritty_terminal::term::cell::{Cell as AlacCell, Flags};
use alacritty_terminal::term::{Config, Term, TermMode};
use alacritty_terminal::vte::ansi::{Color as AlacColor, NamedColor, Processor};

use crate::{Cell, Color, Cursor, Dump, Line, Reference, Style, Underline, Wide, attr};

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

pub struct Alacritty {
    term: Term<VoidListener>,
    parser: Processor,
}

impl Alacritty {
    pub fn new(cols: u16, rows: u16, scrollback_lines: usize) -> Self {
        let config = Config {
            scrolling_history: scrollback_lines,
            ..Config::default()
        };
        let size = Size {
            cols: cols as usize,
            rows: rows as usize,
        };
        Self {
            term: Term::new(config, &size, VoidListener),
            parser: Processor::new(),
        }
    }
}

fn color(c: AlacColor) -> Color {
    match c {
        AlacColor::Spec(rgb) => Color::Rgb(rgb.r, rgb.g, rgb.b),
        AlacColor::Indexed(i) => Color::Indexed(i),
        AlacColor::Named(n) if (n as usize) < 16 => Color::Indexed(n as u8),
        // Foreground / Background 是默认色；Dim* 和 Cursor 不会由 SGR 产生。
        AlacColor::Named(NamedColor::Foreground | NamedColor::Background) | AlacColor::Named(_) => {
            Color::Default
        }
    }
}

fn cell(c: &AlacCell) -> Cell {
    let mut text = String::new();
    let zerowidth = c.zerowidth().unwrap_or(&[]);
    // alacritty 在 HT 跳过的第一格里写一个 '\t'（复制时还原制表符），其他内核留空格子。
    if !matches!(c.c, ' ' | '\t') || !zerowidth.is_empty() {
        text.push(c.c);
        text.extend(zerowidth);
    }
    let f = c.flags;
    let wide = if f.contains(Flags::WIDE_CHAR) {
        Wide::Wide
    } else if f.contains(Flags::WIDE_CHAR_SPACER) {
        Wide::Spacer
    } else if f.contains(Flags::LEADING_WIDE_CHAR_SPACER) {
        Wide::SpacerHead
    } else {
        Wide::Narrow
    };
    let mut attrs = 0;
    for (flag, a) in [
        (Flags::BOLD, attr::BOLD),
        (Flags::ITALIC, attr::ITALIC),
        (Flags::DIM, attr::FAINT),
        (Flags::INVERSE, attr::INVERSE),
        (Flags::HIDDEN, attr::INVISIBLE),
        (Flags::STRIKEOUT, attr::STRIKE),
    ] {
        if f.contains(flag) {
            attrs |= a;
        }
    }
    let underline = if f.contains(Flags::DOUBLE_UNDERLINE) {
        Underline::Double
    } else if f.contains(Flags::UNDERCURL) {
        Underline::Curly
    } else if f.contains(Flags::DOTTED_UNDERLINE) {
        Underline::Dotted
    } else if f.contains(Flags::DASHED_UNDERLINE) {
        Underline::Dashed
    } else if f.contains(Flags::UNDERLINE) {
        Underline::Single
    } else {
        Underline::None
    };
    Cell {
        // alacritty 没有字符保护。
        protected: false,
        text,
        wide,
        style: Style {
            fg: color(c.fg),
            bg: color(c.bg),
            underline_color: c.underline_color().map_or(Color::Default, color),
            attrs,
            underline,
        },
    }
}

impl Reference for Alacritty {
    fn name(&self) -> &'static str {
        "alacritty"
    }

    fn feed(&mut self, bytes: &[u8]) {
        self.parser.advance(&mut self.term, bytes);
    }

    fn settle(&mut self) {
        self.parser.stop_sync(&mut self.term);
    }

    fn resize(&mut self, cols: u16, rows: u16) {
        self.term.resize(Size {
            cols: cols as usize,
            rows: rows as usize,
        });
    }

    fn dump(&mut self) -> Dump {
        let grid = self.term.grid();
        let (rows, cols) = (grid.screen_lines(), grid.columns());
        let lines = (0..rows as i32)
            .map(|l| {
                let row = &grid[AlacLine(l)];
                Line {
                    cells: (0..cols).map(|c| cell(&row[Column(c)])).collect(),
                    wrapped: row[Column(cols - 1)].flags.contains(Flags::WRAPLINE),
                }
            })
            .collect();
        let mode = self.term.mode();
        Dump {
            cols: cols as u16,
            rows: rows as u16,
            cursor: Cursor {
                row: grid.cursor.point.line.0 as u16,
                col: grid.cursor.point.column.0 as u16,
                pending_wrap: grid.cursor.input_needs_wrap,
                visible: mode.contains(TermMode::SHOW_CURSOR),
            },
            alt_screen: mode.contains(TermMode::ALT_SCREEN),
            history: grid.history_size(),
            lines,
        }
    }

    fn style_mask(&self) -> u16 {
        attr::ALL & !(attr::BLINK | attr::OVERLINE)
    }
}
