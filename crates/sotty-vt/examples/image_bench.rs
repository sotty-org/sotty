//! kitty graphics 大图传输的持锁时间：8192×8192 RGBA（256 MiB，base64 以后 341 MiB），按 64 KiB 一块
//! 交给终端（PTY 线程每次持锁最多处理 64 KiB），量每一块要多久。三种传法：一条 APC 发完；按协议分块，
//! 每块 4096 字节 base64；分块并且 zlib 压缩（o=z）。另有一张同样大小、不压缩的 PNG（f=100），事先不知道
//! 大小，缓冲按倍数增长。
//!
//!   cargo run --release -p sotty-vt --example image_bench

use std::time::{Duration, Instant};

use sotty_core::{GridSize, Identity, Palette, TermConfig, TerminalCore};
use sotty_vt::Terminal;

const SIDE: usize = 8192;
const B64: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";

fn terminal() -> Terminal {
    Terminal::new(TermConfig {
        size: GridSize {
            cols: 200,
            rows: 50,
            cell_width_px: 8,
            cell_height_px: 16,
        },
        scrollback_bytes: 10 << 20,
        palette: Palette::xterm(),
        identity: Identity {
            name: "Sotty".into(),
            version: "0.1.0".into(),
        },
        clipboard: Default::default(),
        sync_timeout: Duration::from_secs(1),
    })
}

fn base64(input: &[u8]) -> Vec<u8> {
    let mut out = Vec::with_capacity(input.len().div_ceil(3) * 4);
    for c in input.chunks(3) {
        let n = c
            .iter()
            .enumerate()
            .fold(0u32, |n, (i, &b)| n | (b as u32) << (16 - 8 * i));
        for i in 0..4 {
            out.push(if i <= c.len() {
                B64[(n >> (18 - 6 * i) & 63) as usize]
            } else {
                b'='
            });
        }
    }
    out
}

/// 一条 APC 发完，或者按协议每块 4096 字节分块。
fn stream(control: &str, b64: &[u8], chunked: bool) -> Vec<u8> {
    let mut s = Vec::with_capacity(b64.len() + b64.len() / 4096 * 16 + 64);
    if !chunked {
        s.extend_from_slice(format!("\x1b_G{control};").as_bytes());
        s.extend_from_slice(b64);
        s.extend_from_slice(b"\x1b\\");
        return s;
    }
    let n = b64.len().div_ceil(4096);
    for (i, c) in b64.chunks(4096).enumerate() {
        let more = u8::from(i + 1 < n);
        let head = if i == 0 {
            format!("\x1b_G{control},m={more};")
        } else {
            format!("\x1b_Gm={more};")
        };
        s.extend_from_slice(head.as_bytes());
        s.extend_from_slice(c);
        s.extend_from_slice(b"\x1b\\");
    }
    s
}

fn run(name: &str, input: &[u8]) {
    let mut t = terminal();
    let mut times: Vec<(Duration, usize)> = Vec::new();
    let start = Instant::now();
    for (i, block) in input.chunks(64 << 10).enumerate() {
        let s = Instant::now();
        t.advance(block, Instant::now());
        times.push((s.elapsed(), i));
    }
    let total = start.elapsed();
    let mut reply = Vec::new();
    t.take_replies(&mut reply);
    let blocks = times.len();
    // 最后一块是收尾：图片在这一块存进去。
    let last = times[blocks - 1].0;
    times.sort();
    let pct = |p: f64| times[((blocks as f64 - 1.0) * p) as usize].0;
    // 最慢的三块：最后一块是收尾，中间的尖峰（比如缓冲翻倍时的拷贝）看第二、三块。
    let worst: Vec<String> = (times.iter().rev().take(3))
        .map(|(d, i)| format!("{d:.2?}（第 {i} 块）"))
        .collect();
    println!(
        "{name:<16} {:>4} MiB  {blocks:>5} 块  总计 {total:>9.2?}  p50 {:>9.2?}  p99 {:>9.2?}  最后一块 {last:>8.2?}  最慢 {}  应答 {:?}",
        input.len() >> 20,
        pct(0.5),
        pct(0.99),
        worst.join("、"),
        String::from_utf8_lossy(&reply),
    );
}

fn main() {
    // 不太好压的图案：每个像素按坐标算一个 32 位值。
    let raw: Vec<u8> = (0..SIDE * SIDE)
        .flat_map(|i| {
            let (x, y) = ((i % SIDE) as u32, (i / SIDE) as u32);
            let v = x.wrapping_mul(2_654_435_761) ^ y.wrapping_mul(40_503) ^ (x * y);
            v.to_le_bytes()
        })
        .collect();
    let control = format!("a=t,f=32,s={SIDE},v={SIDE},i=1");
    let b64 = base64(&raw);
    run("一条 APC", &stream(&control, &b64, false));
    run("分块", &stream(&control, &b64, true));
    // PNG 只看文件头里的宽高，后面的内容不解。
    let mut png = raw.clone();
    png[..24].copy_from_slice(b"\x89PNG\r\n\x1a\n\0\0\0\rIHDR\0\0\x20\0\0\0\x20\0");
    run(
        "PNG，一条 APC",
        &stream("a=t,f=100,i=1", &base64(&png), false),
    );
    drop(png);
    let z = miniz_oxide::deflate::compress_to_vec_zlib(&raw, 1);
    drop(raw);
    run(
        "分块 + zlib",
        &stream(&format!("{control},o=z"), &base64(&z), true),
    );
}
