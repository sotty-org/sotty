//! Sotty 自己写的窗口状态（不是配置）：`$XDG_STATE_HOME/sotty/state.toml`，没设（或者不是绝对
//! 路径）时 `~/.local/state/sotty/state.toml`。macOS 也一样，和配置走 XDG 的做法一致。现在有
//! 侧栏的宽度和是否折叠，侧栏的分组方式（`[tabs] group_by`），以及共享给 iPhone 时"上次在不在
//! 共享、用哪个网络"（`[remote]`，Debug 构建是 `[remote_debug]`，见 [`RemotePrefs`]）。
//!
//! 配置里的 `[window] sidebar_width` 只是默认值：配置的宽度确实改了才以配置为准，否则用状态
//! 文件里的。运行中改的由 [`reloaded_sidebar`] 判断，同时覆盖状态文件；关着 Sotty 时改的，靠
//! 文件里记下的写入时配置的宽度（`config_width`）判断（[`initial_sidebar`]）。折叠只存在这里。
//!
//! 读不了、解析不了、值不对，都回退到配置，只记 debug 日志，不报配置问题：这不是用户写的文件。
//! 写失败只记 warn，由调用方处理。
//!
//! 状态目录（和它的每一级上级）别人能改时不读也不写（[`check_dir`]），每个进程只记一次 warn。

use std::fs;
use std::io::{self, Read, Write};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};

use log::{debug, warn};

use crate::chrome::SidebarState;
use crate::groups::GroupBy;

/// 文件第一行。
pub const HEADER: &str =
    "# Written by Sotty. Not a config file; delete it to fall back to config.toml.\n";

/// 比这大的就不读了：正常的文件不到 100 字节。
const MAX_BYTES: u64 = 64 * 1024;

#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct State {
    /// 没有时用配置的 `sidebar_width`。
    pub sidebar_width: Option<f32>,
    pub sidebar_collapsed: bool,
    /// 写入时配置里的 `sidebar_width`。启动时配置和它不同，说明用户关着 Sotty 改了配置，以配置
    /// 为准。
    pub config_width: Option<f32>,
    /// 侧栏的分组方式。没有这一项（老文件）、值认不出来时是 None，按不分组算。
    pub group_by: Option<GroupBy>,
    /// `[remote]`：钥匙串存配对的构建（Release）的共享状态。
    pub remote: Option<RemotePrefs>,
    /// `[remote_debug]`：文件存配对的构建（Debug）的，和 Release 分开，免得互相恢复。
    pub remote_debug: Option<RemotePrefs>,
}

/// 共享给 iPhone 的非机密状态（`docs/design/remote-qr-pairing.md` §6）。在面板上开始、切网络、
/// Stop 时写，不在退出时写。
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct RemotePrefs {
    /// 在共享：下次启动自动监听。
    pub sharing: bool,
    /// 上次选的网络。认不出来时是 None。
    pub network: Option<RemoteNetwork>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum RemoteNetwork {
    Lan,
    Tailscale,
}

impl RemoteNetwork {
    pub fn name(self) -> &'static str {
        match self {
            RemoteNetwork::Lan => "lan",
            RemoteNetwork::Tailscale => "tailscale",
        }
    }

    pub fn from_name(name: &str) -> Option<Self> {
        match name {
            "lan" => Some(RemoteNetwork::Lan),
            "tailscale" => Some(RemoteNetwork::Tailscale),
            _ => None,
        }
    }
}

/// 共享状态记在哪张表里。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum RemoteTable {
    Remote,
    RemoteDebug,
}

impl RemoteTable {
    fn key(self) -> &'static str {
        match self {
            RemoteTable::Remote => "remote",
            RemoteTable::RemoteDebug => "remote_debug",
        }
    }

    pub fn get(self, state: &State) -> Option<RemotePrefs> {
        match self {
            RemoteTable::Remote => state.remote,
            RemoteTable::RemoteDebug => state.remote_debug,
        }
    }

    pub fn set(self, state: &mut State, prefs: RemotePrefs) {
        match self {
            RemoteTable::Remote => state.remote = Some(prefs),
            RemoteTable::RemoteDebug => state.remote_debug = Some(prefs),
        }
    }
}

impl State {
    /// 要写进文件的状态：现在的侧栏、现在配置里的宽度和分组方式。
    pub fn new(sidebar: SidebarState, config_width: f32, group_by: GroupBy) -> Self {
        State {
            sidebar_width: Some(sidebar.width),
            sidebar_collapsed: sidebar.collapsed,
            config_width: Some(config_width),
            group_by: Some(group_by),
            remote: None,
            remote_debug: None,
        }
    }

    /// 换掉侧栏的那几项（宽度、折叠、配置的宽度、分组），别的表照旧。
    pub fn with_sidebar(self, sidebar: SidebarState, config_width: f32, group_by: GroupBy) -> Self {
        State {
            remote: self.remote,
            remote_debug: self.remote_debug,
            ..State::new(sidebar, config_width, group_by)
        }
    }
}

/// `$XDG_STATE_HOME/sotty/state.toml`，没设（或者不是绝对路径）时 `~/.local/state/sotty/state.toml`。
pub fn default_path() -> Option<PathBuf> {
    path_from(std::env::var_os("XDG_STATE_HOME"), std::env::var_os("HOME"))
}

/// XDG 规范：XDG_STATE_HOME 是相对路径时要忽略。
fn path_from(
    xdg_state_home: Option<std::ffi::OsString>,
    home: Option<std::ffi::OsString>,
) -> Option<PathBuf> {
    let base = xdg_state_home
        .map(PathBuf::from)
        .filter(|dir| dir.is_absolute())
        .or_else(|| home.map(|home| PathBuf::from(home).join(".local/state")))?;
    Some(base.join("sotty/state.toml"))
}

/// `path` 里存的分组方式；没有文件、没写过或者 `path` 是 None 时不分组。
pub fn saved_group_by(path: Option<&Path>) -> GroupBy {
    path.and_then(|path| load(path).group_by)
        .unwrap_or_default()
}

/// 读 `path`。不存在、不是普通文件、太大、读不了，都当作空的。目录或文件别人能改时也当作空的，
/// 记一次 warn（[`check_dir`]）。
pub fn load(path: &Path) -> State {
    match read_text(path) {
        Ok(Some(text)) => parse(&text),
        Ok(None) => State::default(),
        Err(err) if is_untrusted(&err) => {
            warn_untrusted(&err);
            State::default()
        }
        Err(err) => {
            debug!("ignoring state file {}: {err}", path.display());
            State::default()
        }
    }
}

/// 读 `path` 的文字：不存在时 None。目录或文件别人能改、不是普通文件、超过 64 KiB 时是错误，
/// 别人能改时 [`is_untrusted`] 为真（warn 由调用方决定记不记）。
pub(crate) fn read_text(path: &Path) -> io::Result<Option<String>> {
    let not_found = |err: io::Error| match err.kind() {
        io::ErrorKind::NotFound => Ok(None),
        _ => Err(err),
    };
    let dir = path
        .parent()
        .ok_or_else(|| io::Error::other("state file has no parent directory"))?;
    if let Err(err) = check_dir(dir) {
        return not_found(err);
    }
    let mut file = match open_for_reading(path) {
        Ok(file) => file,
        Err(err) => return not_found(err),
    };
    // 看打开的这个句柄，不再按路径查一次：查完到打开之间文件可能被换掉。
    let meta = file.metadata()?;
    if !meta.is_file() {
        return Err(io::Error::other("not a regular file"));
    }
    #[cfg(unix)]
    {
        use std::os::unix::fs::MetadataExt;
        if let Some(why) = file_problem(meta.uid(), meta.mode(), euid()) {
            return Err(untrusted(path, why));
        }
    }
    if meta.len() > MAX_BYTES {
        return Err(io::Error::other("file is too large"));
    }
    let mut text = String::new();
    (&mut file).take(MAX_BYTES).read_to_string(&mut text)?;
    Ok(Some(text))
}

/// 用 O_NONBLOCK 打开：路径是 FIFO 时阻塞的 open 会一直等到有人来写。普通文件不受这个标志影响。
#[cfg(unix)]
fn open_for_reading(path: &Path) -> io::Result<fs::File> {
    use std::os::unix::fs::OpenOptionsExt;
    fs::OpenOptions::new()
        .read(true)
        .custom_flags(libc::O_NONBLOCK)
        .open(path)
}

#[cfg(not(unix))]
fn open_for_reading(path: &Path) -> io::Result<fs::File> {
    fs::File::open(path)
}

/// 解析文件内容。认不出来的键忽略，类型不对或不是有限数的值当作没有。
pub fn parse(text: &str) -> State {
    let table: toml::Table = match toml::from_str(text) {
        Ok(table) => table,
        Err(err) => {
            debug!("ignoring state file: {err}");
            return State::default();
        }
    };
    let group_by = table
        .get("tabs")
        .and_then(toml::Value::as_table)
        .and_then(|tabs| tabs.get("group_by"))
        .and_then(toml::Value::as_str)
        .and_then(GroupBy::from_name);
    let remote = |key: &str| {
        let t = table.get(key).and_then(toml::Value::as_table)?;
        Some(RemotePrefs {
            sharing: t
                .get("sharing")
                .and_then(toml::Value::as_bool)
                .unwrap_or(false),
            network: t
                .get("network")
                .and_then(toml::Value::as_str)
                .and_then(RemoteNetwork::from_name),
        })
    };
    let (remote, remote_debug) = (remote("remote"), remote("remote_debug"));
    let Some(sidebar) = table.get("sidebar").and_then(toml::Value::as_table) else {
        return State {
            group_by,
            remote,
            remote_debug,
            ..State::default()
        };
    };
    let number = |key: &str| {
        match sidebar.get(key) {
            Some(toml::Value::Integer(n)) => Some(*n as f32),
            Some(toml::Value::Float(f)) => Some(*f as f32),
            _ => None,
        }
        .filter(|w| w.is_finite())
    };
    State {
        sidebar_width: number("width"),
        sidebar_collapsed: sidebar
            .get("collapsed")
            .and_then(toml::Value::as_bool)
            .unwrap_or(false),
        config_width: number("config_width"),
        group_by,
        remote,
        remote_debug,
    }
}

/// 文件内容。宽度按整数写（拖动出来的宽度有小数，四舍五入到 pt 就够了）；配置的宽度按原值写
/// （f32 的 Display 是能读回同一个值的最短写法），启动时要和配置严格比较。
pub fn render(state: &State) -> String {
    let mut out = format!("{HEADER}[sidebar]\n");
    if let Some(width) = state.sidebar_width.filter(|w| w.is_finite()) {
        out.push_str(&format!("width = {}\n", width.round() as i64));
    }
    out.push_str(&format!("collapsed = {}\n", state.sidebar_collapsed));
    if let Some(width) = state.config_width.filter(|w| w.is_finite()) {
        out.push_str(&format!("config_width = {width}\n"));
    }
    if let Some(by) = state.group_by {
        out.push_str(&format!("[tabs]\ngroup_by = \"{}\"\n", by.name()));
    }
    for table in [RemoteTable::Remote, RemoteTable::RemoteDebug] {
        if let Some(prefs) = table.get(state) {
            out.push_str(&format!("[{}]\nsharing = {}\n", table.key(), prefs.sharing));
            if let Some(network) = prefs.network {
                out.push_str(&format!("network = \"{}\"\n", network.name()));
            }
        }
    }
    out
}

/// 写 `path`：目录不存在就建（0700），写进同目录的临时文件（0600）再 rename，读的人要么看到
/// 旧的，要么看到完整的新的。不 fsync：断电丢了这一次也只是回到配置的宽度。
///
/// 目录别人能改时不写，也不建目录，返回的错误 [`is_untrusted`] 为真，warn 已经在这里记过（每个
/// 进程一次），调用方不用再记。先查已经存在的那一段，过了才建缺的目录（不在别人能改的地方建、
/// 不顺着别人放的链接到别处去建），建完再把整条路径查一遍。
pub fn save(path: &Path, state: &State) -> io::Result<()> {
    save_text(path, render(state).as_bytes())
}

/// 同 [`save`]，写的是给定的字节（文件 0600）。
pub(crate) fn save_text(path: &Path, bytes: &[u8]) -> io::Result<()> {
    let dir = path
        .parent()
        .ok_or_else(|| io::Error::other("state file has no parent directory"))?;
    let checked = check_existing(dir)
        .and_then(|()| create_dir(dir))
        .and_then(|()| check_dir(dir));
    if let Err(err) = checked {
        if is_untrusted(&err) {
            warn_untrusted(&err);
        }
        return Err(err);
    }
    let tmp = temp_path(path, std::process::id())?;
    // 上次崩溃留下的、或者别人放的（可能是指向别处的符号链接）先删掉，再新建：不顺着链接写穿。
    match fs::remove_file(&tmp) {
        Err(err) if err.kind() != io::ErrorKind::NotFound => return Err(err),
        _ => {}
    }
    let result = write_new(&tmp, bytes).and_then(|()| fs::rename(&tmp, path));
    if result.is_err() {
        let _ = fs::remove_file(&tmp);
    }
    result
}

#[cfg(unix)]
fn create_dir(dir: &Path) -> io::Result<()> {
    use std::os::unix::fs::DirBuilderExt;
    fs::DirBuilder::new()
        .recursive(true)
        .mode(0o700)
        .create(dir)
}

#[cfg(not(unix))]
fn create_dir(dir: &Path) -> io::Result<()> {
    fs::create_dir_all(dir)
}

/// 临时文件：同目录下 `.<名字>.<pid>.tmp`。带 pid，同时开着的两个 Sotty 不会写同一个临时文件。
fn temp_path(path: &Path, pid: u32) -> io::Result<PathBuf> {
    let dir = path
        .parent()
        .ok_or_else(|| io::Error::other("state file has no parent directory"))?;
    let name = path
        .file_name()
        .ok_or_else(|| io::Error::other("state file has no name"))?;
    let mut tmp_name = std::ffi::OsString::from(".");
    tmp_name.push(name);
    tmp_name.push(format!(".{pid}.tmp"));
    Ok(dir.join(tmp_name))
}

/// 新建文件写进去：已经存在（包括符号链接）就失败，不打开别人的文件。调用方刚删过这个路径，
/// 防的是删和建之间又被放了一个链接：`create_new`（O_CREAT | O_EXCL）挡住硬链接和符号链接，
/// 去掉它就会打开别人的文件写进去。O_NOFOLLOW 在有 O_EXCL 时是多余的（POSIX：O_EXCL 遇到
/// 符号链接一律失败），留着作双保险。两者都只在那段竞争窗口里起作用，测试造不出来。
/// 它们只管路径的最后一段：中间的目录换成了链接挡不住。这要靠目录本身别人改不了，由
/// [`check_dir`] 保证。
fn write_new(path: &Path, bytes: &[u8]) -> io::Result<()> {
    let mut options = fs::OpenOptions::new();
    options.write(true).create_new(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        options.mode(0o600).custom_flags(libc::O_NOFOLLOW);
    }
    let mut file = options.open(path)?;
    file.write_all(bytes)
}

/// 别人能改状态目录（或它的上级、途中的软链接）、或者状态文件不是自己的。只在 unix 上构造。
#[derive(Debug)]
#[cfg_attr(not(unix), allow(dead_code))]
struct Untrusted {
    path: PathBuf,
    why: &'static str,
}

impl std::fmt::Display for Untrusted {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "{} {}", self.path.display(), self.why)
    }
}

impl std::error::Error for Untrusted {}

#[cfg(unix)]
fn untrusted(path: &Path, why: &'static str) -> io::Error {
    io::Error::new(
        io::ErrorKind::PermissionDenied,
        Untrusted {
            path: path.to_owned(),
            why,
        },
    )
}

/// 错误是不是因为别人能改状态目录或文件（[`check_dir`]）。
pub fn is_untrusted(err: &io::Error) -> bool {
    err.get_ref().is_some_and(|e| e.is::<Untrusted>())
}

/// 每个进程只记一次：每次切换侧栏都会写，同样的问题不用一直报。
fn warn_untrusted(err: &io::Error) {
    static WARNED: AtomicBool = AtomicBool::new(false);
    if !WARNED.swap(true, Ordering::Relaxed) {
        warn!("not using the state file: {err}");
    }
}

#[cfg(unix)]
fn euid() -> u32 {
    // SAFETY: geteuid 没有前置条件，总是成功。
    unsafe { libc::geteuid() }
}

/// 一个路径里最多跟几次软链接，多了当作循环（和 Linux 的 MAXSYMLINKS 一样是 40）。
#[cfg(unix)]
const MAX_LINKS: u32 = 40;

#[cfg(unix)]
const STICKY: u32 = 0o1000;
#[cfg(unix)]
const WRITABLE_BY_OTHERS: u32 = 0o022;

/// 状态目录的上级：属主是自己或 root，组和其他人不能写；带 sticky 位的公共目录（`/tmp`）可以，
/// 别人在里面改不了不属于他的条目。返回不可信的原因，可信时为 None。
#[cfg(unix)]
fn ancestor_problem(uid: u32, mode: u32, me: u32) -> Option<&'static str> {
    if uid != me && uid != 0 {
        Some("is owned by another user")
    } else if mode & WRITABLE_BY_OTHERS != 0 && mode & STICKY == 0 {
        Some("can be written by other users")
    } else {
        None
    }
}

/// 状态目录本身：只能是自己的，组和其他人不能写，sticky 也不行。
#[cfg(unix)]
fn leaf_problem(uid: u32, mode: u32, me: u32) -> Option<&'static str> {
    if uid != me {
        Some("is not owned by you")
    } else if mode & WRITABLE_BY_OTHERS != 0 {
        Some("can be written by other users")
    } else if mode & STICKY != 0 {
        Some("has the sticky bit set")
    } else {
        None
    }
}

/// 途中的软链接：属主是自己或 root。它所在的目录已经查过了；sticky 目录里别人能放自己的链接。
#[cfg(unix)]
fn link_problem(uid: u32, me: u32) -> Option<&'static str> {
    (uid != me && uid != 0).then_some("is a symbolic link owned by another user")
}

/// 读到的状态文件：是自己的，组和其他人不能写（和目录一样）。
#[cfg(unix)]
fn file_problem(uid: u32, mode: u32, me: u32) -> Option<&'static str> {
    if uid != me {
        Some("is not owned by you")
    } else if mode & WRITABLE_BY_OTHERS != 0 {
        Some("can be written by other users")
    } else {
        None
    }
}

/// 状态目录 `dir` 只有自己（和 root）能改：沿着给出的路径从 `/` 逐级 lstat，每一级上级都要
/// 过 [`ancestor_problem`]，最后一级过 [`leaf_problem`]。遇到软链接时链接本身要过
/// [`link_problem`]，再对它指向的那一串同样逐级查（相对路径按链接所在的目录算）。
///
/// 不先 canonicalize：那样查的是链接指向的真实路径，链接本身放在别人能写的目录里时（比如
/// `/shared` 是 0777，`/shared/link` 指向用户自己的目录）全都能过，对方却随时能换掉链接
/// （sotty-f6 2026-10-22 定）。用户自己在家目录里建的链接（dotfile 工具）照样能过。
///
/// 所有上级都可信以后，别人没法在查完和打开之间换掉路径上的任何一段（root 除外）。参照
/// ssh 对 `~/.ssh/config` 和 sshd 的 StrictModes：组可写的家目录也不放过。已经存在的目录
/// 不改权限（XDG Base Directory："If the destination directory exists already the
/// permissions should not be changed"）。
#[cfg(unix)]
fn check_dir(dir: &Path) -> io::Result<()> {
    walk(dir, false)
}

/// 同 [`check_dir`]，但只查已经存在的那一段：走到第一个不存在的路径段就停，算过（[`save`]
/// 建目录之前用）。整条路径都在时和 [`check_dir`] 一样。
#[cfg(unix)]
fn check_existing(dir: &Path) -> io::Result<()> {
    walk(dir, true)
}

#[cfg(unix)]
fn walk(dir: &Path, stop_at_missing: bool) -> io::Result<()> {
    use std::ffi::OsString;
    use std::os::unix::fs::MetadataExt;
    use std::path::Component;

    if !dir.is_absolute() {
        return Err(untrusted(dir, "is not an absolute path"));
    }
    let me = euid();
    let trust =
        |path: &Path, meta: &fs::Metadata, problem: fn(u32, u32, u32) -> Option<&'static str>| {
            if !meta.is_dir() {
                return Err(io::Error::other(format!(
                    "{} is not a directory",
                    path.display()
                )));
            }
            match problem(meta.uid(), meta.mode(), me) {
                Some(why) => Err(untrusted(path, why)),
                None => Ok(()),
            }
        };
    // `real` 里没有软链接、每一级都查过。`..` 由系统解析也是真实的上级，这里直接退一级只是让
    // 日志里的路径干净。
    let mut real = PathBuf::from("/");
    trust(&real, &fs::symlink_metadata(&real)?, ancestor_problem)?;
    // 还没走的路径段，栈顶是下一段。
    let mut pending: Vec<OsString> = Vec::new();
    let push = |pending: &mut Vec<OsString>, path: &Path| {
        let names = path.components().filter_map(|c| match c {
            Component::Normal(name) => Some(name.to_owned()),
            Component::ParentDir => Some(OsString::from("..")),
            Component::RootDir | Component::CurDir | Component::Prefix(_) => None,
        });
        let at = pending.len();
        pending.extend(names);
        pending[at..].reverse();
    };
    push(&mut pending, dir);
    let mut links = 0;
    while let Some(name) = pending.pop() {
        if name == ".." {
            real.pop();
            continue;
        }
        let next = real.join(&name);
        let meta = match fs::symlink_metadata(&next) {
            Err(err) if stop_at_missing && err.kind() == io::ErrorKind::NotFound => return Ok(()),
            meta => meta?,
        };
        if meta.file_type().is_symlink() {
            links += 1;
            if links > MAX_LINKS {
                return Err(io::Error::other(format!(
                    "{} has too many symbolic links",
                    dir.display()
                )));
            }
            if let Some(why) = link_problem(meta.uid(), me) {
                return Err(untrusted(&next, why));
            }
            let target = fs::read_link(&next)?;
            if target.is_absolute() {
                real = PathBuf::from("/");
            }
            push(&mut pending, &target);
            continue;
        }
        trust(&next, &meta, ancestor_problem)?;
        real = next;
    }
    // 最后一级要求更严；路径以 `..` 结尾时它也是上面查过的某一级，这里再按最后一级查。
    trust(&real, &fs::symlink_metadata(&real)?, leaf_problem)
}

#[cfg(not(unix))]
fn check_dir(_dir: &Path) -> io::Result<()> {
    Ok(())
}

#[cfg(not(unix))]
fn check_existing(_dir: &Path) -> io::Result<()> {
    Ok(())
}

/// 启动时的侧栏：状态文件里有宽度、并且写它时配置的宽度和现在的一样，就用文件里的；否则（没有
/// 文件、或者用户关着 Sotty 改了配置的宽度）用配置的。折叠总是用文件里的。宽度夹到范围里。
pub fn initial_sidebar(state: &State, config_width: f32) -> SidebarState {
    let width = match state.sidebar_width {
        Some(width) if state.config_width == Some(config_width) => width,
        _ => config_width,
    };
    SidebarState::new(width, state.sidebar_collapsed)
}

/// 热重载以后：配置里的宽度确实变了，就以配置为准（折叠不动），返回新的状态，调用方把它写进
/// 状态文件；没变返回 None，拖出来的宽度保留。
pub fn reloaded_sidebar(
    current: SidebarState,
    old_config: f32,
    new_config: f32,
) -> Option<SidebarState> {
    (old_config != new_config).then(|| SidebarState::new(new_config, current.collapsed))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::chrome::{DEFAULT_SIDEBAR, MAX_SIDEBAR, MIN_SIDEBAR};

    #[test]
    fn path_follows_xdg_state_home() {
        assert_eq!(
            path_from(Some("/x/state".into()), Some("/home/u".into())),
            Some(PathBuf::from("/x/state/sotty/state.toml"))
        );
        // 相对路径按规范忽略
        assert_eq!(
            path_from(Some("rel".into()), Some("/home/u".into())),
            Some(PathBuf::from("/home/u/.local/state/sotty/state.toml"))
        );
        assert_eq!(
            path_from(None, Some("/home/u".into())),
            Some(PathBuf::from("/home/u/.local/state/sotty/state.toml"))
        );
        assert_eq!(path_from(None, None), None);
    }

    #[test]
    fn render_and_parse_round_trip() {
        let state = State::new(SidebarState::new(240.4, true), 220.5, GroupBy::Status);
        let text = render(&state);
        assert_eq!(
            text,
            format!(
                "{HEADER}[sidebar]\nwidth = 240\ncollapsed = true\nconfig_width = 220.5\n\
                 [tabs]\ngroup_by = \"status\"\n"
            )
        );
        assert_eq!(
            parse(&text),
            State {
                sidebar_width: Some(240.0),
                sidebar_collapsed: true,
                config_width: Some(220.5),
                group_by: Some(GroupBy::Status),
                ..State::default()
            }
        );
        // 配置的宽度原样读回来，启动时才能严格比较
        for w in [220.0, 233.3, 160.0001, 399.99] {
            let text = render(&State::new(
                SidebarState::new(300.0, false),
                w,
                GroupBy::None,
            ));
            assert_eq!(parse(&text).config_width, Some(w), "{text}");
        }
        // 没有宽度时不写这一行
        assert_eq!(
            render(&State::default()),
            format!("{HEADER}[sidebar]\ncollapsed = false\n")
        );
        assert_eq!(parse(&render(&State::default())), State::default());
        // 手写成小数也认
        assert_eq!(
            parse("[sidebar]\nwidth = 250.5\n").sidebar_width,
            Some(250.5)
        );
    }

    #[test]
    fn remote_prefs_round_trip_in_their_own_tables() {
        let lan = RemotePrefs {
            sharing: true,
            network: Some(RemoteNetwork::Lan),
        };
        let stopped = RemotePrefs {
            sharing: false,
            network: Some(RemoteNetwork::Tailscale),
        };
        let mut state = State::new(SidebarState::new(240.0, false), 220.0, GroupBy::None);
        RemoteTable::Remote.set(&mut state, lan);
        RemoteTable::RemoteDebug.set(&mut state, stopped);
        let text = render(&state);
        assert!(
            text.ends_with(
                "[remote]\nsharing = true\nnetwork = \"lan\"\n\
                 [remote_debug]\nsharing = false\nnetwork = \"tailscale\"\n"
            ),
            "{text}"
        );
        let back = parse(&text);
        assert_eq!(back, state);
        assert_eq!(RemoteTable::Remote.get(&back), Some(lan));
        assert_eq!(RemoteTable::RemoteDebug.get(&back), Some(stopped));
        // 侧栏换了，两张表照旧。
        let moved = back.with_sidebar(SidebarState::new(300.0, true), 220.0, GroupBy::Status);
        assert_eq!(
            (moved.remote, moved.remote_debug),
            (Some(lan), Some(stopped))
        );
        assert_eq!(moved.sidebar_width, Some(300.0));
        // 认不出的网络、类型不对的值。
        let odd = parse("[remote]\nsharing = \"yes\"\nnetwork = \"wifi\"\n");
        assert_eq!(odd.remote, Some(RemotePrefs::default()));
        assert_eq!(parse("[sidebar]\n").remote, None);
    }

    #[test]
    fn bad_values_are_ignored() {
        for text in [
            "",
            "not toml [",
            "sidebar = 3",
            "[sidebar]\nwidth = \"wide\"\ncollapsed = \"yes\"\n",
            "[sidebar]\nwidth = nan\n",
            "[sidebar]\nwidth = inf\n",
            "[other]\nwidth = 300\n",
        ] {
            assert_eq!(parse(text), State::default(), "{text:?}");
        }
        // 认不出来的键不影响认得出来的
        let s = parse("[sidebar]\nwidth = 300\nfuture = 1\n[later]\nx = 2\n");
        assert_eq!(s.sidebar_width, Some(300.0));
        // 超出范围的宽度在用的时候夹（见 initial_sidebar）
        assert_eq!(parse("[sidebar]\nwidth = -5\n").sidebar_width, Some(-5.0));
    }

    /// 分组方式：每种都读得回来；老文件没有这一项、值认不出来、类型不对都是 None（不分组），
    /// 不影响侧栏那几项；只有这一项也认。
    #[test]
    fn group_by_is_optional() {
        for by in [GroupBy::None, GroupBy::Status, GroupBy::Folder] {
            let text = render(&State::new(SidebarState::new(300.0, false), 220.0, by));
            assert_eq!(parse(&text).group_by, Some(by), "{text}");
        }
        let old = "[sidebar]\nwidth = 300\ncollapsed = true\n";
        assert_eq!(parse(old).group_by, None);
        for bad in ["\"Status\"", "\"project\"", "3", "true", "[\"status\"]"] {
            let text = format!("{old}[tabs]\ngroup_by = {bad}\n");
            let state = parse(&text);
            assert_eq!(state.group_by, None, "{text}");
            assert_eq!(state.sidebar_width, Some(300.0), "{text}");
            assert!(state.sidebar_collapsed, "{text}");
        }
        assert_eq!(parse("tabs = 3\n").group_by, None);
        let only = parse("[tabs]\ngroup_by = \"folder\"\n");
        assert_eq!(only.group_by, Some(GroupBy::Folder));
        assert_eq!(only.sidebar_width, None);
    }

    /// 菜单上叫 By Project，存下的值照旧是 "folder"：老的状态文件读进来还是按项目分组，写回去
    /// 也不变，降级回老版本照样认得。
    #[test]
    fn grouping_by_project_keeps_its_saved_name() {
        let old = parse("[tabs]\ngroup_by = \"folder\"\n");
        assert_eq!(old.group_by, Some(GroupBy::Folder));
        let text = render(&State::new(
            SidebarState::new(300.0, false),
            220.0,
            GroupBy::Folder,
        ));
        assert!(text.contains("group_by = \"folder\""), "{text}");
        assert_eq!(parse("[tabs]\ngroup_by = \"project\"\n").group_by, None);
    }

    #[test]
    fn load_tolerates_missing_odd_and_huge_files() {
        let dir = tempfile::tempdir().unwrap();
        assert_eq!(load(&dir.path().join("none.toml")), State::default());
        // 目录
        assert_eq!(load(dir.path()), State::default());
        // 太大
        let big = dir.path().join("big.toml");
        let mut text = "[sidebar]\nwidth = 300\n".to_owned();
        text.push_str(&"# padding\n".repeat(10_000));
        fs::write(&big, text).unwrap();
        assert_eq!(load(&big), State::default());
        // 不是 UTF-8
        let bin = dir.path().join("bin.toml");
        fs::write(&bin, [0xff, 0xfe, 0x00]).unwrap();
        assert_eq!(load(&bin), State::default());
    }

    #[cfg(unix)]
    #[test]
    fn save_creates_private_files_and_replaces_atomically() {
        use std::os::unix::fs::PermissionsExt;

        let root = tempfile::tempdir().unwrap();
        let path = root.path().join("state/sotty/state.toml");
        let mode = |p: &Path| fs::metadata(p).unwrap().permissions().mode() & 0o777;
        let first = State::new(SidebarState::new(260.0, false), 220.0, GroupBy::None);
        save(&path, &first).unwrap();
        assert_eq!(load(&path), first);
        assert_eq!(mode(&path), 0o600);
        // 新建的目录（包括上一层）都是 0700
        assert_eq!(mode(path.parent().unwrap()), 0o700);
        assert_eq!(mode(&root.path().join("state")), 0o700);
        // 覆盖：内容换掉，没有临时文件留下
        let second = State::new(SidebarState::new(180.0, true), 220.0, GroupBy::None);
        save(&path, &second).unwrap();
        assert_eq!(load(&path), second);
        let names: Vec<_> = fs::read_dir(path.parent().unwrap())
            .unwrap()
            .map(|e| e.unwrap().file_name())
            .collect();
        assert_eq!(names, ["state.toml"]);
        // 已经存在的目录不改权限
        let open = root.path().join("open");
        fs::create_dir(&open).unwrap();
        fs::set_permissions(&open, fs::Permissions::from_mode(0o755)).unwrap();
        save(&open.join("state.toml"), &first).unwrap();
        assert_eq!(mode(&open), 0o755);
        // 写不了（上一层是个文件）：报错，什么也不留
        let blocker = root.path().join("file");
        fs::write(&blocker, "x").unwrap();
        assert!(save(&blocker.join("state.toml"), &first).is_err());
        assert_eq!(fs::read(&blocker).unwrap(), b"x");
    }

    /// 符号链接（指向用户的别的文件）：放在临时文件的位置上，或者就是状态文件本身，都不顺着它
    /// 写到被指向的文件里。
    #[cfg(unix)]
    #[test]
    fn save_never_writes_through_a_symlink() {
        let root = tempfile::tempdir().unwrap();
        let victim = root.path().join("victim");
        fs::write(&victim, "keep").unwrap();
        let path = root.path().join("sotty/state.toml");
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        let tmp = temp_path(&path, std::process::id()).unwrap();
        std::os::unix::fs::symlink(&victim, &tmp).unwrap();
        let state = State::new(SidebarState::new(300.0, true), 220.0, GroupBy::None);
        save(&path, &state).unwrap();
        assert_eq!(fs::read_to_string(&victim).unwrap(), "keep");
        assert_eq!(load(&path), state);
        assert!(fs::symlink_metadata(&tmp).is_err(), "no temp file left");
        // 状态文件本身是链接：rename 换掉的是链接，被指向的文件不动
        fs::remove_file(&path).unwrap();
        std::os::unix::fs::symlink(&victim, &path).unwrap();
        save(&path, &state).unwrap();
        assert_eq!(fs::read_to_string(&victim).unwrap(), "keep");
        assert!(fs::symlink_metadata(&path).unwrap().is_file());
    }

    /// 另一个同时开着的 Sotty 正在写它自己的临时文件：不碰它。
    #[test]
    fn save_leaves_another_processes_temp_file_alone() {
        let root = tempfile::tempdir().unwrap();
        let path = root.path().join("state.toml");
        let other = temp_path(&path, std::process::id().wrapping_add(1)).unwrap();
        assert_ne!(other, temp_path(&path, std::process::id()).unwrap());
        fs::write(&other, "other").unwrap();
        save(
            &path,
            &State::new(SidebarState::new(300.0, false), 220.0, GroupBy::None),
        )
        .unwrap();
        assert_eq!(fs::read_to_string(&other).unwrap(), "other");
    }

    /// FIFO：打开时不等写的人（不挂住启动），里面就算有内容也不读。
    #[cfg(unix)]
    #[test]
    fn load_skips_a_fifo_without_blocking() {
        use std::io::Write;
        use std::os::unix::ffi::OsStrExt;
        use std::os::unix::fs::OpenOptionsExt;

        let root = tempfile::tempdir().unwrap();
        let fifo = root.path().join("state.toml");
        let c = std::ffi::CString::new(fifo.as_os_str().as_bytes()).unwrap();
        // SAFETY: c 是以 NUL 结尾的路径。
        assert_eq!(unsafe { libc::mkfifo(c.as_ptr(), 0o600) }, 0);
        // 阻塞的 open 会一直等：放进有期限的线程里，挂住就算失败。
        let path = fifo.clone();
        let first = crate::test_util::with_deadline(
            "load_skips_a_fifo",
            std::time::Duration::from_secs(10),
            move || load(&path),
        );
        assert_eq!(first, State::default());
        // FIFO 里有一份正常的内容，写的人已经关了（读到内容后是 EOF，不是 EAGAIN）：照样当作空的。
        // 先开一个读端撑着管道，写端关了以后内容不丢。
        let open = |write: bool| {
            fs::OpenOptions::new()
                .read(!write)
                .write(write)
                .custom_flags(libc::O_NONBLOCK)
                .open(&fifo)
                .unwrap()
        };
        let _reader = open(false);
        let mut writer = open(true);
        writer.write_all(b"[sidebar]\nwidth = 300\n").unwrap();
        drop(writer);
        assert_eq!(load(&fifo), State::default());
    }

    /// 每一级的判断和原因：上级可以是 root 的、可以是带 sticky 位的公共目录；最后一级只能是
    /// 自己的、不能带 sticky；组可写的也不行（ssh 的 StrictModes 也这样）。软链接的属主是自己
    /// 或 root；读到的文件和最后一级一样，只是不看 sticky。
    #[cfg(unix)]
    #[test]
    fn who_may_change_each_level() {
        let me = 501;
        let other = Some("is owned by another user");
        let not_mine = Some("is not owned by you");
        let writable = Some("can be written by other users");
        for (uid, mode, ancestor, leaf) in [
            (me, 0o700, None, None),
            (me, 0o755, None, None),
            (me, 0o750, None, None),
            (0, 0o755, None, not_mine),
            (0, 0o1777, None, not_mine),
            (me, 0o1777, None, writable),
            (me, 0o1700, None, Some("has the sticky bit set")),
            (me, 0o770, writable, writable),
            (me, 0o702, writable, writable),
            (me, 0o777, writable, writable),
            (0, 0o775, writable, not_mine),
            (502, 0o700, other, not_mine),
            (502, 0o1777, other, not_mine),
        ] {
            assert_eq!(ancestor_problem(uid, mode, me), ancestor, "{uid} {mode:o}");
            assert_eq!(leaf_problem(uid, mode, me), leaf, "{uid} {mode:o}");
        }
        assert_eq!(link_problem(me, me), None);
        assert_eq!(link_problem(0, me), None);
        assert_eq!(
            link_problem(502, me),
            Some("is a symbolic link owned by another user")
        );
        for (uid, mode, file) in [
            (me, 0o600, None),
            (me, 0o644, None),
            (me, 0o664, writable),
            (me, 0o606, writable),
            (0, 0o600, not_mine),
            (502, 0o600, not_mine),
        ] {
            assert_eq!(file_problem(uid, mode, me), file, "{uid} {mode:o}");
        }
    }

    /// 真实目录上逐级查：状态目录或上级别人能写时不读不写，返回的错误认得出来；带 sticky 位的
    /// 上级可以。测试拿不到 root，造不出属主是别人的目录和链接，那些在
    /// [`who_may_change_each_level`] 里测。
    #[cfg(unix)]
    #[test]
    fn untrusted_directories_are_neither_read_nor_written() {
        use std::os::unix::fs::PermissionsExt;

        let root = tempfile::tempdir().unwrap();
        let chmod = |p: &Path, mode| fs::set_permissions(p, fs::Permissions::from_mode(mode));
        let state = State::new(SidebarState::new(300.0, true), 220.0, GroupBy::None);

        let path = root.path().join("home/sotty/state.toml");
        save(&path, &state).unwrap();
        let sotty = path.parent().unwrap();
        for mode in [0o770, 0o702, 0o1777, 0o1700] {
            chmod(sotty, mode).unwrap();
            assert_eq!(load(&path), State::default(), "{mode:o}");
            let err = save(&path, &state).unwrap_err();
            assert!(is_untrusted(&err), "{mode:o} {err}");
        }
        // 原因跟在真实路径后面（macOS 的临时目录在 /var 这个链接下面）
        chmod(sotty, 0o770).unwrap();
        assert_eq!(
            save(&path, &state).unwrap_err().to_string(),
            format!(
                "{} can be written by other users",
                sotty.canonicalize().unwrap().display()
            )
        );
        chmod(sotty, 0o700).unwrap();
        assert_eq!(load(&path), state);
        // 文件本身别人能写：不读
        chmod(&path, 0o666).unwrap();
        assert_eq!(load(&path), State::default());
        chmod(&path, 0o600).unwrap();
        assert_eq!(load(&path), state);

        // 上级别人能写（不带 sticky）：不写，也不在里面建目录
        let shared = root.path().join("shared");
        fs::create_dir(&shared).unwrap();
        chmod(&shared, 0o777).unwrap();
        let path = shared.join("sotty/state.toml");
        let err = save(&path, &state).unwrap_err();
        assert!(is_untrusted(&err), "{err}");
        assert!(!path.parent().unwrap().exists());
        // 带 sticky 位（像 /tmp）：可以
        chmod(&shared, 0o1777).unwrap();
        save(&path, &state).unwrap();
        assert_eq!(load(&path), state);
        // 相对路径（HOME 不是绝对路径）不知道相对谁，不用
        let err = check_dir(Path::new("relative/sotty")).unwrap_err();
        assert!(is_untrusted(&err), "{err}");
        // 别的错误（不是权限）不算
        let missing = root.path().join("none/sotty/state.toml");
        assert_eq!(load(&missing), State::default());
        assert!(check_dir(missing.parent().unwrap()).is_err_and(|e| !is_untrusted(&e)));
    }

    /// 软链接：用户自己的链接（dotfile 工具，相对路径也行）照样能过；链接放在别人能写的目录
    /// 里、或者指向别人能写的目录，都不行；循环的链接报错，不挂住。
    #[cfg(unix)]
    #[test]
    fn symlinks_are_checked_where_they_live_and_where_they_point() {
        use std::os::unix::fs::{PermissionsExt, symlink};

        let root = tempfile::tempdir().unwrap();
        let r = root.path();
        let chmod = |p: &Path, mode| fs::set_permissions(p, fs::Permissions::from_mode(mode));
        let state = State::new(SidebarState::new(300.0, false), 220.0, GroupBy::None);

        // ~/.local -> ../dotfiles/local（相对路径，按链接所在的目录算）
        fs::create_dir_all(r.join("home")).unwrap();
        fs::create_dir_all(r.join("dotfiles/local/state")).unwrap();
        symlink("../dotfiles/local", r.join("home/.local")).unwrap();
        let path = r.join("home/.local/state/sotty/state.toml");
        save(&path, &state).unwrap();
        assert_eq!(load(&path), state);
        assert!(r.join("dotfiles/local/state/sotty/state.toml").is_file());

        // 链接指向的那一串里有别人能写的目录。日志里的路径是走到的真实路径，`..` 已经化简
        chmod(&r.join("dotfiles"), 0o777).unwrap();
        let err = save(&path, &state).unwrap_err();
        assert_eq!(
            err.to_string(),
            format!(
                "{} can be written by other users",
                r.canonicalize().unwrap().join("dotfiles").display()
            )
        );
        assert_eq!(load(&path), State::default());
        chmod(&r.join("dotfiles"), 0o700).unwrap();

        // 链接本身放在别人能写（不带 sticky）的目录里，指向的是用户自己的目录：canonicalize
        // 以后全能过，逐级走就不行
        let shared = r.join("shared");
        fs::create_dir(&shared).unwrap();
        symlink(r.join("dotfiles/local"), shared.join("link")).unwrap();
        // 还没有的目录也不顺着这样的链接到别处去建（复查时 ac9 的探针）
        let outside = r.join("outside");
        fs::create_dir(&outside).unwrap();
        symlink(&outside, shared.join("s")).unwrap();
        chmod(&shared, 0o777).unwrap();
        let err = check_dir(&shared.join("link/state/sotty")).unwrap_err();
        assert!(is_untrusted(&err), "{err}");
        let err = save(&shared.join("s/a/b/sotty/state.toml"), &state).unwrap_err();
        assert!(is_untrusted(&err), "{err}");
        assert_eq!(fs::read_dir(&outside).unwrap().count(), 0);

        // 最后一级本身是链接：查的是它指向的目录
        symlink(r.join("dotfiles/local/state/sotty"), r.join("home/sotty")).unwrap();
        check_dir(&r.join("home/sotty")).unwrap();
        chmod(&r.join("dotfiles/local/state/sotty"), 0o770).unwrap();
        assert!(check_dir(&r.join("home/sotty")).is_err_and(|e| is_untrusted(&e)));

        // 循环：报错，不挂住
        symlink("b", r.join("home/a")).unwrap();
        symlink("a", r.join("home/b")).unwrap();
        let a = r.join("home/a");
        let looped = crate::test_util::with_deadline(
            "symlink_loop",
            std::time::Duration::from_secs(10),
            move || check_dir(&a),
        );
        let err = looped.unwrap_err();
        assert!(!is_untrusted(&err), "{err}");
    }

    #[test]
    fn the_state_file_wins_over_the_config_at_startup() {
        let none = State::default();
        assert_eq!(
            initial_sidebar(&none, 300.0),
            SidebarState::new(300.0, false)
        );
        let saved = State::new(SidebarState::new(250.0, true), 300.0, GroupBy::None);
        assert_eq!(
            initial_sidebar(&saved, 300.0),
            SidebarState::new(250.0, true)
        );
        // 关着 Sotty 时改了配置的宽度：以配置为准，折叠照旧
        assert_eq!(
            initial_sidebar(&saved, 280.0),
            SidebarState::new(280.0, true)
        );
        // 不知道写入时配置是多少（手写的文件）：以配置为准
        let unknown = State {
            config_width: None,
            ..saved
        };
        assert_eq!(initial_sidebar(&unknown, 300.0).width, 300.0);
        // 文件里的宽度超出范围：夹
        let wide = State {
            sidebar_width: Some(9000.0),
            ..saved
        };
        assert_eq!(initial_sidebar(&wide, 300.0).width, MAX_SIDEBAR);
        let narrow = State {
            sidebar_width: Some(-5.0),
            ..saved
        };
        assert_eq!(initial_sidebar(&narrow, 300.0).width, MIN_SIDEBAR);
        assert_eq!(initial_sidebar(&none, f32::NAN).width, DEFAULT_SIDEBAR);
    }

    /// 配置里的宽度确实改了才以配置为准；折叠不受影响。
    #[test]
    fn a_changed_config_width_overrides_the_dragged_one() {
        let dragged = SidebarState::new(310.0, true);
        assert_eq!(reloaded_sidebar(dragged, 220.0, 220.0), None);
        assert_eq!(
            reloaded_sidebar(dragged, 220.0, 260.0),
            Some(SidebarState::new(260.0, true))
        );
        let saved = State::new(SidebarState::new(260.0, true), 220.0, GroupBy::None);
        assert_eq!(saved.sidebar_width, Some(260.0));
        assert!(saved.sidebar_collapsed);
        assert_eq!(saved.config_width, Some(220.0));
    }
}
