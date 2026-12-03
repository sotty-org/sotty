//! 远程副本的流（`docs/design/remote-replica.md` §3.1）。喂进内核的字节和尺寸变化按发生的顺序记进一段
//! 有上限的日志，每个副本按自己的位置读。它们和快照都在内核锁里发生，所以副本从快照开始按顺序重放，
//! 就和这里的状态相同。

use std::collections::VecDeque;

use sotty_core::{GridSize, MirrorFrame};

/// 一帧输出最多合并到这么大，读的时候从中间切开的拷贝不会太大。
const MERGE: usize = 64 << 10;

pub(crate) struct Log {
    frames: VecDeque<MirrorFrame>,
    /// 最老一帧的位置；没有帧时是流的末尾。
    start: u64,
    bytes: usize,
    limit: usize,
}

impl Log {
    pub(crate) fn new(at: u64, limit: usize) -> Log {
        Log {
            frames: VecDeque::new(),
            start: at,
            bytes: 0,
            limit,
        }
    }

    pub(crate) fn output(&mut self, at: u64, bytes: &[u8]) {
        self.bytes += bytes.len();
        match self.frames.back_mut() {
            Some(MirrorFrame::Output { at: a, bytes: b })
                if *a + b.len() as u64 == at && b.len() < MERGE =>
            {
                b.extend_from_slice(bytes)
            }
            _ => self.frames.push_back(MirrorFrame::Output {
                at,
                bytes: bytes.to_vec(),
            }),
        }
        // 至少留最后一帧：比上限还大的一次输出也要读得到。
        while self.bytes > self.limit && self.frames.len() > 1 {
            if let Some(MirrorFrame::Output { bytes, .. }) = self.frames.pop_front() {
                self.bytes -= bytes.len();
            }
            self.start = self.frames[0].at();
        }
    }

    pub(crate) fn resize(&mut self, at: u64, size: GridSize) {
        self.frames.push_back(MirrorFrame::Resize { at, size });
    }

    /// 从位置 `from` 往后的帧，输出最多 `max_bytes` 字节（至少一个字节，不然读不动），追加到 `out`。
    /// 返回读到的位置；`from` 已经被挤出日志、或者不在流里时返回 None。
    pub(crate) fn read(
        &self,
        from: u64,
        end: u64,
        out: &mut Vec<MirrorFrame>,
        max_bytes: usize,
    ) -> Option<u64> {
        if from < self.start || from > end {
            return None;
        }
        let first = self.frames.partition_point(|f| f.end() <= from);
        let (mut pos, mut budget) = (from, max_bytes.max(1));
        for f in self.frames.range(first..) {
            match f {
                MirrorFrame::Output { at, bytes } => {
                    if budget == 0 {
                        break;
                    }
                    let skip = (pos - at) as usize;
                    let take = (bytes.len() - skip).min(budget);
                    out.push(MirrorFrame::Output {
                        at: pos,
                        bytes: bytes[skip..skip + take].to_vec(),
                    });
                    pos += take as u64;
                    budget -= take;
                    if skip + take < bytes.len() {
                        break;
                    }
                }
                MirrorFrame::Resize { .. } => {
                    out.push(f.clone());
                    pos += 1;
                }
            }
        }
        Some(pos)
    }
}

impl super::Terminal {
    /// 副本该和 Mac 一样的那部分状态的校验值：活动区每一格的字、颜色、属性，光标，输入用的模式。视口、
    /// 选区、历史有多少行各端不同，不算进去。同步更新期间（画面不该看）返回 None。Mac 在流里带上它，
    /// 副本在同一个位置算自己的，对不上就重取快照（`docs/design/remote-replica.md` §3.4）。
    pub fn replica_digest(&self) -> Option<u64> {
        use sotty_core::{
            ColorKind, RenderSnapshot, TerminalCore, ViewRead, ViewRequest, ViewStart,
        };
        let mut snap = RenderSnapshot::default();
        let request = ViewRequest {
            start: ViewStart::Live,
            rows: self.st.rows,
        };
        if self.read_view(request, &mut snap) != ViewRead::Ready {
            return None;
        }
        let mut h = Fnv::default();
        let color = |c: sotty_core::Color| match c.kind() {
            ColorKind::Default => 0,
            ColorKind::Indexed(i) => 1 << 24 | u32::from(i),
            ColorKind::Rgb(c) => {
                2 << 24 | u32::from(c.r) << 16 | u32::from(c.g) << 8 | u32::from(c.b)
            }
        };
        h.u32(u32::from(snap.cols) << 16 | u32::from(snap.rows_count));
        for row in &snap.rows {
            h.u32(u32::from(row.flags.bits()));
            for cell in &row.cells {
                h.u32(cell.ch as u32);
                h.u32(color(cell.fg));
                h.u32(color(cell.bg));
                h.u32(u32::from(cell.flags.bits()));
                if let Some(extra) = row.extra(cell) {
                    h.u32(color(extra.underline_color));
                    h.bytes(row.grapheme(cell).unwrap_or_default().as_bytes());
                }
            }
        }
        let (x, y, wrap) = self.cursor_state();
        h.u32(u32::from(x) << 16 | u32::from(y));
        h.u32(u32::from(wrap) | u32::from(self.cursor_visible()) << 1);
        h.bytes(format!("{:?}", self.modes()).as_bytes());
        Some(h.0)
    }
}

/// FNV-1a：两端各自编译，结果要一样，不能用会随工具链变的哈希。
struct Fnv(u64);

impl Default for Fnv {
    fn default() -> Fnv {
        Fnv(0xcbf2_9ce4_8422_2325)
    }
}

impl Fnv {
    fn bytes(&mut self, bytes: &[u8]) {
        for &b in bytes {
            self.0 = (self.0 ^ u64::from(b)).wrapping_mul(0x0100_0000_01b3);
        }
    }

    fn u32(&mut self, v: u32) {
        self.bytes(&v.to_le_bytes());
    }
}
