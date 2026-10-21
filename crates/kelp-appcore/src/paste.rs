//! ⌘V 粘贴什么：按剪贴板里有的类型选来源，文件路径怎么转义，只有图片时存成临时 PNG
//! （`docs/research/paste-image.md`）。
//!
//! 这里只有纯逻辑。读剪贴板在 kelp-platform（先 `clipboard_snapshot` 问类型，再按选中的来源
//! 读），接线在前端：路径和文本最后都当作文本粘贴，走 `encode_paste`（bracketed paste）和
//! [`kelp_core::paste_risk`]。

use std::path::{Path, PathBuf};

/// 剪贴板里有哪些类型（位标志）。只看声明的类型，不读数据。
#[derive(Clone, Copy, Default, PartialEq, Eq)]
pub struct ClipboardKinds(u8);

impl ClipboardKinds {
    /// `public.file-url`：Finder 里复制的文件。
    pub const FILE_URLS: Self = Self(1);
    pub const TEXT: Self = Self(1 << 1);
    pub const PNG: Self = Self(1 << 2);
    pub const TIFF: Self = Self(1 << 3);

    pub const fn empty() -> Self {
        Self(0)
    }

    /// C 接口（`kelp_clipboard_snapshot_s.kinds`，`docs/design/macos-shell.md` §3.6）里的值。
    pub const fn bits(self) -> u8 {
        self.0
    }

    /// 从 C 接口的值还原，不认识的位丢掉。
    pub const fn from_bits(bits: u8) -> Self {
        Self(bits & 0b1111)
    }

    pub const fn is_empty(self) -> bool {
        self.0 == 0
    }

    pub const fn contains(self, other: Self) -> bool {
        self.0 & other.0 == other.0
    }

    pub const fn union(self, other: Self) -> Self {
        Self(self.0 | other.0)
    }

    /// 去掉 `other`。选中的来源读出来是空的（比如文件 URL 指向的不是本地文件）时，去掉它再
    /// [`choose`] 一次。
    pub const fn without(self, other: Self) -> Self {
        Self(self.0 & !other.0)
    }
}

impl std::ops::BitOr for ClipboardKinds {
    type Output = Self;

    fn bitor(self, other: Self) -> Self {
        self.union(other)
    }
}

impl std::fmt::Debug for ClipboardKinds {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        let names = [
            (Self::FILE_URLS, "FILE_URLS"),
            (Self::TEXT, "TEXT"),
            (Self::PNG, "PNG"),
            (Self::TIFF, "TIFF"),
        ];
        let mut set = f.debug_set();
        for (kind, name) in names {
            if self.contains(kind) {
                set.entry(&format_args!("{name}"));
            }
        }
        set.finish()
    }
}

/// 剪贴板的类型和版本号。`change_count` 是 `NSPasteboard.changeCount`，剪贴板每换一次内容
/// 就变；没有这个概念的平台给 0。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ClipboardSnapshot {
    pub change_count: i64,
    pub kinds: ClipboardKinds,
}

/// 这次粘贴从哪里取内容。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PasteSource {
    /// 文件路径，用 [`escape_paths`] 转义。
    FileUrls,
    Text,
    /// PNG 字节（只有 TIFF 时平台层先转成 PNG），用 [`PasteStore::save_png`] 存成文件，再粘贴路径。
    Image,
}

/// 按 文件 URL > 文本 > 图片 的顺序选。Finder 复制文件时也会放文件名文本和图标，要的是路径；
/// Numbers、Excel 复制单元格时会同时放文本和一张渲染好的图，要的是文本。
pub fn choose(kinds: ClipboardKinds) -> Option<PasteSource> {
    if kinds.contains(ClipboardKinds::FILE_URLS) {
        Some(PasteSource::FileUrls)
    } else if kinds.contains(ClipboardKinds::TEXT) {
        Some(PasteSource::Text)
    } else if kinds.contains(ClipboardKinds::PNG) || kinds.contains(ClipboardKinds::TIFF) {
        Some(PasteSource::Image)
    } else {
        None
    }
}

/// 前面加反斜杠的字符：Ghostty 的那一组（`macos/Sources/Ghostty/Ghostty.Shell.swift`，只参考
/// 了设计），再加 `~` 和 `^`，它们在 zsh 开了 `EXTENDED_GLOB` 时是通配符。Claude Code 把
/// 任何 `\x` 都还原成 `x`，多转义几个不影响它认路径。
const ESCAPED: &[char] = &[
    '\\', ' ', '(', ')', '[', ']', '{', '}', '<', '>', '"', '\'', '`', '!', '#', '$', '&', ';',
    '|', '*', '?', '\t', '~', '^',
];

/// 把路径转义成能直接粘贴进 shell 的文本，多个路径用一个空格分隔。
///
/// 一般情况每个特殊字符前加反斜杠，非 ASCII 原样保留。shell 和 Claude Code 都认这种写法：
/// Claude Code 按"空格后面跟 `/`"切开多个路径，再去掉反斜杠（`docs/research/paste-image.md` §2）。
///
/// 路径里有换行、其他控制字符、C1 控制字符、双向文本控制符，或者不是 UTF-8 时，反斜杠加换行
/// 在 shell 里是续行，会把换行吃掉，所以这个路径改写成 `$'…'`（bash、zsh 都支持），这些字符
/// 写成 `\n`、`\xHH`、`\uHHHH`。粘贴出去的文本里因此不会有真的换行和控制字符。Claude Code
/// 不认这种写法，这样的文件名极少见，只保证在 shell 里对。
pub fn escape_paths(paths: &[PathBuf]) -> String {
    paths
        .iter()
        .map(|p| escape_path(p))
        .collect::<Vec<_>>()
        .join(" ")
}

fn escape_path(path: &Path) -> String {
    let bytes = path_bytes(path);
    match std::str::from_utf8(&bytes) {
        Ok(s) if !s.chars().any(needs_ansi_c) => {
            let mut out = String::with_capacity(s.len() + 8);
            for c in s.chars() {
                if ESCAPED.contains(&c) {
                    out.push('\\');
                }
                out.push(c);
            }
            out
        }
        _ => ansi_c(&bytes),
    }
}

#[cfg(unix)]
fn path_bytes(path: &Path) -> std::borrow::Cow<'_, [u8]> {
    use std::os::unix::ffi::OsStrExt;
    std::borrow::Cow::Borrowed(path.as_os_str().as_bytes())
}

#[cfg(not(unix))]
fn path_bytes(path: &Path) -> std::borrow::Cow<'_, [u8]> {
    std::borrow::Cow::Owned(path.to_string_lossy().into_owned().into_bytes())
}

/// 和 [`kelp_core::paste_risk`] 认的那几类一致，只是制表符不算：它照 Ghostty 的写法加反斜杠。
fn needs_ansi_c(c: char) -> bool {
    matches!(
        c,
        '\0'..='\u{1f}' | '\u{7f}'..='\u{9f}' | '\u{202a}'..='\u{202e}' | '\u{2066}'..='\u{2069}'
    ) && c != '\t'
}

/// `$'…'` 写法。
fn ansi_c(bytes: &[u8]) -> String {
    use std::fmt::Write;
    let mut out = String::from("$'");
    for chunk in bytes.utf8_chunks() {
        for c in chunk.valid().chars() {
            match c {
                '\\' => out.push_str("\\\\"),
                '\'' => out.push_str("\\'"),
                '\n' => out.push_str("\\n"),
                '\r' => out.push_str("\\r"),
                '\t' => out.push_str("\\t"),
                c if c.is_ascii_control() => {
                    let _ = write!(out, "\\x{:02x}", c as u32);
                }
                c if needs_ansi_c(c) => {
                    let _ = write!(out, "\\u{:04x}", c as u32);
                }
                c => out.push(c),
            }
        }
        for b in chunk.invalid() {
            let _ = write!(out, "\\x{b:02x}");
        }
    }
    out.push('\'');
    out
}

#[cfg(unix)]
pub use store::{MAX_IMAGE_BYTES, PasteStore};

#[cfg(unix)]
mod store {
    use std::fs;
    use std::io::{self, Write};
    use std::os::unix::fs::{DirBuilderExt, MetadataExt, OpenOptionsExt, PermissionsExt};
    use std::path::{Path, PathBuf};

    use log::warn;

    /// 一张图最多这么大，再大就不存（`docs/research/paste-image.md` §6）。
    pub const MAX_IMAGE_BYTES: usize = 64 << 20;

    const PREFIX: &str = "kelp-paste-";
    const SUFFIX: &str = ".png";

    /// 粘贴图片时存的临时文件：`$TMPDIR/Kelp/paste/<pid>/kelp-paste-<时间>-<随机>.png`。
    ///
    /// - 目录 0700、文件 0600，文件用 `O_CREAT | O_EXCL | O_NOFOLLOW` 新建。每一级目录都要是
    ///   当前用户的、不是软链接，否则报错不写（Linux 上 `temp_dir()` 是大家共用的 `/tmp`）。
    /// - 同一份剪贴板内容（`change_count` 相同）只存一次，再粘贴复用同一个文件。
    /// - 截图可能有敏感内容：[`PasteStore::cleanup`] 或 drop 时删掉自己的目录，启动时用
    ///   [`PasteStore::sweep_dead`] 删掉已经不在的进程留下的。不按时间删：用户可能刚把路径粘贴
    ///   进 shell，正要拿它做事。只删长得像我们建的文件，别的东西不碰，目录也就留着。
    /// - 【事实】macOS 的 dirhelper 每天清一次 `$TMPDIR` 里三天以上的文件（见 `bin_dir`），
    ///   开了很久的实例存的图可能被它删掉；复用前会检查文件还在不在。
    /// - 目录在第一次存图时才建，不粘贴图片就什么都不留。
    pub struct PasteStore {
        /// `$TMPDIR/Kelp/paste`，各个实例共用。
        root: PathBuf,
        /// `root/<pid>`。
        dir: PathBuf,
        pid: u32,
        /// 上一次存的：(change_count, 文件)。
        last: Option<(i64, PathBuf)>,
    }

    impl Default for PasteStore {
        fn default() -> Self {
            Self::new()
        }
    }

    impl PasteStore {
        /// 本进程的存储，在 `std::env::temp_dir()` 下。
        pub fn new() -> PasteStore {
            Self::in_dir(&std::env::temp_dir(), std::process::id())
        }

        /// 在 `tmp` 下（代替 `$TMPDIR`），给进程 `pid` 用。测试用临时目录。
        pub fn in_dir(tmp: &Path, pid: u32) -> PasteStore {
            let root = tmp.join("Kelp").join("paste");
            PasteStore {
                dir: root.join(pid.to_string()),
                root,
                pid,
                last: None,
            }
        }

        /// 把 PNG 存成文件，返回路径。`change_count` 和上次一样、文件也还在，就直接返回上次的。
        /// 超过 [`MAX_IMAGE_BYTES`] 返回 `FileTooLarge`。
        pub fn save_png(&mut self, change_count: i64, png: &[u8]) -> io::Result<PathBuf> {
            if png.len() > MAX_IMAGE_BYTES {
                return Err(io::Error::new(
                    io::ErrorKind::FileTooLarge,
                    format!(
                        "image is {} bytes, more than the {MAX_IMAGE_BYTES} byte limit",
                        png.len()
                    ),
                ));
            }
            if let Some((count, path)) = &self.last
                && *count == change_count
                && is_our_file(path)
            {
                return Ok(path.clone());
            }
            self.ensure_dirs()?;
            let path = self.create(png)?;
            self.last = Some((change_count, path.clone()));
            Ok(path)
        }

        /// 删掉自己存的文件和目录。目录里有别的东西就留着目录。
        pub fn cleanup(&mut self) -> io::Result<()> {
            self.last = None;
            remove_ours(&self.dir)
        }

        /// 删掉已经不在的进程留下的 `<pid>` 目录（自己的不算），返回删了几个。启动时调一次。
        pub fn sweep_dead(&self) -> usize {
            sweep(&self.root, self.pid, crate::bin_dir::alive)
        }

        /// 建 `Kelp`、`paste`、`<pid>` 三级目录（0700）。已经在的要是当前用户的目录、不是
        /// 软链接；权限比 0700 宽的收紧。
        fn ensure_dirs(&self) -> io::Result<()> {
            let kelp = self.root.parent().expect("root is <tmp>/Kelp/paste");
            for dir in [kelp, &self.root, &self.dir] {
                match fs::DirBuilder::new().mode(0o700).create(dir) {
                    Ok(()) => {}
                    Err(err) if err.kind() == io::ErrorKind::AlreadyExists => {}
                    Err(err) => return Err(err),
                }
                let meta = fs::symlink_metadata(dir)?;
                if !meta.is_dir() || meta.uid() != euid() {
                    return Err(io::Error::new(
                        io::ErrorKind::PermissionDenied,
                        format!("{} is not a directory owned by this user", dir.display()),
                    ));
                }
                if meta.mode() & 0o077 != 0 {
                    fs::set_permissions(dir, fs::Permissions::from_mode(0o700))?;
                }
            }
            Ok(())
        }

        /// 新建一个文件写进去。名字撞了换一个；写到一半失败就删掉。
        fn create(&self, png: &[u8]) -> io::Result<PathBuf> {
            let stamp = local_stamp();
            let mut last_err = None;
            for _ in 0..8 {
                let mut rand = [0u8; 2];
                getrandom::fill(&mut rand).map_err(|err| io::Error::other(err.to_string()))?;
                let path = self.dir.join(format!(
                    "{PREFIX}{stamp}-{:02x}{:02x}{SUFFIX}",
                    rand[0], rand[1]
                ));
                let file = fs::OpenOptions::new()
                    .write(true)
                    .create_new(true)
                    .mode(0o600)
                    .custom_flags(libc::O_NOFOLLOW | libc::O_CLOEXEC)
                    .open(&path);
                let mut file = match file {
                    Ok(file) => file,
                    Err(err) if err.kind() == io::ErrorKind::AlreadyExists => {
                        last_err = Some(err);
                        continue;
                    }
                    Err(err) => return Err(err),
                };
                if let Err(err) = file.write_all(png) {
                    drop(file);
                    let _ = fs::remove_file(&path);
                    return Err(err);
                }
                return Ok(path);
            }
            Err(last_err.unwrap_or_else(|| io::Error::other("no free file name")))
        }
    }

    impl Drop for PasteStore {
        fn drop(&mut self) {
            if let Err(err) = self.cleanup() {
                warn!("could not remove {}: {err}", self.dir.display());
            }
        }
    }

    fn euid() -> u32 {
        // SAFETY: geteuid 没有前置条件。
        unsafe { libc::geteuid() }
    }

    /// 是我们存的文件：普通文件（不是软链接）、属于当前用户、名字是 `kelp-paste-*.png`。
    fn is_our_file(path: &Path) -> bool {
        let named = path
            .file_name()
            .and_then(|n| n.to_str())
            .is_some_and(|n| n.starts_with(PREFIX) && n.ends_with(SUFFIX));
        named && fs::symlink_metadata(path).is_ok_and(|m| m.is_file() && m.uid() == euid())
    }

    /// 删掉 `dir` 里我们存的文件，再删 `dir`。`dir` 不在算成功；不是当前用户的目录（或者是
    /// 软链接）不碰；里面还有别的东西时目录留着，也算成功。
    fn remove_ours(dir: &Path) -> io::Result<()> {
        let meta = match fs::symlink_metadata(dir) {
            Ok(meta) => meta,
            Err(err) if err.kind() == io::ErrorKind::NotFound => return Ok(()),
            Err(err) => return Err(err),
        };
        if !meta.is_dir() || meta.uid() != euid() {
            return Ok(());
        }
        for entry in fs::read_dir(dir)?.flatten() {
            let path = entry.path();
            if is_our_file(&path) {
                fs::remove_file(&path)?;
            }
        }
        match fs::remove_dir(dir) {
            Err(err) if err.kind() == io::ErrorKind::DirectoryNotEmpty => Ok(()),
            result => result,
        }
    }

    /// 删掉 `root` 下已经不在的进程留下的 `<pid>` 目录（`own` 不算）。返回删掉了几个。
    fn sweep(root: &Path, own: u32, alive: impl Fn(u32) -> bool) -> usize {
        let Ok(entries) = fs::read_dir(root) else {
            return 0;
        };
        entries
            .flatten()
            .filter(|entry| {
                entry
                    .file_name()
                    .to_str()
                    .and_then(pid_of)
                    .is_some_and(|pid| pid != own && !alive(pid))
            })
            .filter(|entry| {
                let dir = entry.path();
                remove_ours(&dir).is_ok() && fs::symlink_metadata(&dir).is_err()
            })
            .count()
    }

    /// 目录名里的 pid。写法要和我们生成的一样（没有前导零、没有正负号）。
    fn pid_of(name: &str) -> Option<u32> {
        let pid: u32 = name.parse().ok()?;
        (name == pid.to_string()).then_some(pid)
    }

    /// 文件名里的本地时间，`YYYYMMDD-HHMMSS`。取不到本地时间时用 UTC 秒数。
    fn local_stamp() -> String {
        let now = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map_or(0, |d| d.as_secs());
        let t = now as libc::time_t;
        // SAFETY: tm 是纯数据，全零是合法值；localtime_r 只写它。
        let mut tm: libc::tm = unsafe { std::mem::zeroed() };
        // SAFETY: 两个指针都指向活着的局部变量。
        if unsafe { libc::localtime_r(&t, &mut tm) }.is_null() {
            return now.to_string();
        }
        format!(
            "{:04}{:02}{:02}-{:02}{:02}{:02}",
            tm.tm_year + 1900,
            tm.tm_mon + 1,
            tm.tm_mday,
            tm.tm_hour,
            tm.tm_min,
            tm.tm_sec
        )
    }

    #[cfg(test)]
    mod tests {
        use super::*;

        const PNG: &[u8] = b"\x89PNG\r\n\x1a\nnot really";

        fn mode(path: &Path) -> u32 {
            fs::symlink_metadata(path).unwrap().mode() & 0o777
        }

        #[test]
        fn saves_into_private_directories() {
            let tmp = tempfile::tempdir().unwrap();
            let mut store = PasteStore::in_dir(tmp.path(), 42);
            assert!(
                !tmp.path().join("Kelp").exists(),
                "nothing is created before the first image"
            );
            let path = store.save_png(1, PNG).unwrap();
            assert_eq!(fs::read(&path).unwrap(), PNG);
            assert_eq!(path.parent().unwrap(), tmp.path().join("Kelp/paste/42"));
            let name = path.file_name().unwrap().to_str().unwrap();
            assert!(name.starts_with(PREFIX) && name.ends_with(SUFFIX), "{name}");
            // 名字里没有要转义的字符
            assert!(!name.contains(super::super::ESCAPED), "{name}");
            assert_eq!(mode(&path), 0o600);
            for dir in ["Kelp", "Kelp/paste", "Kelp/paste/42"] {
                assert_eq!(mode(&tmp.path().join(dir)), 0o700, "{dir}");
            }
        }

        #[test]
        fn same_change_count_reuses_the_file() {
            let tmp = tempfile::tempdir().unwrap();
            let mut store = PasteStore::in_dir(tmp.path(), 42);
            let first = store.save_png(7, PNG).unwrap();
            assert_eq!(store.save_png(7, PNG).unwrap(), first);
            let other = store.save_png(8, PNG).unwrap();
            assert_ne!(other, first);
            // 文件被别人删了（比如 dirhelper），同一个 change_count 重新存
            fs::remove_file(&other).unwrap();
            let again = store.save_png(8, PNG).unwrap();
            assert!(again.exists());
        }

        #[test]
        fn rejects_images_over_the_limit() {
            let tmp = tempfile::tempdir().unwrap();
            let mut store = PasteStore::in_dir(tmp.path(), 42);
            let big = vec![0u8; MAX_IMAGE_BYTES + 1];
            let err = store.save_png(1, &big).unwrap_err();
            assert_eq!(err.kind(), io::ErrorKind::FileTooLarge);
            assert!(!tmp.path().join("Kelp").exists());
            assert!(store.save_png(1, &big[..MAX_IMAGE_BYTES]).is_ok());
        }

        #[test]
        fn tightens_loose_directories_and_refuses_symlinks() {
            let tmp = tempfile::tempdir().unwrap();
            fs::create_dir_all(tmp.path().join("Kelp/paste")).unwrap();
            fs::set_permissions(
                tmp.path().join("Kelp/paste"),
                fs::Permissions::from_mode(0o777),
            )
            .unwrap();
            let mut store = PasteStore::in_dir(tmp.path(), 42);
            store.save_png(1, PNG).unwrap();
            assert_eq!(mode(&tmp.path().join("Kelp/paste")), 0o700);

            // 别人事先把 <pid> 换成指向别处的软链接：不写
            let elsewhere = tempfile::tempdir().unwrap();
            std::os::unix::fs::symlink(elsewhere.path(), tmp.path().join("Kelp/paste/43")).unwrap();
            let mut store = PasteStore::in_dir(tmp.path(), 43);
            let err = store.save_png(1, PNG).unwrap_err();
            assert_eq!(err.kind(), io::ErrorKind::PermissionDenied);
            assert_eq!(fs::read_dir(elsewhere.path()).unwrap().count(), 0);
        }

        #[test]
        fn cleanup_and_drop_remove_only_our_files() {
            let tmp = tempfile::tempdir().unwrap();
            let dir = tmp.path().join("Kelp/paste/42");
            {
                let mut store = PasteStore::in_dir(tmp.path(), 42);
                store.save_png(1, PNG).unwrap();
                store.save_png(2, PNG).unwrap();
            }
            assert!(!dir.exists(), "drop removes the directory");

            let mut store = PasteStore::in_dir(tmp.path(), 42);
            let ours = store.save_png(1, PNG).unwrap();
            fs::write(dir.join("notes.txt"), "not ours").unwrap();
            store.cleanup().unwrap();
            assert!(!ours.exists());
            assert!(dir.join("notes.txt").exists(), "other files stay");
            // 清理以后还能接着存
            assert!(store.save_png(1, PNG).unwrap().exists());
        }

        #[test]
        fn sweep_removes_dead_instances_only() {
            let tmp = tempfile::tempdir().unwrap();
            for pid in [10, 11, 12] {
                PasteStore::in_dir(tmp.path(), pid)
                    .save_png(1, PNG)
                    .unwrap();
                // drop 会删掉；再存一份不 drop 的，模拟崩溃留下的
                let mut kept = PasteStore::in_dir(tmp.path(), pid);
                kept.save_png(1, PNG).unwrap();
                std::mem::forget(kept);
            }
            let root = tmp.path().join("Kelp/paste");
            fs::create_dir(root.join("013")).unwrap(); // 不是我们生成的名字
            fs::create_dir(root.join("not-a-pid")).unwrap();

            // 10 是自己，11 还活着，12 已经不在；013 和 not-a-pid 不是我们起的名字
            let removed = sweep(&root, 10, |pid| pid == 11);
            assert_eq!(removed, 1);
            assert!(root.join("10").exists());
            assert!(root.join("11").exists());
            assert!(!root.join("12").exists());
            assert!(root.join("013").exists());
            assert!(root.join("not-a-pid").exists());
        }

        #[test]
        fn stamp_is_a_plain_date_and_time() {
            let stamp = local_stamp();
            assert_eq!(stamp.len(), 15, "{stamp}");
            assert!(
                stamp.chars().enumerate().all(|(i, c)| if i == 8 {
                    c == '-'
                } else {
                    c.is_ascii_digit()
                }),
                "{stamp}"
            );
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn choose_prefers_files_then_text_then_images() {
        use ClipboardKinds as K;
        assert_eq!(choose(K::empty()), None);
        assert_eq!(choose(K::PNG), Some(PasteSource::Image));
        assert_eq!(choose(K::TIFF), Some(PasteSource::Image));
        assert_eq!(choose(K::PNG | K::TIFF), Some(PasteSource::Image));
        // Numbers、Excel：文本加一张图
        assert_eq!(choose(K::TEXT | K::PNG | K::TIFF), Some(PasteSource::Text));
        // Finder：文件 URL、文件名文本、图标
        assert_eq!(
            choose(K::FILE_URLS | K::TEXT | K::TIFF),
            Some(PasteSource::FileUrls)
        );
        // 文件 URL 读出来是空的，去掉再选
        let kinds = (K::FILE_URLS | K::TEXT).without(K::FILE_URLS);
        assert_eq!(choose(kinds), Some(PasteSource::Text));
    }

    #[test]
    fn kinds_debug_lists_the_flags() {
        let kinds = ClipboardKinds::TEXT | ClipboardKinds::PNG;
        assert_eq!(format!("{kinds:?}"), "{TEXT, PNG}");
        assert!(kinds.contains(ClipboardKinds::PNG));
        assert!(!kinds.contains(ClipboardKinds::PNG | ClipboardKinds::TIFF));
        assert!(ClipboardKinds::empty().is_empty());
    }

    #[test]
    fn kinds_bits_match_the_c_interface() {
        // docs/design/macos-shell.md §3.6：FILE_URLS=1、TEXT=2、PNG=4、TIFF=8
        let all = [
            (ClipboardKinds::FILE_URLS, 1),
            (ClipboardKinds::TEXT, 2),
            (ClipboardKinds::PNG, 4),
            (ClipboardKinds::TIFF, 8),
        ];
        for (kind, bits) in all {
            assert_eq!(kind.bits(), bits);
            assert_eq!(ClipboardKinds::from_bits(bits), kind);
        }
        assert_eq!(ClipboardKinds::from_bits(0xff).bits(), 0x0f);
    }

    fn esc(paths: &[&str]) -> String {
        escape_paths(&paths.iter().map(PathBuf::from).collect::<Vec<_>>())
    }

    #[test]
    fn escapes_like_ghostty() {
        assert_eq!(esc(&["/tmp/a.png"]), "/tmp/a.png");
        assert_eq!(
            esc(&["/Users/me/Desktop/Screen Shot (1).png"]),
            r"/Users/me/Desktop/Screen\ Shot\ \(1\).png"
        );
        assert_eq!(esc(&[r#"/x/it's "q".png"#]), r#"/x/it\'s\ \"q\".png"#);
        assert_eq!(esc(&[r"/x/back\slash.png"]), r"/x/back\\slash.png");
        assert_eq!(
            esc(&["/x/$HOME&`id`;|*?!#<>[]{}.png"]),
            r"/x/\$HOME\&\`id\`\;\|\*\?\!\#\<\>\[\]\{\}.png"
        );
        assert_eq!(esc(&["/x/a\tb"]), "/x/a\\\tb");
        // zsh EXTENDED_GLOB 下的 ~ 和 ^
        assert_eq!(esc(&["/x/v~1^2.png"]), r"/x/v\~1\^2.png");
        // 非 ASCII 原样保留
        assert_eq!(esc(&["/x/测试 图.png"]), r"/x/测试\ 图.png");
    }

    #[test]
    fn several_paths_are_space_separated() {
        assert_eq!(esc(&[]), "");
        assert_eq!(esc(&["/a b", "/c"]), r"/a\ b /c");
    }

    #[test]
    fn control_characters_use_ansi_c_quoting() {
        assert_eq!(esc(&["/x/two\nlines.png"]), r"$'/x/two\nlines.png'");
        assert_eq!(esc(&["/x/a\rb\x1bc\x7f"]), r"$'/x/a\rb\x1bc\x7f'");
        // 引号和反斜杠在 $'…' 里另一种写法
        assert_eq!(esc(&["/x/it's\\\n"]), r"$'/x/it\'s\\\n'");
        // 双向文本控制符、C1 控制字符
        assert_eq!(esc(&["/x/\u{202e}gnp.exe"]), "$'/x/\\u202egnp.exe'");
        assert_eq!(esc(&["/x/\u{85}"]), r"$'/x/\u0085'");
        // 和普通路径混在一起时只改有问题的那个
        assert_eq!(esc(&["/a b", "/c\nd"]), r"/a\ b $'/c\nd'");
        // 粘贴出去的文本里没有真的换行和控制字符
        let out = esc(&["/x/two\nlines", "/y/\u{1}"]);
        assert!(kelp_core::paste_risk(&out, false).is_none(), "{out}");
    }

    #[cfg(unix)]
    #[test]
    fn non_utf8_bytes_are_hex_escaped() {
        use std::ffi::OsStr;
        use std::os::unix::ffi::OsStrExt;
        let path = PathBuf::from(OsStr::from_bytes(b"/x/caf\xe9 \xff.png"));
        assert_eq!(escape_paths(&[path]), r"$'/x/caf\xe9 \xff.png'");
    }
}
