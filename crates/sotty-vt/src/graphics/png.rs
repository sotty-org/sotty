//! 只读 PNG 的文件头：签名和 IHDR 里的宽高。持锁时不解码，解码在渲染端的 worker 里做。

const SIGNATURE: [u8; 8] = [0x89, b'P', b'N', b'G', b'\r', b'\n', 0x1a, b'\n'];

/// PNG 的宽高。不是 PNG、或者第一个块不是合法的 IHDR 时返回 None。
pub(super) fn dimensions(data: &[u8]) -> Option<(u32, u32)> {
    if data.len() < 8 + 8 + 13 || data[..8] != SIGNATURE {
        return None;
    }
    let len = u32::from_be_bytes(data[8..12].try_into().ok()?);
    if len != 13 || &data[12..16] != b"IHDR" {
        return None;
    }
    let w = u32::from_be_bytes(data[16..20].try_into().ok()?);
    let h = u32::from_be_bytes(data[20..24].try_into().ok()?);
    // 规范要求宽高非零，且不超过 2^31-1。
    (w > 0 && h > 0 && w <= i32::MAX as u32 && h <= i32::MAX as u32).then_some((w, h))
}

#[cfg(test)]
mod tests {
    use super::*;

    pub(crate) fn header(w: u32, h: u32) -> Vec<u8> {
        let mut v = SIGNATURE.to_vec();
        v.extend_from_slice(&13u32.to_be_bytes());
        v.extend_from_slice(b"IHDR");
        v.extend_from_slice(&w.to_be_bytes());
        v.extend_from_slice(&h.to_be_bytes());
        v.extend_from_slice(&[8, 6, 0, 0, 0]);
        v.extend_from_slice(&[0; 4]); // CRC，不校验
        v
    }

    #[test]
    fn reads_ihdr() {
        assert_eq!(dimensions(&header(640, 480)), Some((640, 480)));
        assert_eq!(dimensions(&header(0, 480)), None);
        assert_eq!(dimensions(b"GIF89a........................"), None);
        assert_eq!(dimensions(&header(1, 1)[..20]), None, "截断");
    }
}
