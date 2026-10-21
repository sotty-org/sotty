//! Kelp 自己写的窗口状态（不是配置）：`$XDG_STATE_HOME/kelp/state.toml`，没设（或者不是绝对
//! 路径）时 `~/.local/state/kelp/state.toml`。macOS 也一样，和配置走 XDG 的做法一致。现在只有
//! 侧栏的宽度和是否折叠。
//!
//! 配置里的 `[window] sidebar_width` 只是默认值：配置的宽度确实改了才以配置为准，否则用状态
//! 文件里的。运行中改的由 [`reloaded_sidebar`] 判断，同时覆盖状态文件；关着 Kelp 时改的，靠
//! 文件里记下的写入时配置的宽度（`config_width`）判断（[`initial_sidebar`]）。折叠只存在这里。
//!
//! 读不了、解析不了、值不对，都回退到配置，只记 debug 日志，不报配置问题：这不是用户写的文件。
//! 写失败只记 warn，由调用方处理。

use std::fs;
use std::io::{self, Read, Write};
use std::path::{Path, PathBuf};

use log::debug;

use crate::chrome::SidebarState;

/// 文件第一行。
pub const HEADER: &str =
    "# Written by Kelp. Not a config file; delete it to fall back to config.toml.\n";

/// 比这大的就不读了：正常的文件不到 100 字节。
const MAX_BYTES: u64 = 64 * 1024;

#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct State {
    /// 没有时用配置的 `sidebar_width`。
    pub sidebar_width: Option<f32>,
    pub sidebar_collapsed: bool,
    /// 写入时配置里的 `sidebar_width`。启动时配置和它不同，说明用户关着 Kelp 改了配置，以配置
    /// 为准。
    pub config_width: Option<f32>,
}

impl State {
    /// 要写进文件的状态：现在的侧栏，和现在配置里的宽度。
    pub fn new(sidebar: SidebarState, config_width: f32) -> Self {
        State {
            sidebar_width: Some(sidebar.width),
            sidebar_collapsed: sidebar.collapsed,
            config_width: Some(config_width),
        }
    }
}

/// `$XDG_STATE_HOME/kelp/state.toml`，没设（或者不是绝对路径）时 `~/.local/state/kelp/state.toml`。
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
    Some(base.join("kelp/state.toml"))
}

/// 读 `path`。不存在、不是普通文件、太大、读不了，都当作空的。
pub fn load(path: &Path) -> State {
    match read(path) {
        Ok(Some(text)) => parse(&text),
        Ok(None) => State::default(),
        Err(err) => {
            debug!("ignoring state file {}: {err}", path.display());
            State::default()
        }
    }
}

fn read(path: &Path) -> io::Result<Option<String>> {
    let mut file = match open_for_reading(path) {
        Ok(file) => file,
        Err(err) if err.kind() == io::ErrorKind::NotFound => return Ok(None),
        Err(err) => return Err(err),
    };
    // 看打开的这个句柄，不再按路径查一次：查完到打开之间文件可能被换掉。
    let meta = file.metadata()?;
    if !meta.is_file() {
        return Err(io::Error::other("not a regular file"));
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
    let Some(sidebar) = table.get("sidebar").and_then(toml::Value::as_table) else {
        return State::default();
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
    out
}

/// 写 `path`：目录不存在就建（0700），写进同目录的临时文件（0600）再 rename，读的人要么看到
/// 旧的，要么看到完整的新的。不 fsync：断电丢了这一次也只是回到配置的宽度。
pub fn save(path: &Path, state: &State) -> io::Result<()> {
    let dir = path
        .parent()
        .ok_or_else(|| io::Error::other("state file has no parent directory"))?;
    create_dir(dir)?;
    let tmp = temp_path(path, std::process::id())?;
    // 上次崩溃留下的、或者别人放的（可能是指向别处的符号链接）先删掉，再新建：不顺着链接写穿。
    match fs::remove_file(&tmp) {
        Err(err) if err.kind() != io::ErrorKind::NotFound => return Err(err),
        _ => {}
    }
    let result = write_new(&tmp, render(state).as_bytes()).and_then(|()| fs::rename(&tmp, path));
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

/// 临时文件：同目录下 `.<名字>.<pid>.tmp`。带 pid，同时开着的两个 Kelp 不会写同一个临时文件。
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
/// 它们只管路径的最后一段：中间的目录换成了链接挡不住。这要靠目录本身别人改不了：Kelp 建的
/// 目录是 0700；已经存在的目录不查权限和属主，状态目录在用户自己的家目录下。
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

/// 启动时的侧栏：状态文件里有宽度、并且写它时配置的宽度和现在的一样，就用文件里的；否则（没有
/// 文件、或者用户关着 Kelp 改了配置的宽度）用配置的。折叠总是用文件里的。宽度夹到范围里。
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
            Some(PathBuf::from("/x/state/kelp/state.toml"))
        );
        // 相对路径按规范忽略
        assert_eq!(
            path_from(Some("rel".into()), Some("/home/u".into())),
            Some(PathBuf::from("/home/u/.local/state/kelp/state.toml"))
        );
        assert_eq!(
            path_from(None, Some("/home/u".into())),
            Some(PathBuf::from("/home/u/.local/state/kelp/state.toml"))
        );
        assert_eq!(path_from(None, None), None);
    }

    #[test]
    fn render_and_parse_round_trip() {
        let state = State::new(SidebarState::new(240.4, true), 220.5);
        let text = render(&state);
        assert_eq!(
            text,
            format!("{HEADER}[sidebar]\nwidth = 240\ncollapsed = true\nconfig_width = 220.5\n")
        );
        assert_eq!(
            parse(&text),
            State {
                sidebar_width: Some(240.0),
                sidebar_collapsed: true,
                config_width: Some(220.5),
            }
        );
        // 配置的宽度原样读回来，启动时才能严格比较
        for w in [220.0, 233.3, 160.0001, 399.99] {
            let text = render(&State::new(SidebarState::new(300.0, false), w));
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
        let path = root.path().join("state/kelp/state.toml");
        let mode = |p: &Path| fs::metadata(p).unwrap().permissions().mode() & 0o777;
        let first = State::new(SidebarState::new(260.0, false), 220.0);
        save(&path, &first).unwrap();
        assert_eq!(load(&path), first);
        assert_eq!(mode(&path), 0o600);
        // 新建的目录（包括上一层）都是 0700
        assert_eq!(mode(path.parent().unwrap()), 0o700);
        assert_eq!(mode(&root.path().join("state")), 0o700);
        // 覆盖：内容换掉，没有临时文件留下
        let second = State::new(SidebarState::new(180.0, true), 220.0);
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
        let path = root.path().join("kelp/state.toml");
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        let tmp = temp_path(&path, std::process::id()).unwrap();
        std::os::unix::fs::symlink(&victim, &tmp).unwrap();
        let state = State::new(SidebarState::new(300.0, true), 220.0);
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

    /// 另一个同时开着的 Kelp 正在写它自己的临时文件：不碰它。
    #[test]
    fn save_leaves_another_processes_temp_file_alone() {
        let root = tempfile::tempdir().unwrap();
        let path = root.path().join("state.toml");
        let other = temp_path(&path, std::process::id().wrapping_add(1)).unwrap();
        assert_ne!(other, temp_path(&path, std::process::id()).unwrap());
        fs::write(&other, "other").unwrap();
        save(&path, &State::new(SidebarState::new(300.0, false), 220.0)).unwrap();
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

    #[test]
    fn the_state_file_wins_over_the_config_at_startup() {
        let none = State::default();
        assert_eq!(
            initial_sidebar(&none, 300.0),
            SidebarState::new(300.0, false)
        );
        let saved = State::new(SidebarState::new(250.0, true), 300.0);
        assert_eq!(
            initial_sidebar(&saved, 300.0),
            SidebarState::new(250.0, true)
        );
        // 关着 Kelp 时改了配置的宽度：以配置为准，折叠照旧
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
        let saved = State::new(SidebarState::new(260.0, true), 220.0);
        assert_eq!(saved.sidebar_width, Some(260.0));
        assert!(saved.sidebar_collapsed);
        assert_eq!(saved.config_width, Some(220.0));
    }
}
