//! 标准 base64（RFC 4648）编解码，OSC 52 和 OSC 7501 用。不引入依赖。

const ALPHABET: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";

/// 解码。允许省略末尾的 `=`；遇到非法字符返回 None。
pub(crate) fn decode(input: &[u8]) -> Option<Vec<u8>> {
    let input = match input.iter().rposition(|&b| b != b'=') {
        Some(end) => &input[..=end],
        None => &[][..],
    };
    let mut out = Vec::with_capacity(input.len() / 4 * 3 + 3);
    let mut acc = 0u32;
    let mut bits = 0;
    for &b in input {
        let v = match b {
            b'A'..=b'Z' => b - b'A',
            b'a'..=b'z' => b - b'a' + 26,
            b'0'..=b'9' => b - b'0' + 52,
            b'+' => 62,
            b'/' => 63,
            _ => return None,
        };
        acc = acc << 6 | v as u32;
        bits += 6;
        if bits >= 8 {
            bits -= 8;
            out.push((acc >> bits) as u8);
        }
    }
    // 剩下的位必须是 0，且不能只剩 6 位（那说明少了一个字符）。
    if bits >= 6 || acc & ((1 << bits) - 1) != 0 {
        return None;
    }
    Some(out)
}

/// 宽松解码，追加到 `out`：`=` 只当作一组的结束（分块传输时每块各自带填充），
/// 空白忽略，其他非法字符返回 None。
pub(crate) fn decode_lenient_into(out: &mut Vec<u8>, input: &[u8]) -> Option<()> {
    let mut acc = 0u32;
    let mut bits = 0;
    for &b in input {
        let v = match b {
            b'A'..=b'Z' => b - b'A',
            b'a'..=b'z' => b - b'a' + 26,
            b'0'..=b'9' => b - b'0' + 52,
            b'+' => 62,
            b'/' => 63,
            b'=' => {
                acc = 0;
                bits = 0;
                continue;
            }
            b' ' | b'\n' | b'\r' | b'\t' => continue,
            _ => return None,
        };
        acc = (acc << 6 | v as u32) & 0xffffff;
        bits += 6;
        if bits >= 8 {
            bits -= 8;
            out.push((acc >> bits) as u8);
        }
    }
    Some(())
}

pub(crate) fn encode(input: &[u8]) -> String {
    let mut out = String::with_capacity(input.len().div_ceil(3) * 4);
    for chunk in input.chunks(3) {
        let n = chunk
            .iter()
            .enumerate()
            .fold(0u32, |acc, (i, &b)| acc | (b as u32) << (16 - 8 * i));
        for i in 0..4 {
            if i <= chunk.len() {
                out.push(ALPHABET[(n >> (18 - 6 * i) & 63) as usize] as char);
            } else {
                out.push('=');
            }
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn round_trip() {
        for s in [
            "",
            "f",
            "fo",
            "foo",
            "foob",
            "fooba",
            "foobar",
            "中文 approve Bash",
        ] {
            assert_eq!(
                decode(encode(s.as_bytes()).as_bytes()).unwrap(),
                s.as_bytes()
            );
        }
        assert_eq!(encode(b"foobar"), "Zm9vYmFy");
        assert_eq!(decode(b"Zm9vYg").unwrap(), b"foob");
        assert_eq!(decode(b"Zm9vYg==").unwrap(), b"foob");
        assert!(decode(b"Zm9v!").is_none());
        assert!(decode(b"Z").is_none());
    }

    #[test]
    fn lenient_handles_padded_chunks() {
        let mut out = Vec::new();
        // 两块各自编码、各自带填充："fo" + "ob"。
        decode_lenient_into(&mut out, b"Zm8=").unwrap();
        decode_lenient_into(&mut out, b"b2I=").unwrap();
        assert_eq!(out, b"foob");
        let mut out = Vec::new();
        decode_lenient_into(&mut out, b"Zm9v\nYmFy").unwrap();
        assert_eq!(out, b"foobar");
        assert!(decode_lenient_into(&mut Vec::new(), b"Zm9v!").is_none());
    }
}
