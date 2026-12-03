//! 图片和摆放的导出、导入（`crate::handoff`）。只交图片和摆放本身，索引（最近使用、号码、空闲 id、
//! 按位置查的数组）导入时一条一条插回去重建。图片换新的 `ImageId`：渲染端按它缓存纹理，新进程里从头
//! 解码。

use std::collections::BTreeSet;
use std::io::{self, Read, Write};
use std::sync::Arc;

use sotty_core::{ImageData, ImageFormat, PixelRect};

use super::store::Stored;
use super::{Graphics, MAX_IMAGES, MAX_PLACEMENTS, Placement, next_image_id, png};
use crate::handoff::{self, Sink, Source, corrupt, tag};

fn format_number(f: ImageFormat) -> u64 {
    match f {
        ImageFormat::Png => 0,
        ImageFormat::Rgba => 1,
        ImageFormat::Rgb => 2,
    }
}

impl Graphics {
    /// 还没传完的分块传输：不交，导出报告里数一下。
    pub(crate) fn pending_transfers(&self) -> usize {
        self.pending.len()
    }

    /// 写 IMAGES、每张图的 IMAGE 和 IMAGE_DATA、PLACEMENTS 几段。图片按 kitty id 排，摆放按插入顺序。
    pub(crate) fn export<W: Write>(&self, s: &mut Sink<W>) -> io::Result<()> {
        let mut ids: Vec<u32> = self.images.values().map(|i| i.kitty_id).collect();
        ids.sort_unstable();
        s.out.u(self.clock);
        s.out.u(self.next_implicit_id.into());
        s.out.u(ids.len() as u64);
        s.section(tag::IMAGES)?;
        for id in ids {
            let img = self.images.get(id).expect("刚从仓库里取的 id");
            let d = &img.data;
            s.out.u(img.kitty_id.into());
            s.out.u(img.number.into());
            s.out.u(img.last_used);
            s.out.u(img.stored_at);
            s.out.u(format_number(d.format));
            s.out.u(d.width.into());
            s.out.u(d.height.into());
            s.section(tag::IMAGE)?;
            s.section_raw(tag::IMAGE_DATA, &d.data)?;
        }
        s.out.u(self.placements.len() as u64);
        for p in self.placements.iter() {
            let o = &mut s.out;
            o.u(p.kitty_id.into());
            o.u(p.placement_id.into());
            o.b(p.alt);
            o.b(p.virtual_placement);
            o.u(p.anchor_row);
            o.u(p.col.into());
            o.u(p.offset_px.0.into());
            o.u(p.offset_px.1.into());
            o.u(p.req.0.into());
            o.u(p.req.1.into());
            o.u(p.src.x.into());
            o.u(p.src.y.into());
            o.u(p.src.width.into());
            o.u(p.src.height.into());
            o.u(u64::from(p.z as u32));
        }
        s.section(tag::PLACEMENTS)
    }

    /// [`Graphics::export`] 的逆过程。`self` 是新终端的（带着新进程的上限，还没有图）。图片超过新的
    /// 宽高上限时连同摆放一起丢掉；读完以后照常按字节数、张数淘汰。
    pub(crate) fn import<R: Read>(
        &mut self,
        src: &mut Source<R>,
        cell_px: (u16, u16),
    ) -> handoff::Result<()> {
        debug_assert!(self.images.is_empty() && self.placements.is_empty());
        let count = {
            let mut r = src.expect(tag::IMAGES)?;
            self.clock = r.u()?;
            self.next_implicit_id = r.u32()?.max(1);
            let n = r.upto(MAX_IMAGES as u64)? as usize;
            r.done()?;
            n
        };
        // 最近使用、存进来的时刻都是逻辑时钟走一格记一次，各自不会重复（索引按它们建，重复会丢项）。
        let (mut used, mut stored) = (BTreeSet::new(), BTreeSet::new());
        let mut dropped = BTreeSet::new();
        for _ in 0..count {
            let mut r = src.expect(tag::IMAGE)?;
            let kitty_id = r.u32()?;
            let number = r.u32()?;
            let last_used = r.u()?;
            let stored_at = r.u()?;
            let format = match r.u()? {
                0 => ImageFormat::Png,
                1 => ImageFormat::Rgba,
                2 => ImageFormat::Rgb,
                _ => return corrupt("bad image format"),
            };
            let (width, height) = (r.u32()?, r.u32()?);
            r.done()?;
            let data = src.expect_owned(tag::IMAGE_DATA)?;
            if kitty_id == 0 || self.images.contains(kitty_id) || dropped.contains(&kitty_id) {
                return corrupt("image id repeated");
            }
            if last_used > self.clock
                || stored_at > self.clock
                || !used.insert(last_used)
                || !stored.insert(stored_at)
            {
                return corrupt("image clock out of order");
            }
            let fits = match format {
                ImageFormat::Png => png::dimensions(&data) == Some((width, height)),
                ImageFormat::Rgba | ImageFormat::Rgb => {
                    let channels = if format == ImageFormat::Rgba { 4 } else { 3 };
                    width > 0
                        && height > 0
                        && (width as usize)
                            .checked_mul(height as usize)
                            .and_then(|n| n.checked_mul(channels))
                            == Some(data.len())
                }
            };
            if !fits {
                return corrupt("image data does not match its size");
            }
            let max = self.policy.max_dimension;
            if width > max || height > max || data.len() > self.policy.max_total_bytes {
                dropped.insert(kitty_id);
                continue;
            }
            self.images.insert(Stored {
                kitty_id,
                number,
                data: Arc::new(ImageData {
                    id: next_image_id(),
                    format,
                    width,
                    height,
                    data: Arc::new(data),
                }),
                last_used,
                stored_at,
            });
        }
        let mut r = src.expect(tag::PLACEMENTS)?;
        self.placements.set_cell_px(cell_px);
        let mut pids = BTreeSet::new();
        for _ in 0..r.upto(MAX_PLACEMENTS as u64)? {
            let p = Placement {
                kitty_id: r.u32()?,
                placement_id: r.u32()?,
                alt: r.b()?,
                virtual_placement: r.b()?,
                anchor_row: r.u()?,
                col: r.u16()?,
                offset_px: (r.u16()?, r.u16()?),
                req: (r.u32()?, r.u32()?),
                src: PixelRect {
                    x: r.u32()?,
                    y: r.u32()?,
                    width: r.u32()?,
                    height: r.u32()?,
                },
                z: r.u32()? as i32,
                seq: 0,
            };
            if dropped.contains(&p.kitty_id) {
                continue;
            }
            let Some(img) = self.images.get(p.kitty_id) else {
                return corrupt("placement of a missing image");
            };
            let inside =
                |at: u32, len: u32, max: u32| at.checked_add(len).is_some_and(|e| e <= max);
            if !inside(p.src.x, p.src.width, img.data.width)
                || !inside(p.src.y, p.src.height, img.data.height)
            {
                return corrupt("placement outside its image");
            }
            if p.placement_id != 0 && !pids.insert((p.kitty_id, p.placement_id, p.alt)) {
                return corrupt("placement id repeated");
            }
            self.placements.push(p);
        }
        r.done()?;
        let unplaced: Vec<u32> = self
            .images
            .values()
            .map(|i| i.kitty_id)
            .filter(|&id| !self.placements.has_image(id))
            .collect();
        self.unplaced.extend(unplaced);
        self.evict(0, 0);
        self.touch();
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use std::io::Cursor;

    use sotty_core::ImagePolicy;

    use super::super::Ctx;
    use super::*;

    fn ctx() -> Ctx {
        Ctx {
            alt: false,
            cursor: (0, 0),
            active_top: 0,
            cols: 80,
            cell_px: (8, 16),
        }
    }

    fn handed_over(g: &Graphics, policy: ImagePolicy) -> Graphics {
        let mut bytes = Vec::new();
        let mut s = Sink::new(&mut bytes).unwrap();
        g.export(&mut s).unwrap();
        s.end().unwrap();
        let mut r = Cursor::new(bytes);
        let mut src = Source::new(&mut r).unwrap();
        let mut new = Graphics::default();
        new.set_policy(policy);
        new.import(&mut src, (8, 16)).unwrap();
        assert_eq!(src.tag().unwrap(), tag::END);
        new
    }

    fn ids(g: &Graphics) -> Vec<u32> {
        let mut v: Vec<u32> = g.images.values().map(|i| i.kitty_id).collect();
        v.sort_unstable();
        v
    }

    /// 新进程的上限比旧的小：导入以后照常按最久没用到的顺序淘汰；宽高超过新上限的图连同摆放丢掉。
    #[test]
    fn import_applies_the_new_limits() {
        let mut g = Graphics::default();
        // 1×1 的 RGBA（4 字节）三张，按 1、2、3 摆放，再摆一次 1：最久没用到的是 2。
        for id in 1..=3 {
            g.command(
                format!("a=T,f=32,s=1,v=1,i={id};AQIDBA==").as_bytes(),
                &ctx(),
            );
        }
        g.command(b"a=p,i=1", &ctx());
        // 3×1 的 RGB（9 字节）。
        g.command(b"a=T,f=24,s=3,v=1,i=4;AQIDBAUGBwgJ", &ctx());
        assert_eq!(ids(&g), [1, 2, 3, 4]);

        let same = handed_over(&g, ImagePolicy::default());
        assert_eq!(ids(&same), [1, 2, 3, 4]);
        assert_eq!(same.placements.len(), g.placements.len());
        // 读的时候多长出来的容量不跟着图片留下。
        for img in same.images.values() {
            assert_eq!(img.data.data.capacity(), img.data.data.len());
        }

        let small = handed_over(
            &g,
            ImagePolicy {
                max_total_bytes: 8,
                max_dimension: 2,
                ..ImagePolicy::default()
            },
        );
        assert_eq!(ids(&small), [1, 3], "4 超过宽高上限，2 最久没用到");
        assert!(small.placements.iter().all(|p| p.kitty_id != 4));
        assert_eq!(small.stored_bytes(), 8);
    }
}
