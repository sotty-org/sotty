//! 字形图集：每种格式一张 `texture_2d_array`，一层一页。页满了先扩层，到上限后按页 LRU 淘汰，
//! 不再像 render-proto 那样整体清空（原型实测整体清空会卡一帧 86 ms 以上）。设计见 §4.3。

mod upload;

use etagere::{AtlasAllocator, size2};

pub use upload::Uploads;

/// 字形在图集里的位置。generation 和所在页对不上，说明那一页被淘汰过，位置已经失效。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Placement {
    pub page: u16,
    pub x: u16,
    pub y: u16,
    pub generation: u32,
}

/// 一次分配对图集的副作用，调用方据此处理纹理和缓存。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum AllocEvent {
    None,
    /// 新开了一页，纹理要扩层（上传前做）。
    Grew,
    /// 淘汰了这一页，上面的字形全部失效，引用它们的行要重建。
    Evicted(u16),
}

/// 每个字形四周留 1 px，防止线性采样串到邻居。
const PADDING: u32 = 1;

struct Page {
    alloc: AtlasAllocator,
    last_used: u64,
    generation: u32,
}

/// 图集的 CPU 侧簿记，和 GPU 无关，可以单独测试。
pub struct PageAllocator {
    size: u32,
    max_pages: usize,
    pages: Vec<Page>,
}

impl PageAllocator {
    pub fn new(size: u32, max_pages: usize) -> Self {
        let mut a = PageAllocator {
            size,
            max_pages: max_pages.max(1),
            pages: Vec::new(),
        };
        a.push_page();
        a
    }

    pub fn page_size(&self) -> u32 {
        self.size
    }

    pub fn pages(&self) -> usize {
        self.pages.len()
    }

    fn push_page(&mut self) {
        let s = self.size as i32;
        self.pages.push(Page {
            alloc: AtlasAllocator::new(size2(s, s)),
            last_used: 0,
            generation: 0,
        });
    }

    /// 分配 w × h（不含 padding）。字形比一页还大，或者所有页都在本帧用过、没法淘汰时返回 None。
    pub fn allocate(&mut self, w: u32, h: u32, frame: u64) -> Option<(Placement, AllocEvent)> {
        let (pw, ph) = (w + 2 * PADDING, h + 2 * PADDING);
        if pw > self.size || ph > self.size {
            return None;
        }
        let size = size2(pw as i32, ph as i32);
        // 优先放进最近用过的页，冷页更容易整页淘汰
        let mut order: Vec<usize> = (0..self.pages.len()).collect();
        order.sort_by_key(|&i| std::cmp::Reverse(self.pages[i].last_used));
        for i in order {
            if let Some(a) = self.pages[i].alloc.allocate(size) {
                return Some((self.place(i, a.rectangle.min, frame), AllocEvent::None));
            }
        }
        let (i, event) = if self.pages.len() < self.max_pages {
            self.push_page();
            (self.pages.len() - 1, AllocEvent::Grew)
        } else {
            let (i, page) = self
                .pages
                .iter_mut()
                .enumerate()
                .filter(|(_, p)| p.last_used < frame)
                .min_by_key(|(_, p)| p.last_used)?;
            page.alloc.clear();
            page.generation += 1;
            (i, AllocEvent::Evicted(i as u16))
        };
        let a = self.pages[i].alloc.allocate(size)?;
        Some((self.place(i, a.rectangle.min, frame), event))
    }

    fn place(&mut self, page: usize, min: etagere::Point, frame: u64) -> Placement {
        let p = &mut self.pages[page];
        p.last_used = frame;
        Placement {
            page: page as u16,
            x: min.x as u16 + PADDING as u16,
            y: min.y as u16 + PADDING as u16,
            generation: p.generation,
        }
    }

    pub fn is_valid(&self, p: Placement) -> bool {
        self.pages
            .get(p.page as usize)
            .is_some_and(|page| page.generation == p.generation)
    }

    /// 记录这一页本帧被引用了，避免被淘汰
    pub fn touch(&mut self, page: u16, frame: u64) {
        if let Some(p) = self.pages.get_mut(page as usize) {
            p.last_used = p.last_used.max(frame);
        }
    }

    /// 清空所有页（换字号、scale 变化时）。代际号递增，旧的位置全部失效。
    pub fn clear(&mut self) {
        for p in &mut self.pages {
            p.alloc.clear();
            p.generation += 1;
            p.last_used = 0;
        }
    }
}

/// 图集纹理。层数不够时整张重建并拷贝旧层，调用方要重建 bind group。
pub struct AtlasTexture {
    pub format: wgpu::TextureFormat,
    size: u32,
    layers: u32,
    texture: wgpu::Texture,
    view: wgpu::TextureView,
    label: &'static str,
}

impl AtlasTexture {
    pub fn new(
        device: &wgpu::Device,
        label: &'static str,
        format: wgpu::TextureFormat,
        size: u32,
        layers: u32,
    ) -> Self {
        let (texture, view) = Self::create(device, label, format, size, layers);
        AtlasTexture {
            format,
            size,
            layers,
            texture,
            view,
            label,
        }
    }

    fn create(
        device: &wgpu::Device,
        label: &str,
        format: wgpu::TextureFormat,
        size: u32,
        layers: u32,
    ) -> (wgpu::Texture, wgpu::TextureView) {
        let texture = device.create_texture(&wgpu::TextureDescriptor {
            label: Some(label),
            size: wgpu::Extent3d {
                width: size,
                height: size,
                depth_or_array_layers: layers,
            },
            mip_level_count: 1,
            sample_count: 1,
            dimension: wgpu::TextureDimension::D2,
            format,
            usage: wgpu::TextureUsages::TEXTURE_BINDING
                | wgpu::TextureUsages::COPY_DST
                | wgpu::TextureUsages::COPY_SRC,
            view_formats: &[],
        });
        let view = texture.create_view(&wgpu::TextureViewDescriptor {
            dimension: Some(wgpu::TextureViewDimension::D2Array),
            ..Default::default()
        });
        (texture, view)
    }

    pub fn texture(&self) -> &wgpu::Texture {
        &self.texture
    }

    pub fn view(&self) -> &wgpu::TextureView {
        &self.view
    }

    pub fn layers(&self) -> u32 {
        self.layers
    }

    /// 扩到至少 `layers` 层，旧内容拷进新纹理。返回 true 表示纹理换了。
    pub fn ensure_layers(
        &mut self,
        device: &wgpu::Device,
        encoder: &mut wgpu::CommandEncoder,
        layers: u32,
    ) -> bool {
        if layers <= self.layers {
            return false;
        }
        let (texture, view) = Self::create(device, self.label, self.format, self.size, layers);
        encoder.copy_texture_to_texture(
            self.texture.as_image_copy(),
            texture.as_image_copy(),
            wgpu::Extent3d {
                width: self.size,
                height: self.size,
                depth_or_array_layers: self.layers,
            },
        );
        self.texture = texture;
        self.view = view;
        self.layers = layers;
        true
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn padding_is_applied() {
        let mut a = PageAllocator::new(64, 1);
        let (p, ev) = a.allocate(10, 10, 1).unwrap();
        assert_eq!(ev, AllocEvent::None);
        assert!(p.x >= 1 && p.y >= 1);
    }

    #[test]
    fn too_big_is_rejected() {
        let mut a = PageAllocator::new(64, 2);
        assert!(a.allocate(63, 10, 1).is_none());
        assert!(a.allocate(62, 62, 1).is_some());
    }

    #[test]
    fn grows_then_evicts_least_recently_used() {
        let mut a = PageAllocator::new(32, 2);
        let (p0, _) = a.allocate(30, 30, 1).unwrap();
        let (p1, ev) = a.allocate(30, 30, 2).unwrap();
        assert_eq!(ev, AllocEvent::Grew);
        assert_eq!((p0.page, p1.page), (0, 1));
        // 第 0 页在第 3 帧又被用到，所以淘汰第 1 页
        a.touch(0, 3);
        let (p2, ev) = a.allocate(30, 30, 4).unwrap();
        assert_eq!(ev, AllocEvent::Evicted(1));
        assert_eq!(p2.page, 1);
        assert!(a.is_valid(p0));
        assert!(!a.is_valid(p1));
        assert!(a.is_valid(p2));
    }

    #[test]
    fn pages_used_this_frame_are_not_evicted() {
        let mut a = PageAllocator::new(32, 1);
        a.allocate(30, 30, 5).unwrap();
        assert!(a.allocate(30, 30, 5).is_none());
        assert!(a.allocate(30, 30, 6).is_some());
    }

    #[test]
    fn clear_invalidates_everything() {
        let mut a = PageAllocator::new(64, 2);
        let (p, _) = a.allocate(10, 10, 1).unwrap();
        a.clear();
        assert!(!a.is_valid(p));
    }
}
