//! OSC 8 超链接表：终端级，id 在快照之间保持稳定。格子里只存 id（页的旁表里）。

use std::sync::Arc;

use crate::storage::FxHashMap;

/// 表长到这么多项时回收一次没人用的 id。
const GC_THRESHOLD: usize = 4096;

/// `(OSC 8 的 id 参数, URI)`。
type Key = (Option<Box<str>>, Arc<str>);

#[derive(Default)]
pub(crate) struct Links {
    /// `uris[id - 1]`；被回收的是 None。
    uris: Vec<Option<Key>>,
    index: FxHashMap<Key, u32>,
    free: Vec<u32>,
}

impl Links {
    /// 找到或登记 `(id 参数, uri)`，返回从 1 开始的 id。
    pub(crate) fn intern(&mut self, param_id: Option<&str>, uri: &str) -> u32 {
        let key = (param_id.map(Box::from), Arc::<str>::from(uri));
        if let Some(&id) = self.index.get(&key) {
            return id;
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
        id
    }

    pub(crate) fn uri(&self, id: u32) -> Option<Arc<str>> {
        self.uris
            .get(id as usize - 1)?
            .as_ref()
            .map(|(_, uri)| uri.clone())
    }

    pub(crate) fn needs_gc(&self) -> bool {
        self.index.len() >= GC_THRESHOLD && self.free.is_empty()
    }

    /// 只保留 `used` 里的 id，其余回收。已经在用的 id 不变。
    pub(crate) fn retain(&mut self, used: impl Fn(u32) -> bool) {
        for (i, slot) in self.uris.iter_mut().enumerate() {
            let id = i as u32 + 1;
            if slot.is_some() && !used(id) {
                let key = slot.take().unwrap();
                self.index.remove(&key);
                self.free.push(id);
            }
        }
    }

    pub(crate) fn clear(&mut self) {
        *self = Links::default();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn intern_and_recycle() {
        let mut l = Links::default();
        let a = l.intern(None, "https://a");
        let b = l.intern(Some("x"), "https://a");
        assert_ne!(a, b);
        assert_eq!(l.intern(None, "https://a"), a);
        l.retain(|id| id == b);
        assert_eq!(l.uri(a), None);
        assert_eq!(l.uri(b).as_deref(), Some("https://a"));
        let c = l.intern(None, "https://c");
        assert_eq!(c, a, "回收的 id 复用");
        assert_eq!(l.uri(c).as_deref(), Some("https://c"));
    }
}
