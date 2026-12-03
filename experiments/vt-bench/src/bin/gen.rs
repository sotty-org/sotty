//! Workload generator for vt-bench.
//!
//! Usage: gen <out_dir> [target_mb]
//!
//! Generates five deterministic workloads (fixed seed) of ~target_mb each
//! (default 64 MiB). Output is meant to look like what a PTY delivers to a
//! terminal (i.e. after ONLCR: lines end with "\r\n").

use std::fmt::Write as _;
use std::fs;
use std::io::Write;
use std::path::Path;

/// SplitMix64: tiny, deterministic, no deps.
struct Rng(u64);
impl Rng {
    fn new(seed: u64) -> Self {
        Rng(seed)
    }
    fn next(&mut self) -> u64 {
        self.0 = self.0.wrapping_add(0x9E37_79B9_7F4A_7C15);
        let mut z = self.0;
        z = (z ^ (z >> 30)).wrapping_mul(0xBF58_476D_1CE4_E5B9);
        z = (z ^ (z >> 27)).wrapping_mul(0x94D0_49BB_1331_11EB);
        z ^ (z >> 31)
    }
    fn below(&mut self, n: u64) -> u64 {
        self.next() % n
    }
    fn range(&mut self, lo: u64, hi: u64) -> u64 {
        lo + self.below(hi - lo + 1)
    }
    fn chance(&mut self, pct: u64) -> bool {
        self.below(100) < pct
    }
    fn pick<'a, T>(&mut self, xs: &'a [T]) -> &'a T {
        &xs[self.below(xs.len() as u64) as usize]
    }
}

const WORDS: &[&str] = &[
    "request", "handler", "connection", "timeout", "retry", "cache", "miss", "hit", "user",
    "session", "token", "upstream", "downstream", "queue", "worker", "spawned", "finished",
    "compile", "linking", "warning", "error", "unused", "variable", "function", "module",
    "serde", "tokio", "runtime", "allocated", "bytes", "latency", "p99", "ms", "ok", "failed",
    "GET", "POST", "/api/v1/items", "/healthz", "200", "404", "500", "id=42", "trace_id",
    "the", "a", "of", "to", "in", "and", "for", "with", "on", "at", "from", "by",
];

fn ascii_line(r: &mut Rng, out: &mut String, max_len: usize) {
    let target = r.range(20, max_len as u64) as usize;
    let start = out.len();
    while out.len() - start < target {
        if out.len() > start {
            out.push(' ');
        }
        out.push_str(r.pick(WORDS));
    }
}

/// a. Plain ASCII, like `cat` of a log file. Lines 20..260 cols (some wrap at 200).
fn gen_ascii(r: &mut Rng, target: usize) -> Vec<u8> {
    let levels = ["INFO", "DEBUG", "WARN", "ERROR", "TRACE"];
    let mods = ["http::server", "db::pool", "auth", "scheduler", "sotty::pty", "cache::lru"];
    let mut s = String::with_capacity(target + 4096);
    let mut ts: u64 = 1_760_000_000_000;
    while s.len() < target {
        ts += r.range(0, 50);
        let _ = write!(
            s,
            "2026-10-19T{:02}:{:02}:{:02}.{:03}Z {:5} [{}] ",
            (ts / 3_600_000) % 24,
            (ts / 60_000) % 60,
            (ts / 1000) % 60,
            ts % 1000,
            r.pick(&levels),
            r.pick(&mods)
        );
        let maxl = if r.chance(5) { 260 } else { 140 };
        ascii_line(r, &mut s, maxl);
        s.push_str("\r\n");
    }
    s.into_bytes()
}

fn sgr_random(r: &mut Rng, s: &mut String) {
    match r.below(10) {
        0..=3 => {
            let _ = write!(s, "\x1b[38;5;{}m", r.below(256));
        }
        4 => {
            let _ = write!(s, "\x1b[48;5;{}m", r.below(256));
        }
        5..=6 => {
            let _ = write!(s, "\x1b[38;2;{};{};{}m", r.below(256), r.below(256), r.below(256));
        }
        7 => {
            let _ = write!(
                s,
                "\x1b[1;38;2;{};{};{};48;2;{};{};{}m",
                r.below(256),
                r.below(256),
                r.below(256),
                r.below(256),
                r.below(256),
                r.below(256)
            );
        }
        8 => {
            let _ = write!(s, "\x1b[{}m", r.pick(&[1, 2, 3, 4, 7, 9, 22, 23, 24, 27, 39, 49]));
        }
        _ => {
            let _ = write!(s, "\x1b[{};{}m", r.range(30, 37), r.pick(&[1, 4, 22, 24]));
        }
    }
}

/// b. SGR-heavy: colored compiler output / ls --color style. 256-color + truecolor.
fn gen_sgr(r: &mut Rng, target: usize) -> Vec<u8> {
    let mut s = String::with_capacity(target + 4096);
    while s.len() < target {
        match r.below(3) {
            0 => {
                // rustc-like diagnostic
                let _ = write!(
                    s,
                    "\x1b[1m\x1b[38;5;9merror[E{:04}]\x1b[0m\x1b[1m: mismatched types\x1b[0m\r\n \x1b[1m\x1b[38;5;12m-->\x1b[0m src/{}.rs:{}:{}\r\n",
                    r.below(1000),
                    r.pick(WORDS),
                    r.below(2000),
                    r.below(120)
                );
            }
            1 => {
                // ls --color style: many short colored tokens
                let n = r.range(4, 12);
                for _ in 0..n {
                    sgr_random(r, &mut s);
                    s.push_str(r.pick(WORDS));
                    s.push_str("\x1b[0m  ");
                }
                s.push_str("\r\n");
            }
            _ => {
                // syntax-highlighted line: color change every word
                let n = r.range(5, 25);
                for i in 0..n {
                    sgr_random(r, &mut s);
                    if i > 0 {
                        s.push(' ');
                    }
                    s.push_str(r.pick(WORDS));
                }
                s.push_str("\x1b[m\r\n");
            }
        }
    }
    s.into_bytes()
}

fn push_cjk(r: &mut Rng, s: &mut String) {
    let c = match r.below(100) {
        0..=44 => char::from_u32(r.range(0x4E00, 0x9FFF) as u32), // CJK unified
        45..=59 => char::from_u32(r.range(0x3041, 0x3096) as u32), // hiragana
        60..=69 => char::from_u32(r.range(0x30A1, 0x30FA) as u32), // katakana
        70..=81 => char::from_u32(r.range(0xAC00, 0xD7A3) as u32), // hangul
        82..=93 => char::from_u32(r.range(0x1F600, 0x1F64F) as u32), // emoji faces
        94..=96 => char::from_u32(r.range(0x1F300, 0x1F5FF) as u32), // misc symbols
        97 => {
            s.push_str("👨‍👩‍👧"); // ZWJ sequence
            return;
        }
        98 => {
            s.push_str("👍🏽"); // skin tone modifier
            return;
        }
        _ => {
            s.push_str("❤️"); // VS16
            return;
        }
    };
    s.push(c.unwrap_or('?'));
}

/// f (supplementary). SGR-heavy but with a small style vocabulary: only the 16 basic
/// colors + bold/underline (typical cargo/gcc/ls output). Same structure as b, so
/// comparing b vs f isolates the cost of many *distinct* styles (random 24-bit colors).
fn gen_sgr16(r: &mut Rng, target: usize) -> Vec<u8> {
    let mut s = String::with_capacity(target + 4096);
    while s.len() < target {
        let n = r.range(5, 25);
        for i in 0..n {
            let _ = write!(s, "\x1b[{};{}m", r.pick(&[0, 1, 4, 22]), r.range(30, 37));
            if i > 0 {
                s.push(' ');
            }
            s.push_str(r.pick(WORDS));
        }
        s.push_str("\x1b[m\r\n");
    }
    s.into_bytes()
}

/// c. CJK + emoji wide characters mixed with some ASCII.
fn gen_cjk(r: &mut Rng, target: usize) -> Vec<u8> {
    let mut s = String::with_capacity(target + 4096);
    while s.len() < target {
        let n = r.range(10, 130);
        for _ in 0..n {
            if r.chance(15) {
                s.push(' ');
                s.push_str(r.pick(WORDS));
                s.push(' ');
            } else {
                push_cjk(r, &mut s);
            }
        }
        s.push_str("\r\n");
    }
    s.into_bytes()
}

/// d. TUI redraw-heavy. Two styles mixed:
///   1) Ink-style (Claude Code / Codex-like): in the main screen, erase the previous
///      dynamic region with repeated "ESC[2K ESC[1A", then reprint it, wrapped in
///      DEC 2026 synchronized output.
///   2) Full-screen alt-screen app: CSI row;col H positioning, EL, ED, colored
///      status bar, partial repaints, also wrapped in DEC 2026.
fn gen_tui(r: &mut Rng, target: usize) -> Vec<u8> {
    let mut s = String::with_capacity(target + 65536);
    let spinner = ["⠋", "⠙", "⠹", "⠸", "⠼", "⠴", "⠦", "⠧", "⠇", "⠏"];
    let mut frame: u64 = 0;
    let mut prev_lines: u64 = 0;
    let mut in_alt = false;
    while s.len() < target {
        // switch mode every ~2000 frames
        if frame % 2000 == 0 {
            if in_alt {
                s.push_str("\x1b[?1049l");
            } else {
                s.push_str("\x1b[?1049h\x1b[H\x1b[2J");
            }
            in_alt = !in_alt;
            prev_lines = 0;
        }
        s.push_str("\x1b[?2026h\x1b[?25l");
        if !in_alt {
            // Ink-style: erase previous N lines then redraw
            for i in 0..prev_lines {
                s.push_str("\x1b[2K");
                if i + 1 < prev_lines {
                    s.push_str("\x1b[1A");
                }
            }
            if prev_lines > 0 {
                s.push_str("\x1b[G");
            }
            // occasionally a line becomes "static" output (scrolls up)
            if r.chance(10) {
                let _ = write!(s, "\x1b[38;5;{}m● \x1b[0m", r.below(256));
                ascii_line(r, &mut s, 150);
                s.push_str("\r\n");
            }
            let n = r.range(6, 30);
            let _ = write!(
                s,
                "\x1b[38;2;215;119;87m{} \x1b[1mThinking…\x1b[22m \x1b[2m({}s · ↓ {} tokens · esc to interrupt)\x1b[0m\r\n",
                spinner[(frame % 10) as usize],
                frame / 10,
                frame * 7
            );
            for _ in 1..n - 2 {
                if r.chance(30) {
                    sgr_random(r, &mut s);
                }
                s.push_str("  ");
                ascii_line(r, &mut s, 120);
                s.push_str("\x1b[0m\r\n");
            }
            s.push_str("\x1b[2m╭────────────────────────────────────────────────╮\x1b[0m\r\n");
            let _ = write!(s, "\x1b[2m│\x1b[0m > {}", r.pick(WORDS));
            prev_lines = n;
        } else {
            // full-screen alt-screen app
            if r.chance(3) {
                s.push_str("\x1b[H\x1b[2J");
            }
            let rows = r.range(3, 50);
            for _ in 0..rows {
                let row = r.range(1, 49);
                let col = r.range(1, 120);
                let _ = write!(s, "\x1b[{};{}H", row, col);
                if r.chance(50) {
                    s.push_str("\x1b[K");
                }
                if r.chance(60) {
                    sgr_random(r, &mut s);
                }
                ascii_line(r, &mut s, 80);
                s.push_str("\x1b[0m");
            }
            if r.chance(5) {
                let _ = write!(s, "\x1b[{};1H\x1b[J", r.range(10, 49));
            }
            // status bar on last row
            let _ = write!(
                s,
                "\x1b[50;1H\x1b[7m NORMAL \x1b[0m\x1b[48;5;236m frame {} {}\x1b[K\x1b[0m",
                frame,
                spinner[(frame % 10) as usize]
            );
            let _ = write!(s, "\x1b[{};{}H", r.range(1, 49), r.range(1, 200));
        }
        s.push_str("\x1b[?25h\x1b[?2026l");
        frame += 1;
    }
    if in_alt {
        s.push_str("\x1b[?1049l");
    }
    s.into_bytes()
}

/// e. Scroll-heavy: very short lines -> nearly every few bytes triggers a full-screen
/// scroll that pushes a row into the 10k scrollback.
fn gen_scroll(r: &mut Rng, target: usize) -> Vec<u8> {
    let mut s = String::with_capacity(target + 4096);
    let mut n: u64 = 0;
    while s.len() < target {
        match r.below(10) {
            0..=1 => {}
            2..=7 => {
                let _ = write!(s, "{}", n);
            }
            _ => {
                s.push_str(r.pick(WORDS));
                s.push(' ');
                s.push_str(r.pick(WORDS));
            }
        }
        s.push_str("\r\n");
        n += 1;
    }
    s.into_bytes()
}

fn main() {
    let args: Vec<String> = std::env::args().collect();
    let out_dir = args.get(1).map(String::as_str).unwrap_or("data");
    let mb: usize = args.get(2).and_then(|s| s.parse().ok()).unwrap_or(64);
    let target = mb * 1024 * 1024;
    fs::create_dir_all(out_dir).unwrap();

    type Gen = fn(&mut Rng, usize) -> Vec<u8>;
    let gens: [(&str, Gen, u64); 6] = [
        ("a_ascii", gen_ascii, 0xA5C1_1001),
        ("b_sgr", gen_sgr, 0x5C12_2002),
        ("c_cjk", gen_cjk, 0xC14B_3003),
        ("d_tui", gen_tui, 0x7E11_4004),
        ("e_scroll", gen_scroll, 0x5C20_5005),
        ("f_sgr16", gen_sgr16, 0xF516_6006), // supplementary
    ];
    for (name, g, seed) in gens {
        let mut r = Rng::new(seed);
        let data = g(&mut r, target);
        let p = Path::new(out_dir).join(format!("{name}.vt"));
        let mut f = fs::File::create(&p).unwrap();
        f.write_all(&data).unwrap();
        let lines = data.iter().filter(|&&b| b == b'\n').count();
        let esc = data.iter().filter(|&&b| b == 0x1b).count();
        println!(
            "{:<10} {:>7.2} MiB  lines={:>9}  esc={:>9}  -> {}",
            name,
            data.len() as f64 / 1048576.0,
            lines,
            esc,
            p.display()
        );
    }
}
