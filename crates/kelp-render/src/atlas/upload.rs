//! 字形上传攒批：一帧里的新字形先写进一块 CPU 缓冲，帧末建一个 staging buffer，
//! 在同一个 encoder 里逐个 `copy_buffer_to_texture`。render-proto 逐个 `write_texture`
//! 实测每次 4–5 µs，主要花在每次调用的暂存开销上。

use super::{AtlasTexture, Placement};

struct Item {
    placement: Placement,
    width: u32,
    height: u32,
    offset: u64,
    bytes_per_row: u32,
    color: bool,
}

#[derive(Default)]
pub struct Uploads {
    data: Vec<u8>,
    items: Vec<Item>,
}

impl Uploads {
    pub fn is_empty(&self) -> bool {
        self.items.is_empty()
    }

    /// 已经攒下的字节数（含行对齐），调用方用它控制每帧上传量
    pub fn bytes(&self) -> usize {
        self.data.len()
    }

    /// `pixels` 是紧排的行，每像素 `bpp` 字节（mask 1，color 4）
    pub fn push(&mut self, placement: Placement, width: u32, height: u32, bpp: u32, pixels: &[u8]) {
        let row = (width * bpp) as usize;
        debug_assert_eq!(pixels.len(), row * height as usize);
        let bytes_per_row = (width * bpp).next_multiple_of(wgpu::COPY_BYTES_PER_ROW_ALIGNMENT);
        let offset = self.data.len() as u64;
        for src in pixels.chunks_exact(row) {
            self.data.extend_from_slice(src);
            self.data
                .resize(self.data.len() + bytes_per_row as usize - row, 0);
        }
        self.items.push(Item {
            placement,
            width,
            height,
            offset,
            bytes_per_row,
            color: bpp == 4,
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
        let size = (self.data.len() as u64).next_multiple_of(wgpu::COPY_BUFFER_ALIGNMENT);
        self.data.resize(size as usize, 0);
        let buffer = device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("glyph uploads"),
            size,
            usage: wgpu::BufferUsages::COPY_SRC,
            mapped_at_creation: true,
        });
        buffer
            .get_mapped_range_mut(..)
            .expect("mapped_at_creation 的 buffer 一定可以映射")
            .copy_from_slice(&self.data);
        buffer.unmap();
        for item in self.items.drain(..) {
            let target = if item.color { color } else { mask };
            encoder.copy_buffer_to_texture(
                wgpu::TexelCopyBufferInfo {
                    buffer: &buffer,
                    layout: wgpu::TexelCopyBufferLayout {
                        offset: item.offset,
                        bytes_per_row: Some(item.bytes_per_row),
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
        self.data.clear();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn rows_are_padded_to_copy_alignment() {
        let mut u = Uploads::default();
        let p = Placement {
            page: 0,
            x: 1,
            y: 1,
            generation: 0,
        };
        u.push(p, 3, 2, 1, &[1, 2, 3, 4, 5, 6]);
        u.push(p, 2, 1, 4, &[9; 8]);
        assert_eq!(u.bytes(), 256 * 2 + 256);
        assert_eq!(&u.data[..3], &[1, 2, 3]);
        assert_eq!(&u.data[256..259], &[4, 5, 6]);
        assert_eq!(u.items[1].offset, 512);
        assert!(u.items[1].color);
    }
}
