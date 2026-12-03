//! resize 基准：sotty-vt 和 libghostty 同样的内容、同样的尺寸变化，每次 resize 单独计时。
//!
//! 默认 5K 的 400×120，scrollback 上限 10 MiB，先写满再量（reflow 的成本和 scrollback 大小成正比）。
//! 内容有三档：
//! - `common`：shell 和日志那样的短行（5–120 列），400 列下不折行；
//! - `mixed`：照 libghostty 的 `src/benchmark/TerminalResize.zig`，行长是宽度的 25%–250%，
//!   空行、背景色、宽字符混着；
//! - `worst`：每行都是 3 倍宽度、每个词换一种颜色，全部要折、样式不连续。
//!
//! 尺寸变化有四种，每种在两个尺寸之间来回切：拖动（列数差 1）、列数减半、只改行数、行列同时改。
//!
//! 另外一项"行数翻倍、光标在最后一行"：要从 scrollback 拉回行，拉回的行在前一页里时 sotty-vt 原地改
//! 不了，要重建。会不会碰上取决于最后一页写到了哪里，所以每次来回之前先写一行，来回一整页的行数次，
//! 扫过所有位置，报中位数和最大值（最大值就是重建的那几次）。
//! 两个内核每个来回交替跑，每个方向分开统计中位数和最大值。sotty 一侧直接调内核的 `resize`：difftest
//! 包装（`Sotty::resize`）每次 resize 以后还查一遍内部约定，要扫全部的页，不能算进去。
//!
//! 跑法：`cargo run --release -p sotty-vt-difftest --features ghostty --example resize_bench`
//! 参数（都可省）：`-- [cols] [rows] [scrollback MiB] [来回次数]`。

use std::time::{Duration, Instant};

use sotty_core::{GridSize, TerminalCore};
use sotty_vt_difftest::Reference;
use sotty_vt_difftest::ghostty::{Ghostty, Scrollback};
use sotty_vt_difftest::sotty::Sotty;

/// xorshift，种子固定。
struct Rng(u64);

impl Rng {
    fn next(&mut self) -> u64 {
        self.0 ^= self.0 << 13;
        self.0 ^= self.0 >> 7;
        self.0 ^= self.0 << 17;
        self.0
    }

    fn range(&mut self, lo: usize, hi: usize) -> usize {
        lo + (self.next() % (hi - lo) as u64) as usize
    }
}

/// 一行文字：每 8 个字符一个空格；`wide` 时每 16 列插一个宽字符。
fn words(rng: &mut Rng, len: usize, wide: bool, out: &mut Vec<u8>) {
    let mut j = 0;
    while j < len {
        if wide && j % 16 == 8 && j + 2 <= len {
            out.extend_from_slice("漢".as_bytes());
            j += 2;
            continue;
        }
        out.push(if j % 8 == 7 {
            b' '
        } else {
            b'a' + rng.range(0, 26) as u8
        });
        j += 1;
    }
}

fn fill(profile: &str, cols: usize, lines: usize) -> Vec<u8> {
    let mut rng = Rng(0xb3);
    let mut out = Vec::new();
    for i in 0..lines {
        match profile {
            "common" => {
                // 带颜色的前缀，像 ls、编译日志。
                if i % 16 == 15 {
                    out.extend_from_slice(b"\r\n");
                    continue;
                }
                out.extend_from_slice(b"\x1b[32m");
                words(&mut rng, 6, false, &mut out);
                out.extend_from_slice(b"\x1b[0m ");
                let len = rng.range(5, 120.min(cols));
                words(&mut rng, len, i % 8 == 7, &mut out);
            }
            "mixed" => {
                // libghostty 的 fill：每 64 行切一次背景色，每 16 行一个空行，每 8 行带宽字符。
                if i % 64 == 0 {
                    out.extend_from_slice(b"\x1b[48;2;20;40;60m");
                }
                if i % 64 == 32 {
                    out.extend_from_slice(b"\x1b[m");
                }
                if i % 16 == 15 {
                    out.extend_from_slice(b"\r\n");
                    continue;
                }
                let len = rng.range((cols / 4).max(1), cols * 5 / 2);
                words(&mut rng, len, i % 8 == 7, &mut out);
            }
            "worst" => {
                let mut j = 0;
                while j < cols * 3 {
                    out.extend_from_slice(format!("\x1b[3{}m", 1 + j / 8 % 7).as_bytes());
                    words(&mut rng, 8, j % 64 == 0, &mut out);
                    j += 8;
                }
                out.extend_from_slice(b"\x1b[m");
            }
            _ => unreachable!(),
        }
        out.extend_from_slice(b"\r\n");
    }
    out
}

/// 一组样本的中位数和最大值，毫秒。
fn stats(v: &mut [Duration]) -> (f64, f64) {
    v.sort();
    let ms = |d: Duration| d.as_secs_f64() * 1e3;
    (ms(v[v.len() / 2]), ms(v[v.len() - 1]))
}

fn arg(n: usize, default: usize) -> usize {
    std::env::args()
        .nth(n)
        .map_or(default, |s| s.parse().expect("参数要是整数"))
}

fn main() {
    let cols = arg(1, 400) as u16;
    let rows = arg(2, 120) as u16;
    let bytes = arg(3, 10) << 20;
    let cycles = arg(4, 15);
    // sotty-vt 每页的行数（storage/pagelist.rs 的 `page_cap`）。
    let page_rows = (60_000 / cols as usize).max(rows as usize * 2 + 8);
    let ops: [(&str, (u16, u16)); 4] = [
        ("drag", (cols - 1, rows)),
        ("half cols", (cols / 2, rows)),
        ("rows only", (cols, rows - 1)),
        ("both", (cols - 1, rows - 1)),
    ];
    println!(
        "{cols}x{rows}，scrollback 上限 {} MiB，每种变化来回 {cycles} 次（预热 2 次不计）",
        bytes >> 20
    );
    for profile in ["common", "mixed", "worst"] {
        // 写到两边都到上限：行数按每行至少一格、sotty 每格 8 字节估，再多写一倍。
        let lines = 2 * bytes / (cols as usize * 8);
        let data = fill(profile, cols as usize, lines);
        let mut k = Sotty::new(cols, rows, bytes);
        let mut g = Ghostty::new(cols, rows, Scrollback::Bytes(bytes));
        for chunk in data.chunks(64 << 10) {
            k.feed(chunk);
            g.feed(chunk);
        }
        println!(
            "\n[{profile}] 写入 {:.1} MB；scrollback：sotty {} 行，libghostty {} 行",
            data.len() as f64 / 1e6,
            k.terminal().history(),
            g.history()
        );
        // 两边按字节上限留下的行数不同，再按每行的耗时比一次。
        let (kr, gr) = (
            (k.terminal().history() + rows as usize) as f64,
            (g.history() + rows as usize) as f64,
        );
        println!(
            "| 变化 | 方向 | sotty 中位数 / 最大 ms | libghostty 中位数 / 最大 ms | sotty / libghostty | 按每行 |"
        );
        println!("|---|---|---|---|---|---|");
        for (name, to) in ops {
            let from = (cols, rows);
            // samples[方向][引擎]
            let mut samples = [[Vec::new(), Vec::new()], [Vec::new(), Vec::new()]];
            for cycle in 0..cycles + 2 {
                for sotty in [true, false] {
                    for (dir, size) in [to, from].into_iter().enumerate() {
                        let t0 = Instant::now();
                        if sotty {
                            k.terminal().resize(GridSize {
                                cols: size.0,
                                rows: size.1,
                                cell_width_px: 8,
                                cell_height_px: 16,
                            });
                        } else {
                            g.resize(size.0, size.1);
                        }
                        let dt = t0.elapsed();
                        if cycle >= 2 {
                            samples[dir][usize::from(!sotty)].push(dt);
                        }
                    }
                }
            }
            for (dir, [ks, gs]) in samples.iter_mut().enumerate() {
                let (km, kx) = stats(ks);
                let (gm, gx) = stats(gs);
                let (a, b) = if dir == 0 { (from, to) } else { (to, from) };
                println!(
                    "| {name} | {}x{} → {}x{} | {km:.3} / {kx:.3} | {gm:.3} / {gx:.3} | {:.2} | {:.2} |",
                    a.0,
                    a.1,
                    b.0,
                    b.1,
                    km / gm,
                    (km / kr) / (gm / gr)
                );
            }
        }
        // 行数翻倍、光标在最后一行（写完一行以后光标在最后一行的行首）。
        let tall = (cols, rows * 2);
        let mut samples = [[Vec::new(), Vec::new()], [Vec::new(), Vec::new()]];
        for _ in 0..page_rows {
            k.feed(b"x\r\n");
            g.feed(b"x\r\n");
            for sotty in [true, false] {
                for (dir, size) in [tall, (cols, rows)].into_iter().enumerate() {
                    let t0 = Instant::now();
                    if sotty {
                        k.terminal().resize(GridSize {
                            cols: size.0,
                            rows: size.1,
                            cell_width_px: 8,
                            cell_height_px: 16,
                        });
                    } else {
                        g.resize(size.0, size.1);
                    }
                    samples[dir][usize::from(!sotty)].push(t0.elapsed());
                }
            }
        }
        for (dir, [ks, gs]) in samples.iter_mut().enumerate() {
            let (km, kx) = stats(ks);
            let (gm, gx) = stats(gs);
            let (a, b) = if dir == 0 {
                ((cols, rows), tall)
            } else {
                (tall, (cols, rows))
            };
            println!(
                "| rows ×2，扫 {page_rows} 个位置 | {}x{} → {}x{} | {km:.3} / {kx:.3} | {gm:.3} / {gx:.3} | | |",
                a.0, a.1, b.0, b.1
            );
        }
        println!(
            "resize 之后 scrollback：sotty {} 行，libghostty {} 行",
            k.terminal().history(),
            g.history()
        );
    }
}
