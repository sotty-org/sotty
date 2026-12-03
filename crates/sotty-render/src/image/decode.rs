//! 图片解码（在解码线程里跑）：PNG / RGB / RGBA → 预乘 alpha 的 RGBA8，必要时缩小，再生成 mipmap。
//! 内核只校验了文件头和宽高，这里解码时再校验一遍尺寸，不信任数据本身。
//!
//! 内存：逐行解码、逐行缩小，峰值约等于结果本身（底图 + mip 链，即纹理大小的 4/3）加一行缓冲，
//! 不会同时存在"整张原图 + RGBA 副本 + mip 链"（审查 #2）。只有交错（Adam7）PNG 要先解出整帧，
//! 这类图超过像素预算时直接拒绝。

use sotty_core::{ImageData, ImageFormat};

/// 解码结果：预乘 alpha 的 RGBA8，`levels[0]` 是底图（可能比原图小），后面每级宽高减半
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

    /// 丢掉最大的一级 mip，底图变成下一级（宽高各减半）。只剩一级时返回 false
    pub fn drop_top_level(&mut self) -> bool {
        if self.levels.len() <= 1 {
            return false;
        }
        self.levels.remove(0);
        self.width = (self.width / 2).max(1);
        self.height = (self.height / 2).max(1);
        true
    }
}

/// 底图最大能有多大。原图超出时按比例缩小（不放大）。
#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) struct Fit {
    pub max_w: u32,
    pub max_h: u32,
    /// 底图像素数上限（显存预算换算而来）
    pub max_pixels: u64,
}

impl Fit {
    #[cfg(test)]
    pub const NONE: Fit = Fit {
        max_w: u32::MAX,
        max_h: u32::MAX,
        max_pixels: u64::MAX,
    };

    /// 原图 w × h 缩小后的尺寸，保持宽高比
    pub fn size(&self, w: u32, h: u32) -> (u32, u32) {
        let (fw, fh) = (w as f64, h as f64);
        let mut s = (self.max_w as f64 / fw)
            .min(self.max_h as f64 / fh)
            .min(1.0);
        if fw * fh * s * s > self.max_pixels as f64 {
            s = s.min((self.max_pixels as f64 / (fw * fh)).sqrt());
        }
        if s >= 1.0 {
            return (w, h);
        }
        let side = |v: f64, max: u32| ((v * s).floor() as u32).clamp(1, max.max(1));
        (side(fw, self.max_w), side(fh, self.max_h))
    }
}

pub(crate) fn decode(img: &ImageData, max_dimension: u32, fit: Fit) -> Result<Decoded, String> {
    let (w, h) = (img.width, img.height);
    if w == 0 || h == 0 || w > max_dimension || h > max_dimension {
        return Err(format!("尺寸不合法: {w}x{h}"));
    }
    let (tw, th) = fit.size(w, h);
    let mut sink = Sink::new(w, h, tw, th);
    let pixels = (w as usize) * (h as usize);
    match img.format {
        ImageFormat::Rgba => {
            if img.data.len() != pixels * 4 {
                return Err(format!(
                    "RGBA 数据长度 {} 和 {w}x{h} 对不上",
                    img.data.len()
                ));
            }
            for row in img.data.chunks_exact(w as usize * 4) {
                sink.push(row, png::ColorType::Rgba);
            }
        }
        ImageFormat::Rgb => {
            if img.data.len() != pixels * 3 {
                return Err(format!("RGB 数据长度 {} 和 {w}x{h} 对不上", img.data.len()));
            }
            for row in img.data.chunks_exact(w as usize * 3) {
                sink.push(row, png::ColorType::Rgb);
            }
        }
        ImageFormat::Png => decode_png(&img.data, w, h, fit, &mut sink)?,
    }
    let base = sink.finish();
    Ok(Decoded {
        width: tw,
        height: th,
        levels: mip_chain(base, tw, th),
    })
}

fn decode_png(data: &[u8], w: u32, h: u32, fit: Fit, sink: &mut Sink) -> Result<(), String> {
    // 解码器内部缓冲的上限按声明的尺寸给，留一倍余量（行过滤、调色板展开）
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
    let interlaced = info.interlaced;
    let (color, _) = reader.output_color_type();
    if color == png::ColorType::Indexed {
        // normalize_to_color8 应当已经把调色板展开成 RGB(A)
        return Err("PNG 调色板没有展开".into());
    }
    if !interlaced {
        for _ in 0..h {
            let row = reader
                .next_row()
                .map_err(|e| format!("PNG 解码: {e}"))?
                .ok_or("PNG 行数不够")?;
            sink.push(row.data(), color);
        }
        return Ok(());
    }
    // 交错 PNG 的行按 Adam7 的次序出来，只能先解出整帧
    if w as u64 * h as u64 > fit.max_pixels {
        return Err(format!("交错 PNG {w}x{h} 超过单张图的像素预算"));
    }
    let size = reader.output_buffer_size().ok_or("PNG 输出太大")?;
    let mut buf = vec![0u8; size];
    let out = reader
        .next_frame(&mut buf)
        .map_err(|e| format!("PNG 解码: {e}"))?;
    for row in buf.chunks(out.line_size).take(h as usize) {
        sink.push(row, color);
    }
    Ok(())
}

/// 逐行接收原图，转成预乘 RGBA，按格子平均（盒式滤波）缩小到 tw × th。
/// 每个原图像素恰好落进一个目标像素，目标像素取落进来的像素的平均。
struct Sink {
    w: u32,
    h: u32,
    th: u32,
    /// 原图第 x 列落在目标的第几列；不缩小时为空
    col_map: Vec<u32>,
    /// 当前目标行的累加值和像素数。累加值用 u64：一个目标像素最多收 1 亿个原图像素
    /// （10000² 缩到 1×1），乘 255 超过 u32
    acc: Vec<u64>,
    count: Vec<u32>,
    acc_row: u32,
    y: u32,
    /// 一行转成预乘 RGBA 后的临时缓冲
    rgba: Vec<u8>,
    out: Vec<u8>,
}

impl Sink {
    fn new(w: u32, h: u32, tw: u32, th: u32) -> Sink {
        let scaled = (tw, th) != (w, h);
        Sink {
            w,
            h,
            th,
            col_map: if scaled {
                (0..w as u64)
                    .map(|x| (x * tw as u64 / w as u64) as u32)
                    .collect()
            } else {
                Vec::new()
            },
            acc: vec![0; if scaled { tw as usize * 4 } else { 0 }],
            count: vec![0; if scaled { tw as usize } else { 0 }],
            acc_row: 0,
            y: 0,
            rgba: Vec::with_capacity(w as usize * 4),
            out: Vec::with_capacity(tw as usize * th as usize * 4),
        }
    }

    fn scaled(&self) -> bool {
        !self.col_map.is_empty()
    }

    fn push(&mut self, row: &[u8], color: png::ColorType) {
        let w = self.w as usize;
        let rgba = &mut self.rgba;
        rgba.clear();
        match color {
            png::ColorType::Rgba => rgba.extend_from_slice(&row[..w * 4]),
            png::ColorType::Rgb => {
                for p in row[..w * 3].as_chunks::<3>().0 {
                    rgba.extend_from_slice(&[p[0], p[1], p[2], 255]);
                }
            }
            png::ColorType::Grayscale => {
                for &g in &row[..w] {
                    rgba.extend_from_slice(&[g, g, g, 255]);
                }
            }
            png::ColorType::GrayscaleAlpha => {
                for p in row[..w * 2].as_chunks::<2>().0 {
                    rgba.extend_from_slice(&[p[0], p[0], p[0], p[1]]);
                }
            }
            png::ColorType::Indexed => unreachable!("调用方已经排除"),
        }
        premultiply(rgba);
        if self.col_map.is_empty() {
            self.out.extend_from_slice(rgba);
            self.y += 1;
            return;
        }
        let ty = (self.y as u64 * self.th as u64 / self.h as u64) as u32;
        if ty != self.acc_row {
            self.flush();
            self.acc_row = ty;
        }
        for (x, p) in self.rgba.as_chunks::<4>().0.iter().enumerate() {
            let tx = self.col_map[x] as usize;
            for (a, &v) in self.acc[tx * 4..tx * 4 + 4].iter_mut().zip(p) {
                *a += v as u64;
            }
            self.count[tx] += 1;
        }
        self.y += 1;
    }

    fn flush(&mut self) {
        for (tx, &n) in self.count.iter().enumerate() {
            let n = n.max(1) as u64;
            for c in 0..4 {
                self.out.push(((self.acc[tx * 4 + c] + n / 2) / n) as u8);
            }
        }
        self.acc.fill(0);
        self.count.fill(0);
    }

    fn finish(mut self) -> Vec<u8> {
        if self.scaled() {
            self.flush();
        }
        self.out
    }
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

    use sotty_core::ImageId;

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
        let d = decode(&image(ImageFormat::Png, 2, 1, data), 10_000, Fit::NONE).unwrap();
        assert_eq!(&d.levels[0], &[255, 0, 0, 255, 0, 0, 255, 255]);
        assert_eq!(d.levels.len(), 2, "2x1 → 1x1");
    }

    #[test]
    fn rgba_is_premultiplied() {
        let d = decode(
            &image(ImageFormat::Rgba, 1, 1, vec![200, 100, 50, 128]),
            10_000,
            Fit::NONE,
        )
        .unwrap();
        assert_eq!(&d.levels[0], &[100, 50, 25, 128]);
    }

    #[test]
    fn raw_rgb_is_expanded() {
        let d = decode(
            &image(ImageFormat::Rgb, 1, 2, vec![1, 2, 3, 4, 5, 6]),
            10_000,
            Fit::NONE,
        )
        .unwrap();
        assert_eq!(&d.levels[0], &[1, 2, 3, 255, 4, 5, 6, 255]);
    }

    #[test]
    fn mismatched_sizes_are_rejected() {
        // PNG 实际 2x1，内核声明 3x1：不信任声明
        let data = png_bytes(2, 1, png::ColorType::Rgb, &[0; 6]);
        let bad = [
            image(ImageFormat::Png, 3, 1, data),
            image(ImageFormat::Rgba, 2, 2, vec![0; 12]),
            image(ImageFormat::Rgba, 20_000, 1, vec![0; 80_000]),
            image(ImageFormat::Png, 2, 1, b"not a png".to_vec()),
        ];
        for img in &bad {
            assert!(decode(img, 10_000, Fit::NONE).is_err(), "{img:?}");
        }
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
        let d = decode(&image(ImageFormat::Rgba, n, n, px), 10_000, Fit::NONE).unwrap();
        assert_eq!(d.levels.len(), 4);
        for p in d.levels[1].chunks(4) {
            assert!((126..=129).contains(&p[0]), "{p:?}");
        }
        assert_eq!(d.levels[3].len(), 4);
    }

    #[test]
    fn fit_keeps_aspect_and_never_upscales() {
        let fit = |max_w, max_h, max_pixels| Fit {
            max_w,
            max_h,
            max_pixels,
        };
        assert_eq!(fit(100, 100, u64::MAX).size(40, 20), (40, 20));
        assert_eq!(fit(8192, 8192, u64::MAX).size(8193, 2), (8192, 1));
        assert_eq!(fit(8192, 8192, u64::MAX).size(16_000, 8000), (8192, 4096));
        // 像素预算：8000×8000 压到 100 万像素以内
        let (w, h) = fit(8192, 8192, 1_000_000).size(8000, 8000);
        assert!(w * h <= 1_000_000 && w == h && w >= 999, "{w}x{h}");
        // 极细的图也至少留 1 px
        assert_eq!(fit(10, 10, u64::MAX).size(10_000, 1), (10, 1));
    }

    #[test]
    fn downscale_averages_whole_blocks() {
        // 4×2 → 2×1：每个目标像素是 2×2 块的平均
        let px = [
            [255, 0, 0, 255],
            [255, 0, 0, 255],
            [0, 0, 255, 255],
            [0, 0, 0, 0],
            [255, 0, 0, 255],
            [255, 0, 0, 255],
            [0, 0, 255, 255],
            [0, 0, 0, 0],
        ]
        .concat();
        let fit = Fit {
            max_w: 2,
            max_h: 1,
            max_pixels: u64::MAX,
        };
        let d = decode(&image(ImageFormat::Rgba, 4, 2, px), 10_000, fit).unwrap();
        assert_eq!((d.width, d.height), (2, 1));
        // 右半边一半透明：预乘后平均，得到半透明的纯蓝（预乘值 0,0,128,128），不会发黑
        assert_eq!(&d.levels[0], &[255, 0, 0, 255, 0, 0, 128, 128]);
    }

    /// 复查 #1：一个目标像素收的原图像素乘 255 超过 u32 时，累加器不能溢出
    /// （release 下回绕成灰色，debug 下解码线程 panic）
    #[test]
    fn huge_downscale_does_not_overflow_the_accumulator() {
        let (w, h) = (8192u32, 2100u32);
        assert!(w as u64 * h as u64 * 255 > u32::MAX as u64);
        let mut sink = Sink::new(w, h, 1, 1);
        let row = [255u8; 4].repeat(w as usize);
        for _ in 0..h {
            sink.push(&row, png::ColorType::Rgba);
        }
        assert_eq!(sink.finish(), [255, 255, 255, 255]);
    }

    #[test]
    fn big_png_is_shrunk_to_the_pixel_budget() {
        let (w, h) = (1500u32, 1000u32);
        let data = png_bytes(
            w,
            h,
            png::ColorType::Rgb,
            &[40, 80, 120].repeat((w * h) as usize),
        );
        let fit = Fit {
            max_w: 8192,
            max_h: 8192,
            max_pixels: 60_000,
        };
        let d = decode(&image(ImageFormat::Png, w, h, data), 10_000, fit).unwrap();
        assert_eq!((d.width, d.height), (300, 200));
        assert!(
            d.levels[0]
                .as_chunks::<4>()
                .0
                .iter()
                .all(|p| *p == [40, 80, 120, 255])
        );
    }

    #[test]
    fn interlaced_png_decodes_and_respects_the_budget() {
        // png 的编码器不会做 Adam7；1×1 的图只有第一遍，扫描线和非交错的一样，
        // 所以只要在 IHDR 里标上交错就是一张合法的交错 PNG
        let mut info = png::Info::with_size(1, 1);
        info.color_type = png::ColorType::Rgb;
        info.bit_depth = png::BitDepth::Eight;
        info.interlaced = true;
        let mut out = Vec::new();
        png::Encoder::with_info(&mut out, info)
            .unwrap()
            .write_header()
            .unwrap()
            .write_image_data(&[9, 8, 7])
            .unwrap();
        let img = image(ImageFormat::Png, 1, 1, out);
        let d = decode(&img, 10_000, Fit::NONE).unwrap();
        assert_eq!(&d.levels[0], &[9, 8, 7, 255]);
        let none = Fit {
            max_w: 8192,
            max_h: 8192,
            max_pixels: 0,
        };
        assert!(decode(&img, 10_000, none).is_err());
    }
}
