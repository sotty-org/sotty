//! 字形上传攒批：一帧里的新字形先写进 CPU 上的暂存图，帧末建一个 staging buffer，
//! 在同一个 encoder 里逐个 `copy_buffer_to_texture`。render-proto 逐个 `write_texture`
//! 实测每次 4–5 µs，主要花在每次调用的暂存开销上。
//!
//! 暂存图按"书架"排：同一帧的字形左右并排，共用一个固定的行宽。`copy_buffer_to_texture`
//! 只要求 `bytes_per_row` 按 256 对齐、偏移按像素大小对齐，所以不必每个字形单独把每行补到
//! 256 字节（一个 30×31 的汉字原来要占 8 KB，像素只有 1 KB），每帧能上传的字形数多了好几倍。

use super::{AtlasTexture, Placement};

/// 暂存图的行宽（字节），256 的倍数
const SHEET_BPR: u32 = 4096;

/// 字形的像素放在哪里
#[derive(Clone, Copy, Debug)]
enum Src {
    Mask,
    Color,
    /// 比暂存图还宽的字形（彩色字形超过 1024 px，约 430pt@2x 的 emoji）单独放一块，
    /// 行宽按 256 对齐；下标指向 `Uploads::big`
    Big(usize),
}

struct Item {
    placement: Placement,
    width: u32,
    height: u32,
    offset: u64,
    src: Src,
    color: bool,
}

/// 一种格式（mask / color）的暂存图
#[derive(Default)]
struct Sheet {
    data: Vec<u8>,
    /// 当前这一层书架的起始行、已用字节、高度
    shelf_y: u32,
    shelf_x: u32,
    shelf_h: u32,
}

impl Sheet {
    /// 放进一个字形，返回它在 data 里的偏移。width_bytes 不能超过 SHEET_BPR。
    fn put(&mut self, width_bytes: u32, height: u32, pixels: &[u8]) -> u64 {
        if self.shelf_x + width_bytes > SHEET_BPR {
            self.shelf_y += self.shelf_h;
            self.shelf_x = 0;
            self.shelf_h = 0;
        }
        self.shelf_h = self.shelf_h.max(height);
        let need = ((self.shelf_y + self.shelf_h) * SHEET_BPR) as usize;
        if self.data.len() < need {
            self.data.resize(need, 0);
        }
        let offset = self.shelf_y * SHEET_BPR + self.shelf_x;
        for (i, src) in pixels.chunks_exact(width_bytes as usize).enumerate() {
            let at = (offset + i as u32 * SHEET_BPR) as usize;
            self.data[at..at + width_bytes as usize].copy_from_slice(src);
        }
        self.shelf_x += width_bytes;
        offset as u64
    }

    fn clear(&mut self) {
        self.data.clear();
        self.shelf_y = 0;
        self.shelf_x = 0;
        self.shelf_h = 0;
    }
}

#[derive(Default)]
pub struct Uploads {
    mask: Sheet,
    color: Sheet,
    /// 超宽字形：(像素，行宽)
    big: Vec<(Vec<u8>, u32)>,
    items: Vec<Item>,
}

impl Uploads {
    pub fn is_empty(&self) -> bool {
        self.items.is_empty()
    }

    /// 已经攒下的暂存字节数，调用方用它控制每帧上传量
    pub fn bytes(&self) -> usize {
        self.mask.data.len()
            + self.color.data.len()
            + self.big.iter().map(|(d, _)| d.len()).sum::<usize>()
    }

    /// `pixels` 是紧排的行，每像素 `bpp` 字节（mask 1，color 4）
    pub fn push(&mut self, placement: Placement, width: u32, height: u32, bpp: u32, pixels: &[u8]) {
        let width_bytes = width * bpp;
        debug_assert_eq!(pixels.len(), (width_bytes * height) as usize);
        let color = bpp == 4;
        if width_bytes > SHEET_BPR {
            let bpr = width_bytes.next_multiple_of(wgpu::COPY_BYTES_PER_ROW_ALIGNMENT);
            let mut data = vec![0u8; (bpr * height) as usize];
            for (i, src) in pixels.chunks_exact(width_bytes as usize).enumerate() {
                let at = i * bpr as usize;
                data[at..at + width_bytes as usize].copy_from_slice(src);
            }
            self.big.push((data, bpr));
            let src = Src::Big(self.big.len() - 1);
            self.items.push(Item {
                placement,
                width,
                height,
                offset: 0,
                src,
                color,
            });
            return;
        }
        let (sheet, src) = if color {
            (&mut self.color, Src::Color)
        } else {
            (&mut self.mask, Src::Mask)
        };
        let offset = sheet.put(width_bytes, height, pixels);
        self.items.push(Item {
            placement,
            width,
            height,
            offset,
            src,
            color,
        });
    }

    /// 把攒下的字形拷进图集。纹理层数要在调用前扩好。staging buffer 映射失败（设备丢了）时
    /// 这批字形丢掉，返回 false
    pub fn flush(
        &mut self,
        device: &wgpu::Device,
        encoder: &mut wgpu::CommandEncoder,
        mask: &AtlasTexture,
        color: &AtlasTexture,
    ) -> bool {
        if self.items.is_empty() {
            return true;
        }
        // 两张暂存图和超宽字形首尾相接放进一个 buffer。各段长度都是行宽（256 的倍数）的整数倍，
        // 所以每段的起点都满足 copy 对偏移的对齐要求
        let color_base = self.mask.data.len() as u64;
        let mut big_base = Vec::with_capacity(self.big.len());
        let mut end = color_base + self.color.data.len() as u64;
        for (data, _) in &self.big {
            big_base.push(end);
            end += data.len() as u64;
        }
        let size = end.max(4).next_multiple_of(wgpu::COPY_BUFFER_ALIGNMENT);
        let buffer = device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("glyph uploads"),
            size,
            usage: wgpu::BufferUsages::COPY_SRC,
            mapped_at_creation: true,
        });
        {
            // 直接写进映射区，不再先拼一个整块的 Vec 再拷一遍
            let Ok(mut view) = buffer.get_mapped_range_mut(..) else {
                self.clear();
                return false;
            };
            let mut put = |at: u64, data: &[u8]| {
                if !data.is_empty() {
                    view.slice(at as usize..at as usize + data.len())
                        .copy_from_slice(data);
                }
            };
            put(0, &self.mask.data);
            put(color_base, &self.color.data);
            for ((data, _), &at) in self.big.iter().zip(&big_base) {
                put(at, data);
            }
        }
        buffer.unmap();
        for item in self.items.drain(..) {
            let target = if item.color { color } else { mask };
            let (base, bpr) = match item.src {
                Src::Mask => (0, SHEET_BPR),
                Src::Color => (color_base, SHEET_BPR),
                Src::Big(i) => (big_base[i], self.big[i].1),
            };
            encoder.copy_buffer_to_texture(
                wgpu::TexelCopyBufferInfo {
                    buffer: &buffer,
                    layout: wgpu::TexelCopyBufferLayout {
                        offset: base + item.offset,
                        bytes_per_row: Some(bpr),
                        rows_per_image: Some(item.height),
                    },
                },
                wgpu::TexelCopyTextureInfo {
                    texture: target.texture(),
                    mip_level: 0,
                    origin: wgpu::Origin3d {
                        x: item.placement.x as u32,
                        y: item.placement.y as u32,
                        z: item.placement.page as u32,
                    },
                    aspect: wgpu::TextureAspect::All,
                },
                wgpu::Extent3d {
                    width: item.width,
                    height: item.height,
                    depth_or_array_layers: 1,
                },
            );
        }
        self.clear();
        true
    }

    fn clear(&mut self) {
        self.items.clear();
        self.mask.clear();
        self.color.clear();
        self.big.clear();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn p() -> Placement {
        Placement {
            page: 0,
            x: 1,
            y: 1,
            generation: 0,
        }
    }

    #[test]
    fn glyphs_share_shelves() {
        let mut u = Uploads::default();
        u.push(p(), 3, 2, 1, &[1, 2, 3, 4, 5, 6]);
        u.push(p(), 2, 3, 1, &[7; 6]);
        u.push(p(), 2, 1, 4, &[9; 8]);
        // 两个 mask 字形并排在同一层书架上，高度取最高的 3 行
        assert_eq!(u.mask.data.len(), 3 * SHEET_BPR as usize);
        assert_eq!(&u.mask.data[..3], &[1, 2, 3]);
        assert_eq!(
            &u.mask.data[SHEET_BPR as usize..SHEET_BPR as usize + 3],
            &[4, 5, 6]
        );
        assert_eq!(u.items[1].offset, 3);
        assert_eq!(u.mask.data[3], 7);
        // 彩色字形在自己的暂存图里，偏移按 4 字节对齐
        assert!(u.items[2].color);
        assert_eq!(u.items[2].offset % 4, 0);
    }

    #[test]
    fn full_shelf_starts_a_new_one() {
        let mut u = Uploads::default();
        let wide = vec![1u8; (SHEET_BPR - 10) as usize * 2];
        u.push(p(), SHEET_BPR - 10, 2, 1, &wide);
        u.push(p(), 20, 1, 1, &[2; 20]);
        assert_eq!(u.items[1].offset, 2 * SHEET_BPR as u64);
    }

    #[test]
    fn glyph_wider_than_the_sheet_gets_its_own_block() {
        // 1100 px 的彩色字形：一行 4400 字节，比暂存图宽，之前 assert 会 panic
        let mut u = Uploads::default();
        let px = vec![7u8; 1100 * 4 * 2];
        u.push(p(), 1100, 2, 4, &px);
        assert_eq!(u.big.len(), 1);
        let (data, bpr) = &u.big[0];
        assert_eq!(*bpr, 4608);
        assert_eq!(data.len(), 4608 * 2);
        assert_eq!(&data[4608..4608 + 4400], &px[4400..]);
        assert!(u.color.data.is_empty());
    }

    /// 设备已经无效（destroy 之后），staging buffer 映射失败：不 panic，这批丢掉、返回 false，
    /// 下一次 flush 不再带着它们
    #[cfg(target_vendor = "apple")]
    #[test]
    fn flush_drops_the_batch_when_the_buffer_cannot_be_mapped() {
        use crate::gpu::{GpuContext, GpuErrorPolicy};
        let ctx = GpuContext::with_policy(GpuErrorPolicy::Log).unwrap();
        let device = &ctx.device;
        let mask = AtlasTexture::new(device, "mask", wgpu::TextureFormat::R8Unorm, 64, 1);
        let color = AtlasTexture::new(device, "color", wgpu::TextureFormat::Rgba8Unorm, 64, 1);
        let mut u = Uploads::default();
        u.push(p(), 2, 2, 1, &[9; 4]);
        u.push(p(), 1, 1, 4, &[9; 4]);
        device.destroy();
        let mut enc = device.create_command_encoder(&Default::default());
        assert!(!u.flush(device, &mut enc, &mask, &color));
        assert!(u.items.is_empty());
        assert!(u.mask.data.is_empty() && u.color.data.is_empty());
        assert!(u.flush(device, &mut enc, &mask, &color));
    }
}
