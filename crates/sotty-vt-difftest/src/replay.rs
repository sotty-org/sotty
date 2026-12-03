//! 回放 sotty-rec 录制的会话（`.sottyrec`），按块比对两个内核。
//!
//! 每个 `o` 事件是一次 PTY read，天然就是一块：每块之后、每次 resize 之后都比一次屏幕和 scrollback 的
//! 行数，回放结束时再逐格比一次 scrollback。

use sotty_rec::{Event, Recording};

use crate::{Compare, Difference, Reference, diff, diff_lines_of};

/// 一个对不上的检查点。
#[derive(Debug)]
pub struct Mismatch {
    /// 第几个事件之后（从 0 开始，不含 header）。
    pub event: usize,
    /// 距录制开始的微秒数。
    pub t: u64,
    pub diffs: Vec<Difference>,
}

#[derive(Debug, Default)]
pub struct ReplayReport {
    pub checkpoints: usize,
    pub output_bytes: usize,
    pub resizes: usize,
    /// 最多保留 `max_mismatches` 个。
    pub mismatches: Vec<Mismatch>,
    /// 一共有多少个检查点对不上（包括没保留的）。
    pub mismatch_count: usize,
    /// 回放结束时 scrollback 逐格比较的差异，最多保留 `max_mismatches` 个。
    pub scrollback: Vec<Difference>,
    /// scrollback 一共有多少处差异（包括没保留的）。
    pub scrollback_count: usize,
}

impl ReplayReport {
    pub fn is_clean(&self) -> bool {
        self.mismatch_count == 0 && self.scrollback_count == 0
    }
}

/// 两个内核都要按录制的初始尺寸新建好。
pub fn replay(
    rec: &Recording,
    a: &mut dyn Reference,
    b: &mut dyn Reference,
    cmp: Compare,
    max_mismatches: usize,
) -> ReplayReport {
    let mut report = ReplayReport::default();
    for (i, event) in rec.events.iter().enumerate() {
        match event {
            Event::Output { data, .. } => {
                a.feed(data);
                b.feed(data);
                report.output_bytes += data.len();
            }
            Event::Resize { cols, rows, .. } => {
                a.resize(*cols, *rows);
                b.resize(*cols, *rows);
                report.resizes += 1;
            }
            // 输入是宿主的应答和按键，不进内核；`q` 的查询字节已经在输出里。
            Event::Input { .. } | Event::Exit { .. } | Event::Query { .. } => continue,
        }
        report.checkpoints += 1;
        let diffs = diff(a, b, cmp);
        if !diffs.is_empty() {
            report.mismatch_count += 1;
            if report.mismatches.len() < max_mismatches {
                report.mismatches.push(Mismatch {
                    event: i,
                    t: event.t(),
                    diffs,
                });
            }
        }
    }
    // 每个检查点都比 scrollback 的行数（`diff`）；逐格比较太慢，只在结束时比一次。
    if cmp.history
        && let (Some(la), Some(lb)) = (a.scrollback_lines(), b.scrollback_lines())
    {
        let d = diff_lines_of(a, &la, b, &lb, cmp);
        report.scrollback_count = d.len();
        report.scrollback = d.into_iter().take(max_mismatches).collect();
    }
    report
}
