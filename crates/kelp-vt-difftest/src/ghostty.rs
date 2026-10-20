//! libghostty-vt 作为主参照（Ghostty @ 765ea37，MIT，Copyright (c) 2024 Mitchell Hashimoto,
//! Ghostty contributors，全文见 crate 根目录的 LICENSE-GHOSTTY）。
//!
//! 绑定由 build.rs 用 bindgen 从 `include/ghostty/vt.h` 生成。这里逐格用 grid_ref API 读屏幕：
//! 头文件说它不适合渲染循环，但测试里一屏几千格完全够用。

use std::ffi::c_void;
use std::ptr;

use crate::{Cell, Color, Cursor, Dump, Line, Reference, Style, Underline, Wide, attr};

#[allow(
    non_camel_case_types,
    non_upper_case_globals,
    non_snake_case,
    dead_code,
    unsafe_op_in_unsafe_fn,
    clippy::all
)]
mod sys {
    include!(concat!(env!("OUT_DIR"), "/ghostty_sys.rs"));
}

use sys::*;

/// scrollback 的限制方式。libghostty 按行数限制的路径很慢（vt-bench §4.3），默认只按字节限制。
#[derive(Clone, Copy, Debug)]
pub enum Scrollback {
    Bytes(usize),
    Lines(usize),
}

pub struct Ghostty {
    t: GhosttyTerminal,
}

fn check(rc: GhosttyResult, what: &str) {
    assert_eq!(rc, GHOSTTY_SUCCESS, "{what} 失败：{rc}");
}

impl Ghostty {
    pub fn new(cols: u16, rows: u16, scrollback: Scrollback) -> Self {
        let mut t: GhosttyTerminal = ptr::null_mut();
        // SAFETY: 传入合法的输出指针；allocator 为 NULL 表示用默认分配器。
        unsafe {
            check(
                ghostty_terminal_new(ptr::null(), &mut t, cols, rows),
                "ghostty_terminal_new",
            );
            let set = |opt, value: Option<&usize>| {
                let p = value.map_or(ptr::null(), |v| v as *const usize as *const c_void);
                check(ghostty_terminal_set(t, opt, p), "ghostty_terminal_set");
            };
            match scrollback {
                Scrollback::Bytes(n) => {
                    set(GHOSTTY_TERMINAL_OPT_SCROLLBACK_MAX_LINES, None);
                    set(GHOSTTY_TERMINAL_OPT_SCROLLBACK_MAX_BYTES, Some(&n));
                }
                Scrollback::Lines(n) => {
                    set(GHOSTTY_TERMINAL_OPT_SCROLLBACK_MAX_BYTES, None);
                    set(GHOSTTY_TERMINAL_OPT_SCROLLBACK_MAX_LINES, Some(&n));
                }
            }
        }
        Self { t }
    }

    /// 读一项 `GHOSTTY_TERMINAL_DATA_*`。
    ///
    /// # Safety
    /// `T` 必须是头文件里这一项写明的输出类型。
    unsafe fn get<T: Default>(&self, data: GhosttyTerminalData) -> T {
        let mut v = T::default();
        // SAFETY: 由调用方保证类型匹配。
        unsafe {
            check(
                ghostty_terminal_get(self.t, data, &mut v as *mut T as *mut c_void),
                "ghostty_terminal_get",
            );
        }
        v
    }

    fn cell(&self, x: u16, y: u16) -> (Cell, bool) {
        // SAFETY: grid ref 只在两次修改之间有效；这里拿到后立刻读完，期间不修改终端。
        // 每个输出指针的类型都和头文件里 `Output type` 的说明一致。
        unsafe {
            let point = GhosttyPoint {
                tag: GHOSTTY_POINT_TAG_ACTIVE,
                value: GhosttyPointValue {
                    coordinate: GhosttyPointCoordinate { x, y: y as u32 },
                },
            };
            let mut gref = GhosttyGridRef {
                size: size_of::<GhosttyGridRef>(),
                node: ptr::null_mut(),
                x: 0,
                y: 0,
            };
            check(
                ghostty_terminal_grid_ref(self.t, point, &mut gref),
                "ghostty_terminal_grid_ref",
            );

            let mut raw: GhosttyCell = 0;
            check(
                ghostty_grid_ref_cell(&gref, &mut raw),
                "ghostty_grid_ref_cell",
            );
            let cell_get = |data, out: *mut c_void| {
                check(ghostty_cell_get(raw, data, out), "ghostty_cell_get")
            };

            let mut wide: GhosttyCellWide = 0;
            cell_get(GHOSTTY_CELL_DATA_WIDE, &mut wide as *mut _ as *mut c_void);
            let mut tag: GhosttyCellContentTag = 0;
            cell_get(
                GHOSTTY_CELL_DATA_CONTENT_TAG,
                &mut tag as *mut _ as *mut c_void,
            );

            let mut cps = [0u32; 32];
            let mut n = 0usize;
            check(
                ghostty_grid_ref_graphemes(&gref, cps.as_mut_ptr(), cps.len(), &mut n),
                "ghostty_grid_ref_graphemes",
            );
            let text: String = cps[..n].iter().filter_map(|&c| char::from_u32(c)).collect();

            let mut st: GhosttyStyle = std::mem::zeroed();
            st.size = size_of::<GhosttyStyle>();
            check(
                ghostty_grid_ref_style(&gref, &mut st),
                "ghostty_grid_ref_style",
            );
            let mut style = Style {
                fg: style_color(&st.fg_color),
                bg: style_color(&st.bg_color),
                underline_color: style_color(&st.underline_color),
                attrs: [
                    (st.bold, attr::BOLD),
                    (st.italic, attr::ITALIC),
                    (st.faint, attr::FAINT),
                    (st.blink, attr::BLINK),
                    (st.inverse, attr::INVERSE),
                    (st.invisible, attr::INVISIBLE),
                    (st.strikethrough, attr::STRIKE),
                    (st.overline, attr::OVERLINE),
                ]
                .into_iter()
                .filter(|(on, _)| *on)
                .fold(0, |acc, (_, a)| acc | a),
                underline: match st.underline {
                    GHOSTTY_SGR_UNDERLINE_SINGLE => Underline::Single,
                    GHOSTTY_SGR_UNDERLINE_DOUBLE => Underline::Double,
                    GHOSTTY_SGR_UNDERLINE_CURLY => Underline::Curly,
                    GHOSTTY_SGR_UNDERLINE_DOTTED => Underline::Dotted,
                    GHOSTTY_SGR_UNDERLINE_DASHED => Underline::Dashed,
                    _ => Underline::None,
                },
            };
            // 只有背景色、没有文字的格子（擦除时产生）不走样式表，背景色存在格子里。
            match tag {
                GHOSTTY_CELL_CONTENT_BG_COLOR_PALETTE => {
                    let mut i: GhosttyColorPaletteIndex = 0;
                    cell_get(
                        GHOSTTY_CELL_DATA_COLOR_PALETTE,
                        &mut i as *mut _ as *mut c_void,
                    );
                    style.bg = Color::Indexed(i);
                }
                GHOSTTY_CELL_CONTENT_BG_COLOR_RGB => {
                    let mut c: GhosttyColorRgb = std::mem::zeroed();
                    cell_get(GHOSTTY_CELL_DATA_COLOR_RGB, &mut c as *mut _ as *mut c_void);
                    style.bg = Color::Rgb(c.r, c.g, c.b);
                }
                _ => {}
            }

            let mut row: GhosttyRow = 0;
            check(
                ghostty_grid_ref_row(&gref, &mut row),
                "ghostty_grid_ref_row",
            );
            let mut wrap = false;
            check(
                ghostty_row_get(
                    row,
                    GHOSTTY_ROW_DATA_WRAP,
                    &mut wrap as *mut bool as *mut c_void,
                ),
                "ghostty_row_get",
            );

            let wide = match wide {
                GHOSTTY_CELL_WIDE_WIDE => Wide::Wide,
                GHOSTTY_CELL_WIDE_SPACER_TAIL => Wide::Spacer,
                GHOSTTY_CELL_WIDE_SPACER_HEAD => Wide::SpacerHead,
                _ => Wide::Narrow,
            };
            (Cell { text, wide, style }, wrap)
        }
    }
}

fn style_color(c: &GhosttyStyleColor) -> Color {
    // SAFETY: union 的哪个成员有效由 tag 决定。
    unsafe {
        match c.tag {
            GHOSTTY_STYLE_COLOR_PALETTE => Color::Indexed(c.value.palette),
            GHOSTTY_STYLE_COLOR_RGB => {
                let rgb = c.value.rgb;
                Color::Rgb(rgb.r, rgb.g, rgb.b)
            }
            _ => Color::Default,
        }
    }
}

impl Drop for Ghostty {
    fn drop(&mut self) {
        // SAFETY: 句柄由 ghostty_terminal_new 创建，只释放一次。
        unsafe { ghostty_terminal_free(self.t) }
    }
}

impl Reference for Ghostty {
    fn name(&self) -> &'static str {
        "ghostty"
    }

    fn feed(&mut self, bytes: &[u8]) {
        // SAFETY: 指针和长度来自同一个切片。
        unsafe { ghostty_terminal_vt_write(self.t, bytes.as_ptr(), bytes.len()) }
    }

    fn resize(&mut self, cols: u16, rows: u16) {
        // SAFETY: 句柄有效；像素尺寸只影响尺寸报告，给一个固定值。
        unsafe {
            check(
                ghostty_terminal_resize(self.t, cols, rows, 8, 16),
                "ghostty_terminal_resize",
            )
        }
    }

    fn dump(&mut self) -> Dump {
        // SAFETY: 每一项的输出类型都按头文件的 `Output type` 说明。
        let (cols, rows, x, y, pending_wrap, visible, screen, history) = unsafe {
            (
                self.get::<u16>(GHOSTTY_TERMINAL_DATA_COLS),
                self.get::<u16>(GHOSTTY_TERMINAL_DATA_ROWS),
                self.get::<u16>(GHOSTTY_TERMINAL_DATA_CURSOR_X),
                self.get::<u16>(GHOSTTY_TERMINAL_DATA_CURSOR_Y),
                self.get::<bool>(GHOSTTY_TERMINAL_DATA_CURSOR_PENDING_WRAP),
                self.get::<bool>(GHOSTTY_TERMINAL_DATA_CURSOR_VISIBLE),
                self.get::<GhosttyTerminalScreen>(GHOSTTY_TERMINAL_DATA_ACTIVE_SCREEN),
                self.get::<usize>(GHOSTTY_TERMINAL_DATA_SCROLLBACK_ROWS),
            )
        };
        let lines = (0..rows)
            .map(|y| {
                let mut wrapped = false;
                let cells = (0..cols)
                    .map(|x| {
                        let (cell, wrap) = self.cell(x, y);
                        wrapped = wrap;
                        cell
                    })
                    .collect();
                Line { cells, wrapped }
            })
            .collect();
        Dump {
            cols,
            rows,
            cursor: Cursor {
                row: y,
                col: x,
                pending_wrap,
                visible,
            },
            alt_screen: screen == GHOSTTY_TERMINAL_SCREEN_ALTERNATE,
            history,
            lines,
        }
    }
}
