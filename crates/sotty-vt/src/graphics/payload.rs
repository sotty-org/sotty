//! 传输中的图片数据，边收边解：每收到一段 base64 就解码，`o=z` 时接着流式解压。最后一块到了只剩收尾，
//! 不用在持锁时一次解几百 MiB（原先 8192² 的图最后一块要一秒多，见 `examples/image_bench.rs`）。
//!
//! 结果和把整段 base64 拼起来、一次解码再 `decompress_to_vec_zlib_with_limit` 相同，错误也一样：
//! base64 非法、解压失败（数据坏了、没收完、解出来超过上限）各自记下，收尾时按原来的先后报。
//!
//! 解出来的数据占着内存，所以每交一段，调用方都给出这个传输还能长到多大（`room`：总上限减去别的传输
//! 占的），放不下时停下来。调用方可以挤掉别的传输再接着解（`resume`），挤不出来就作废（`exceed`），
//! 收尾时报 EFBIG。

use miniz_oxide::inflate::stream::{InflateState, inflate};
use miniz_oxide::{DataFormat, MZError, MZFlush, MZStatus};

use crate::base64;

/// 解压时每次写多少字节。放不下时最多多占这么多。
pub(crate) const INFLATE_STEP: usize = 64 << 10;

#[cfg(test)]
thread_local! {
    /// 解压时 `data` 最多超出 `room` 多少（本线程）。测试用它确认放不下时及时停下，只看最后的状态
    /// 看不出中途多占了多少。
    pub(crate) static OVERSHOOT: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
}

pub(super) struct Payload {
    /// `t=d`：数据就在 payload 里。别的传输方式 payload 是路径，不解。
    direct: bool,
    b64: base64::Decoder,
    /// base64 里有非法字符。之后不再解。
    invalid: bool,
    /// `o=z` 的解压状态。
    inflate: Option<Box<InflateState>>,
    /// 解压出来最多多少字节，超过算解压失败（和 `decompress_to_vec_zlib_with_limit` 一样）。
    limit: usize,
    inflate_failed: bool,
    stream_end: bool,
    /// 和别的传输合起来超过了总上限：数据已经丢掉，之后只检查 base64，收尾时报 EFBIG。
    over: bool,
    /// 解出来的数据：没压缩时是 base64 解码的结果，压缩时是解压的结果。
    data: Vec<u8>,
    /// 压缩时 base64 解出来、还没解压的字节，从 `raw_at` 开始。放不下、停下来时留在这里。
    raw: Vec<u8>,
    raw_at: usize,
    /// 解压的输出缓冲。
    step: Vec<u8>,
    /// 收到的 base64 文本一共多长（算分块传输的上限用）。
    pub(super) received: usize,
}

impl Payload {
    /// `direct`：`t=d`。`zlib`：`o=z`。`expected`：RGB、RGBA 按宽高算出的字节数，用来预留空间和定
    /// 解压上限；`max` 是图片总上限。
    pub(super) fn new(direct: bool, zlib: bool, expected: Option<usize>, max: usize) -> Payload {
        let limit = expected.unwrap_or(max).min(max);
        Payload {
            direct,
            b64: base64::Decoder::default(),
            invalid: false,
            inflate: (direct && zlib).then(|| InflateState::new_boxed(DataFormat::Zlib)),
            limit,
            inflate_failed: false,
            stream_end: false,
            over: false,
            // 只预留（大块分配是按需映射的页），不写，没传完的传输不占物理内存。
            data: Vec::with_capacity(expected.map_or(0, |n| n.min(max))),
            raw: Vec::new(),
            raw_at: 0,
            step: Vec::new(),
            received: 0,
        }
    }

    /// 收到一段 base64 文本，解出来的数据最多长到 `room`。放不下时返回 false：多占的不超过这一段解出来的
    /// 字节，压缩时不超过 `INFLATE_STEP`。之后要么腾出地方调 `resume`，要么调 `exceed` 作废。
    pub(super) fn push(&mut self, text: &[u8], room: usize) -> bool {
        self.received += text.len();
        if !self.direct || self.invalid {
            return true;
        }
        if self.over {
            // 只检查 base64，解出来的丢掉。
            self.raw.clear();
            self.invalid = self.b64.feed(&mut self.raw, text).is_none();
            self.raw.clear();
            return true;
        }
        let into = if self.inflate.is_some() {
            &mut self.raw
        } else {
            &mut self.data
        };
        if self.b64.feed(into, text).is_none() {
            // 收尾时报 base64 非法，解出来的用不上了。
            self.invalid = true;
            self.release();
            return true;
        }
        self.resume(room)
    }

    /// 放不下停下来以后腾出了地方：接着解压留下的字节，最多长到 `room`。放得下返回 true。
    pub(super) fn resume(&mut self, room: usize) -> bool {
        if self.over || self.invalid {
            return true;
        }
        if self.inflate.is_some() {
            let raw = std::mem::take(&mut self.raw);
            self.raw_at += self.inflate_some(&raw[self.raw_at..], MZFlush::None, room);
            self.raw = raw;
            if self.raw_at == self.raw.len() {
                self.raw.clear();
                self.raw_at = 0;
            }
        }
        self.data.len() <= room
    }

    /// 放不下、也腾不出地方：数据丢掉，收尾时报 EFBIG。
    pub(super) fn exceed(&mut self) {
        self.over = true;
        self.release();
    }

    fn release(&mut self) {
        self.data = Vec::new();
        self.raw = Vec::new();
        self.raw_at = 0;
        self.step = Vec::new();
        self.inflate = None;
    }

    /// 收到一段不用解的文本（超过上限、收完要报错的传输），只记长度。
    pub(super) fn skip(&mut self, n: usize) {
        self.received += n;
    }

    /// 计入总上限的字节数：解出来的数据，加上压缩时还没解压的字节。这是上限的口径，不是实际占的
    /// 内存：`raw_at` 之前已经解压过的字节还留在 `raw` 里（和剩下的一起放掉），`Vec` 多出来的容量也
    /// 不算。
    pub(super) fn held(&self) -> usize {
        self.data.len() + self.raw.len() - self.raw_at
    }

    /// 解出来的数据有多长。
    pub(super) fn decoded(&self) -> usize {
        self.data.len()
    }

    /// base64 里有非法字符。
    pub(super) fn invalid(&self) -> bool {
        self.invalid
    }

    /// 和别的传输合起来超过了总上限，已经作废。
    pub(super) fn over(&self) -> bool {
        self.over
    }

    /// 解压 `input`，`data` 长过 `room` 就停。返回用掉了多少输入（失败或者已经解完时算全部用掉）。
    fn inflate_some(&mut self, input: &[u8], flush: MZFlush, room: usize) -> usize {
        let Some(state) = &mut self.inflate else {
            return input.len();
        };
        if self.inflate_failed || self.stream_end {
            return input.len();
        }
        if self.step.is_empty() {
            self.step = vec![0; INFLATE_STEP];
        }
        let mut used = 0;
        loop {
            let r = inflate(state, &input[used..], &mut self.step, flush);
            used += r.bytes_consumed;
            let stuck = r.bytes_consumed == 0 && r.bytes_written == 0;
            if self.data.len() + r.bytes_written > self.limit {
                self.inflate_failed = true;
                return input.len();
            }
            self.data.extend_from_slice(&self.step[..r.bytes_written]);
            #[cfg(test)]
            OVERSHOOT.with(|o| o.set(o.get().max(self.data.len().saturating_sub(room))));
            match r.status {
                Ok(MZStatus::StreamEnd) => {
                    self.stream_end = true;
                    return input.len();
                }
                // 这一段用完、也没有要写的了：等下一段。输出缓冲写满时 miniz 里可能还压着没写出来的，
                // 再转一圈。【推断】去掉 `<` 这个条件测试测不出来：压着的输出不超过 miniz 的 32 KiB
                // 窗口，比输出缓冲小，下一段或者收尾时总会写出来。
                Ok(_) if used == input.len() && r.bytes_written < self.step.len() => return used,
                // 没有进展：收尾时算没解完，否则等下一段。【推断】miniz 没有进展时报 Buf 错误，走下面那条，
                // 去掉这个分支测试也测不出来（等价变异），留着防止死循环。
                Ok(_) if stuck => {
                    self.inflate_failed = flush == MZFlush::Finish;
                    return used;
                }
                Ok(_) => {}
                Err(MZError::Buf) if used == input.len() && flush != MZFlush::Finish => {
                    return used;
                }
                Err(_) => {
                    self.inflate_failed = true;
                    return input.len();
                }
            }
            if self.data.len() > room {
                return used;
            }
        }
    }

    /// 收尾，返回解出来的数据。超过总上限时返回 EFBIG；压缩的数据没解完、坏了或者超过自己的上限时返回
    /// 解压失败。
    pub(super) fn finish(mut self) -> Result<Vec<u8>, &'static str> {
        if self.over {
            return Err("EFBIG: image too large");
        }
        if self.inflate.is_some() {
            // 最后一点输出不受 `room` 约束：放不下的在收的时候已经停下了，剩下的不超过 miniz 的窗口。
            self.inflate_some(&[], MZFlush::Finish, usize::MAX);
            if self.inflate_failed || !self.stream_end {
                return Err("EINVAL: decompression failed");
            }
        }
        Ok(self.data)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// `o=z` 的 200 KiB 不压缩的数据（zlib 的 stored 块）。解压一步只用掉约 64 KiB 输入。
    fn stored_zlib() -> (Vec<u8>, Vec<u8>) {
        let mut x = 1u32;
        let data: Vec<u8> = (0..200 << 10)
            .map(|_| {
                x = x.wrapping_mul(1103515245).wrapping_add(12345);
                (x >> 16) as u8
            })
            .collect();
        let z = miniz_oxide::deflate::compress_to_vec_zlib(&data, 0);
        (data, base64::encode(&z).into_bytes())
    }

    /// 放不下停下来时，还没解压的字节也占着内存，算进 `held`；腾出地方以后接着解完。
    #[test]
    fn held_counts_bytes_not_yet_inflated() {
        let (data, text) = stored_zlib();
        let mut p = Payload::new(true, true, Some(data.len()), 1 << 20);
        assert!(!p.push(&text, 1));
        assert!(p.raw.len() > p.raw_at, "停在中途，还有没解压的");
        assert_eq!(p.held(), p.data.len() + p.raw.len() - p.raw_at);
        assert!(p.resume(1 << 20));
        assert_eq!(p.held(), data.len());
        assert_eq!(p.finish().as_deref(), Ok(&data[..]));
    }

    /// 作废时放掉占着的内存，收尾报 EFBIG。
    #[test]
    fn exceed_releases_held_bytes() {
        let (data, text) = stored_zlib();
        let mut p = Payload::new(true, true, Some(data.len()), 1 << 20);
        assert!(!p.push(&text, 1));
        p.exceed();
        assert_eq!(p.held(), 0);
        assert_eq!(p.data.capacity() + p.raw.capacity() + p.step.capacity(), 0);
        assert!(p.push(&text, 1), "作废以后只检查 base64");
        assert_eq!(p.held(), 0);
        assert_eq!(p.finish(), Err("EFBIG: image too large"));
    }
}
