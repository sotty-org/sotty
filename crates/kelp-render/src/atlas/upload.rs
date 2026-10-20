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

struct Item {
    placement: Placement,
    width: u32,
    height: u32,
    offset: u64,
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
    /// 放进一个字形，返回它在 data 里的偏移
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
    items: Vec<Item>,
}

impl Uploads {
    pub fn is_empty(&self) -> bool {
        self.items.is_empty()
    }

    /// 已经攒下的暂存字节数，调用方用它控制每帧上传量
    pub fn bytes(&self) -> usize {
        self.mask.data.len() + self.color.data.len()
    }

    /// `pixels` 是紧排的行，每像素 `bpp` 字节（mask 1，color 4）
    pub fn push(&mut self, placement: Placement, width: u32, height: u32, bpp: u32, pixels: &[u8]) {
        let width_bytes = width * bpp;
        debug_assert_eq!(pixels.len(), (width_bytes * height) as usize);
        assert!(width_bytes <= SHEET_BPR, "字形比暂存图还宽: {width}px");
        let color = bpp == 4;
        let sheet = if color {
            &mut self.color
        } else {
            &mut self.mask
        };
        let offset = sheet.put(width_bytes, height, pixels);
        self.items.push(Item {
            placement,
            width,
            height,
            offset,
            color,
        });
    }

    /// 把攒下的字形拷进图集。纹理层数要在调用前扩好。
    pub fn flush(
        &mut self,
        device: &wgpu::Device,
        encoder: &mut wgpu::CommandEncoder,
        mask: &AtlasTexture,
        color: &AtlasTexture,
    ) {
        if self.items.is_empty() {
            return;
        }
        // 两张暂存图首尾相接放进一个 buffer；mask 图的长度是行宽的整数倍，彩色图的偏移仍按 4 字节对齐
        let color_base = self.mask.data.len() as u64;
        let size = (color_base + self.color.data.len() as u64)
            .max(4)
            .next_multiple_of(wgpu::COPY_BUFFER_ALIGNMENT);
        let buffer = device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("glyph uploads"),
            size,
            usage: wgpu::BufferUsages::COPY_SRC,
            mapped_at_creation: true,
        });
        {
            let mut view = buffer
                .get_mapped_range_mut(..)
                .expect("mapped_at_creation 的 buffer 一定可以映射");
            let mut all = Vec::with_capacity(size as usize);
            all.extend_from_slice(&self.mask.data);
            all.extend_from_slice(&self.color.data);
            all.resize(size as usize, 0);
            view.copy_from_slice(&all);
        }
        buffer.unmap();
        for item in self.items.drain(..) {
            let (target, base) = if item.color {
                (color, color_base)
            } else {
                (mask, 0)
            };
            encoder.copy_buffer_to_texture(
                wgpu::TexelCopyBufferInfo {
                    buffer: &buffer,
                    layout: wgpu::TexelCopyBufferLayout {
                        offset: base + item.offset,
                        bytes_per_row: Some(SHEET_BPR),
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
        self.mask.clear();
        self.color.clear();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn glyphs_share_shelves() {
        let mut u = Uploads::default();
        let p = Placement {
            page: 0,
            x: 1,
            y: 1,
            generation: 0,
        };
        u.push(p, 3, 2, 1, &[1, 2, 3, 4, 5, 6]);
        u.push(p, 2, 3, 1, &[7; 6]);
        u.push(p, 2, 1, 4, &[9; 8]);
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
        let p = Placement {
            page: 0,
            x: 1,
            y: 1,
            generation: 0,
        };
        let wide = vec![1u8; (SHEET_BPR - 10) as usize * 2];
        u.push(p, SHEET_BPR - 10, 2, 1, &wide);
        u.push(p, 20, 1, 1, &[2; 20]);
        assert_eq!(u.items[1].offset, 2 * SHEET_BPR as u64);
    }
}
