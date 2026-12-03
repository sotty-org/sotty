//! vt-bench: VT core throughput (parse + grid state update, no rendering).
//!
//! Usage:
//!   vt-bench <engine> <workload-file> [--iters N] [--chunk BYTES] [--dump PATH]
//!
//! engines: noop | alacritty | vt100 | sotty | ghostty (needs `--features ghostty`)
//!
//! env VT_BENCH_SOTTY_SB_BYTES = N (default 20000000): sotty-vt scrollback byte limit.
//!
//! env VT_BENCH_GHOSTTY_SB = lines (default) | lines+bytes | default | bytes:N
//!   selects libghostty-vt scrollback limits (see Ghostty::new).
//!
//! Each iteration creates a fresh 200x50 terminal with 10000 lines of scrollback,
//! then feeds the whole (in-memory) workload in fixed-size chunks (default 64 KiB,
//! similar to PTY read sizes). Only the feed loop is timed; terminal construction
//! and teardown are excluded. The file is read into memory once, before timing.

use std::hint::black_box;
use std::time::Instant;

const COLS: usize = 200;
const ROWS: usize = 50;
const SCROLLBACK: usize = 10_000;

trait Engine {
    fn feed(&mut self, bytes: &[u8]);
    /// Cheap state summary (cursor row/col + scrollback rows) to defeat DCE and
    /// to sanity-check that engines end in comparable states.
    fn summary(&self) -> String;
    /// Visible screen text (for cross-engine correctness spot checks).
    fn screen_text(&self) -> String;
}

// ---------------------------------------------------------------- noop
struct Noop(u64);
impl Engine for Noop {
    fn feed(&mut self, bytes: &[u8]) {
        // touch every byte so memory bandwidth cost is comparable
        let mut acc = self.0;
        for &b in bytes {
            acc = acc.wrapping_add(b as u64);
        }
        self.0 = black_box(acc);
    }
    fn summary(&self) -> String {
        format!("sum={}", self.0)
    }
    fn screen_text(&self) -> String {
        String::new()
    }
}

// ---------------------------------------------------------------- alacritty
mod alac {
    use alacritty_terminal::event::VoidListener;
    use alacritty_terminal::grid::Dimensions;
    use alacritty_terminal::index::{Column, Line};
    use alacritty_terminal::term::cell::Flags;
    use alacritty_terminal::term::{Config, Term};
    use alacritty_terminal::vte::ansi::Processor;

    struct Size;
    impl Dimensions for Size {
        fn total_lines(&self) -> usize {
            super::ROWS
        }
        fn screen_lines(&self) -> usize {
            super::ROWS
        }
        fn columns(&self) -> usize {
            super::COLS
        }
    }

    pub struct Alac {
        term: Term<VoidListener>,
        parser: Processor,
    }
    impl Alac {
        pub fn new() -> Self {
            let config = Config { scrolling_history: super::SCROLLBACK, ..Default::default() };
            Alac { term: Term::new(config, &Size, VoidListener), parser: Processor::new() }
        }
    }
    impl super::Engine for Alac {
        fn feed(&mut self, bytes: &[u8]) {
            self.parser.advance(&mut self.term, bytes);
        }
        fn summary(&self) -> String {
            let g = self.term.grid();
            format!(
                "cursor=({},{}) history={}",
                g.cursor.point.line.0,
                g.cursor.point.column.0,
                g.history_size()
            )
        }
        fn screen_text(&self) -> String {
            let g = self.term.grid();
            let mut out = String::new();
            for l in 0..super::ROWS as i32 {
                let row = &g[Line(l)];
                let mut line = String::new();
                for c in 0..super::COLS {
                    let cell = &row[Column(c)];
                    if cell.flags.contains(Flags::WIDE_CHAR_SPACER)
                        || cell.flags.contains(Flags::LEADING_WIDE_CHAR_SPACER)
                    {
                        continue;
                    }
                    line.push(cell.c);
                    if let Some(z) = cell.zerowidth() {
                        line.extend(z.iter());
                    }
                }
                out.push_str(line.trim_end());
                out.push('\n');
            }
            out
        }
    }
}

// ---------------------------------------------------------------- vt100
struct Vt100(vt100::Parser);
impl Engine for Vt100 {
    fn feed(&mut self, bytes: &[u8]) {
        self.0.process(bytes);
    }
    fn summary(&self) -> String {
        let (r, c) = self.0.screen().cursor_position();
        format!("cursor=({},{})", r, c)
    }
    fn screen_text(&self) -> String {
        let s = self.0.screen();
        let mut out = String::new();
        for row in s.rows(0, COLS as u16) {
            out.push_str(row.trim_end());
            out.push('\n');
        }
        out
    }
}

// ---------------------------------------------------------------- ghostty
#[cfg(feature = "ghostty")]
mod ghostty {
    use std::ffi::c_void;
    use std::os::raw::c_int;

    #[repr(C)]
    pub struct TerminalImpl {
        _p: [u8; 0],
    }
    #[repr(C)]
    pub struct FormatterImpl {
        _p: [u8; 0],
    }
    type Terminal = *mut TerminalImpl;
    type Formatter = *mut FormatterImpl;

    const OPT_SCROLLBACK_MAX_BYTES: c_int = 27;
    const OPT_SCROLLBACK_MAX_LINES: c_int = 28;
    const DATA_CURSOR_X: c_int = 3;
    const DATA_CURSOR_Y: c_int = 4;
    const DATA_SCROLLBACK_ROWS: c_int = 15;
    const FORMAT_PLAIN: c_int = 0;

    #[repr(C)]
    #[derive(Default)]
    struct ScreenExtra {
        size: usize,
        cursor: bool,
        style: bool,
        hyperlink: bool,
        protection: bool,
        kitty_keyboard: bool,
        charsets: bool,
    }
    #[repr(C)]
    #[derive(Default)]
    struct TerminalExtra {
        size: usize,
        palette: bool,
        modes: bool,
        scrolling_region: bool,
        tabstops: bool,
        pwd: bool,
        keyboard: bool,
        screen: ScreenExtra,
    }
    #[repr(C)]
    struct FormatterTerminalOptions {
        size: usize,
        emit: c_int,
        unwrap: bool,
        trim: bool,
        extra: TerminalExtra,
        selection: *const c_void,
    }

    unsafe extern "C" {
        fn ghostty_terminal_new(alloc: *const c_void, out: *mut Terminal, cols: u16, rows: u16) -> c_int;
        fn ghostty_terminal_free(t: Terminal);
        fn ghostty_terminal_set(t: Terminal, opt: c_int, value: *const c_void) -> c_int;
        fn ghostty_terminal_get(t: Terminal, data: c_int, out: *mut c_void) -> c_int;
        fn ghostty_terminal_vt_write(t: Terminal, data: *const u8, len: usize);
        fn ghostty_formatter_terminal_new(
            alloc: *const c_void,
            out: *mut Formatter,
            t: Terminal,
            opts: FormatterTerminalOptions,
        ) -> c_int;
        fn ghostty_formatter_format_alloc(
            f: Formatter,
            alloc: *const c_void,
            out_ptr: *mut *mut u8,
            out_len: *mut usize,
        ) -> c_int;
        fn ghostty_formatter_free(f: Formatter);
        fn ghostty_free(alloc: *const c_void, ptr: *mut u8, len: usize);
    }

    pub struct Ghostty(Terminal);
    impl Ghostty {
        pub fn new() -> Self {
            unsafe {
                let mut t: Terminal = std::ptr::null_mut();
                let rc = ghostty_terminal_new(std::ptr::null(), &mut t, super::COLS as u16, super::ROWS as u16);
                assert_eq!(rc, 0, "ghostty_terminal_new failed");
                // VT_BENCH_GHOSTTY_SB: "lines" (default): 10k line limit, byte limit removed
                // (closest to alacritty/vt100 semantics); "lines+bytes": 10k lines and keep
                // libghostty's default byte limit; "default": don't touch libghostty defaults.
                // "bytes:N": no line limit, byte limit N (Ghostty app default is 10 MB).
                let mode = std::env::var("VT_BENCH_GHOSTTY_SB").unwrap_or_else(|_| "lines".into());
                if let Some(n) = mode.strip_prefix("bytes:") {
                    let n: usize = n.parse().expect("bytes:N");
                    assert_eq!(ghostty_terminal_set(t, OPT_SCROLLBACK_MAX_LINES, std::ptr::null()), 0);
                    assert_eq!(ghostty_terminal_set(t, OPT_SCROLLBACK_MAX_BYTES, &n as *const usize as *const c_void), 0);
                    return Ghostty(t);
                }
                if mode != "default" {
                    let lines: usize = super::SCROLLBACK;
                    let rc = ghostty_terminal_set(t, OPT_SCROLLBACK_MAX_LINES, &lines as *const usize as *const c_void);
                    assert_eq!(rc, 0, "set scrollback lines failed");
                }
                if mode == "lines" {
                    let rc = ghostty_terminal_set(t, OPT_SCROLLBACK_MAX_BYTES, std::ptr::null());
                    assert_eq!(rc, 0, "unset scrollback bytes failed");
                }
                Ghostty(t)
            }
        }
    }
    impl Drop for Ghostty {
        fn drop(&mut self) {
            unsafe { ghostty_terminal_free(self.0) }
        }
    }
    impl super::Engine for Ghostty {
        fn feed(&mut self, bytes: &[u8]) {
            unsafe { ghostty_terminal_vt_write(self.0, bytes.as_ptr(), bytes.len()) }
        }
        fn summary(&self) -> String {
            unsafe {
                let (mut x, mut y, mut sb) = (0u16, 0u16, 0usize);
                ghostty_terminal_get(self.0, DATA_CURSOR_X, &mut x as *mut u16 as *mut c_void);
                ghostty_terminal_get(self.0, DATA_CURSOR_Y, &mut y as *mut u16 as *mut c_void);
                ghostty_terminal_get(self.0, DATA_SCROLLBACK_ROWS, &mut sb as *mut usize as *mut c_void);
                format!("cursor=({},{}) history={}", y, x, sb)
            }
        }
        fn screen_text(&self) -> String {
            unsafe {
                let opts = FormatterTerminalOptions {
                    size: std::mem::size_of::<FormatterTerminalOptions>(),
                    emit: FORMAT_PLAIN,
                    unwrap: false,
                    trim: false,
                    extra: TerminalExtra {
                        size: std::mem::size_of::<TerminalExtra>(),
                        screen: ScreenExtra { size: std::mem::size_of::<ScreenExtra>(), ..Default::default() },
                        ..Default::default()
                    },
                    selection: std::ptr::null(),
                };
                let mut f: Formatter = std::ptr::null_mut();
                if ghostty_formatter_terminal_new(std::ptr::null(), &mut f, self.0, opts) != 0 {
                    return "<formatter failed>".into();
                }
                let (mut p, mut n) = (std::ptr::null_mut::<u8>(), 0usize);
                let rc = ghostty_formatter_format_alloc(f, std::ptr::null(), &mut p, &mut n);
                let s = if rc == 0 {
                    String::from_utf8_lossy(std::slice::from_raw_parts(p, n)).into_owned()
                } else {
                    format!("<format failed {rc}>")
                };
                if !p.is_null() {
                    ghostty_free(std::ptr::null(), p, n);
                }
                ghostty_formatter_free(f);
                // Formatter emits the whole screen incl. scrollback: keep the last ROWS lines.
                let lines: Vec<&str> = s.split('\n').collect();
                let start = lines.len().saturating_sub(super::ROWS);
                let mut out = String::new();
                for l in &lines[start..] {
                    out.push_str(l.trim_end());
                    out.push('\n');
                }
                out
            }
        }
    }
}

// ---------------------------------------------------------------- sotty
mod sotty {
    use std::time::{Duration, Instant};

    use sotty_core::{CellFlags, GridSize, Identity, Palette, RenderSnapshot, TermConfig, TermEvent, TerminalCore};

    pub struct Sotty {
        term: sotty_vt::Terminal,
        now: Instant,
        replies: Vec<u8>,
        events: Vec<TermEvent>,
    }

    impl Sotty {
        pub fn new() -> Self {
            let bytes = std::env::var("VT_BENCH_SOTTY_SB_BYTES").ok().and_then(|v| v.parse().ok()).unwrap_or(20_000_000);
            let config = TermConfig {
                size: GridSize { cols: super::COLS as u16, rows: super::ROWS as u16, cell_width_px: 8, cell_height_px: 16 },
                scrollback_bytes: bytes,
                palette: Palette::xterm(),
                identity: Identity { name: "Sotty".into(), version: "0.1.0".into() },
                clipboard: Default::default(),
                sync_timeout: Duration::from_secs(1),
            };
            Sotty { term: sotty_vt::Terminal::new(config), now: Instant::now(), replies: Vec::new(), events: Vec::new() }
        }
    }

    impl super::Engine for Sotty {
        fn feed(&mut self, bytes: &[u8]) {
            // Like a host's PTY thread: advance, then take replies/events and discard them.
            self.term.advance(bytes, self.now);
            self.term.take_replies(&mut self.replies);
            self.term.drain_events(&mut self.events);
            self.replies.clear();
            self.events.clear();
        }
        fn summary(&self) -> String {
            let (x, y, _) = self.term.cursor_state();
            format!("cursor=({},{}) history={}", y, x, self.term.history())
        }
        fn screen_text(&self) -> String {
            let mut snap = RenderSnapshot::default();
            self.term.snapshot_full(&mut snap);
            let mut out = String::new();
            for row in &snap.rows {
                let mut line = String::new();
                for c in &row.cells {
                    if c.flags.intersects(CellFlags::WIDE_SPACER | CellFlags::LEADING_WIDE_SPACER) {
                        continue;
                    }
                    match row.grapheme(c) {
                        Some(g) => line.push_str(g),
                        None => line.push(c.ch),
                    }
                }
                out.push_str(line.trim_end());
                out.push('\n');
            }
            out
        }
    }
}

fn make(engine: &str) -> Box<dyn Engine> {
    match engine {
        "noop" => Box::new(Noop(0)),
        "alacritty" => Box::new(alac::Alac::new()),
        "vt100" => Box::new(Vt100(vt100::Parser::new(ROWS as u16, COLS as u16, SCROLLBACK))),
        "sotty" => Box::new(sotty::Sotty::new()),
        #[cfg(feature = "ghostty")]
        "ghostty" => Box::new(ghostty::Ghostty::new()),
        other => panic!("unknown engine {other} (ghostty requires --features ghostty)"),
    }
}

fn main() {
    let args: Vec<String> = std::env::args().collect();
    if args.len() < 3 {
        eprintln!("usage: vt-bench <engine> <file> [--iters N] [--chunk BYTES] [--dump PATH]");
        std::process::exit(2);
    }
    let engine = args[1].clone();
    let path = args[2].clone();
    let mut iters = 5usize;
    let mut chunk = 64 * 1024usize;
    let mut dump: Option<String> = None;
    let mut i = 3;
    while i < args.len() {
        match args[i].as_str() {
            "--iters" => {
                iters = args[i + 1].parse().unwrap();
                i += 1;
            }
            "--chunk" => {
                chunk = args[i + 1].parse().unwrap();
                i += 1;
            }
            "--dump" => {
                dump = Some(args[i + 1].clone());
                i += 1;
            }
            x => panic!("unknown arg {x}"),
        }
        i += 1;
    }

    let data = std::fs::read(&path).expect("read workload");
    let workload = std::path::Path::new(&path).file_stem().unwrap().to_string_lossy().into_owned();

    let mut times = Vec::with_capacity(iters);
    let mut summary = String::new();
    for it in 0..iters {
        let mut e = make(&engine);
        let t0 = Instant::now();
        for c in data.chunks(chunk) {
            e.feed(black_box(c));
        }
        let dt = t0.elapsed().as_secs_f64();
        times.push(dt);
        summary = e.summary();
        if it == iters - 1 {
            if let Some(p) = &dump {
                std::fs::write(p, e.screen_text()).unwrap();
            }
        }
        drop(e);
    }
    let mut sorted = times.clone();
    sorted.sort_by(|a, b| a.partial_cmp(b).unwrap());
    let median = if iters % 2 == 1 {
        sorted[iters / 2]
    } else {
        (sorted[iters / 2 - 1] + sorted[iters / 2]) / 2.0
    };
    let mb = data.len() as f64 / 1e6;
    let rates: Vec<String> = times.iter().map(|t| format!("{:.1}", mb / t)).collect();
    // TSV: engine workload bytes iters median_s median_MBps min_MBps max_MBps per_iter summary
    println!(
        "{}\t{}\t{}\t{}\t{:.4}\t{:.1}\t{:.1}\t{:.1}\t[{}]\t{}",
        engine,
        workload,
        data.len(),
        iters,
        median,
        mb / median,
        mb / sorted[iters - 1],
        mb / sorted[0],
        rates.join(","),
        summary
    );
}
