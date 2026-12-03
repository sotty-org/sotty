//! 远程副本的流（`docs/design/remote-replica.md` §3.1）。开着时，喂进内核的字节和尺寸变化按发生的
//! 顺序记下来。它们和快照都在内核锁里发生，所以副本从快照开始按顺序重放，就和这里的状态相同。

use sotty_core::MirrorFrame;

pub(crate) struct Mirror {
    frames: Vec<MirrorFrame>,
    /// 还没取走的输出字节数。
    pending: usize,
    limit: usize,
    /// 没取走的超过了 `limit`：帧已经清掉，不再记，等宿主发现以后重新开始。
    overflowed: bool,
}

impl Mirror {
    pub(crate) fn new(limit: usize) -> Mirror {
        Mirror {
            frames: Vec::new(),
            pending: 0,
            limit,
            overflowed: false,
        }
    }

    pub(crate) fn output(&mut self, seq: u64, bytes: &[u8]) {
        if self.overflowed {
            return;
        }
        self.pending += bytes.len();
        if self.pending > self.limit {
            self.overflowed = true;
            self.frames = Vec::new();
            return;
        }
        match self.frames.last_mut() {
            Some(MirrorFrame::Output { seq: at, bytes: b }) if *at + b.len() as u64 == seq => {
                b.extend_from_slice(bytes)
            }
            _ => self.frames.push(MirrorFrame::Output {
                seq,
                bytes: bytes.to_vec(),
            }),
        }
    }

    pub(crate) fn resize(&mut self, seq: u64, cols: u16, rows: u16) {
        if !self.overflowed {
            self.frames.push(MirrorFrame::Resize { seq, cols, rows });
        }
    }

    /// 取走记下的帧；流已经因为超限停了的话返回 false。
    pub(crate) fn take(&mut self, out: &mut Vec<MirrorFrame>) -> bool {
        out.append(&mut self.frames);
        self.pending = 0;
        !self.overflowed
    }
}
