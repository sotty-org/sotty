//! 图片解码（在解码线程里跑）：PNG / RGB / RGBA → 预乘 alpha 的 RGBA8，再生成 mipmap。
//! 内核只校验了文件头和宽高，这里解码时再校验一遍尺寸，不信任数据本身。

use kelp_core::{ImageData, ImageFormat};

/// 解码结果：预乘 alpha 的 RGBA8，`levels[0]` 是原图，后面每级宽高减半
#[derive(Debug)]
pub(crate) struct Decoded {
    pub width: u32,
    pub height: u32,
    pub levels: Vec<Vec<u8>>,
}

impl Decoded {
    /// 所有 mip 级加起来的显存字节数
    pub fn gpu_bytes(&self) -> usize {
        self.levels.iter().map(Vec::len).sum()
    }
}

pub(crate) fn decode(img: &ImageData, max_dimension: u32) -> Result<Decoded, String> {
    let (w, h) = (img.width, img.height);
    if w == 0 || h == 0 || w > max_dimension || h > max_dimension {
        return Err(format!("尺寸不合法: {w}x{h}"));
    }
    let pixels = (w as usize) * (h as usize);
    let rgba = match img.format {
        ImageFormat::Rgba => {
            if img.data.len() != pixels * 4 {
                return Err(format!(
                    "RGBA 数据长度 {} 和 {w}x{h} 对不上",
                    img.data.len()
                ));
            }
            img.data.to_vec()
        }
        ImageFormat::Rgb => {
            if img.data.len() != pixels * 3 {
                return Err(format!("RGB 数据长度 {} 和 {w}x{h} 对不上", img.data.len()));
            }
            rgb_to_rgba(&img.data)
        }
        ImageFormat::Png => decode_png(&img.data, w, h)?,
    };
    let mut base = rgba;
    premultiply(&mut base);
    Ok(Decoded {
        width: w,
        height: h,
        levels: mip_chain(base, w, h),
    })
}

fn rgb_to_rgba(src: &[u8]) -> Vec<u8> {
    let mut out = Vec::with_capacity(src.len() / 3 * 4);
    for p in src.as_chunks::<3>().0 {
        out.extend_from_slice(&[p[0], p[1], p[2], 255]);
    }
    out
}

fn decode_png(data: &[u8], w: u32, h: u32) -> Result<Vec<u8>, String> {
    // 解码器的内存上限按声明的尺寸给，留一倍余量（行过滤、调色板展开）
    let limit = (w as usize * h as usize * 8).max(1 << 20);
    let mut dec =
        png::Decoder::new_with_limits(std::io::Cursor::new(data), png::Limits { bytes: limit });
    dec.set_transformations(png::Transformations::normalize_to_color8());
    let mut reader = dec.read_info().map_err(|e| format!("PNG 头: {e}"))?;
    let info = reader.info();
    if (info.width, info.height) != (w, h) {
        return Err(format!(
            "PNG 实际尺寸 {}x{} 和声明的 {w}x{h} 不一致",
            info.width, info.height
        ));
    }
    let size = reader.output_buffer_size().ok_or("PNG 输出太大")?;
    let mut buf = vec![0u8; size];
    let out = reader
        .next_frame(&mut buf)
        .map_err(|e| format!("PNG 解码: {e}"))?;
    let rows = buf.chunks(out.line_size).take(h as usize);
    let mut rgba = Vec::with_capacity(w as usize * h as usize * 4);
    for row in rows {
        match out.color_type {
            png::ColorType::Rgba => rgba.extend_from_slice(&row[..w as usize * 4]),
            png::ColorType::Rgb => {
                for p in row[..w as usize * 3].as_chunks::<3>().0 {
                    rgba.extend_from_slice(&[p[0], p[1], p[2], 255]);
                }
            }
            png::ColorType::Grayscale => {
                for &g in &row[..w as usize] {
                    rgba.extend_from_slice(&[g, g, g, 255]);
                }
            }
            png::ColorType::GrayscaleAlpha => {
                for p in row[..w as usize * 2].as_chunks::<2>().0 {
                    rgba.extend_from_slice(&[p[0], p[0], p[0], p[1]]);
                }
            }
            // normalize_to_color8 已经把调色板展开成 RGB(A)
            png::ColorType::Indexed => return Err("PNG 调色板没有展开".into()),
        }
    }
    Ok(rgba)
}

fn premultiply(rgba: &mut [u8]) {
    for p in rgba.as_chunks_mut::<4>().0 {
        let a = p[3] as u16;
        if a != 255 {
            for c in &mut p[..3] {
                *c = ((*c as u16 * a + 127) / 255) as u8;
            }
        }
    }
}

/// 2×2 盒式滤波逐级减半（预乘之后再平均，透明边缘不会发黑）。奇数边取边上的像素补齐。
fn mip_chain(base: Vec<u8>, w: u32, h: u32) -> Vec<Vec<u8>> {
    let mut levels = vec![base];
    let (mut w, mut h) = (w as usize, h as usize);
    while w > 1 || h > 1 {
        let (nw, nh) = ((w / 2).max(1), (h / 2).max(1));
        let src = levels.last().unwrap();
        let mut dst = vec![0u8; nw * nh * 4];
        for y in 0..nh {
            for x in 0..nw {
                let (x0, y0) = ((2 * x).min(w - 1), (2 * y).min(h - 1));
                let (x1, y1) = ((2 * x + 1).min(w - 1), (2 * y + 1).min(h - 1));
                for c in 0..4 {
                    let at = |xx: usize, yy: usize| src[(yy * w + xx) * 4 + c] as u32;
                    dst[(y * nw + x) * 4 + c] =
                        ((at(x0, y0) + at(x1, y0) + at(x0, y1) + at(x1, y1) + 2) / 4) as u8;
                }
            }
        }
        levels.push(dst);
        (w, h) = (nw, nh);
    }
    levels
}

#[cfg(test)]
pub(crate) mod tests {
    use std::sync::Arc;

    use kelp_core::ImageId;

    use super::*;

    pub(crate) fn png_bytes(w: u32, h: u32, color: png::ColorType, pixels: &[u8]) -> Vec<u8> {
        let mut out = Vec::new();
        let mut enc = png::Encoder::new(&mut out, w, h);
        enc.set_color(color);
        enc.set_depth(png::BitDepth::Eight);
        enc.write_header()
            .unwrap()
            .write_image_data(pixels)
            .unwrap();
        out
    }

    fn image(format: ImageFormat, w: u32, h: u32, data: Vec<u8>) -> ImageData {
        ImageData {
            id: ImageId(1),
            format,
            width: w,
            height: h,
            data: Arc::from(data),
        }
    }

    #[test]
    fn rgb_png_becomes_opaque_rgba() {
        let data = png_bytes(2, 1, png::ColorType::Rgb, &[255, 0, 0, 0, 0, 255]);
        let d = decode(&image(ImageFormat::Png, 2, 1, data), 10_000).unwrap();
        assert_eq!(&d.levels[0], &[255, 0, 0, 255, 0, 0, 255, 255]);
        assert_eq!(d.levels.len(), 2, "2x1 → 1x1");
    }

    #[test]
    fn rgba_is_premultiplied() {
        let d = decode(
            &image(ImageFormat::Rgba, 1, 1, vec![200, 100, 50, 128]),
            10_000,
        )
        .unwrap();
        assert_eq!(&d.levels[0], &[100, 50, 25, 128]);
    }

    #[test]
    fn raw_rgb_is_expanded() {
        let d = decode(
            &image(ImageFormat::Rgb, 1, 2, vec![1, 2, 3, 4, 5, 6]),
            10_000,
        )
        .unwrap();
        assert_eq!(&d.levels[0], &[1, 2, 3, 255, 4, 5, 6, 255]);
    }

    #[test]
    fn mismatched_sizes_are_rejected() {
        // PNG 实际 2x1，内核声明 3x1：不信任声明
        let data = png_bytes(2, 1, png::ColorType::Rgb, &[0; 6]);
        assert!(decode(&image(ImageFormat::Png, 3, 1, data), 10_000).is_err());
        assert!(decode(&image(ImageFormat::Rgba, 2, 2, vec![0; 12]), 10_000).is_err());
        assert!(
            decode(
                &image(ImageFormat::Rgba, 20_000, 1, vec![0; 80_000]),
                10_000
            )
            .is_err()
        );
        assert!(
            decode(
                &image(ImageFormat::Png, 2, 1, b"not a png".to_vec()),
                10_000
            )
            .is_err()
        );
    }

    #[test]
    fn mips_average_a_checkerboard_to_gray() {
        // 1 px 黑白棋盘缩小后应当是均匀的灰，不能是黑或白（采样缩小时不出摩尔纹的前提）
        let n = 8u32;
        let mut px = Vec::new();
        for y in 0..n {
            for x in 0..n {
                let v = if (x + y) % 2 == 0 { 255 } else { 0 };
                px.extend_from_slice(&[v, v, v, 255]);
            }
        }
        let d = decode(&image(ImageFormat::Rgba, n, n, px), 10_000).unwrap();
        assert_eq!(d.levels.len(), 4);
        for p in d.levels[1].chunks(4) {
            assert!((126..=129).contains(&p[0]), "{p:?}");
        }
        assert_eq!(d.levels[3].len(), 4);
    }
}
