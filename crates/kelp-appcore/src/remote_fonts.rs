//! 直连共享列出的字体（`docs/design/remote-direct-wire.md` 的 v2 扩展）：后台线程按 `[font] family`
//! 找出终端渲染用的字体文件、算 SHA-256，整批登记到服务端的 [`Shelf`]。没算完的不列出；
//! 哈希按路径和文件身份缓存，文件没变就不重算。下载本身在网络线程完成，不经主线程。
use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use kelp_remote::font::{self, Listed, Shelf, Stamp};
use kelp_remote::wire;

/// 共享期间多久重新检查一次（新装、删掉的 Nerd Font）。文件没变时只 stat，不重算哈希。
const RECHECK: Duration = Duration::from_secs(60);

/// 一个候选字体文件，还没算哈希。
#[derive(Clone, Debug)]
pub(crate) struct Candidate {
    pub path: PathBuf,
    pub family: String,
    pub style: String,
    pub roles: Vec<wire::FontRole>,
}

type Cache = Arc<Mutex<HashMap<PathBuf, (Stamp, String)>>>;

#[derive(Default)]
pub(crate) struct Fonts {
    cache: Cache,
    running: Arc<AtomicBool>,
    /// 上次扫描用的主字体族名和登记到的清单；任何一个变了就重扫。
    scanned: Option<(String, Arc<Shelf>)>,
    next: Option<Instant>,
    /// 测试和互通用：设了就只列这个文件（roles 为 symbols），不按配置找，不依赖本机装了什么字体。
    pub inject: Option<PathBuf>,
}

impl Fonts {
    /// 需要时在后台重扫：第一次、主字体换了、换了服务端、下载发现文件变了，或者到了定期检查的
    /// 时间。正在扫时不开第二个，下次调用再看。
    pub fn refresh(&mut self, family: &str, shelf: &Arc<Shelf>, now: Instant) {
        if self.running.load(Ordering::Acquire) {
            return;
        }
        let same = self
            .scanned
            .as_ref()
            .is_some_and(|(f, s)| f == family && Arc::ptr_eq(s, shelf));
        let due = !same || self.next.is_none_or(|t| now >= t) || shelf.take_changed();
        if !due {
            return;
        }
        self.running.store(true, Ordering::Release);
        self.scanned = Some((family.to_owned(), shelf.clone()));
        self.next = Some(now + RECHECK);
        let job = Job {
            family: family.to_owned(),
            inject: self.inject.clone(),
            shelf: shelf.clone(),
            cache: self.cache.clone(),
            running: Running(self.running.clone()),
        };
        let spawned = std::thread::Builder::new()
            .name("kelp-remote-fonts".into())
            .spawn(move || job.run());
        if spawned.is_err() {
            self.scanned = None;
        }
    }

    /// 等后台扫描结束（测试用）。
    #[cfg(test)]
    pub fn wait(&self) {
        let end = Instant::now() + Duration::from_secs(20);
        while self.running.load(Ordering::Acquire) {
            assert!(Instant::now() < end, "font scan did not finish");
            std::thread::sleep(Duration::from_millis(2));
        }
    }
}

/// 扫描线程退出（包括 panic）时清掉 running。
struct Running(Arc<AtomicBool>);
impl Drop for Running {
    fn drop(&mut self) {
        self.0.store(false, Ordering::Release);
    }
}

struct Job {
    family: String,
    inject: Option<PathBuf>,
    shelf: Arc<Shelf>,
    cache: Cache,
    running: Running,
}

impl Job {
    fn run(self) {
        let candidates = match &self.inject {
            Some(path) => vec![injected(path)],
            None => discover(&self.family),
        };
        let listed = candidates
            .into_iter()
            .filter_map(|c| hashed(c, &self.cache))
            .take(font::MAX_FONTS)
            .collect();
        self.shelf.set(listed);
        drop(self.running);
    }
}

fn injected(path: &Path) -> Candidate {
    Candidate {
        path: path.to_owned(),
        family: path
            .file_stem()
            .map_or_else(String::new, |s| s.to_string_lossy().into_owned()),
        style: "Regular".into(),
        roles: vec![wire::FontRole::Symbols],
    }
}

/// 按扩展名认格式；别的格式（dfont 等）不列。
fn format_of(path: &Path) -> Option<wire::FontFormat> {
    let ext = path.extension()?.to_str()?.to_ascii_lowercase();
    match ext.as_str() {
        "ttf" => Some(wire::FontFormat::Ttf),
        "otf" => Some(wire::FontFormat::Otf),
        "ttc" => Some(wire::FontFormat::Ttc),
        _ => None,
    }
}

/// 候选文件的清单项。文件身份和缓存的一样时用缓存的哈希；太大、读不了、算的时候变了的不列。
fn hashed(c: Candidate, cache: &Cache) -> Option<Listed> {
    let format = format_of(&c.path)?;
    let stamp = Stamp::of(&std::fs::metadata(&c.path).ok()?);
    if stamp.len() > font::MAX_BYTES || stamp.is_empty() {
        return None;
    }
    let cached = cache
        .lock()
        .unwrap()
        .get(&c.path)
        .filter(|(s, _)| *s == stamp)
        .map(|(_, sha)| sha.clone());
    let (sha, stamp) = match cached {
        Some(sha) => (sha, stamp),
        None => {
            let (sha, stamp) = font::hash_file(&c.path).ok()?;
            cache
                .lock()
                .unwrap()
                .insert(c.path.clone(), (stamp, sha.clone()));
            (sha, stamp)
        }
    };
    Some(Listed {
        info: wire::Font {
            font: sha,
            family: c.family,
            style: c.style,
            roles: c.roles,
            bytes: stamp.len(),
            format,
        },
        path: c.path,
        stamp,
    })
}

/// 终端渲染实际在用的字体文件（[`kelp_render::font::terminal_font_files`]），只支持 macOS。
#[cfg(target_os = "macos")]
pub(crate) fn discover(family: &str) -> Vec<Candidate> {
    kelp_render::font::terminal_font_files(family)
        .into_iter()
        .map(|f| {
            let roles = [
                (f.primary, wire::FontRole::Primary),
                (f.symbols, wire::FontRole::Symbols),
            ]
            .into_iter()
            .filter_map(|(on, role)| on.then_some(role))
            .collect();
            Candidate {
                path: f.path,
                family: f.family,
                style: f.style,
                roles,
            }
        })
        .collect()
}

#[cfg(not(target_os = "macos"))]
pub(crate) fn discover(_family: &str) -> Vec<Candidate> {
    Vec::new()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn shelf_ids(shelf: &Shelf) -> Vec<String> {
        shelf.list().into_iter().map(|f| f.font).collect()
    }

    /// 注入的文件算完哈希才出现；文件没变时下次扫描用缓存，换了内容就换 ID；
    /// 不认识的扩展名不列。
    #[test]
    fn injected_fonts_appear_after_hashing_and_follow_file_changes() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("Symbols.ttf");
        std::fs::write(&path, b"first").unwrap();
        let shelf = Arc::new(Shelf::default());
        let mut fonts = Fonts {
            inject: Some(path.clone()),
            ..Default::default()
        };
        let now = Instant::now();
        fonts.refresh("Menlo", &shelf, now);
        fonts.wait();
        let first = shelf.list();
        assert_eq!(first.len(), 1);
        assert_eq!(first[0].roles, [wire::FontRole::Symbols]);
        assert_eq!(first[0].bytes, 5);
        assert_eq!(first[0].family, "Symbols");
        assert_eq!(first[0].format, wire::FontFormat::Ttf);
        // 没到时间、没换字体：不重扫。
        std::fs::write(&path, b"second!").unwrap();
        fonts.refresh("Menlo", &shelf, now);
        fonts.wait();
        assert_eq!(shelf_ids(&shelf), [first[0].font.clone()]);
        // 换了主字体就重扫，按新的内容算。
        fonts.refresh("Other", &shelf, now);
        fonts.wait();
        let second = shelf_ids(&shelf);
        assert_eq!(second.len(), 1);
        assert_ne!(second[0], first[0].font);
        assert_eq!(fonts.cache.lock().unwrap().len(), 1);
        // 不认识的格式不列。
        let other = dir.path().join("Symbols.dfont");
        std::fs::write(&other, b"x").unwrap();
        fonts.inject = Some(other);
        fonts.refresh("Other", &shelf, now + RECHECK);
        fonts.wait();
        assert!(shelf.list().is_empty());
    }

    /// 本机上按默认配置会列出哪些字体文件（报告用，不进普通测试）：
    /// `cargo test -p kelp-appcore --lib remote_fonts::tests::list_local_fonts -- --ignored --nocapture`
    #[test]
    #[ignore = "prints the fonts this Mac would list"]
    fn list_local_fonts() {
        let family = std::env::var("KELP_FONT_FAMILY")
            .unwrap_or_else(|_| crate::config::Config::default().font.family);
        let shelf = Arc::new(Shelf::default());
        let mut fonts = Fonts::default();
        fonts.refresh(&family, &shelf, Instant::now());
        fonts.wait();
        println!("family {family:?}");
        for f in shelf.list() {
            println!(
                "{} | {} | {:?} | {} bytes | {:?} | {}",
                f.family, f.style, f.roles, f.bytes, f.format, f.font
            );
        }
    }
}
