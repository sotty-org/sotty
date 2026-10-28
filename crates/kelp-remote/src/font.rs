//! 字体下载：宿主把允许下载的文件登记在 [`Shelf`]，客户端只能按清单里的 SHA-256 取，给不出路径。
//! 哈希和读文件都是阻塞 IO，调用方放在后台线程或 tokio 的 blocking 池里。
use std::fs::{File, Metadata};
use std::io::{self, Read, Seek, SeekFrom};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::SystemTime;

use ring::digest;

use crate::wire;

/// catalog 里最多列这么多字体。
pub const MAX_FONTS: usize = 8;
/// 超过这个大小的文件不列出。
pub const MAX_BYTES: u64 = 64 * 1024 * 1024;
/// 每块原始数据的上限。
pub const CHUNK: usize = 64 * 1024;

/// 文件的身份：大小、修改时间和 inode。任何一项变了都当作换了文件，原子替换（rename）也认得出。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Stamp {
    len: u64,
    modified: Option<SystemTime>,
    dev: u64,
    ino: u64,
}
impl Stamp {
    pub fn of(meta: &Metadata) -> Self {
        #[cfg(unix)]
        let (dev, ino) = {
            use std::os::unix::fs::MetadataExt;
            (meta.dev(), meta.ino())
        };
        #[cfg(not(unix))]
        let (dev, ino) = (0, 0);
        Self {
            len: meta.len(),
            modified: meta.modified().ok(),
            dev,
            ino,
        }
    }
    pub fn len(&self) -> u64 {
        self.len
    }
    pub fn is_empty(&self) -> bool {
        self.len == 0
    }
}

/// 算整个文件的 SHA-256（小写十六进制）。算的过程中文件变了返回错误，不缓存半新半旧的结果。
pub fn hash_file(path: &Path) -> io::Result<(String, Stamp)> {
    let mut file = File::open(path)?;
    let stamp = Stamp::of(&file.metadata()?);
    if stamp.len > MAX_BYTES {
        return Err(io::Error::new(io::ErrorKind::InvalidData, "font too large"));
    }
    let mut context = digest::Context::new(&digest::SHA256);
    let mut buffer = vec![0; CHUNK];
    let mut read = 0u64;
    loop {
        let n = file.read(&mut buffer)?;
        if n == 0 {
            break;
        }
        read += n as u64;
        context.update(&buffer[..n]);
    }
    if read != stamp.len || Stamp::of(&std::fs::metadata(path)?) != stamp {
        return Err(io::Error::other("font changed"));
    }
    Ok((crate::identity::hex(context.finish().as_ref()), stamp))
}

/// 清单里的一个字体：catalog 上的描述加上只在 Host 内部用的路径。
#[derive(Clone, Debug)]
pub struct Listed {
    pub info: wire::Font,
    pub path: PathBuf,
    pub stamp: Stamp,
}

/// 允许下载的字体清单，宿主整体替换。下载时发现文件变了记一笔，宿主据此重新扫描。
#[derive(Default)]
pub struct Shelf {
    fonts: Mutex<Arc<[Listed]>>,
    changed: AtomicBool,
}
impl Shelf {
    /// 超过 [`MAX_FONTS`]、超过 [`MAX_BYTES`] 或 ID 重复的项丢掉。
    pub fn set(&self, fonts: Vec<Listed>) {
        let mut kept: Vec<Listed> = Vec::new();
        for font in fonts {
            if kept.len() < MAX_FONTS
                && font.stamp.len <= MAX_BYTES
                && font.info.bytes == font.stamp.len
                && !kept.iter().any(|k| k.info.font == font.info.font)
            {
                kept.push(font);
            }
        }
        *self.fonts.lock().unwrap_or_else(|e| e.into_inner()) = kept.into();
    }
    /// catalog 的 `fonts`。
    pub fn list(&self) -> Vec<wire::Font> {
        self.snapshot().iter().map(|l| l.info.clone()).collect()
    }
    /// 读取后清零：上次取过以后有没有下载发现文件变了。
    pub fn take_changed(&self) -> bool {
        self.changed.swap(false, Ordering::AcqRel)
    }
    fn snapshot(&self) -> Arc<[Listed]> {
        self.fonts.lock().unwrap_or_else(|e| e.into_inner()).clone()
    }
    fn find(&self, id: &str) -> Option<Listed> {
        self.snapshot().iter().find(|l| l.info.font == id).cloned()
    }

    /// 读 `id` 从 `offset` 开始的一块。错误是协议里的 code。
    pub(crate) fn read(&self, id: &str, offset: u64) -> Result<(Vec<u8>, u64), &'static str> {
        let listed = self.find(id).ok_or("unknown_font")?;
        let result = read_chunk(&listed, offset);
        if result == Err("font_changed") {
            self.changed.store(true, Ordering::Release);
        }
        result
    }
}

fn read_chunk(listed: &Listed, offset: u64) -> Result<(Vec<u8>, u64), &'static str> {
    let total = listed.stamp.len;
    if offset > total {
        return Err("bad_offset");
    }
    let changed = |_| "font_changed";
    let mut file = File::open(&listed.path).map_err(changed)?;
    if Stamp::of(&file.metadata().map_err(changed)?) != listed.stamp {
        return Err("font_changed");
    }
    let want = (total - offset).min(CHUNK as u64) as usize;
    let mut data = vec![0; want];
    file.seek(SeekFrom::Start(offset)).map_err(changed)?;
    file.read_exact(&mut data).map_err(changed)?;
    Ok((data, total))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn listed(path: &Path) -> Listed {
        let (font, stamp) = hash_file(path).unwrap();
        Listed {
            info: wire::Font {
                font,
                family: "Test".into(),
                style: "Regular".into(),
                roles: vec![wire::FontRole::Symbols],
                bytes: stamp.len(),
                format: wire::FontFormat::Ttf,
            },
            path: path.into(),
            stamp,
        }
    }

    #[test]
    fn chunks_reassemble_to_the_listed_hash_and_changes_are_reported() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("a.ttf");
        let bytes: Vec<u8> = (0..CHUNK * 2 + 17).map(|i| (i * 7) as u8).collect();
        std::fs::write(&path, &bytes).unwrap();
        let shelf = Shelf::default();
        let entry = listed(&path);
        let id = entry.info.font.clone();
        assert_eq!(
            id,
            crate::identity::hex(digest::digest(&digest::SHA256, &bytes).as_ref())
        );
        shelf.set(vec![entry]);
        let mut got = Vec::new();
        while got.len() < bytes.len() {
            let (chunk, total) = shelf.read(&id, got.len() as u64).unwrap();
            assert!(chunk.len() <= CHUNK && !chunk.is_empty());
            assert_eq!(total, bytes.len() as u64);
            got.extend(chunk);
        }
        assert_eq!(got, bytes);
        assert_eq!(shelf.read(&id, bytes.len() as u64).unwrap().0.len(), 0);
        assert_eq!(shelf.read(&id, bytes.len() as u64 + 1), Err("bad_offset"));
        assert_eq!(shelf.read(&"0".repeat(64), 0), Err("unknown_font"));
        assert!(!shelf.take_changed());
        // 原地改写，大小不变：靠修改时间认出来。
        let mut same_size = bytes.clone();
        same_size[0] ^= 1;
        std::fs::write(&path, &same_size).unwrap();
        assert_eq!(shelf.read(&id, 0), Err("font_changed"));
        assert!(shelf.take_changed());
        assert!(!shelf.take_changed());
        // 原子替换成同样大小的另一个文件：靠 inode 认出来。
        let entry = listed(&path);
        let id = entry.info.font.clone();
        shelf.set(vec![entry]);
        assert!(shelf.read(&id, 0).is_ok());
        let other = dir.path().join("b.ttf");
        std::fs::write(&other, &bytes).unwrap();
        let modified = std::fs::metadata(&path).unwrap().modified().unwrap();
        std::fs::File::options()
            .write(true)
            .open(&other)
            .unwrap()
            .set_modified(modified)
            .unwrap();
        std::fs::rename(&other, &path).unwrap();
        assert_eq!(shelf.read(&id, 0), Err("font_changed"));
    }

    #[test]
    fn the_shelf_keeps_at_most_eight_distinct_fonts() {
        let dir = tempfile::tempdir().unwrap();
        let mut all = Vec::new();
        for i in 0..10u8 {
            let path = dir.path().join(format!("{i}.ttf"));
            std::fs::write(&path, [i]).unwrap();
            all.push(listed(&path));
        }
        all.insert(1, all[0].clone());
        shelf_len(all, MAX_FONTS);
        let mut wrong = listed(&dir.path().join("0.ttf"));
        wrong.info.bytes += 1;
        shelf_len(vec![wrong], 0);
    }
    fn shelf_len(fonts: Vec<Listed>, expected: usize) {
        let shelf = Shelf::default();
        shelf.set(fonts);
        let list = shelf.list();
        assert_eq!(list.len(), expected);
        for (i, a) in list.iter().enumerate() {
            assert!(list[i + 1..].iter().all(|b| b.font != a.font));
        }
    }
}
