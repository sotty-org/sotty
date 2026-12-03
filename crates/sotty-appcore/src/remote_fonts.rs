//! 直连共享列出的字体（`docs/design/remote-direct-wire.md` 的 v2 扩展）：后台线程按 `[font] family`
//! 找出终端渲染用的字体文件、算 SHA-256，整批登记到服务端的 [`Shelf`]。没算完的不列出；
//! 哈希按路径和文件身份缓存，文件没变就不重算。下载本身在网络线程完成，不经主线程。
use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use sotty_remote::font::{self, Listed, Shelf, Stamp};
use sotty_remote::wire;

/// 有连接时多久重新检查一次（新装、删掉的 Nerd Font）。文件没变时只 stat，不重算哈希。
const RECHECK: Duration = Duration::from_secs(60);

/// 系统自带的字体不列：手机上有自己的系统字体，Apple 字体的许可也不允许拷到别的设备上。
const SYSTEM_FONTS: &str = "/System/Library/";

/// 一个候选字体文件，还没算哈希。
#[derive(Clone, Debug)]
pub(crate) struct Candidate {
    pub path: PathBuf,
    pub family: String,
    pub style: String,
    pub roles: Vec<wire::FontRole>,
}

type Cache = Arc<Mutex<HashMap<PathBuf, (Stamp, String)>>>;

/// 一次扫描按什么找、登记到哪里。
#[derive(Clone)]
struct Target {
    family: String,
    inject: Option<PathBuf>,
    shelf: Arc<Shelf>,
}

/// 扫描线程在不在跑，以及跑完以后要补扫的目标。两样在同一把锁里改：线程收尾时看有没有补扫，
/// 主线程看到在跑就登记补扫，两边不会错过。
#[derive(Default)]
struct Scan {
    running: bool,
    pending: Option<Target>,
}

#[derive(Default)]
pub(crate) struct Fonts {
    cache: Cache,
    scan: Arc<Mutex<Scan>>,
    /// 上次要求扫描的主字体族名和清单；任何一个变了就重扫。
    scanned: Option<(String, Arc<Shelf>)>,
    next: Option<Instant>,
    /// 测试和互通用：设了就只列这个文件（roles 为 symbols），不按配置找，不依赖本机装了什么字体。
    pub inject: Option<PathBuf>,
    /// 测试用：扫描线程每次开扫前先拿这把锁，测试拿着它就能让扫描停在"正在跑"。
    #[cfg(test)]
    pub pause: Option<Arc<Mutex<()>>>,
}

impl Fonts {
    /// 需要时在后台重扫：第一次、主字体换了、换了服务端（停了又开）、下载发现文件变了，或者到了
    /// 定期检查的时间。正在扫时登记补扫，这次扫完马上按最新的目标再扫一次。
    pub fn refresh(&mut self, family: &str, shelf: &Arc<Shelf>, now: Instant) {
        let same = self
            .scanned
            .as_ref()
            .is_some_and(|(f, s)| f == family && Arc::ptr_eq(s, shelf));
        let due = !same || self.next.is_none_or(|t| now >= t) || shelf.take_changed();
        if !due {
            return;
        }
        self.scanned = Some((family.to_owned(), shelf.clone()));
        self.next = Some(now + RECHECK);
        let target = Target {
            family: family.to_owned(),
            inject: self.inject.clone(),
            shelf: shelf.clone(),
        };
        let mut scan = self.scan.lock().unwrap();
        if scan.running {
            scan.pending = Some(target);
            return;
        }
        scan.running = true;
        drop(scan);
        let job = Job {
            target,
            cache: self.cache.clone(),
            scan: self.scan.clone(),
            #[cfg(test)]
            pause: self.pause.clone(),
        };
        let spawned = std::thread::Builder::new()
            .name("sotty-remote-fonts".into())
            .spawn(move || job.run());
        if spawned.is_err() {
            self.scan.lock().unwrap().running = false;
            self.scanned = None;
        }
    }

    /// 要求过扫描没有（测试用）。
    #[cfg(test)]
    pub fn started(&self) -> bool {
        self.scanned.is_some()
    }

    /// 等后台扫描（包括补扫）结束（测试用）。
    #[cfg(test)]
    pub fn wait(&self) {
        let end = Instant::now() + Duration::from_secs(20);
        while self.scan.lock().unwrap().running {
            assert!(Instant::now() < end, "font scan did not finish");
            std::thread::sleep(Duration::from_millis(2));
        }
    }
}

struct Job {
    target: Target,
    cache: Cache,
    scan: Arc<Mutex<Scan>>,
    #[cfg(test)]
    pause: Option<Arc<Mutex<()>>>,
}

/// 扫描线程 panic 时清掉 running，之后还能再扫。
struct Unwind(Arc<Mutex<Scan>>);
impl Drop for Unwind {
    fn drop(&mut self) {
        if std::thread::panicking() {
            let mut scan = self.0.lock().unwrap_or_else(|e| e.into_inner());
            scan.running = false;
            scan.pending = None;
        }
    }
}

impl Job {
    fn run(self) {
        let _unwind = Unwind(self.scan.clone());
        let mut target = self.target;
        loop {
            #[cfg(test)]
            let _paused = self.pause.as_ref().map(|p| p.lock().unwrap());
            scan_once(&target, &self.cache);
            let mut scan = self.scan.lock().unwrap();
            match scan.pending.take() {
                Some(next) => target = next,
                None => {
                    scan.running = false;
                    return;
                }
            }
        }
    }
}

fn scan_once(target: &Target, cache: &Cache) {
    let candidates = match &target.inject {
        Some(path) => vec![injected(path)],
        None => discover(&target.family),
    };
    let listed = candidates
        .into_iter()
        .filter_map(|c| hashed(c, cache))
        .take(font::MAX_FONTS)
        .collect();
    target.shelf.set(listed);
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

/// 候选文件的清单项。文件身份和缓存的一样时用缓存的哈希；系统字体、太大、读不了、算的时候变了
/// 的不列。
fn hashed(c: Candidate, cache: &Cache) -> Option<Listed> {
    if c.path.starts_with(SYSTEM_FONTS) {
        return None;
    }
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

/// 终端渲染实际在用的字体文件（[`sotty_render::font::terminal_font_files`]），只支持 macOS。
#[cfg(target_os = "macos")]
pub(crate) fn discover(family: &str) -> Vec<Candidate> {
    sotty_render::font::terminal_font_files(family)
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

    /// 扫描还在跑时停止共享又马上开始（换了一个清单）：登记补扫，旧的扫完以后按新清单再扫一次，
    /// 不用等下一个周期。
    #[test]
    fn a_refresh_during_a_scan_rescans_for_the_new_shelf() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("Symbols.ttf");
        std::fs::write(&path, b"font").unwrap();
        let pause = Arc::new(Mutex::new(()));
        let mut fonts = Fonts {
            inject: Some(path),
            pause: Some(pause.clone()),
            ..Default::default()
        };
        let (old, new) = (Arc::new(Shelf::default()), Arc::new(Shelf::default()));
        let now = Instant::now();
        let held = pause.lock().unwrap();
        fonts.refresh("Menlo", &old, now);
        assert!(fonts.scan.lock().unwrap().running);
        fonts.refresh("Menlo", &new, now);
        drop(held);
        fonts.wait();
        assert_eq!(old.list().len(), 1);
        assert_eq!(new.list().len(), 1, "rescanned for the new shelf");
        assert!(fonts.scan.lock().unwrap().pending.is_none());
    }

    /// /System/Library 下的字体不列（手机自带，许可也不允许拷走）。主字体是 Menlo 时只剩自动探测到
    /// 的 Nerd Font。
    #[test]
    #[cfg(target_os = "macos")]
    fn system_fonts_are_not_listed() {
        let menlo = Path::new("/System/Library/Fonts/Menlo.ttc");
        assert!(menlo.is_file());
        let candidate = Candidate {
            path: menlo.into(),
            family: "Menlo".into(),
            style: "Regular".into(),
            roles: vec![wire::FontRole::Primary],
        };
        assert!(hashed(candidate, &Cache::default()).is_none());
        let shelf = Arc::new(Shelf::default());
        let target = Target {
            family: "Menlo".into(),
            inject: None,
            shelf: shelf.clone(),
        };
        scan_once(&target, &Cache::default());
        let listed = shelf.list();
        assert!(
            listed.iter().all(|f| f.roles == [wire::FontRole::Symbols]),
            "only a detected Nerd Font is left"
        );
        assert!(listed.len() <= 1);
    }

    /// 本机上按默认配置会列出哪些字体文件（报告用，不进普通测试）：
    /// `cargo test -p sotty-appcore --lib remote_fonts::tests::list_local_fonts -- --ignored --nocapture`
    #[test]
    #[ignore = "prints the fonts this Mac would list"]
    fn list_local_fonts() {
        let family = std::env::var("SOTTY_FONT_FAMILY")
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
