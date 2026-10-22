//! 传输中的图片数据，边收边解：每收到一段 base64 就解码，`o=z` 时接着流式解压。最后一块到了只剩收尾，
//! 不用在持锁时一次解几百 MiB（原先 8192² 的图最后一块要一秒多，见 `examples/image_bench.rs`）。
//!
//! 结果和把整段 base64 拼起来、一次解码再 `decompress_to_vec_zlib_with_limit` 相同，错误也一样：
//! base64 非法、解压失败（数据坏了、没收完、解出来超过上限）各自记下，收尾时按原来的先后报。

use miniz_oxide::inflate::stream::{InflateState, inflate};
use miniz_oxide::{DataFormat, MZError, MZFlush, MZStatus};

use crate::base64;

/// 解压时每次写多少字节。
const INFLATE_STEP: usize = 64 << 10;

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
    /// 解出来的数据：没压缩时是 base64 解码的结果，压缩时是解压的结果。
    data: Vec<u8>,
    /// 压缩时这一段 base64 解出来、还没解压的字节。
    raw: Vec<u8>,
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
            // 只预留（大块分配是按需映射的页），不写，没传完的传输不占物理内存。
            data: Vec::with_capacity(expected.map_or(0, |n| n.min(max))),
            raw: Vec::new(),
            step: Vec::new(),
            received: 0,
        }
    }

    /// 收到一段 base64 文本。
    pub(super) fn push(&mut self, text: &[u8]) {
        self.received += text.len();
        if !self.direct || self.invalid {
            return;
        }
        if self.inflate.is_none() {
            self.invalid = self.b64.feed(&mut self.data, text).is_none();
            return;
        }
        self.raw.clear();
        self.invalid = self.b64.feed(&mut self.raw, text).is_none();
        if !self.invalid {
            let raw = std::mem::take(&mut self.raw);
            self.inflate_some(&raw, MZFlush::None);
            self.raw = raw;
        }
    }

    /// 收到一段不用解的文本（超过上限、收完要报错的传输），只记长度。
    pub(super) fn skip(&mut self, n: usize) {
        self.received += n;
    }

    /// base64 里有非法字符。
    pub(super) fn invalid(&self) -> bool {
        self.invalid
    }

    fn inflate_some(&mut self, mut input: &[u8], flush: MZFlush) {
        let Some(state) = &mut self.inflate else {
            return;
        };
        if self.inflate_failed || self.stream_end {
            return;
        }
        if self.step.is_empty() {
            self.step = vec![0; INFLATE_STEP];
        }
        loop {
            let r = inflate(state, input, &mut self.step, flush);
            input = &input[r.bytes_consumed..];
            let stuck = r.bytes_consumed == 0 && r.bytes_written == 0;
            if self.data.len() + r.bytes_written > self.limit {
                self.inflate_failed = true;
                return;
            }
            self.data.extend_from_slice(&self.step[..r.bytes_written]);
            match r.status {
                Ok(MZStatus::StreamEnd) => {
                    self.stream_end = true;
                    return;
                }
                // 这一段用完、也没有要写的了：等下一段。
                Ok(_) if input.is_empty() && r.bytes_written < self.step.len() => return,
                // 没有进展：收尾时算没解完，否则等下一段。
                Ok(_) if stuck => {
                    self.inflate_failed = flush == MZFlush::Finish;
                    return;
                }
                Ok(_) => {}
                Err(MZError::Buf) if input.is_empty() && flush != MZFlush::Finish => return,
                Err(_) => {
                    self.inflate_failed = true;
                    return;
                }
            }
        }
    }

    /// 收尾，返回解出来的数据。压缩的数据没解完、坏了或者超过上限时返回解压失败。
    pub(super) fn finish(mut self) -> Result<Vec<u8>, &'static str> {
        if self.inflate.is_some() {
            self.inflate_some(&[], MZFlush::Finish);
            if self.inflate_failed || !self.stream_end {
                return Err("EINVAL: decompression failed");
            }
        }
        Ok(self.data)
    }
}
