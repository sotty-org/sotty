//! 测试用的输出流和校验。
//!
//! 写端每行 64 字节：12 位十进制行号、51 个 `x`、`\n`；最后一行是 `END`。读端按行核对行号是否
//! 连续，所以除了数字节，还能看出是不是从交接的地方接着读、中间有没有丢。ONLCR 打开时 `\n`
//! 变成 `\r\n`，读端去掉 `\r` 并计数，按行对账。

pub const LINE: usize = 64;
const DIGITS: usize = 12;

/// 第 `n` 行（含 `\n`）。
pub fn line(n: u64, out: &mut Vec<u8>) {
    let start = out.len();
    out.resize(start + LINE, b'x');
    let mut v = n;
    for i in (0..DIGITS).rev() {
        out[start + i] = b'0' + (v % 10) as u8;
        v /= 10;
    }
    out[start + LINE - 1] = b'\n';
}

/// 读端的校验状态。交接时整份交给新进程，新进程接着用。
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Verifier {
    /// 读到的原始字节数（含 `\r`）。
    pub raw: u64,
    /// 下一行应该是第几行。
    pub next: u64,
    /// 读到的 `\r` 个数。
    pub cr: u64,
    /// 行号跳过去的行数：中间有字节没到这个读端。
    pub skipped: u64,
    /// 格式不对、或者行号往回走的行。
    pub bad: u64,
    /// 恢复读取后丢掉的半行（不完整的那一行）的字节数。
    pub resync_dropped: u64,
    /// 读到了 END。
    pub end: bool,
    /// 上一个 `\n` 之后的字节。
    pub partial: Vec<u8>,
    /// 在找下一个 `\n`：恢复读取时的前一段已经被别人读走了，眼前这行不完整。
    pub resync: bool,
}

impl Verifier {
    pub fn feed(&mut self, buf: &[u8]) {
        self.raw += buf.len() as u64;
        let mut rest = buf;
        while let Some(i) = rest.iter().position(|&b| b == b'\n') {
            if self.resync {
                self.resync_dropped += (self.partial.len() + i + 1) as u64;
                self.partial.clear();
                self.resync = false;
            } else if self.partial.is_empty() {
                self.line(&rest[..i]);
            } else {
                let mut whole = std::mem::take(&mut self.partial);
                whole.extend_from_slice(&rest[..i]);
                self.line(&whole);
            }
            rest = &rest[i + 1..];
        }
        self.partial.extend_from_slice(rest);
    }

    fn line(&mut self, mut l: &[u8]) {
        // ONLCR 打开时内核偶尔把 `\n` 变成 `\r\r\n`（不是交接造成的，没交接的段落里也有），
        // 所以行尾的 `\r` 都去掉、都计数，按行对账。
        while let [head @ .., b'\r'] = l {
            self.cr += 1;
            l = head;
        }
        if l == b"END" {
            self.end = true;
            return;
        }
        let ok = l.len() == LINE - 1
            && l[..DIGITS].iter().all(u8::is_ascii_digit)
            && l[DIGITS..].iter().all(|&b| b == b'x');
        if !ok {
            if self.bad < 3 && std::env::var_os("HANDOFF_DEBUG").is_some() {
                eprintln!(
                    "bad line after {}: {:?}",
                    self.next,
                    String::from_utf8_lossy(l)
                );
            }
            self.bad += 1;
            return;
        }
        let n = l[..DIGITS]
            .iter()
            .fold(0u64, |a, &d| a * 10 + u64::from(d - b'0'));
        if n < self.next {
            self.bad += 1;
            return;
        }
        self.skipped += n - self.next;
        self.next = n + 1;
    }

    /// 不算 `\r` 应该读到的总字节数：`lines` 行加 END。
    pub fn expected_raw(lines: u64) -> u64 {
        lines * LINE as u64 + 4
    }

    pub fn encode(&self, out: &mut Vec<u8>) {
        for v in [
            self.raw,
            self.next,
            self.cr,
            self.skipped,
            self.bad,
            self.resync_dropped,
        ] {
            out.extend_from_slice(&v.to_le_bytes());
        }
        out.push(u8::from(self.end) | (u8::from(self.resync) << 1));
        out.extend_from_slice(&(self.partial.len() as u32).to_le_bytes());
        out.extend_from_slice(&self.partial);
    }

    pub fn decode(buf: &mut &[u8]) -> Option<Verifier> {
        let mut v = Verifier::default();
        let mut words = [0u64; 6];
        for w in &mut words {
            *w = u64::from_le_bytes(take(buf, 8)?.try_into().ok()?);
        }
        [v.raw, v.next, v.cr, v.skipped, v.bad, v.resync_dropped] = words;
        let flags = take(buf, 1)?[0];
        v.end = flags & 1 != 0;
        v.resync = flags & 2 != 0;
        let len = u32::from_le_bytes(take(buf, 4)?.try_into().ok()?) as usize;
        v.partial = take(buf, len)?.to_vec();
        Some(v)
    }
}

pub fn take<'a>(buf: &mut &'a [u8], n: usize) -> Option<&'a [u8]> {
    if buf.len() < n {
        return None;
    }
    let (head, tail) = buf.split_at(n);
    *buf = tail;
    Some(head)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn stream(lines: u64, onlcr: bool) -> Vec<u8> {
        let mut out = Vec::new();
        for n in 0..lines {
            line(n, &mut out);
        }
        out.extend_from_slice(b"END\n");
        if onlcr {
            out.iter()
                .flat_map(|&b| {
                    if b == b'\n' {
                        vec![b'\r', b'\n']
                    } else {
                        vec![b]
                    }
                })
                .collect()
        } else {
            out
        }
    }

    #[test]
    fn a_stream_split_anywhere_checks_out() {
        for onlcr in [false, true] {
            let s = stream(50, onlcr);
            assert_eq!(
                s.len() as u64,
                Verifier::expected_raw(50) + if onlcr { 51 } else { 0 }
            );
            for cut in [0, 1, 63, 64, 65, 100, s.len() - 1] {
                let mut v = Verifier::default();
                v.feed(&s[..cut]);
                let mut enc = Vec::new();
                v.encode(&mut enc);
                let mut v = Verifier::decode(&mut enc.as_slice()).unwrap();
                v.feed(&s[cut..]);
                assert!(v.end);
                assert_eq!(
                    (v.next, v.skipped, v.bad, v.raw),
                    (50, 0, 0, s.len() as u64)
                );
                assert_eq!(v.cr, if onlcr { 51 } else { 0 });
            }
        }
    }

    #[test]
    fn a_gap_counts_as_skipped_lines() {
        let s = stream(50, false);
        let mut v = Verifier::default();
        v.feed(&s[..100]);
        v.resync = true;
        v.feed(&s[64 * 10 + 5..]);
        assert!(v.end);
        assert_eq!(v.bad, 0);
        // 第 1 行的前半段和第 10 行的后半段丢掉，第 1–10 行算跳过。
        assert_eq!(v.skipped, 10);
        assert_eq!(v.resync_dropped, (100 - 64) + (64 - 5));
    }

    #[test]
    fn a_line_out_of_order_is_bad() {
        let s = stream(5, false);
        let mut v = Verifier::default();
        v.feed(b"000000000000xxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxx\r\r\n");
        assert_eq!((v.next, v.cr, v.bad), (1, 2, 0));
        let mut v = Verifier::default();
        v.feed(&s[..64 * 3]);
        v.feed(&s[64..64 * 2]);
        assert_eq!(v.bad, 1);
    }
}
