//! OSC 8 超链接表：终端级，id 在快照之间保持稳定。格子里只存 id（页的旁表里）。

use std::sync::Arc;

use crate::storage::FxHashMap;

/// 表至少长到这么多项才回收；之后每次回收完，下一次要等表长到存活数的 2 倍，
/// 这样回收（扫一遍所有页）的代价摊到同样多次登记上，不会每来一个新链接都扫一遍。
const GC_MIN: usize = 4096;
/// 整张表占用的字节上限（URI 加 id 参数加每项的开销）。超了先回收，回收后还装不下就不再登记新链接：
/// 这张表不计入 scrollback 的字节上限，必须自己有上限。
pub(crate) const MAX_TABLE_BYTES: usize = 16 << 20;
/// 每项除字符串以外的大致开销（Vec 槽位、哈希表项、Arc 头）。
const ENTRY_OVERHEAD: usize = 64;
/// 按字节触发的回收之后，剩余空间不到上限的这个比例就算"回收不动"，进入退避。
const MIN_HEADROOM: usize = MAX_TABLE_BYTES / 8;

/// 带链接的格子减少到上次回收时的这个比例以下（分子 / 分母），就值得再回收一次。
const FREED_NUM: usize = 7;
const FREED_DEN: usize = 8;

/// 表满、回收也腾不出地方时的退避状态。表里的链接都还在用的时候，每来一个新链接都扫一遍所有页
/// 什么也回收不了，只会占着锁。退避期间新链接直接不登记，满足下面任一条件才再按字节回收一次：
/// - 带链接的格子比上次回收时少了至少八分之一（修剪、擦屏、覆盖真正释放了链接）。每个这样的格子都是
///   输入字节写出来的，一次回收的代价和带链接的格子数同阶，所以摊下来每个格子是常数；只用几个字节
///   就能反复制造的信号（比如 alt screen 里每行一次 ED 3，修剪的行上没有链接）攒不出额度；
/// - 被拒的新链接攒够 `retry` 个（兜底，例如链接只挂在光标上的情况）。
struct Backoff {
    rejected: usize,
    retry: usize,
    /// 上次回收时带链接的格子数。
    cells_at_gc: usize,
}

/// `(OSC 8 的 id 参数, URI)`。
type Key = (Option<Box<str>>, Arc<str>);

fn key_bytes(key: &Key) -> usize {
    key.0.as_ref().map_or(0, |s| s.len()) + key.1.len() + ENTRY_OVERHEAD
}

pub(crate) struct Links {
    /// `uris[id - 1]`；被回收的是 None。
    uris: Vec<Option<Key>>,
    index: FxHashMap<Key, u32>,
    free: Vec<u32>,
    bytes: usize,
    /// 表长到这么多项时回收。
    gc_at: usize,
    backoff: Option<Backoff>,
    /// 回收过几次（测试用来确认回收是摊还的）。
    pub(crate) collections: u32,
}

impl Links {
    /// 表实际占的字节，见 `Terminal::memory_stats`。`bytes` 是字节上限用的估算，这里按真实分配算：
    /// 各个表的容量，加上每项的字符串。id 参数的 `Box<str>` 在 `uris` 和 `index` 里各一份，URI 的
    /// `Arc<str>` 共用一份（两个计数加内容）。
    pub(crate) fn heap_bytes(&self) -> usize {
        self.uris.capacity() * size_of::<Option<Key>>()
            + crate::storage::table_bytes(&self.index)
            + self.free.capacity() * size_of::<u32>()
            + self
                .uris
                .iter()
                .flatten()
                .map(|(param, uri)| 2 * param.as_ref().map_or(0, |p| p.len()) + 16 + uri.len())
                .sum::<usize>()
    }
}

impl Default for Links {
    fn default() -> Self {
        Links {
            uris: Vec::new(),
            index: FxHashMap::default(),
            free: Vec::new(),
            bytes: 0,
            gc_at: GC_MIN,
            backoff: None,
            collections: 0,
        }
    }
}

impl Links {
    /// 找到或登记 `(id 参数, uri)`，返回从 1 开始的 id。表的字节数到了上限时返回 None。
    pub(crate) fn intern(&mut self, param_id: Option<&str>, uri: &str) -> Option<u32> {
        let key = (param_id.map(Box::from), Arc::<str>::from(uri));
        if let Some(&id) = self.index.get(&key) {
            return Some(id);
        }
        let size = key_bytes(&key);
        if self.bytes + size > MAX_TABLE_BYTES {
            if let Some(b) = &mut self.backoff {
                b.rejected += 1;
            }
            return None;
        }
        let id = match self.free.pop() {
            Some(id) => {
                self.uris[id as usize - 1] = Some(key.clone());
                id
            }
            None => {
                self.uris.push(Some(key.clone()));
                self.uris.len() as u32
            }
        };
        self.index.insert(key, id);
        self.bytes += size;
        Some(id)
    }

    /// 同 [`Links::uri`]，id 是 0 或者超出表时也返回 None（导入时查外来的 id）。
    pub(crate) fn uri_checked(&self, id: u32) -> Option<Arc<str>> {
        (id != 0).then(|| {
            self.uris
                .get(id as usize - 1)?
                .as_ref()
                .map(|(_, uri)| uri.clone())
        })?
    }

    pub(crate) fn uri(&self, id: u32) -> Option<Arc<str>> {
        self.uris
            .get(id as usize - 1)?
            .as_ref()
            .map(|(_, uri)| uri.clone())
    }

    /// 在退避中：调用 `needs_gc` 前要数一下带链接的格子。
    pub(crate) fn backing_off(&self) -> bool {
        self.backoff.is_some()
    }

    /// `incoming` 是要登记的新项的字节数：表太长，或者加上它会超字节上限，就该回收了。
    /// 超字节上限但在退避中（见 [`Backoff`]）时，看 `link_cells`（现在带链接的格子数）决定。
    pub(crate) fn needs_gc(&self, incoming: usize, link_cells: usize) -> bool {
        if self.index.len() >= self.gc_at {
            return true;
        }
        if self.bytes + incoming + ENTRY_OVERHEAD <= MAX_TABLE_BYTES {
            return false;
        }
        self.backoff.as_ref().is_none_or(|b| {
            b.rejected >= b.retry
                || link_cells * FREED_DEN <= b.cells_at_gc * FREED_NUM && link_cells < b.cells_at_gc
        })
    }

    /// 只保留 `used` 里的 id，其余回收。已经在用的 id 不变。回收完剩余空间太少就进入退避。
    /// `link_cells` 是现在带链接的格子数。
    pub(crate) fn retain(&mut self, used: impl Fn(u32) -> bool, link_cells: usize) {
        self.collections += 1;
        let mut removed = 0;
        for (i, slot) in self.uris.iter_mut().enumerate() {
            let id = i as u32 + 1;
            if slot.is_some() && !used(id) {
                let key = slot.take().unwrap();
                self.bytes -= key_bytes(&key);
                self.free.push(id);
                removed += 1;
            }
        }
        // 每个空槽都在 `free` 里。
        let live = self.uris.len() - self.free.len();
        self.gc_at = (live * 2).max(GC_MIN);
        // 按下次回收的门槛重建索引，不在原表上删：删出来的墓碑占着桶，表也不会变小（`table_bytes`）。
        // 重建把长大过的表还掉，两次回收之间只有插入，到下次回收前也不用再扩。代价和旧表的大小同阶，
        // 和扫页一样摊到登记上。一项都没删时不动它（也不 reserve）：没有墓碑，扩容留给之后的插入，不和
        // 扫页挤在同一次 advance 里（复查员 ac7：16.6 万项全部存活时，重建让最坏的一次 advance 从 8 ms
        // 涨到 16–20 ms）。
        if removed > 0 {
            let old = std::mem::replace(
                &mut self.index,
                FxHashMap::with_capacity_and_hasher(self.gc_at, Default::default()),
            );
            for (key, id) in old {
                if self.uris[id as usize - 1].is_some() {
                    self.index.insert(key, id);
                }
            }
        }
        // 被拒的链接攒到存活数那么多才重试：一次回收的代价和存活的链接数同阶，摊到每个被拒的链接上是常数。
        self.backoff = (MAX_TABLE_BYTES - self.bytes < MIN_HEADROOM).then(|| Backoff {
            rejected: 0,
            retry: self.index.len().max(GC_MIN),
            cells_at_gc: link_cells,
        });
    }

    pub(crate) fn clear(&mut self) {
        *self = Links::default();
    }
}

/// 导出、导入（`crate::handoff`）：id 不变，格子里存的 id 原样能用。
impl Links {
    pub(crate) fn export(&self, out: &mut crate::handoff::Out) {
        out.u(self.uris.len() as u64);
        for entry in &self.uris {
            out.b(entry.is_some());
            if let Some((param, uri)) = entry {
                out.opt_str(param.as_deref());
                out.str(uri);
            }
        }
        out.u(self.free.len() as u64);
        for &id in &self.free {
            out.u(id.into());
        }
        out.u(self.bytes as u64);
        out.u(self.gc_at as u64);
        out.b(self.backoff.is_some());
        if let Some(b) = &self.backoff {
            out.u(b.rejected as u64);
            out.u(b.retry as u64);
            out.u(b.cells_at_gc as u64);
        }
        out.u(self.collections.into());
    }

    pub(crate) fn import(r: &mut crate::handoff::In) -> crate::handoff::Result<Links> {
        use crate::handoff::corrupt;
        let n = r.usize()?;
        let mut links = Links::default();
        for i in 0..n {
            let entry = if r.b()? {
                let key: Key = (r.opt_str()?.map(Box::from), Arc::from(r.str()?));
                if links.index.insert(key.clone(), i as u32 + 1).is_some() {
                    return corrupt("duplicate hyperlink");
                }
                Some(key)
            } else {
                None
            };
            links.uris.push(entry);
        }
        for _ in 0..r.usize()? {
            let id = r.u32()?;
            if id == 0 || links.uris.get(id as usize - 1).is_none_or(Option::is_some) {
                return corrupt("bad free hyperlink id");
            }
            links.free.push(id);
        }
        links.bytes = r.usize()?;
        links.gc_at = r.usize()?;
        links.backoff = if r.b()? {
            Some(Backoff {
                rejected: r.usize()?,
                retry: r.usize()?,
                cells_at_gc: r.usize()?,
            })
        } else {
            None
        };
        links.collections = r.u32()?;
        Ok(links)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn intern_and_recycle() {
        let mut l = Links::default();
        let a = l.intern(None, "https://a").unwrap();
        let b = l.intern(Some("x"), "https://a").unwrap();
        assert_ne!(a, b);
        assert_eq!(l.intern(None, "https://a"), Some(a));
        l.retain(|id| id == b, 1);
        assert_eq!(l.uri(a), None);
        assert_eq!(l.uri(b).as_deref(), Some("https://a"));
        let c = l.intern(None, "https://c").unwrap();
        assert_eq!(c, a, "回收的 id 复用");
        assert_eq!(l.uri(c).as_deref(), Some("https://c"));
    }

    /// 回收时一项都没删，索引原样留着，不按新门槛重建（重建会和扫页挤在同一次 advance 里）；删了的话
    /// 重建，按新门槛预留，删掉的项也查不到了。
    #[test]
    fn gc_rebuilds_the_index_only_after_removals() {
        let mut l = Links::default();
        for i in 0..GC_MIN {
            l.intern(None, &format!("https://{i}")).unwrap();
        }
        let cap = l.index.capacity();
        l.retain(|_| true, GC_MIN);
        assert_eq!((l.index.capacity(), l.gc_at), (cap, 2 * GC_MIN));
        l.retain(|id| id > 1, GC_MIN - 1);
        assert!(l.index.capacity() >= l.gc_at);
        assert_eq!(l.index.len(), GC_MIN - 1);
        assert_eq!(l.intern(None, "https://x"), Some(1), "删掉的 id 复用");
    }

    #[test]
    fn byte_budget_and_amortised_gc() {
        let mut l = Links::default();
        let big = "u".repeat(8 * 1024);
        let mut n = 0;
        while l.intern(None, &format!("{big}{n}")).is_some() {
            n += 1;
        }
        assert!(l.bytes <= MAX_TABLE_BYTES && n > 1000);
        // 全部回收掉之后又能登记，下一次回收要等表长到 GC_MIN。
        l.retain(|_| false, 0);
        assert_eq!(l.bytes, 0);
        assert!(l.intern(None, "x").is_some());
        assert!(!l.needs_gc(0, 0));
        assert_eq!(l.gc_at, GC_MIN);
    }

    #[test]
    fn full_table_backs_off() {
        let mut l = Links::default();
        let big = "u".repeat(8 * 1024);
        let mut n = 0;
        while l.intern(None, &format!("{big}{n}")).is_some() {
            n += 1;
        }
        let size = big.len() + 8;
        // 全部在用（假设有 8000 个带链接的格子）：回收不动，进入退避，表满期间不再触发回收。
        l.retain(|_| true, 8000);
        assert!(!l.needs_gc(size, 8000));
        for i in 0..GC_MIN - 1 {
            assert_eq!(l.intern(None, &format!("{big}v{i}")), None);
        }
        assert!(!l.needs_gc(size, 8000));
        // 带链接的格子少了不到八分之一：还不回收；少了八分之一：回收。
        assert!(!l.needs_gc(size, 7001));
        assert!(l.needs_gc(size, 7000));
        // 被拒的链接攒够了也回收一次。
        assert_eq!(l.intern(None, &format!("{big}w")), None);
        assert!(l.needs_gc(size, 8000));
        // 回收腾出了地方就退出退避，链接重新登记。
        l.retain(|id| id > 1000, 4000);
        assert!(l.backoff.is_none());
        assert!(l.intern(None, &format!("{big}w")).is_some());
    }
}
