//! kitty graphics 差分测试用的最小 PNG 编解码：8 位 RGB/RGBA、不隔行。只处理测试自己生成的图，
//! 解码也只是为了喂给 libghostty（sotty-vt 本身不解码 PNG）。

fn crc32(bytes: &[u8]) -> u32 {
    let mut crc = !0u32;
    for &b in bytes {
        crc ^= b as u32;
        for _ in 0..8 {
            crc = if crc & 1 != 0 {
                (crc >> 1) ^ 0xedb8_8320
            } else {
                crc >> 1
            };
        }
    }
    !crc
}

fn chunk(out: &mut Vec<u8>, kind: &[u8; 4], data: &[u8]) {
    out.extend_from_slice(&(data.len() as u32).to_be_bytes());
    let start = out.len();
    out.extend_from_slice(kind);
    out.extend_from_slice(data);
    let crc = crc32(&out[start..]);
    out.extend_from_slice(&crc.to_be_bytes());
}

/// 编码一张 `channels`（3 或 4）通道的图，每行用 filter 0。
pub fn encode(width: u32, height: u32, channels: u8, pixels: &[u8]) -> Vec<u8> {
    let stride = width as usize * channels as usize;
    assert_eq!(pixels.len(), stride * height as usize);
    let mut raw = Vec::with_capacity((stride + 1) * height as usize);
    for row in pixels.chunks(stride) {
        raw.push(0);
        raw.extend_from_slice(row);
    }
    let mut out = b"\x89PNG\r\n\x1a\n".to_vec();
    let mut ihdr = Vec::new();
    ihdr.extend_from_slice(&width.to_be_bytes());
    ihdr.extend_from_slice(&height.to_be_bytes());
    ihdr.extend_from_slice(&[8, if channels == 4 { 6 } else { 2 }, 0, 0, 0]);
    chunk(&mut out, b"IHDR", &ihdr);
    chunk(
        &mut out,
        b"IDAT",
        &miniz_oxide::deflate::compress_to_vec_zlib(&raw, 6),
    );
    chunk(&mut out, b"IEND", &[]);
    out
}

/// 解码成 RGBA。不认识的格式返回 None。
pub fn decode(png: &[u8]) -> Option<(u32, u32, Vec<u8>)> {
    let mut rest = png.strip_prefix(b"\x89PNG\r\n\x1a\n")?;
    let (mut w, mut h, mut channels) = (0u32, 0u32, 0usize);
    let mut idat = Vec::new();
    while rest.len() >= 12 {
        let len = u32::from_be_bytes(rest[..4].try_into().ok()?) as usize;
        let kind = &rest[4..8];
        let data = rest.get(8..8 + len)?;
        match kind {
            b"IHDR" if len == 13 => {
                w = u32::from_be_bytes(data[..4].try_into().ok()?);
                h = u32::from_be_bytes(data[4..8].try_into().ok()?);
                channels = match (data[8], data[9], data[12]) {
                    (8, 6, 0) => 4,
                    (8, 2, 0) => 3,
                    _ => return None,
                };
            }
            b"IDAT" => idat.extend_from_slice(data),
            b"IEND" => break,
            _ => {}
        }
        rest = rest.get(12 + len..)?;
    }
    if channels == 0 || w == 0 || h == 0 || w > 10_000 || h > 10_000 {
        return None;
    }
    let raw = miniz_oxide::inflate::decompress_to_vec_zlib(&idat).ok()?;
    let stride = w as usize * channels;
    if raw.len() != (stride + 1) * h as usize {
        return None;
    }
    let mut prev = vec![0u8; stride];
    let mut rgba = Vec::with_capacity(w as usize * h as usize * 4);
    for line in raw.chunks(stride + 1) {
        let (filter, src) = (line[0], &line[1..]);
        let mut cur = vec![0u8; stride];
        for i in 0..stride {
            let a = if i >= channels { cur[i - channels] } else { 0 };
            let b = prev[i];
            let c = if i >= channels { prev[i - channels] } else { 0 };
            let pred = match filter {
                0 => 0,
                1 => a,
                2 => b,
                3 => ((a as u16 + b as u16) / 2) as u8,
                4 => {
                    let p = a as i16 + b as i16 - c as i16;
                    let (pa, pb, pc) = (
                        (p - a as i16).abs(),
                        (p - b as i16).abs(),
                        (p - c as i16).abs(),
                    );
                    if pa <= pb && pa <= pc {
                        a
                    } else if pb <= pc {
                        b
                    } else {
                        c
                    }
                }
                _ => return None,
            };
            cur[i] = src[i].wrapping_add(pred);
        }
        for px in cur.chunks(channels) {
            rgba.extend_from_slice(px);
            if channels == 3 {
                rgba.push(255);
            }
        }
        prev = cur;
    }
    Some((w, h, rgba))
}

#[cfg(test)]
mod tests {
    #[test]
    fn round_trip() {
        let px: Vec<u8> = (0..3 * 2 * 3).map(|i| i as u8).collect();
        let png = super::encode(3, 2, 3, &px);
        let (w, h, rgba) = super::decode(&png).unwrap();
        assert_eq!((w, h), (3, 2));
        assert_eq!(&rgba[..8], &[0, 1, 2, 255, 3, 4, 5, 255]);
    }
}
