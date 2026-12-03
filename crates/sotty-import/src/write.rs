//! 按 [`Import`] 写文件（`docs/design/sotty-shell.md` §9.3）。**不覆盖任何已有的文件**，检查和
//! 写入之间不留空档：
//!
//! - 主题和 `config.imported.toml` 用 `create_new`（`O_CREAT | O_EXCL`）打开；已经存在时，内容
//!   和这次的相同就直接用它，不同就换名（`-2`、`-3`……）再试；
//! - `config.toml` 不存在时，先写同目录的临时文件，再用 `renamex_np(RENAME_EXCL)` 放过去
//!   （文件系统不支持时退回 `link`），目标已存在时失败、不覆盖。热重载也不会读到写了一半的文件。
//!
//! 预览（不加 `--write`）用 [`plan`]，按同样的规则只读地算出会用的名字。
//!
//! 给别的 crate 用的两个原子写入（sotty-app 写配置模板、改 `config.toml` 里的单个键）：
//!
//! - [`install_new`]：只在文件不存在时写，就是上面写 `config.toml` 的做法；
//! - [`replace`]：换掉已有文件的内容。跟随符号链接，写在真实文件旁边再 rename，保留权限位。
//!
//! 两个都先写同目录的临时文件（以点开头、不以 `.toml` 结尾），`fill` 里 barrier 过才 rename。

use std::fs::{self, File, OpenOptions};
use std::io::{self, Read, Write};
use std::path::{Path, PathBuf};

use crate::{Import, Origin};

/// 换名最多试到 `-99`。
const MAX_SUFFIX: u32 = 99;

/// 一个文件的去向。
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Placed {
    /// 新写的。
    Wrote(PathBuf),
    /// 已经有内容完全相同的文件，直接用它。
    Reused(PathBuf),
}

impl Placed {
    pub fn path(&self) -> &Path {
        match self {
            Placed::Wrote(p) | Placed::Reused(p) => p,
        }
    }
}

/// 写的结果。写到一半失败时，已经写好的照样列在这里，失败的在 `failed`。
#[derive(Debug, Default)]
pub struct Written {
    pub themes: Vec<Placed>,
    /// 主题最终的文件名（不带 `.toml`），和 `Import::themes` 一一对应；没写成的是想用的名字。
    pub stems: Vec<String>,
    pub config: Option<Placed>,
    pub failed: Vec<(String, io::Error)>,
}

/// 预览：每个主题会用的文件名，和配置会写到哪里。只读，不建目录。
pub fn plan(import: &Import, config_dir: &Path) -> (Vec<String>, Option<PathBuf>) {
    let themes_dir = config_dir.join("themes");
    let stems = import
        .themes
        .iter()
        .map(|t| {
            free_name(&themes_dir, &t.stem, &bytes(&t.texts(Origin::Command)))
                .map(|(stem, _)| stem)
                .unwrap_or_else(|_| t.stem.clone())
        })
        .collect::<Vec<_>>();
    let config = import.config_text(&stems, Origin::Command).map(|text| {
        let main = config_dir.join("config.toml");
        if fs::symlink_metadata(&main).is_err()
            || same_content(&main, text.as_bytes()).unwrap_or(false)
        {
            main
        } else {
            free_name(config_dir, "config.imported", &[text.as_bytes()])
                .map(|(stem, _)| config_dir.join(format!("{stem}.toml")))
                .unwrap_or_else(|_| config_dir.join("config.imported.toml"))
        }
    });
    (stems, config)
}

/// 写主题，再写配置（配置要引用主题最终的文件名）。
pub fn write(import: &Import, config_dir: &Path) -> Written {
    let mut out = Written::default();
    let themes_dir = config_dir.join("themes");
    if !import.themes.is_empty()
        && let Err(err) = fs::create_dir_all(&themes_dir)
    {
        out.failed.push((themes_dir.display().to_string(), err));
        out.stems = import.wanted_stems();
        return out;
    }
    for t in &import.themes {
        match place(&themes_dir, &t.stem, &bytes(&t.texts(Origin::Command))) {
            Ok((stem, placed)) => {
                out.stems.push(stem);
                out.themes.push(placed);
            }
            Err(err) => {
                out.failed.push((
                    themes_dir
                        .join(format!("{}.toml", t.stem))
                        .display()
                        .to_string(),
                    err,
                ));
                out.stems.push(t.stem.clone());
            }
        }
    }
    // 有主题没写成时不写配置：配置会引用一个不存在的主题。
    if !out.failed.is_empty() {
        return out;
    }
    let Some(text) = import.config_text(&out.stems, Origin::Command) else {
        return out;
    };
    if let Err(err) = fs::create_dir_all(config_dir) {
        out.failed.push((config_dir.display().to_string(), err));
        return out;
    }
    let main = config_dir.join("config.toml");
    match install_new(&main, text.as_bytes()) {
        Ok(()) => out.config = Some(Placed::Wrote(main)),
        Err(err) if err.kind() == io::ErrorKind::AlreadyExists => {
            // 上次导入写的、之后没改过：不用再写一份。
            if same_content(&main, text.as_bytes()).unwrap_or(false) {
                out.config = Some(Placed::Reused(main));
                return out;
            }
            match place(config_dir, "config.imported", &[text.as_bytes()]) {
                Ok((_, placed)) => out.config = Some(placed),
                Err(err) => out.failed.push((
                    config_dir
                        .join("config.imported.toml")
                        .display()
                        .to_string(),
                    err,
                )),
            }
        }
        Err(err) => out.failed.push((main.display().to_string(), err)),
    }
    out
}

/// 在 `dir` 里放 `<stem>.toml`：用 `create_new` 打开，写 `contents[0]`；已经存在时和
/// `contents` 里任何一个相同就用它，都不同就换名。返回最终的名字。
pub(crate) fn place(dir: &Path, stem: &str, contents: &[&[u8]]) -> io::Result<(String, Placed)> {
    for n in 1..=MAX_SUFFIX {
        let name = candidate(stem, n);
        let path = dir.join(format!("{name}.toml"));
        match OpenOptions::new().write(true).create_new(true).open(&path) {
            Ok(file) => {
                if let Err(err) = fill(file, contents[0]) {
                    // 是这里新建的，删掉写了一半的文件。
                    let _ = fs::remove_file(&path);
                    return Err(err);
                }
                return Ok((name, Placed::Wrote(path)));
            }
            Err(err) if err.kind() == io::ErrorKind::AlreadyExists => {
                if same_as_any(&path, contents)? {
                    return Ok((name, Placed::Reused(path)));
                }
            }
            Err(err) => return Err(err),
        }
    }
    Err(no_free_name(stem))
}

/// [`place`] 的只读版本：会用哪个名字，那个文件是不是已经存在（内容相同）。
pub(crate) fn free_name(dir: &Path, stem: &str, contents: &[&[u8]]) -> io::Result<(String, bool)> {
    for n in 1..=MAX_SUFFIX {
        let name = candidate(stem, n);
        let path = dir.join(format!("{name}.toml"));
        match fs::symlink_metadata(&path) {
            Err(err) if err.kind() == io::ErrorKind::NotFound => return Ok((name, false)),
            Err(err) => return Err(err),
            Ok(_) if same_as_any(&path, contents)? => return Ok((name, true)),
            Ok(_) => {}
        }
    }
    Err(no_free_name(stem))
}

fn candidate(stem: &str, n: u32) -> String {
    if n == 1 {
        stem.to_owned()
    } else {
        format!("{stem}-{n}")
    }
}

fn no_free_name(stem: &str) -> io::Error {
    io::Error::other(format!(
        "{stem}.toml through {stem}-{MAX_SUFFIX}.toml all exist"
    ))
}

/// 字符串的字节，给 [`place`]、[`free_name`] 用。
pub(crate) fn bytes(texts: &[String]) -> Vec<&[u8]> {
    texts.iter().map(|t| t.as_bytes()).collect()
}

fn same_as_any(path: &Path, contents: &[&[u8]]) -> io::Result<bool> {
    for content in contents {
        if same_content(path, content)? {
            return Ok(true);
        }
    }
    Ok(false)
}

/// 写入 `content`，并保证它比之后的 I/O（rename）先落盘。
///
/// macOS 上用 `F_BARRIERFSYNC`，不用 `sync_all`（`F_FULLFSYNC`）。`man 2 fcntl`：barrier
/// "is typically useful to guarantee valid state on disk when ordering is a concern but
/// durability is not"。这里要的就是顺序：临时文件、备份、主题都 barrier 过之后才 rename，断电后
/// 要么是旧配置、要么是完整的新配置，不会出现写了一半的文件。代价是不保证持久：rename 返回后
/// 断电，可能退回旧配置。apply 的耗时中位数从约 16 ms 降到约 3 ms。
///
/// fcntl 返回错误（比如文件系统不支持）时退回 `sync_all`，不让导入因此失败。
pub(crate) fn fill(mut file: File, content: &[u8]) -> io::Result<()> {
    file.write_all(content)?;
    persist(&file, barrier_fsync, File::sync_all)
}

/// 先试 `barrier`，出错时用 `full`。拆出来是为了在测试里替换两者。
fn persist(
    file: &File,
    barrier: impl FnOnce(&File) -> io::Result<()>,
    full: impl FnOnce(&File) -> io::Result<()>,
) -> io::Result<()> {
    barrier(file).or_else(|_| full(file))
}

#[cfg(target_os = "macos")]
fn barrier_fsync(file: &File) -> io::Result<()> {
    use std::os::fd::AsRawFd;

    // SAFETY: fd 在 `file` 活着时有效；F_BARRIERFSYNC 不用第三个参数。
    if unsafe { libc::fcntl(file.as_raw_fd(), libc::F_BARRIERFSYNC) } == -1 {
        return Err(io::Error::last_os_error());
    }
    Ok(())
}

/// 别的系统没有 barrier，`fill` 退回 `sync_all`。
#[cfg(not(target_os = "macos"))]
fn barrier_fsync(_: &File) -> io::Result<()> {
    Err(io::ErrorKind::Unsupported.into())
}

/// 已有的文件和 `content` 逐字节相同。最多读 `content` 的长度加一个字节；读不了（比如是目录、
/// FIFO、断掉的链接）算不同。
pub(crate) fn same_content(path: &Path, content: &[u8]) -> io::Result<bool> {
    // 不是普通文件（FIFO 打开时会一直等写端）也算不同。
    let Ok(file) = crate::input::open_regular(path) else {
        return Ok(false);
    };
    let mut buf = Vec::with_capacity(content.len() + 1);
    match file.take(content.len() as u64 + 1).read_to_end(&mut buf) {
        Ok(_) => Ok(buf == content),
        Err(_) => Ok(false),
    }
}

/// 只在 `path` 不存在时写它，写完才出现（不会被读到一半）。新文件的权限是新建文件的默认权限。
/// `path` 已经存在时（包括指向别处的符号链接，断掉的也算）返回 `AlreadyExists`，什么也不动。
pub fn install_new(path: &Path, bytes: &[u8]) -> io::Result<()> {
    let tmp = temp_beside(path, bytes, None).map_err(with_path)?;
    let result = rename_exclusive(&tmp, path);
    // rename 成功后临时文件已经不在了；失败或走 link 时都要删掉。
    let _ = fs::remove_file(&tmp);
    result
}

/// 把 `path` 换成一个内容是 `bytes` 的新文件：先写同一个目录里的临时文件，再 rename 过去，读的人
/// 要么看到旧的，要么看到完整的新的。`path` 不存在时新建。和 [`replace`] 不同，`path` 是符号链接
/// （断掉的也算）时换掉的是链接本身，不写到它指向的文件。`permissions` 是 None 时用新建文件的
/// 默认权限。
pub fn overwrite(
    path: &Path,
    bytes: &[u8],
    permissions: Option<&fs::Permissions>,
) -> io::Result<()> {
    let tmp = temp_beside(path, bytes, permissions).map_err(with_path)?;
    let result = fs::rename(&tmp, path);
    if result.is_err() {
        let _ = fs::remove_file(&tmp);
    }
    result
}

/// 原子地换掉已有文件的内容：读的人要么看到旧的，要么看到完整的新的。`path` 是符号链接时，先解析
/// 到真实文件，写在真实文件旁边、rename 到它上面，链接本身不动。保留原文件的权限位；新文件是
/// 当前用户新建的，属主是当前用户，扩展属性和 ACL 不保留。
///
/// 真实文件所在的目录必须可写（临时文件建在那里），只有文件本身可写不够。换的是目录项：真实文件
/// 有别的硬链接时，那些名字仍指向旧内容。
///
/// `path` 不存在（包括断掉的链接）时返回 `NotFound`；不是普通文件时返回 `InvalidInput`。
pub fn replace(path: &Path, bytes: &[u8]) -> io::Result<()> {
    let target = fs::canonicalize(path)?;
    match stage(&target, bytes) {
        Ok(staged) => staged.commit(),
        Err(StageError::Read(err)) => Err(err),
        Err(StageError::Write(tmp, err)) => Err(with_path((tmp, err))),
    }
}

/// 写好、还没 rename 的替换，[`replace`] 的前一半。session 要在 rename 之前备份、再确认一次
/// `config.toml` 没变，所以分两步用。
pub(crate) struct Staged {
    /// 写好新内容的临时文件，和目标在同一个目录。
    pub(crate) tmp: PathBuf,
    /// 目标原来的权限，临时文件已经设成这样（session 的备份也用它）。
    #[cfg_attr(not(feature = "session"), allow(dead_code))]
    pub(crate) permissions: fs::Permissions,
    target: PathBuf,
}

pub(crate) enum StageError {
    /// 读不了目标的元数据，或者它不是普通文件。
    Read(io::Error),
    /// 写临时文件失败（已经删掉），带着它的路径。
    Write(PathBuf, io::Error),
}

/// 在 `target`（链接已经解析过的真实文件）旁边写好临时文件，权限位和 `target` 相同。失败时什么
/// 也不留。
pub(crate) fn stage(target: &Path, bytes: &[u8]) -> Result<Staged, StageError> {
    let meta = fs::metadata(target).map_err(StageError::Read)?;
    if !meta.is_file() {
        return Err(StageError::Read(io::Error::new(
            io::ErrorKind::InvalidInput,
            "not a regular file",
        )));
    }
    let permissions = meta.permissions();
    let tmp = temp_beside(target, bytes, Some(&permissions))
        .map_err(|(tmp, err)| StageError::Write(tmp, err))?;
    Ok(Staged {
        tmp,
        permissions,
        target: target.to_path_buf(),
    })
}

impl Staged {
    /// rename 到目标上。临时文件在 `fill` 里已经 barrier 过，比 rename 先落盘。失败时删掉临时文件。
    pub(crate) fn commit(self) -> io::Result<()> {
        let result = fs::rename(&self.tmp, &self.target);
        if result.is_err() {
            let _ = fs::remove_file(&self.tmp);
        }
        result
    }

    /// 不用了：删掉临时文件。
    #[cfg_attr(not(feature = "session"), allow(dead_code))]
    pub(crate) fn discard(self) {
        let _ = fs::remove_file(&self.tmp);
    }
}

/// 临时文件的错误带上它的路径，用户才知道是哪个文件。
fn with_path((tmp, err): (PathBuf, io::Error)) -> io::Error {
    io::Error::new(err.kind(), format!("{}: {err}", tmp.display()))
}

/// 在 `dest` 的目录里新建一个隐藏的临时文件，设好权限（None：新建文件的默认权限），写入
/// `content`。名字是 `.<文件名>.sotty-import-<进程号>-<序号>`：以点开头、不以 `.toml` 结尾，热重载
/// 不会把它当成配置或主题；带进程号和序号，上次崩溃留下的同名文件不挡路。失败时删掉写了一半的文件，返回出错的是哪个临时文件。
fn temp_beside(
    dest: &Path,
    content: &[u8],
    permissions: Option<&fs::Permissions>,
) -> Result<PathBuf, (PathBuf, io::Error)> {
    let dir = dest.parent().unwrap_or(Path::new("."));
    let name = dest.file_name().and_then(|n| n.to_str()).unwrap_or("file");
    let mut last = None;
    for n in 1..=MAX_SUFFIX {
        let tmp = dir.join(format!(".{name}.sotty-import-{}-{n}", std::process::id()));
        let file = match OpenOptions::new().write(true).create_new(true).open(&tmp) {
            Ok(file) => file,
            Err(err) if err.kind() == io::ErrorKind::AlreadyExists => {
                last = Some(tmp);
                continue;
            }
            Err(err) => return Err((tmp, err)),
        };
        let result = match permissions {
            Some(p) => file.set_permissions(p.clone()),
            None => Ok(()),
        };
        return match result.and_then(|()| fill(file, content)) {
            Ok(()) => Ok(tmp),
            Err(err) => {
                let _ = fs::remove_file(&tmp);
                Err((tmp, err))
            }
        };
    }
    let tmp = last.unwrap_or_else(|| dir.join(name));
    Err((tmp, io::Error::other("too many leftover temporary files")))
}

/// 目标不存在时才把 `from` 放到 `to`。macOS 用 `renamex_np(RENAME_EXCL)`；文件系统不支持
/// （`ENOTSUP`、`EINVAL`）或别的系统时退回 `link`，它在目标已存在时同样失败。
fn rename_exclusive(from: &Path, to: &Path) -> io::Result<()> {
    #[cfg(target_os = "macos")]
    {
        use std::ffi::CString;
        use std::os::unix::ffi::OsStrExt;

        let c = |p: &Path| {
            CString::new(p.as_os_str().as_bytes())
                .map_err(|_| io::Error::new(io::ErrorKind::InvalidInput, "path contains NUL"))
        };
        let (f, t) = (c(from)?, c(to)?);
        // SAFETY: 两个参数都是以 NUL 结尾的 C 字符串，调用期间活着。
        let rc = unsafe { libc::renamex_np(f.as_ptr(), t.as_ptr(), libc::RENAME_EXCL) };
        if rc == 0 {
            return Ok(());
        }
        let err = io::Error::last_os_error();
        if !matches!(err.raw_os_error(), Some(libc::ENOTSUP | libc::EINVAL)) {
            return Err(err);
        }
    }
    fs::hard_link(from, to)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{Settings, ThemeChoice, ThemeFile, ThemeRef};

    fn import(theme_text: &str) -> Import {
        Import {
            settings: Some(Settings {
                source: "test".into(),
                theme: Some(ThemeChoice::Fixed(ThemeRef::File(0))),
                ..Default::default()
            }),
            themes: vec![ThemeFile {
                stem: "nord-otty".into(),
                source: "test".into(),
                body: theme_text.into(),
            }],
            report: Default::default(),
        }
    }

    #[test]
    fn fresh_directory_gets_config_and_theme() {
        let tmp = tempfile::tempdir().unwrap();
        let dir = tmp.path().join("sotty");
        let imp = import("theme A\n");
        let (stems, config) = plan(&imp, &dir);
        assert_eq!(stems, ["nord-otty"]);
        assert_eq!(config, Some(dir.join("config.toml")));
        let w = write(&imp, &dir);
        assert!(w.failed.is_empty(), "{:?}", w.failed);
        assert_eq!(w.stems, ["nord-otty"]);
        assert_eq!(w.config, Some(Placed::Wrote(dir.join("config.toml"))));
        let config = fs::read_to_string(dir.join("config.toml")).unwrap();
        assert!(config.contains("theme = \"nord-otty\""), "{config}");
        assert_eq!(
            fs::read_to_string(dir.join("themes/nord-otty.toml")).unwrap(),
            "# Imported from test by `sotty import`.\n\ntheme A\n"
        );
        // 没有留下临时文件。
        let names: Vec<_> = fs::read_dir(&dir)
            .unwrap()
            .map(|e| e.unwrap().file_name())
            .collect();
        assert_eq!(names.len(), 2, "{names:?}");
    }

    #[test]
    fn nothing_is_overwritten() {
        let tmp = tempfile::tempdir().unwrap();
        let dir = tmp.path().to_owned();
        fs::create_dir(dir.join("themes")).unwrap();
        fs::write(dir.join("config.toml"), "mine").unwrap();
        fs::write(dir.join("themes/nord-otty.toml"), "someone else's").unwrap();
        let imp = import("theme A\n");
        let (stems, config) = plan(&imp, &dir);
        assert_eq!(stems, ["nord-otty-2"]);
        assert_eq!(config, Some(dir.join("config.imported.toml")));

        let w = write(&imp, &dir);
        assert!(w.failed.is_empty(), "{:?}", w.failed);
        assert_eq!(w.stems, ["nord-otty-2"]);
        assert_eq!(fs::read_to_string(dir.join("config.toml")).unwrap(), "mine");
        assert_eq!(
            fs::read_to_string(dir.join("themes/nord-otty.toml")).unwrap(),
            "someone else's"
        );
        let imported = fs::read_to_string(dir.join("config.imported.toml")).unwrap();
        assert!(imported.contains("theme = \"nord-otty-2\""), "{imported}");

        // 再导入一次：内容相同的直接用，不再堆出 -3 和 config.imported-2。
        let w = write(&imp, &dir);
        assert!(w.failed.is_empty(), "{:?}", w.failed);
        assert_eq!(
            w.themes,
            [Placed::Reused(dir.join("themes/nord-otty-2.toml"))]
        );
        assert_eq!(
            w.config,
            Some(Placed::Reused(dir.join("config.imported.toml")))
        );

        // 主题内容变了：换下一个名字，配置也跟着变，所以 config.imported 也换名。
        let w = write(&import("theme B\n"), &dir);
        assert_eq!(w.stems, ["nord-otty-3"]);
        assert_eq!(
            w.config,
            Some(Placed::Wrote(dir.join("config.imported-2.toml")))
        );
    }

    /// 设置窗口导入过的同一个主题（文件头不同）：直接用，不另写一份。
    #[test]
    fn a_theme_imported_in_settings_is_reused() {
        let tmp = tempfile::tempdir().unwrap();
        let dir = tmp.path().to_owned();
        let imp = import("theme A\n");
        fs::create_dir(dir.join("themes")).unwrap();
        let theme = dir.join("themes/nord-otty.toml");
        fs::write(&theme, imp.themes[0].text(Origin::Settings)).unwrap();
        assert_eq!(plan(&imp, &dir).0, ["nord-otty"]);
        let w = write(&imp, &dir);
        assert_eq!(w.themes, [Placed::Reused(theme)]);
    }

    #[test]
    #[cfg(unix)]
    fn a_dangling_link_counts_as_taken() {
        let tmp = tempfile::tempdir().unwrap();
        let dir = tmp.path().to_owned();
        std::os::unix::fs::symlink(dir.join("nowhere"), dir.join("config.toml")).unwrap();
        let w = write(&import("theme A\n"), &dir);
        assert!(w.failed.is_empty(), "{:?}", w.failed);
        assert_eq!(
            w.config,
            Some(Placed::Wrote(dir.join("config.imported.toml")))
        );
        assert!(
            !dir.join("nowhere").exists(),
            "did not write through the link"
        );
    }

    #[test]
    fn exclusive_install_refuses_an_existing_target() {
        let tmp = tempfile::tempdir().unwrap();
        let dest = tmp.path().join("config.toml");
        install_new(&dest, b"first").unwrap();
        let err = install_new(&dest, b"second").unwrap_err();
        assert_eq!(err.kind(), io::ErrorKind::AlreadyExists);
        assert_eq!(fs::read(&dest).unwrap(), b"first");
        assert_eq!(
            fs::read_dir(tmp.path()).unwrap().count(),
            1,
            "temp file removed"
        );
    }

    #[test]
    fn importing_twice_into_a_fresh_directory_writes_nothing_new() {
        let tmp = tempfile::tempdir().unwrap();
        let imp = import("theme A\n");
        write(&imp, tmp.path());
        let w = write(&imp, tmp.path());
        assert!(w.failed.is_empty());
        assert_eq!(
            w.config,
            Some(Placed::Reused(tmp.path().join("config.toml")))
        );
        assert!(!tmp.path().join("config.imported.toml").exists());
        assert_eq!(
            plan(&imp, tmp.path()).1,
            Some(tmp.path().join("config.toml"))
        );
    }

    #[test]
    fn theme_only_import_writes_no_config() {
        let tmp = tempfile::tempdir().unwrap();
        let mut imp = import("theme A\n");
        imp.settings = None;
        let w = write(&imp, tmp.path());
        assert!(w.failed.is_empty());
        assert_eq!(w.config, None);
        assert!(!tmp.path().join("config.toml").exists());
    }

    /// 目录里的文件名，排好序。
    fn names(dir: &Path) -> Vec<String> {
        let mut names: Vec<String> = fs::read_dir(dir)
            .unwrap()
            .map(|e| e.unwrap().file_name().to_string_lossy().into_owned())
            .collect();
        names.sort();
        names
    }

    #[cfg(unix)]
    #[test]
    fn install_new_uses_default_permissions_and_refuses_a_link() {
        use std::os::unix::fs::{PermissionsExt, symlink};

        let tmp = tempfile::tempdir().unwrap();
        let dir = tmp.path();
        let mode = |p: &Path| fs::metadata(p).unwrap().permissions().mode() & 0o7777;
        File::create(dir.join("reference")).unwrap();
        install_new(&dir.join("config.toml"), b"x").unwrap();
        assert_eq!(mode(&dir.join("config.toml")), mode(&dir.join("reference")));
        // 已经存在的链接（不论指向的文件在不在）不跟随、不覆盖。
        symlink(dir.join("config.toml"), dir.join("link.toml")).unwrap();
        let err = install_new(&dir.join("link.toml"), b"y").unwrap_err();
        assert_eq!(err.kind(), io::ErrorKind::AlreadyExists);
        assert_eq!(fs::read(dir.join("config.toml")).unwrap(), b"x");
        assert!(
            fs::symlink_metadata(dir.join("link.toml"))
                .unwrap()
                .is_symlink()
        );
        assert_eq!(names(dir), ["config.toml", "link.toml", "reference"]);
    }

    /// 链接（好的、断的）换成文件，链接指向的文件不动；权限照给的设。
    #[cfg(unix)]
    #[test]
    fn overwrite_replaces_a_link_itself() {
        use std::os::unix::fs::{PermissionsExt, symlink};

        let tmp = tempfile::tempdir().unwrap();
        let dir = tmp.path();
        fs::write(dir.join("target"), "mine").unwrap();
        symlink(dir.join("target"), dir.join("good")).unwrap();
        symlink(dir.join("missing"), dir.join("broken")).unwrap();
        let mode = fs::Permissions::from_mode(0o600);
        for name in ["good", "broken", "new"] {
            overwrite(&dir.join(name), b"backup", Some(&mode)).unwrap();
            let meta = fs::symlink_metadata(dir.join(name)).unwrap();
            assert!(meta.is_file(), "{name}");
            assert_eq!(meta.permissions().mode() & 0o7777, 0o600, "{name}");
            assert_eq!(fs::read(dir.join(name)).unwrap(), b"backup");
        }
        assert_eq!(fs::read(dir.join("target")).unwrap(), b"mine");
        assert_eq!(names(dir), ["broken", "good", "new", "target"]);
    }

    #[cfg(unix)]
    #[test]
    fn replace_writes_through_a_link_and_keeps_permission_bits() {
        use std::os::unix::fs::{PermissionsExt, symlink};

        let tmp = tempfile::tempdir().unwrap();
        let (sotty, dotfiles) = (tmp.path().join("sotty"), tmp.path().join("dotfiles"));
        fs::create_dir_all(&sotty).unwrap();
        fs::create_dir_all(&dotfiles).unwrap();
        let real = dotfiles.join("sotty.toml");
        fs::write(&real, "old").unwrap();
        // 不是新建文件的默认权限，才看得出保留了。
        fs::set_permissions(&real, fs::Permissions::from_mode(0o600)).unwrap();
        let link = sotty.join("config.toml");
        symlink(&real, &link).unwrap();

        replace(&link, b"new").unwrap();
        assert!(fs::symlink_metadata(&link).unwrap().is_symlink());
        assert_eq!(fs::read_link(&link).unwrap(), real);
        assert_eq!(fs::read(&real).unwrap(), b"new");
        let mode = fs::metadata(&real).unwrap().permissions().mode();
        assert_eq!(mode & 0o7777, 0o600);
        // 临时文件写在真实文件旁边，rename 之后不留东西。
        assert_eq!(names(&dotfiles), ["sotty.toml"]);
        assert_eq!(names(&sotty), ["config.toml"]);
    }

    #[cfg(unix)]
    #[test]
    fn replace_needs_an_existing_regular_file() {
        let tmp = tempfile::tempdir().unwrap();
        let dir = tmp.path();
        let err = replace(&dir.join("config.toml"), b"x").unwrap_err();
        assert_eq!(err.kind(), io::ErrorKind::NotFound);
        std::os::unix::fs::symlink(dir.join("nowhere"), dir.join("dangling.toml")).unwrap();
        let err = replace(&dir.join("dangling.toml"), b"x").unwrap_err();
        assert_eq!(err.kind(), io::ErrorKind::NotFound);
        fs::create_dir(dir.join("themes")).unwrap();
        let err = replace(&dir.join("themes"), b"x").unwrap_err();
        assert_eq!(err.kind(), io::ErrorKind::InvalidInput);
        assert_eq!(names(dir), ["dangling.toml", "themes"]);
    }

    #[test]
    fn staged_temp_file_is_hidden_and_not_toml() {
        let tmp = tempfile::tempdir().unwrap();
        let target = tmp.path().join("config.toml");
        fs::write(&target, "old").unwrap();
        let Ok(staged) = stage(&target, b"new") else {
            panic!("stage failed");
        };
        let name = staged.tmp.file_name().unwrap().to_str().unwrap().to_owned();
        assert!(name.starts_with('.') && !name.ends_with(".toml"), "{name}");
        assert_eq!(staged.tmp.parent(), target.parent());
        assert_eq!(fs::read(&staged.tmp).unwrap(), b"new");
        // 放弃时删掉临时文件，目标不动。
        staged.discard();
        assert_eq!(names(tmp.path()), ["config.toml"]);
        assert_eq!(fs::read(&target).unwrap(), b"old");
    }

    #[test]
    fn persist_skips_full_sync_after_barrier() {
        let file = tempfile::tempfile().unwrap();
        let full = |_: &File| -> io::Result<()> { panic!("full sync after a working barrier") };
        persist(&file, |_| Ok(()), full).unwrap();
    }

    #[test]
    fn persist_falls_back_to_full_sync() {
        let file = tempfile::tempfile().unwrap();
        let unsupported = |_: &File| Err(io::ErrorKind::Unsupported.into());
        let mut called = false;
        persist(&file, unsupported, |_| {
            called = true;
            Ok(())
        })
        .unwrap();
        assert!(called);
        // full 的错误原样返回，不是 barrier 的。
        let err = persist(&file, unsupported, |_| {
            Err(io::Error::from(io::ErrorKind::StorageFull))
        })
        .unwrap_err();
        assert_eq!(err.kind(), io::ErrorKind::StorageFull);
    }

    #[cfg(target_os = "macos")]
    #[test]
    fn barrier_fsync_works_on_a_temp_file() {
        let tmp = tempfile::tempdir().unwrap();
        let mut file = File::create(tmp.path().join("x")).unwrap();
        file.write_all(b"x").unwrap();
        barrier_fsync(&file).unwrap();
    }
}
