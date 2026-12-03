//! 解析器自身的吞吐：上游 vte 0.15 和 sotty-vt 的 fork，Perform 只做计数。
//!
//! 用来回答设计文档 §2.1 的待验证项："alacritty 的 264 MB/s 里 vte 占多少"。
//! 方法和 experiments/vt-bench 一致：整个负载先读进内存，按 64 KiB 一块喂给解析器，
//! 只计喂数据的时间，每个负载跑 N 次取中位数。
//!
//!   cargo run --release -p sotty-vt --example parser_bench -- [--iters N] <workload.vt>...

use std::hint::black_box;
use std::time::Instant;

const CHUNK: usize = 64 * 1024;

/// 记下每种回调的次数和打印的字节数，防止整个循环被优化掉。
#[derive(Default)]
struct Counter {
    print_chars: u64,
    print_bytes: u64,
    runs: u64,
    execute: u64,
    csi: u64,
    osc: u64,
    other: u64,
}

impl Counter {
    fn total(&self) -> u64 {
        self.print_chars
            + self.print_bytes
            + self.runs
            + self.execute
            + self.csi
            + self.osc
            + self.other
    }
}

macro_rules! impl_common {
    ($params:ty) => {
        fn execute(&mut self, _byte: u8) {
            self.0.execute += 1;
        }
        fn csi_dispatch(&mut self, params: &$params, _: &[u8], _: bool, _: char) {
            self.0.csi += params.len() as u64;
        }
        fn esc_dispatch(&mut self, _: &[u8], _: bool, _: u8) {
            self.0.other += 1;
        }
        fn osc_dispatch(&mut self, params: &[&[u8]], _: bool) {
            self.0.osc += params.len() as u64;
        }
        fn hook(&mut self, _: &$params, _: &[u8], _: bool, _: char) {
            self.0.other += 1;
        }
        fn put(&mut self, _: u8) {
            self.0.other += 1;
        }
    };
}

/// 上游 vte：逐字符 print。
struct Upstream(Counter);
impl vte::Perform for Upstream {
    fn print(&mut self, c: char) {
        self.0.print_chars += 1;
        self.0.print_bytes += c.len_utf8() as u64;
    }
    impl_common!(vte::Params);
}

/// fork，但只实现 print：走 print_str 的默认实现，逐字符回调。
struct ForkChars(Counter);
impl sotty_vt::parser::Perform for ForkChars {
    fn print(&mut self, c: char) {
        self.0.print_chars += 1;
        self.0.print_bytes += c.len_utf8() as u64;
    }
    impl_common!(sotty_vt::parser::Params);
}

/// fork，实现 print_str：每段文本一次回调。这是内核写入快路径的上限。
struct ForkRuns(Counter);
impl sotty_vt::parser::Perform for ForkRuns {
    fn print(&mut self, c: char) {
        self.0.print_chars += 1;
        self.0.print_bytes += c.len_utf8() as u64;
    }
    fn print_str(&mut self, s: &str) {
        self.0.runs += 1;
        self.0.print_bytes += s.len() as u64;
    }
    impl_common!(sotty_vt::parser::Params);
}

type Run<'a> = Box<dyn Fn() -> u64 + 'a>;

fn time_iters(iters: usize, mut once: impl FnMut() -> u64) -> Vec<f64> {
    (0..iters)
        .map(|_| {
            let t0 = Instant::now();
            black_box(once());
            t0.elapsed().as_secs_f64()
        })
        .collect()
}

fn median(mut v: Vec<f64>) -> f64 {
    v.sort_by(f64::total_cmp);
    let n = v.len();
    if n % 2 == 1 {
        v[n / 2]
    } else {
        (v[n / 2 - 1] + v[n / 2]) / 2.0
    }
}

fn main() {
    let mut args = std::env::args().skip(1).peekable();
    let mut iters = 7;
    let mut files = Vec::new();
    while let Some(a) = args.next() {
        if a == "--iters" {
            iters = args.next().expect("--iters N").parse().expect("iters");
        } else {
            files.push(a);
        }
    }
    assert!(
        !files.is_empty(),
        "usage: parser_bench [--iters N] <workload.vt>..."
    );

    println!("workload\tengine\tMB/s\tcallbacks");
    for path in files {
        let data = std::fs::read(&path).expect("read workload");
        let name = std::path::Path::new(&path)
            .file_stem()
            .unwrap()
            .to_string_lossy()
            .into_owned();
        let mb = data.len() as f64 / 1e6;

        let engines: [(&str, Run); 3] = [
            (
                "vte-upstream",
                Box::new(|| {
                    let (mut p, mut perf) = (vte::Parser::new(), Upstream(Counter::default()));
                    data.chunks(CHUNK)
                        .for_each(|c| p.advance(&mut perf, black_box(c)));
                    perf.0.total()
                }),
            ),
            (
                "fork-chars",
                Box::new(|| {
                    let (mut p, mut perf) = (
                        sotty_vt::parser::Parser::new(),
                        ForkChars(Counter::default()),
                    );
                    data.chunks(CHUNK)
                        .for_each(|c| p.advance(&mut perf, black_box(c)));
                    perf.0.total()
                }),
            ),
            (
                "fork-runs",
                Box::new(|| {
                    let (mut p, mut perf) = (
                        sotty_vt::parser::Parser::new(),
                        ForkRuns(Counter::default()),
                    );
                    data.chunks(CHUNK)
                        .for_each(|c| p.advance(&mut perf, black_box(c)));
                    perf.0.total()
                }),
            ),
        ];
        for (engine, run) in &engines {
            let callbacks = run();
            let secs = median(time_iters(iters, run));
            println!("{name}\t{engine}\t{:.0}\t{callbacks}", mb / secs);
        }
    }
}
