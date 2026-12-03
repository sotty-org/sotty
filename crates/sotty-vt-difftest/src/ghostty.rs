//! libghostty-vt 作为主参照（Ghostty @ 765ea37，MIT，Copyright (c) 2024 Mitchell Hashimoto,
//! Ghostty contributors，全文见 crate 根目录的 LICENSE-GHOSTTY）。
//!
//! 绑定由 build.rs 用 bindgen 从 `include/ghostty/vt.h` 生成。这里逐格用 grid_ref API 读屏幕：
//! 头文件说它不适合渲染循环，但测试里一屏几千格完全够用。

use std::ffi::c_void;
use std::ptr;

use crate::{Cell, Color, Cursor, Dump, Line, PromptRow, Reference, Style, Underline, Wide, attr};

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
    /// 回调的 userdata。回调拿到的是它的地址，所以要放在 Box 里，`Ghostty` 移动后这个地址也不变。
    shared: Box<Shared>,
}

#[derive(Default)]
struct Shared {
    /// 写回 PTY 的应答，由 WRITE_PTY 回调追加。
    replies: Vec<u8>,
    /// `CSI ? 996 n` 报告的配色方案；None 时不应答。
    scheme: Option<GhosttyColorScheme>,
}

unsafe extern "C" fn on_write_pty(
    _t: GhosttyTerminal,
    userdata: *mut c_void,
    data: *const u8,
    len: usize,
) {
    // SAFETY: userdata 是 `Ghostty::shared` 的地址，终端活着时它一直有效；data/len 由库保证。
    unsafe {
        let shared = &mut *(userdata as *mut Shared);
        shared
            .replies
            .extend_from_slice(std::slice::from_raw_parts(data, len));
    }
}

unsafe extern "C" fn on_color_scheme(
    _t: GhosttyTerminal,
    userdata: *mut c_void,
    out: *mut GhosttyColorScheme,
) -> bool {
    // SAFETY: 同 on_write_pty；out 由库保证可写。
    unsafe {
        let shared = &*(userdata as *const Shared);
        shared.scheme.map(|s| *out = s).is_some()
    }
}

/// DA1 和 sotty-vt 一样报 `CSI ? 62 ; 22 ; 52 c`，这样应答可以逐字节比较。
unsafe extern "C" fn on_device_attributes(
    _t: GhosttyTerminal,
    _userdata: *mut c_void,
    out: *mut GhosttyDeviceAttributes,
) -> bool {
    // SAFETY: out 由库保证可写；结构体全是整数，全零是合法值。
    unsafe {
        let mut attrs: GhosttyDeviceAttributes = std::mem::zeroed();
        attrs.primary.conformance_level = 62;
        attrs.primary.features[..2].copy_from_slice(&[22, 52]);
        attrs.primary.num_features = 2;
        *out = attrs;
    }
    true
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
            // 2027 默认打开，RIS 之后也是开：和 Ghostty app（grapheme-width-method = unicode）、和
            // sotty-vt 的默认一致。libghostty-vt 自己默认关。
            let grapheme = GhosttyTerminalModeConfig {
                mode: 2027,
                value: true,
            };
            check(
                ghostty_terminal_set(
                    t,
                    GHOSTTY_TERMINAL_OPT_MODE_DEFAULT,
                    &grapheme as *const GhosttyTerminalModeConfig as *const c_void,
                ),
                "ghostty_terminal_set",
            );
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
        let mut shared = Box::<Shared>::default();
        // SAFETY: userdata 指向的 Shared 和终端同生共死（见 Drop 的顺序）；回调签名和头文件一致。
        unsafe {
            check(
                ghostty_terminal_set(
                    t,
                    GHOSTTY_TERMINAL_OPT_USERDATA,
                    &mut *shared as *mut Shared as *const c_void,
                ),
                "ghostty_terminal_set",
            );
            let write: GhosttyTerminalWritePtyFn = Some(on_write_pty);
            let scheme: GhosttyTerminalColorSchemeFn = Some(on_color_scheme);
            let da: GhosttyTerminalDeviceAttributesFn = Some(on_device_attributes);
            for (opt, cb) in [
                (
                    GHOSTTY_TERMINAL_OPT_WRITE_PTY,
                    write.map(|f| f as *const c_void),
                ),
                (
                    GHOSTTY_TERMINAL_OPT_COLOR_SCHEME,
                    scheme.map(|f| f as *const c_void),
                ),
                (
                    GHOSTTY_TERMINAL_OPT_DEVICE_ATTRIBUTES,
                    da.map(|f| f as *const c_void),
                ),
            ] {
                check(
                    ghostty_terminal_set(t, opt, cb.unwrap_or(ptr::null())),
                    "ghostty_terminal_set",
                );
            }
        }
        Self { t, shared }
    }

    /// 取走到目前为止写回 PTY 的应答。
    pub fn take_replies(&mut self) -> Vec<u8> {
        std::mem::take(&mut self.shared.replies)
    }

    /// `CSI ? 996 n` 报告的配色方案：true 为浅色，false 为深色，None 不应答。
    pub fn set_color_scheme(&mut self, light: Option<bool>) {
        self.shared.scheme = light.map(|l| {
            if l {
                GHOSTTY_COLOR_SCHEME_LIGHT
            } else {
                GHOSTTY_COLOR_SCHEME_DARK
            }
        });
    }

    /// 设置默认前景、背景、光标色和 256 色调色板（OSC 104/110/111/112 恢复到这些值）。
    pub fn set_palette(&mut self, p: &sotty_core::Palette) {
        let rgb = |c: sotty_core::Rgb| GhosttyColorRgb {
            r: c.r,
            g: c.g,
            b: c.b,
        };
        let (fg, bg) = (rgb(p.fg), rgb(p.bg));
        let cursor = p.cursor.map(rgb);
        let indexed: [GhosttyColorRgb; 256] = std::array::from_fn(|i| rgb(p.indexed[i]));
        // SAFETY: 输入类型分别是 GhosttyColorRgb* 和 GhosttyColorRgb[256]*，NULL 表示不设。
        unsafe {
            for (opt, v) in [
                (
                    GHOSTTY_TERMINAL_OPT_COLOR_FOREGROUND,
                    &fg as *const GhosttyColorRgb as *const c_void,
                ),
                (
                    GHOSTTY_TERMINAL_OPT_COLOR_BACKGROUND,
                    &bg as *const GhosttyColorRgb as *const c_void,
                ),
                (
                    GHOSTTY_TERMINAL_OPT_COLOR_CURSOR,
                    cursor.as_ref().map_or(ptr::null(), |c| {
                        c as *const GhosttyColorRgb as *const c_void
                    }),
                ),
                (
                    GHOSTTY_TERMINAL_OPT_COLOR_PALETTE,
                    &indexed as *const [GhosttyColorRgb; 256] as *const c_void,
                ),
            ] {
                check(ghostty_terminal_set(self.t, opt, v), "ghostty_terminal_set");
            }
        }
    }

    /// 改尺寸，同时给出格子的像素尺寸（kitty graphics 按它算摆放占几格）。
    pub fn resize_px(&mut self, cols: u16, rows: u16, cell_w: u32, cell_h: u32) {
        // SAFETY: 句柄有效。
        unsafe {
            check(
                ghostty_terminal_resize(self.t, cols, rows, cell_w, cell_h),
                "ghostty_terminal_resize",
            )
        }
    }

    /// 设置 kitty 图片仓库的字节上限（0 关闭 kitty graphics）。
    pub fn set_kitty_storage_limit(&mut self, bytes: u64) {
        // SAFETY: 输入类型是 uint64_t*。
        unsafe {
            check(
                ghostty_terminal_set(
                    self.t,
                    GHOSTTY_TERMINAL_OPT_KITTY_IMAGE_STORAGE_LIMIT,
                    &bytes as *const u64 as *const c_void,
                ),
                "ghostty_terminal_set",
            )
        }
    }

    /// 应答 DECRQCRA（默认不应答，关着时 XTCHECKSUM 也忽略）。
    pub fn set_checksum_reports(&mut self, on: bool) {
        // SAFETY: 输入类型是 bool*。
        unsafe {
            check(
                ghostty_terminal_set(
                    self.t,
                    GHOSTTY_TERMINAL_OPT_XT_CHECKSUM_REPORT,
                    &on as *const bool as *const c_void,
                ),
                "ghostty_terminal_set",
            )
        }
    }

    fn kitty(&self) -> GhosttyKittyGraphics {
        // SAFETY: 输出类型是 GhosttyKittyGraphics*。
        unsafe { self.get::<GhosttyKittyGraphics>(GHOSTTY_TERMINAL_DATA_KITTY_GRAPHICS) }
    }

    /// 当前屏幕的仓库里 `ids` 中存在的图片，按 id 排序。libghostty 没有遍历图片的接口，只能按 id 查。
    pub fn kitty_images(
        &self,
        ids: impl IntoIterator<Item = u32>,
    ) -> Vec<sotty_vt::KittyImageInfo> {
        let g = self.kitty();
        let mut ids: Vec<u32> = ids.into_iter().collect();
        ids.sort_unstable();
        ids.dedup();
        ids.into_iter()
            .filter_map(|id| {
                // SAFETY: g 在下一次修改终端之前有效；每一项的输出类型是 uint32_t*。
                unsafe {
                    let img = ghostty_kitty_graphics_image(g, id);
                    if img.is_null() {
                        return None;
                    }
                    let get = |data| {
                        let mut v = 0u32;
                        check(
                            ghostty_kitty_graphics_image_get(
                                img,
                                data,
                                &mut v as *mut u32 as *mut c_void,
                            ),
                            "ghostty_kitty_graphics_image_get",
                        );
                        v
                    };
                    Some(sotty_vt::KittyImageInfo {
                        id: get(GHOSTTY_KITTY_IMAGE_DATA_ID),
                        number: get(GHOSTTY_KITTY_IMAGE_DATA_NUMBER),
                        width: get(GHOSTTY_KITTY_IMAGE_DATA_WIDTH),
                        height: get(GHOSTTY_KITTY_IMAGE_DATA_HEIGHT),
                    })
                }
            })
            .collect()
    }

    /// 当前屏幕上的全部摆放，排序方式和 `sotty_vt::Terminal::kitty_placements` 一样。
    pub fn kitty_placements(&self) -> Vec<sotty_vt::KittyPlacementInfo> {
        let g = self.kitty();
        let mut out = Vec::new();
        // SAFETY: 迭代器先创建再由仓库填充，用完释放；每一项的输出类型按头文件。
        unsafe {
            let mut it: GhosttyKittyGraphicsPlacementIterator = ptr::null_mut();
            check(
                ghostty_kitty_graphics_placement_iterator_new(ptr::null(), &mut it),
                "ghostty_kitty_graphics_placement_iterator_new",
            );
            check(
                ghostty_kitty_graphics_get(
                    g,
                    GHOSTTY_KITTY_GRAPHICS_DATA_PLACEMENT_ITERATOR,
                    &mut it as *mut _ as *mut c_void,
                ),
                "ghostty_kitty_graphics_get",
            );
            while ghostty_kitty_graphics_placement_next(it) {
                let u32_of = |data| {
                    let mut v = 0u32;
                    check(
                        ghostty_kitty_graphics_placement_get(
                            it,
                            data,
                            &mut v as *mut u32 as *mut c_void,
                        ),
                        "ghostty_kitty_graphics_placement_get",
                    );
                    v
                };
                let image_id = u32_of(GHOSTTY_KITTY_GRAPHICS_PLACEMENT_DATA_IMAGE_ID);
                let placement_id = u32_of(GHOSTTY_KITTY_GRAPHICS_PLACEMENT_DATA_PLACEMENT_ID);
                let offset_px = (
                    u32_of(GHOSTTY_KITTY_GRAPHICS_PLACEMENT_DATA_X_OFFSET),
                    u32_of(GHOSTTY_KITTY_GRAPHICS_PLACEMENT_DATA_Y_OFFSET),
                );
                let mut is_virtual = false;
                check(
                    ghostty_kitty_graphics_placement_get(
                        it,
                        GHOSTTY_KITTY_GRAPHICS_PLACEMENT_DATA_IS_VIRTUAL,
                        &mut is_virtual as *mut bool as *mut c_void,
                    ),
                    "ghostty_kitty_graphics_placement_get",
                );
                let mut z = 0i32;
                check(
                    ghostty_kitty_graphics_placement_get(
                        it,
                        GHOSTTY_KITTY_GRAPHICS_PLACEMENT_DATA_Z,
                        &mut z as *mut i32 as *mut c_void,
                    ),
                    "ghostty_kitty_graphics_placement_get",
                );
                let img = ghostty_kitty_graphics_image(g, image_id);
                // SAFETY: 纯整数和 bool 的 C 结构体，全零是合法值。
                let mut info: GhosttyKittyGraphicsPlacementRenderInfo = std::mem::zeroed();
                info.size = std::mem::size_of::<GhosttyKittyGraphicsPlacementRenderInfo>();
                if !img.is_null() {
                    check(
                        ghostty_kitty_graphics_placement_render_info(it, img, self.t, &mut info),
                        "ghostty_kitty_graphics_placement_render_info",
                    );
                }
                out.push(sotty_vt::KittyPlacementInfo {
                    image_id,
                    placement_id,
                    is_virtual,
                    offset_px,
                    src: (
                        info.source_x,
                        info.source_y,
                        info.source_width,
                        info.source_height,
                    ),
                    z,
                    viewport: (!is_virtual).then_some((info.viewport_col, info.viewport_row)),
                    size_px: (info.pixel_width, info.pixel_height),
                    grid: (info.grid_cols, info.grid_rows),
                });
            }
            ghostty_kitty_graphics_placement_iterator_free(it);
        }
        out.sort_by_key(|p| (p.image_id, p.placement_id, p.viewport));
        out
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

    /// scrollback 行数，不像 `dump` 那样把内容读出来。基准用。
    pub fn history(&self) -> usize {
        // SAFETY: SCROLLBACK_ROWS 的输出类型是 usize。
        unsafe { self.get::<usize>(GHOSTTY_TERMINAL_DATA_SCROLLBACK_ROWS) }
    }

    /// 光标在不在提示符上（`cursorIsAtPrompt`：alt screen 上总是否；光标行有提示符标记，或者
    /// 光标的语义区是提示符或输入，就算在）。⌘K 据此决定要不要让 shell 重画提示符。
    pub fn cursor_at_prompt(&self) -> bool {
        // SAFETY: CURSOR_AT_PROMPT 的输出类型是 bool。
        unsafe { self.get::<bool>(GHOSTTY_TERMINAL_DATA_CURSOR_AT_PROMPT) }
    }

    /// 活动区第 `y` 行的提示符标记（`GHOSTTY_ROW_DATA_SEMANTIC_PROMPT`）。
    pub fn prompt_row(&self, y: u16) -> PromptRow {
        let mut v: GhosttyRowSemanticPrompt = 0;
        // SAFETY: SEMANTIC_PROMPT 的输出类型是 GhosttyRowSemanticPrompt。
        unsafe {
            self.row_get(
                y,
                GHOSTTY_ROW_DATA_SEMANTIC_PROMPT,
                &mut v as *mut GhosttyRowSemanticPrompt as *mut c_void,
            )
        };
        match v {
            GHOSTTY_ROW_SEMANTIC_PROMPT => PromptRow::Prompt,
            GHOSTTY_ROW_SEMANTIC_PROMPT_CONTINUATION => PromptRow::Continuation,
            _ => PromptRow::None,
        }
    }

    /// 活动区第 `y` 行是不是续行（`GHOSTTY_ROW_DATA_WRAP_CONTINUATION`）。
    pub fn wrap_continuation(&self, y: u16) -> bool {
        let mut v = false;
        // SAFETY: WRAP_CONTINUATION 的输出类型是 bool。
        unsafe {
            self.row_get(
                y,
                GHOSTTY_ROW_DATA_WRAP_CONTINUATION,
                &mut v as *mut bool as *mut c_void,
            )
        };
        v
    }

    /// 读活动区第 `y` 行的一项行数据。
    ///
    /// # Safety
    ///
    /// `out` 要指向 `data` 对应的输出类型。
    unsafe fn row_get(&self, y: u16, data: GhosttyRowData, out: *mut c_void) {
        // SAFETY: 同 `cell`：grid ref 拿到后立刻读完；`out` 的类型由调用方保证。
        unsafe {
            let point = GhosttyPoint {
                tag: GHOSTTY_POINT_TAG_ACTIVE,
                value: GhosttyPointValue {
                    coordinate: GhosttyPointCoordinate { x: 0, y: y as u32 },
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
            let mut row: GhosttyRow = 0;
            check(
                ghostty_grid_ref_row(&gref, &mut row),
                "ghostty_grid_ref_row",
            );
            check(ghostty_row_get(row, data, out), "ghostty_row_get");
        }
    }

    /// scrollback 的每一行（从最老的一行起），格式同 `dump` 的 `lines`。reflow 的差分测试用。
    pub fn history_lines(&self) -> Vec<Line> {
        // SAFETY: COLS 的输出类型是 u16。
        let cols = unsafe { self.get::<u16>(GHOSTTY_TERMINAL_DATA_COLS) };
        (0..self.history() as u32)
            .map(|y| {
                let mut wrapped = false;
                let cells = (0..cols)
                    .map(|x| {
                        let (cell, wrap) = self.cell_at(GHOSTTY_POINT_TAG_HISTORY, x, y);
                        wrapped = wrap;
                        cell
                    })
                    .collect();
                Line { cells, wrapped }
            })
            .collect()
    }

    /// 按 sotty 的 [`sotty_core::ViewportScroll`] 滚动视口：sotty 的 `Lines` 正数往上，libghostty 的 delta
    /// 负数往上。
    pub fn scroll_viewport(&mut self, scroll: sotty_core::ViewportScroll) {
        use sotty_core::ViewportScroll as S;
        // SAFETY: ROWS 的输出类型是 u16。
        let rows = unsafe { self.get::<u16>(GHOSTTY_TERMINAL_DATA_ROWS) } as isize;
        let (tag, value) = match scroll {
            S::Lines(n) => (
                GHOSTTY_SCROLL_VIEWPORT_DELTA,
                GhosttyTerminalScrollViewportValue { delta: -n as isize },
            ),
            S::Pages(n) => (
                GHOSTTY_SCROLL_VIEWPORT_DELTA,
                GhosttyTerminalScrollViewportValue {
                    delta: -n as isize * rows,
                },
            ),
            S::Top => (
                GHOSTTY_SCROLL_VIEWPORT_TOP,
                GhosttyTerminalScrollViewportValue { delta: 0 },
            ),
            S::Bottom => (
                GHOSTTY_SCROLL_VIEWPORT_BOTTOM,
                GhosttyTerminalScrollViewportValue { delta: 0 },
            ),
            S::PrevPrompt => (
                GHOSTTY_SCROLL_VIEWPORT_DELTA_PROMPT,
                GhosttyTerminalScrollViewportValue { delta_prompt: -1 },
            ),
            S::NextPrompt => (
                GHOSTTY_SCROLL_VIEWPORT_DELTA_PROMPT,
                GhosttyTerminalScrollViewportValue { delta_prompt: 1 },
            ),
            // 搜索跳到匹配，libghostty 的 C API 没有对应的操作；差分测试不生成它。
            S::Reveal(_) => return,
        };
        // SAFETY: 句柄有效，联合体按 tag 填了对应的字段。
        unsafe {
            ghostty_terminal_scroll_viewport(self.t, GhosttyTerminalScrollViewport { tag, value })
        }
    }

    /// 视口顶行在整个屏幕里的行号（滚动条的 offset）。
    pub fn viewport_top(&self) -> usize {
        let mut bar = GhosttyTerminalScrollbar {
            total: 0,
            offset: 0,
            len: 0,
        };
        // SAFETY: SCROLLBAR 的输出类型是 GhosttyTerminalScrollbar。
        unsafe {
            check(
                ghostty_terminal_get(
                    self.t,
                    GHOSTTY_TERMINAL_DATA_SCROLLBAR,
                    &mut bar as *mut GhosttyTerminalScrollbar as *mut c_void,
                ),
                "ghostty_terminal_get",
            )
        };
        bar.offset as usize
    }

    /// 视口里的每一行，格式同 `dump` 的 `lines`（`dump` 读的是活动区）。
    pub fn viewport_lines(&self) -> Vec<Line> {
        // SAFETY: COLS、ROWS 的输出类型是 u16。
        let (cols, rows) = unsafe {
            (
                self.get::<u16>(GHOSTTY_TERMINAL_DATA_COLS),
                self.get::<u16>(GHOSTTY_TERMINAL_DATA_ROWS),
            )
        };
        (0..rows as u32)
            .map(|y| {
                let mut wrapped = false;
                let cells = (0..cols)
                    .map(|x| {
                        let (cell, wrap) = self.cell_at(GHOSTTY_POINT_TAG_VIEWPORT, x, y);
                        wrapped = wrap;
                        cell
                    })
                    .collect();
                Line { cells, wrapped }
            })
            .collect()
    }

    /// 在整个屏幕的 (`row`, `col`) 放一个跟踪点，和 libghostty 的选区端点是同一套机制。
    pub fn track(&mut self, row: usize, col: u16) -> Pin {
        let point = GhosttyPoint {
            tag: GHOSTTY_POINT_TAG_SCREEN,
            value: GhosttyPointValue {
                coordinate: GhosttyPointCoordinate {
                    x: col,
                    y: row as u32,
                },
            },
        };
        let mut r: GhosttyTrackedGridRef = ptr::null_mut();
        // SAFETY: 句柄有效，输出指针可写。
        unsafe {
            check(
                ghostty_terminal_grid_ref_track(self.t, point, &mut r),
                "ghostty_terminal_grid_ref_track",
            )
        };
        Pin(r)
    }

    /// 整个屏幕里 (`row`, `col`) 那一格的 grid ref，在下一次修改终端之前有效。
    fn grid_ref(&self, (row, col): (usize, u16)) -> GhosttyGridRef {
        let point = GhosttyPoint {
            tag: GHOSTTY_POINT_TAG_SCREEN,
            value: GhosttyPointValue {
                coordinate: GhosttyPointCoordinate {
                    x: col,
                    y: row as u32,
                },
            },
        };
        let mut r = GhosttyGridRef {
            size: size_of::<GhosttyGridRef>(),
            node: ptr::null_mut(),
            x: 0,
            y: 0,
        };
        // SAFETY: 句柄有效，输出指针可写。
        unsafe {
            check(
                ghostty_terminal_grid_ref(self.t, point, &mut r),
                "ghostty_terminal_grid_ref",
            )
        };
        r
    }

    /// grid ref 在整个屏幕里的 (行, 列)。`r` 必须是这个终端上次修改以后取的。
    fn screen_point(&self, r: &GhosttyGridRef) -> (usize, u16) {
        let mut c = GhosttyPointCoordinate { x: 0, y: 0 };
        // SAFETY: 调用方保证 grid ref 有效；输出指针可写。
        unsafe {
            check(
                ghostty_terminal_point_from_grid_ref(self.t, r, GHOSTTY_POINT_TAG_SCREEN, &mut c),
                "ghostty_terminal_point_from_grid_ref",
            )
        };
        (c.y as usize, c.x)
    }

    /// 把活动屏的选区设成整个屏幕里 `a` 到 `b`（行, 列），`rectangle` 是矩形选区。
    pub fn select(&mut self, a: (usize, u16), b: (usize, u16), rectangle: bool) {
        let sel = GhosttySelection {
            size: size_of::<GhosttySelection>(),
            start: self.grid_ref(a),
            end: self.grid_ref(b),
            rectangle,
        };
        // SAFETY: SELECTION 的输入类型是 GhosttySelection*；grid ref 是刚取的，期间没有修改终端。
        unsafe {
            check(
                ghostty_terminal_set(
                    self.t,
                    GHOSTTY_TERMINAL_OPT_SELECTION,
                    &sel as *const GhosttySelection as *const c_void,
                ),
                "ghostty_terminal_set",
            )
        };
    }

    /// libghostty 在整个屏幕里 `at`（行, 列）上选词得到的两端 (start, end)，不设成当前选区；那一格没有
    /// 可选的内容（没写过的空格子）时返回 None。`boundaries` 是分词的边界字符，None 用 libghostty 的
    /// 缺省值。
    pub fn select_word(
        &self,
        at: (usize, u16),
        boundaries: Option<&[u32]>,
    ) -> Option<((usize, u16), (usize, u16))> {
        let b = boundaries.unwrap_or(&[]);
        let opts = GhosttyTerminalSelectWordOptions {
            size: size_of::<GhosttyTerminalSelectWordOptions>(),
            ref_: self.grid_ref(at),
            boundary_codepoints: if b.is_empty() {
                ptr::null()
            } else {
                b.as_ptr()
            },
            boundary_codepoints_len: b.len(),
        };
        let empty = GhosttyGridRef {
            size: size_of::<GhosttyGridRef>(),
            node: ptr::null_mut(),
            x: 0,
            y: 0,
        };
        let mut sel = GhosttySelection {
            size: size_of::<GhosttySelection>(),
            start: empty,
            end: empty,
            rectangle: false,
        };
        // SAFETY: grid ref 是刚取的，期间没有修改终端；边界字符的指针和长度来自同一个切片，调用期间
        // 有效；输出的 grid ref 立刻换算成坐标。
        let rc = unsafe { ghostty_terminal_select_word(self.t, &opts, &mut sel) };
        if rc == GHOSTTY_NO_VALUE {
            return None;
        }
        check(rc, "ghostty_terminal_select_word");
        Some((self.screen_point(&sel.start), self.screen_point(&sel.end)))
    }

    /// 活动区 (`x`, `y`) 那一格的超链接，没有时返回 None。
    pub fn hyperlink(&self, x: u16, y: u16) -> Option<String> {
        let point = GhosttyPoint {
            tag: GHOSTTY_POINT_TAG_ACTIVE,
            value: GhosttyPointValue {
                coordinate: GhosttyPointCoordinate { x, y: y.into() },
            },
        };
        let mut gref = GhosttyGridRef {
            size: size_of::<GhosttyGridRef>(),
            node: ptr::null_mut(),
            x: 0,
            y: 0,
        };
        let mut buf = vec![0u8; 4096];
        let mut len = 0;
        // SAFETY: grid ref 拿到后立刻读完，期间不修改终端；缓冲区和长度来自同一个 Vec。
        unsafe {
            check(
                ghostty_terminal_grid_ref(self.t, point, &mut gref),
                "ghostty_terminal_grid_ref",
            );
            check(
                ghostty_grid_ref_hyperlink_uri(&gref, buf.as_mut_ptr(), buf.len(), &mut len),
                "ghostty_grid_ref_hyperlink_uri",
            );
        }
        buf.truncate(len);
        (len > 0).then(|| String::from_utf8_lossy(&buf).into_owned())
    }

    /// 清掉活动屏的选区。
    pub fn clear_selection(&mut self) {
        // SAFETY: SELECTION 传 NULL 表示清掉。
        unsafe {
            check(
                ghostty_terminal_set(self.t, GHOSTTY_TERMINAL_OPT_SELECTION, ptr::null()),
                "ghostty_terminal_set",
            )
        };
    }

    /// 活动屏选区的两端 (start, end)，行号是整个屏幕里的行号；没有选区时返回 None。
    pub fn selection_ends(&self) -> Option<((usize, u16), (usize, u16))> {
        let empty = GhosttyGridRef {
            size: size_of::<GhosttyGridRef>(),
            node: ptr::null_mut(),
            x: 0,
            y: 0,
        };
        let mut sel = GhosttySelection {
            size: size_of::<GhosttySelection>(),
            start: empty,
            end: empty,
            rectangle: false,
        };
        // SAFETY: SELECTION 的输出类型是 GhosttySelection；拿到的 grid ref 在下一次修改终端之前有效，
        // 这里立刻换算成坐标。
        let rc = unsafe {
            ghostty_terminal_get(
                self.t,
                GHOSTTY_TERMINAL_DATA_SELECTION,
                &mut sel as *mut GhosttySelection as *mut c_void,
            )
        };
        if rc == GHOSTTY_NO_VALUE {
            return None;
        }
        check(rc, "ghostty_terminal_get");
        Some((self.screen_point(&sel.start), self.screen_point(&sel.end)))
    }

    fn cell(&self, x: u16, y: u16) -> (Cell, bool) {
        self.cell_at(GHOSTTY_POINT_TAG_ACTIVE, x, y.into())
    }

    fn cell_at(&self, tag: GhosttyPointTag, x: u16, y: u32) -> (Cell, bool) {
        // SAFETY: grid ref 只在两次修改之间有效；这里拿到后立刻读完，期间不修改终端。
        // 每个输出指针的类型都和头文件里 `Output type` 的说明一致。
        unsafe {
            let point = GhosttyPoint {
                tag,
                value: GhosttyPointValue {
                    coordinate: GhosttyPointCoordinate { x, y },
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
            let mut protected = false;
            cell_get(
                GHOSTTY_CELL_DATA_PROTECTED,
                &mut protected as *mut _ as *mut c_void,
            );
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
            (
                Cell {
                    text,
                    wide,
                    style,
                    protected,
                },
                wrap,
            )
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

/// [`Ghostty::track`] 放的跟踪点。
pub struct Pin(GhosttyTrackedGridRef);

impl Pin {
    /// 现在在整个屏幕里的 (行, 列)，没有值时返回 None。
    pub fn point(&self) -> Option<(usize, u16)> {
        let mut c = GhosttyPointCoordinate { x: 0, y: 0 };
        // SAFETY: 句柄由 ghostty_terminal_grid_ref_track 创建，还没释放；输出指针可写。
        let rc =
            unsafe { ghostty_tracked_grid_ref_point(self.0, GHOSTTY_POINT_TAG_SCREEN, &mut c) };
        (rc == GHOSTTY_SUCCESS).then_some((c.y as usize, c.x))
    }
}

impl Drop for Pin {
    fn drop(&mut self) {
        // SAFETY: 只释放一次；头文件允许在终端释放之后再释放。
        unsafe { ghostty_tracked_grid_ref_free(self.0) }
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

    fn scrollback_lines(&mut self) -> Option<Vec<Line>> {
        Some(self.history_lines())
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

/// 给 libghostty 装上 PNG 解码回调（进程级，装一次即可）。只认测试自己生成的 PNG：
/// 8 位 RGB/RGBA、不隔行；其余返回 false，libghostty 按解码失败处理。
pub fn install_png_decoder() {
    unsafe extern "C" fn decode(
        _userdata: *mut c_void,
        allocator: *const GhosttyAllocator,
        data: *const u8,
        len: usize,
        out: *mut GhosttySysImage,
    ) -> bool {
        // SAFETY: data/len 由库保证有效；输出缓冲区按头文件要求用传入的 allocator 分配。
        unsafe {
            let Some((w, h, rgba)) = crate::png::decode(std::slice::from_raw_parts(data, len))
            else {
                return false;
            };
            let buf = ghostty_alloc(allocator, rgba.len());
            if buf.is_null() {
                return false;
            }
            ptr::copy_nonoverlapping(rgba.as_ptr(), buf, rgba.len());
            (*out).width = w;
            (*out).height = h;
            (*out).data = buf;
            (*out).data_len = rgba.len();
            true
        }
    }
    let f: GhosttySysDecodePngFn = Some(decode);
    // SAFETY: 值是函数指针本身，签名和头文件一致。
    unsafe {
        check(
            ghostty_sys_set(
                GHOSTTY_SYS_OPT_DECODE_PNG,
                f.map_or(ptr::null(), |f| f as *const c_void),
            ),
            "ghostty_sys_set",
        );
    }
}

/// libghostty 键盘编码器的选项。
#[derive(Clone, Copy, Debug, Default)]
pub struct KeyOptions {
    pub cursor_app: bool,
    pub keypad_app: bool,
    pub kitty_flags: u8,
    pub modify_other_keys_2: bool,
}

/// 用 libghostty 的编码器编码一次按键。`sotty_core::KeyEvent` 换算成 libghostty 的物理键加文本。
/// 认不出物理键时返回 None。
pub fn encode_key(ev: &sotty_core::KeyEvent, opts: KeyOptions) -> Option<Vec<u8>> {
    use sotty_core::{Key, KeyState, Modifiers};
    let key = physical_key(ev)?;
    // SAFETY: 编码器和事件都是本函数里创建并释放的；setopt 的值类型按头文件说明（bool / uint8_t / 枚举）。
    unsafe {
        let mut enc: GhosttyKeyEncoder = ptr::null_mut();
        check(
            ghostty_key_encoder_new(ptr::null(), &mut enc),
            "ghostty_key_encoder_new",
        );
        let set_bool =
            |opt, v: bool| ghostty_key_encoder_setopt(enc, opt, &v as *const bool as *const c_void);
        set_bool(
            GHOSTTY_KEY_ENCODER_OPT_CURSOR_KEY_APPLICATION,
            opts.cursor_app,
        );
        set_bool(
            GHOSTTY_KEY_ENCODER_OPT_KEYPAD_KEY_APPLICATION,
            opts.keypad_app,
        );
        set_bool(GHOSTTY_KEY_ENCODER_OPT_ALT_ESC_PREFIX, true);
        set_bool(
            GHOSTTY_KEY_ENCODER_OPT_MODIFY_OTHER_KEYS_STATE_2,
            opts.modify_other_keys_2,
        );
        let flags: u8 = opts.kitty_flags;
        ghostty_key_encoder_setopt(
            enc,
            GHOSTTY_KEY_ENCODER_OPT_KITTY_FLAGS,
            &flags as *const u8 as *const c_void,
        );
        let alt: GhosttyOptionAsAlt = GHOSTTY_OPTION_AS_ALT_TRUE;
        ghostty_key_encoder_setopt(
            enc,
            GHOSTTY_KEY_ENCODER_OPT_MACOS_OPTION_AS_ALT,
            &alt as *const _ as *const c_void,
        );

        let mut event: GhosttyKeyEvent = ptr::null_mut();
        check(
            ghostty_key_event_new(ptr::null(), &mut event),
            "ghostty_key_event_new",
        );
        ghostty_key_event_set_action(
            event,
            match ev.state {
                KeyState::Press => GHOSTTY_KEY_ACTION_PRESS,
                KeyState::Repeat => GHOSTTY_KEY_ACTION_REPEAT,
                KeyState::Release => GHOSTTY_KEY_ACTION_RELEASE,
            },
        );
        ghostty_key_event_set_key(event, key);
        let mut mods: u16 = 0;
        for (flag, bit) in [
            (Modifiers::SHIFT, GHOSTTY_MODS_SHIFT),
            (Modifiers::CTRL, GHOSTTY_MODS_CTRL),
            (Modifiers::ALT, GHOSTTY_MODS_ALT),
            (Modifiers::SUPER, GHOSTTY_MODS_SUPER),
            (Modifiers::CAPS_LOCK, GHOSTTY_MODS_CAPS_LOCK),
            (Modifiers::NUM_LOCK, GHOSTTY_MODS_NUM_LOCK),
        ] {
            if ev.mods.contains(flag) {
                mods |= bit as u16;
            }
        }
        ghostty_key_event_set_mods(event, mods);
        // 产生的文本因为 Shift 变了（a → A），Shift 就算被"消耗"了。
        let unshifted = match ev.unmodified {
            Key::Char(c) => Some(c),
            _ => None,
        };
        if let (Some(t), Some(u)) = (&ev.text, unshifted)
            && ev.mods.contains(Modifiers::SHIFT)
            && !t.starts_with(u)
        {
            ghostty_key_event_set_consumed_mods(event, GHOSTTY_MODS_SHIFT as u16);
        }
        if let Some(u) = unshifted {
            ghostty_key_event_set_unshifted_codepoint(event, u as u32);
        }
        if let Some(t) = &ev.text {
            ghostty_key_event_set_utf8(event, t.as_ptr() as *const std::os::raw::c_char, t.len());
        }
        let mut buf = [0u8; 128];
        let mut n = 0usize;
        let rc = ghostty_key_encoder_encode(
            enc,
            event,
            buf.as_mut_ptr() as *mut std::os::raw::c_char,
            buf.len(),
            &mut n,
        );
        ghostty_key_event_free(event);
        ghostty_key_encoder_free(enc);
        check(rc, "ghostty_key_encoder_encode");
        Some(buf[..n].to_vec())
    }
}

fn physical_key(ev: &sotty_core::KeyEvent) -> Option<GhosttyKey> {
    use sotty_core::{Key, KeyLocation, NamedKey as N};
    let numpad = ev.location == KeyLocation::Numpad;
    Some(match ev.logical {
        Key::Named(k) => match (k, numpad) {
            (N::Enter, true) => GHOSTTY_KEY_NUMPAD_ENTER,
            (N::Enter, _) => GHOSTTY_KEY_ENTER,
            (N::Tab, _) => GHOSTTY_KEY_TAB,
            (N::Backspace, _) => GHOSTTY_KEY_BACKSPACE,
            (N::Escape, _) => GHOSTTY_KEY_ESCAPE,
            (N::Insert, _) => GHOSTTY_KEY_INSERT,
            (N::Delete, _) => GHOSTTY_KEY_DELETE,
            (N::Home, _) => GHOSTTY_KEY_HOME,
            (N::End, _) => GHOSTTY_KEY_END,
            (N::PageUp, _) => GHOSTTY_KEY_PAGE_UP,
            (N::PageDown, _) => GHOSTTY_KEY_PAGE_DOWN,
            (N::ArrowUp, _) => GHOSTTY_KEY_ARROW_UP,
            (N::ArrowDown, _) => GHOSTTY_KEY_ARROW_DOWN,
            (N::ArrowLeft, _) => GHOSTTY_KEY_ARROW_LEFT,
            (N::ArrowRight, _) => GHOSTTY_KEY_ARROW_RIGHT,
            (N::F(n @ 1..=12), _) => GHOSTTY_KEY_F1 + (n as GhosttyKey - 1),
            (N::Shift, _) => GHOSTTY_KEY_SHIFT_LEFT,
            (N::Control, _) => GHOSTTY_KEY_CONTROL_LEFT,
            (N::Alt, _) => GHOSTTY_KEY_ALT_LEFT,
            (N::Super, _) => GHOSTTY_KEY_META_LEFT,
            _ => return None,
        },
        Key::Char(_) | Key::Unidentified => {
            let c = ev.base_layout.or(match ev.unmodified {
                sotty_core::Key::Char(c) => Some(c),
                _ => None,
            })?;
            if numpad {
                return Some(match c {
                    '0'..='9' => GHOSTTY_KEY_NUMPAD_0 + (c as GhosttyKey - '0' as GhosttyKey),
                    '+' => GHOSTTY_KEY_NUMPAD_ADD,
                    '-' => GHOSTTY_KEY_NUMPAD_SUBTRACT,
                    '*' => GHOSTTY_KEY_NUMPAD_MULTIPLY,
                    '/' => GHOSTTY_KEY_NUMPAD_DIVIDE,
                    '.' => GHOSTTY_KEY_NUMPAD_DECIMAL,
                    _ => return None,
                });
            }
            match c.to_ascii_lowercase() {
                c @ 'a'..='z' => GHOSTTY_KEY_A + (c as GhosttyKey - 'a' as GhosttyKey),
                c @ '0'..='9' => GHOSTTY_KEY_DIGIT_0 + (c as GhosttyKey - '0' as GhosttyKey),
                ' ' => GHOSTTY_KEY_SPACE,
                '[' => GHOSTTY_KEY_BRACKET_LEFT,
                ']' => GHOSTTY_KEY_BRACKET_RIGHT,
                '/' => GHOSTTY_KEY_SLASH,
                ';' => GHOSTTY_KEY_SEMICOLON,
                '-' => GHOSTTY_KEY_MINUS,
                '=' => GHOSTTY_KEY_EQUAL,
                ',' => GHOSTTY_KEY_COMMA,
                '.' => GHOSTTY_KEY_PERIOD,
                '\'' => GHOSTTY_KEY_QUOTE,
                '`' => GHOSTTY_KEY_BACKQUOTE,
                '\\' => GHOSTTY_KEY_BACKSLASH,
                _ => return None,
            }
        }
    })
}

/// libghostty 鼠标编码器的选项。格子 10×20 像素、没有内边距，`screen` 是整屏像素尺寸。
#[derive(Clone, Copy, Debug)]
pub struct MouseOptions {
    pub tracking: GhosttyMouseTrackingMode,
    pub format: GhosttyMouseFormat,
    pub any_button_pressed: bool,
    pub screen: (u32, u32),
}

pub const CELL_PX: (u32, u32) = (10, 20);

pub use sys::{
    GHOSTTY_MOUSE_FORMAT_SGR, GHOSTTY_MOUSE_FORMAT_SGR_PIXELS, GHOSTTY_MOUSE_FORMAT_URXVT,
    GHOSTTY_MOUSE_FORMAT_UTF8, GHOSTTY_MOUSE_FORMAT_X10, GHOSTTY_MOUSE_TRACKING_ANY,
    GHOSTTY_MOUSE_TRACKING_BUTTON, GHOSTTY_MOUSE_TRACKING_NORMAL, GHOSTTY_MOUSE_TRACKING_X10,
    GhosttyMouseFormat, GhosttyMouseTrackingMode,
};

/// 用 libghostty 的编码器编码一次鼠标事件（滚轮每格一个事件）。位置用 `ev.pixel`。
pub fn encode_mouse(ev: &sotty_core::MouseEvent, opts: MouseOptions) -> Vec<u8> {
    use sotty_core::{Modifiers, MouseButton as B, MouseEventKind as K};
    let button = |b: B| match b {
        B::Left => GHOSTTY_MOUSE_BUTTON_LEFT,
        B::Right => GHOSTTY_MOUSE_BUTTON_RIGHT,
        B::Middle => GHOSTTY_MOUSE_BUTTON_MIDDLE,
        B::Back => GHOSTTY_MOUSE_BUTTON_EIGHT,
        B::Forward => GHOSTTY_MOUSE_BUTTON_NINE,
    };
    // (动作, 按键)
    let mut actions: Vec<(GhosttyMouseAction, Option<GhosttyMouseButton>)> = Vec::new();
    match ev.kind {
        K::Press(b) => actions.push((GHOSTTY_MOUSE_ACTION_PRESS, Some(button(b)))),
        K::Release(b) => actions.push((GHOSTTY_MOUSE_ACTION_RELEASE, Some(button(b)))),
        K::Move { button: b } => actions.push((GHOSTTY_MOUSE_ACTION_MOTION, b.map(button))),
        K::Wheel { x, y } => {
            let v = if y > 0 {
                GHOSTTY_MOUSE_BUTTON_FOUR
            } else {
                GHOSTTY_MOUSE_BUTTON_FIVE
            };
            let h = if x > 0 {
                GHOSTTY_MOUSE_BUTTON_SEVEN
            } else {
                GHOSTTY_MOUSE_BUTTON_SIX
            };
            actions.extend((0..y.unsigned_abs()).map(|_| (GHOSTTY_MOUSE_ACTION_PRESS, Some(v))));
            actions.extend((0..x.unsigned_abs()).map(|_| (GHOSTTY_MOUSE_ACTION_PRESS, Some(h))));
        }
    }
    let mut out = Vec::new();
    // SAFETY: 编码器和事件都在本函数里创建和释放；setopt 的值类型按头文件说明。
    unsafe {
        let mut enc: GhosttyMouseEncoder = ptr::null_mut();
        check(
            ghostty_mouse_encoder_new(ptr::null(), &mut enc),
            "ghostty_mouse_encoder_new",
        );
        ghostty_mouse_encoder_setopt(
            enc,
            GHOSTTY_MOUSE_ENCODER_OPT_EVENT,
            &opts.tracking as *const _ as *const c_void,
        );
        ghostty_mouse_encoder_setopt(
            enc,
            GHOSTTY_MOUSE_ENCODER_OPT_FORMAT,
            &opts.format as *const _ as *const c_void,
        );
        let size = GhosttyMouseEncoderSize {
            size: size_of::<GhosttyMouseEncoderSize>(),
            screen_width: opts.screen.0,
            screen_height: opts.screen.1,
            cell_width: CELL_PX.0,
            cell_height: CELL_PX.1,
            padding_top: 0,
            padding_bottom: 0,
            padding_right: 0,
            padding_left: 0,
        };
        ghostty_mouse_encoder_setopt(
            enc,
            GHOSTTY_MOUSE_ENCODER_OPT_SIZE,
            &size as *const _ as *const c_void,
        );
        let pressed = opts.any_button_pressed;
        ghostty_mouse_encoder_setopt(
            enc,
            GHOSTTY_MOUSE_ENCODER_OPT_ANY_BUTTON_PRESSED,
            &pressed as *const bool as *const c_void,
        );
        let track = false;
        ghostty_mouse_encoder_setopt(
            enc,
            GHOSTTY_MOUSE_ENCODER_OPT_TRACK_LAST_CELL,
            &track as *const bool as *const c_void,
        );
        for (action, b) in actions {
            let mut event: GhosttyMouseEvent = ptr::null_mut();
            check(
                ghostty_mouse_event_new(ptr::null(), &mut event),
                "ghostty_mouse_event_new",
            );
            ghostty_mouse_event_set_action(event, action);
            match b {
                Some(b) => ghostty_mouse_event_set_button(event, b),
                None => ghostty_mouse_event_clear_button(event),
            }
            let mut mods: u16 = 0;
            for (flag, bit) in [
                (Modifiers::SHIFT, GHOSTTY_MODS_SHIFT),
                (Modifiers::CTRL, GHOSTTY_MODS_CTRL),
                (Modifiers::ALT, GHOSTTY_MODS_ALT),
                (Modifiers::SUPER, GHOSTTY_MODS_SUPER),
            ] {
                if ev.mods.contains(flag) {
                    mods |= bit as u16;
                }
            }
            ghostty_mouse_event_set_mods(event, mods);
            ghostty_mouse_event_set_position(
                event,
                GhosttyMousePosition {
                    x: ev.pixel.0 as f32,
                    y: ev.pixel.1 as f32,
                },
            );
            let mut buf = [0u8; 64];
            let mut n = 0usize;
            let rc = ghostty_mouse_encoder_encode(
                enc,
                event,
                buf.as_mut_ptr() as *mut std::os::raw::c_char,
                buf.len(),
                &mut n,
            );
            ghostty_mouse_event_free(event);
            check(rc, "ghostty_mouse_encoder_encode");
            out.extend_from_slice(&buf[..n]);
        }
        ghostty_mouse_encoder_free(enc);
    }
    out
}

/// libghostty 的粘贴编码（`ghostty_paste_encode`）和安全检查（`ghostty_paste_is_safe`）。
pub fn encode_paste(text: &str, bracketed: bool) -> (Vec<u8>, bool) {
    let mut data = text.as_bytes().to_vec();
    let mut buf = vec![0u8; data.len() * 2 + 64];
    let mut n = 0usize;
    // SAFETY: data 和 buf 都是本函数持有的可写缓冲，长度如实传入。
    unsafe {
        let safe = ghostty_paste_is_safe(data.as_ptr() as *const std::os::raw::c_char, data.len());
        check(
            ghostty_paste_encode(
                data.as_mut_ptr() as *mut std::os::raw::c_char,
                data.len(),
                bracketed,
                buf.as_mut_ptr() as *mut std::os::raw::c_char,
                buf.len(),
                &mut n,
            ),
            "ghostty_paste_encode",
        );
        buf.truncate(n);
        (buf, safe)
    }
}
