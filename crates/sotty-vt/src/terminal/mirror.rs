//! 远程副本的流（`docs/design/remote-replica.md` §3.1）。喂进内核的字节和尺寸变化按发生的顺序记进一段
//! 有上限的日志，每个副本按自己的位置读。它们和快照都在内核锁里发生，所以副本从快照开始按顺序重放，
//! 就和这里的状态相同。

use std::collections::VecDeque;

use sotty_core::MirrorFrame;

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

    pub(crate) fn resize(&mut self, at: u64, cols: u16, rows: u16) {
        self.frames
            .push_back(MirrorFrame::Resize { at, cols, rows });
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
