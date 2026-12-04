//! 渲染器和它的 C 接口：Mac 用的同一个 `sotty-render`，画在外壳给的 CAMetalLayer 上。

use std::ffi::{CStr, c_char, c_void};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};

use sotty_core::{Cell, GridSize, RenderSnapshot, Row};
use sotty_render::{
    FontConfig, FrameOutcome, GlyphConfig, GpuContext, PaneView, RenderConfig, Renderer,
};

use crate::Replica;

pub struct View {
    renderer: Renderer,
    snap: RenderSnapshot,
    pane: PaneView,
    /// 渲染器自己要求重画（字形加载完、光标闪烁）。
    wake: Arc<AtomicBool>,
    /// 手机自己的字号和这个字号下画布放得下的格子：手机打字时 Mac 上的终端改成这个尺寸。
    base_pt: f32,
    base: GridSize,
    /// 现在的字号是按哪个尺寸的终端缩的；终端比画布大（Mac 的尺寸）时缩小字号放下整个网格。
    fitted: (u16, u16),
    /// 上一帧画的行：[`sotty_view_moved`] 拿它和这一帧比。
    drawn: Vec<Row>,
}

impl View {
    fn fit(&mut self, cols: u16, rows: u16) {
        if self.fitted == (cols, rows) {
            return;
        }
        self.fitted = (cols, rows);
        let ratio = (f32::from(self.base.cols) / f32::from(cols.max(1)))
            .min(f32::from(self.base.rows) / f32::from(rows.max(1)))
            .min(1.0);
        // 留白不随字号缩，按比例算出来的字号偶尔差一格，放不下就再小一点。
        let mut pt = self.base_pt * ratio;
        for _ in 0..8 {
            match self.renderer.set_font_size(pt.max(1.0)) {
                Ok(g) if g.cols >= cols && g.rows >= rows => break,
                Ok(_) if pt > 1.0 => pt *= 0.97,
                _ => break,
            }
        }
        self.wake.store(true, Ordering::Relaxed);
    }
}

/// 在 `layer`（CAMetalLayer）上建渲染器，`width`、`height` 是物理像素。字体找不到时用 Menlo。
/// 失败（没有 GPU）返回空指针。
///
/// # Safety
/// `layer` 是活着的 CAMetalLayer，`family` 是 UTF-8 的 C 字符串；在主线程调用。
#[unsafe(no_mangle)]
pub unsafe extern "C" fn sotty_view_new(
    layer: *mut c_void,
    width: u32,
    height: u32,
    scale: f64,
    family: *const c_char,
    size_pt: f32,
) -> *mut View {
    let family = unsafe { CStr::from_ptr(family) }
        .to_string_lossy()
        .into_owned();
    let wake = Arc::new(AtomicBool::new(true));
    let woken = wake.clone();
    let cfg = RenderConfig {
        font: FontConfig {
            family,
            size_pt,
            ..Default::default()
        },
        // 每帧当场光栅化的预算比 Mac 的 1 ms 大：手机慢，滚到一行没见过的汉字时 1 ms 只画得了几个，
        // 剩下的先画成灰块，下一帧才变成字（2026-12-04 模拟器录屏里看得到）。晚一帧比闪一下好。
        glyphs: GlyphConfig {
            sync_budget: std::time::Duration::from_millis(8),
            ..Default::default()
        },
        ..Default::default()
    };
    let Ok(gpu) = GpuContext::new() else {
        return std::ptr::null_mut();
    };
    // SAFETY: 调用方保证 layer 有效。
    let renderer = unsafe {
        Renderer::new_unsafe(
            gpu,
            wgpu::SurfaceTargetUnsafe::CoreAnimationLayer(layer),
            (width.max(1), height.max(1)),
            scale,
            cfg,
            Arc::new(move || woken.store(true, Ordering::Relaxed)),
        )
    };
    match renderer {
        Ok(renderer) => Box::into_raw(Box::new(View {
            base: renderer.grid_size(),
            renderer,
            snap: RenderSnapshot::default(),
            pane: PaneView::default(),
            wake,
            base_pt: size_pt,
            fitted: (0, 0),
            drawn: Vec::new(),
        })),
        Err(_) => std::ptr::null_mut(),
    }
}

/// # Safety
/// `v` 来自 [`sotty_view_new`]，之后不再使用。
#[unsafe(no_mangle)]
pub unsafe extern "C" fn sotty_view_free(v: *mut View) {
    if !v.is_null() {
        drop(unsafe { Box::from_raw(v) });
    }
}

/// layer 的物理像素尺寸或者屏幕倍数变了。
///
/// # Safety
/// `v` 有效。
#[unsafe(no_mangle)]
pub unsafe extern "C" fn sotty_view_resize(v: *mut View, width: u32, height: u32, scale: f64) {
    let v = unsafe { &mut *v };
    let _ = v.renderer.set_font_size(v.base_pt);
    let _ = v.renderer.set_scale_factor(scale);
    v.base = v.renderer.resize((width.max(1), height.max(1)));
    v.fitted = (0, 0);
    v.wake.store(true, Ordering::Relaxed);
}

/// 画面跟着 Core Animation 的事务一起上屏：外壳在同一轮里挪了这一层（拖动时不满一行的那段位移），
/// 新画的行和挪动要同一帧出现，不然先跳一行再挪回来。
///
/// # Safety
/// `v` 有效。
#[unsafe(no_mangle)]
pub unsafe extern "C" fn sotty_view_set_present_with_transaction(v: *mut View, on: bool) {
    unsafe { &mut *v }.renderer.set_present_with_transaction(on);
}

/// 下一次 [`sotty_view_draw`] 一定画：换了一个副本来画。
///
/// # Safety
/// `v` 有效。
#[unsafe(no_mangle)]
pub unsafe extern "C" fn sotty_view_invalidate(v: *mut View) {
    let v = unsafe { &mut *v };
    v.wake.store(true, Ordering::Relaxed);
    // 别的副本的行，和下一帧比不出挪动
    v.drawn.clear();
}

/// 手机自己的字号下这块画布放得下的格子数和格子的像素：手机打字时按它改 Mac 上终端的尺寸。
///
/// # Safety
/// 指针都有效。
#[unsafe(no_mangle)]
pub unsafe extern "C" fn sotty_view_grid(
    v: *const View,
    cols: *mut u16,
    rows: *mut u16,
    cell_width: *mut u16,
    cell_height: *mut u16,
) {
    let g = unsafe { &*v }.base;
    unsafe {
        *cols = g.cols;
        *rows = g.rows;
        *cell_width = g.cell_width_px;
        *cell_height = g.cell_height_px;
    }
}

/// 画面上 (`x`, `y`)（物理像素）落在第几行第几列，按网格夹住。
///
/// # Safety
/// `v`、`col`、`row` 有效。
#[unsafe(no_mangle)]
pub unsafe extern "C" fn sotty_view_cell_at(
    v: *const View,
    x: f64,
    y: f64,
    col: *mut u16,
    row: *mut u16,
) {
    let v = unsafe { &*v };
    let m = v.renderer.cell_metrics();
    let g = v.renderer.grid_size();
    let c = (x.max(0.0) / f64::from(m.cell_w.max(1))) as u32;
    let r = (y.max(0.0) / f64::from(m.cell_h.max(1))) as u32;
    unsafe {
        *col = c.min(u32::from(g.cols.saturating_sub(1))) as u16;
        *row = r.min(u32::from(g.rows.saturating_sub(1))) as u16;
    }
}

/// 一行有多少物理像素高：手势按它把拖动的距离换成行数。
///
/// # Safety
/// `v` 有效。
#[unsafe(no_mangle)]
pub unsafe extern "C" fn sotty_view_line_height(v: *const View) -> f64 {
    f64::from(unsafe { &*v }.renderer.cell_metrics().cell_h)
}

/// 副本或画布变了就画一帧，每个 display link 调一次。返回 true 表示画了。
///
/// # Safety
/// `v`、`r` 有效。
#[unsafe(no_mangle)]
pub unsafe extern "C" fn sotty_view_draw(v: *mut View, r: *mut Replica) -> bool {
    let (v, r) = unsafe { (&mut *v, &mut *r) };
    let woken = v.wake.swap(false, Ordering::Relaxed);
    if !(woken || r.dirty) {
        return false;
    }
    v.drawn.clone_from(&v.snap.rows);
    if !r.render_snapshot(&mut v.snap) {
        return false;
    }
    r.dirty = false;
    v.fit(v.snap.cols, v.snap.rows_count);
    if let FrameOutcome::NeedsRedraw(_) = v.renderer.render(&mut v.pane, &mut v.snap) {
        v.wake.store(true, Ordering::Relaxed);
    }
    true
}

/// 上一次画的那帧比再前一帧，内容往下挪了几行（往回看的方向为正），看不出挪动时是 0。
/// 全屏程序（Claude Code）收到滚轮后自己重画，外壳拖动时先把画面挪着，按这个数挪回来。
/// 只看这一帧变了的非空行（上下固定的栏没变，空行在哪都对得上），过半数能在上一帧挪 k 行的位置找到就是 k。
/// 左右分屏只滚一边时整行对不上，看不出来，外壳靠超时兜底。
///
/// # Safety
/// `v` 有效。
#[unsafe(no_mangle)]
pub unsafe extern "C" fn sotty_view_moved(v: *const View) -> i32 {
    let v = unsafe { &*v };
    let (before, after) = (&v.drawn, &v.snap.rows);
    if before.len() != after.len() {
        return 0;
    }
    let n = after.len() as i32;
    let changed: Vec<i32> = (0..n)
        .filter(|&i| {
            let row = &after[i as usize];
            *row != before[i as usize] && !row.cells.iter().all(|c| *c == Cell::BLANK)
        })
        .collect();
    let same = |k: i32| {
        changed
            .iter()
            .filter(|&&i| (0..n).contains(&(i - k)) && after[i as usize] == before[(i - k) as usize])
            .count()
    };
    (1..n / 2)
        .flat_map(|k| [k, -k])
        .map(|k| (same(k), k))
        .filter(|&(m, _)| m >= 2 && m * 2 > changed.len())
        .max_by_key(|&(m, k)| (m, -k.abs()))
        .map_or(0, |(_, k)| k)
}

/// 上一帧的视口：离底部多少行（0 是跟着输出）、历史一共多少行，和背景色（0xRRGGBB）。
///
/// # Safety
/// 指针都有效。
#[unsafe(no_mangle)]
pub unsafe extern "C" fn sotty_view_status(
    v: *const View,
    offset: *mut u32,
    history: *mut u32,
    background: *mut u32,
) {
    let s = &unsafe { &*v }.snap;
    let bg = if s.reverse_video {
        s.palette.fg
    } else {
        s.palette.bg
    };
    unsafe {
        *offset = s.viewport.display_offset.min(u32::MAX as usize) as u32;
        *history = s.viewport.history.min(u32::MAX as usize) as u32;
        *background = (u32::from(bg.r) << 16) | (u32::from(bg.g) << 8) | u32::from(bg.b);
    }
}
