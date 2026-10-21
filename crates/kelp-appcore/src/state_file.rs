//! Kelp 自己写的窗口状态（不是配置）：`$XDG_STATE_HOME/kelp/state.toml`，没设（或者不是绝对
//! 路径）时 `~/.local/state/kelp/state.toml`。macOS 也一样，和配置走 XDG 的做法一致。现在只有
//! 侧栏的宽度和是否折叠。
//!
//! 配置里的 `[window] sidebar_width` 只是默认值：启动时状态文件里有宽度就用它
//! （[`initial_sidebar`]）；运行中配置里的宽度确实改了，以配置为准，同时覆盖状态文件
//! （[`reloaded_sidebar`]）。折叠只存在这里。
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
}

impl From<SidebarState> for State {
    fn from(s: SidebarState) -> Self {
        State {
            sidebar_width: Some(s.width),
            sidebar_collapsed: s.collapsed,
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
    // 先看是不是普通文件再打开：open 一个 FIFO 会一直等到有人来写。
    let meta = match fs::metadata(path) {
        Ok(meta) => meta,
        Err(err) if err.kind() == io::ErrorKind::NotFound => return Ok(None),
        Err(err) => return Err(err),
    };
    if !meta.is_file() {
        return Err(io::Error::other("not a regular file"));
    }
    if meta.len() > MAX_BYTES {
        return Err(io::Error::other("file is too large"));
    }
    let mut text = String::new();
    fs::File::open(path)?
        .take(MAX_BYTES)
        .read_to_string(&mut text)?;
    Ok(Some(text))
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
    let sidebar_width = match sidebar.get("width") {
        Some(toml::Value::Integer(n)) => Some(*n as f32),
        Some(toml::Value::Float(f)) => Some(*f as f32),
        _ => None,
    }
    .filter(|w| w.is_finite());
    State {
        sidebar_width,
        sidebar_collapsed: sidebar
            .get("collapsed")
            .and_then(toml::Value::as_bool)
            .unwrap_or(false),
    }
}

/// 文件内容。宽度按整数写（拖动出来的宽度有小数，四舍五入到 pt 就够了）。
pub fn render(state: &State) -> String {
    let mut out = format!("{HEADER}[sidebar]\n");
    if let Some(width) = state.sidebar_width.filter(|w| w.is_finite()) {
        out.push_str(&format!("width = {}\n", width.round() as i64));
    }
    out.push_str(&format!("collapsed = {}\n", state.sidebar_collapsed));
    out
}

/// 写 `path`：目录不存在就建（0700），写进同目录的临时文件（0600）再 rename，读的人要么看到
/// 旧的，要么看到完整的新的。不 fsync：断电丢了这一次也只是回到配置的宽度。
pub fn save(path: &Path, state: &State) -> io::Result<()> {
    let dir = path
        .parent()
        .ok_or_else(|| io::Error::other("state file has no parent directory"))?;
    create_dir(dir)?;
    let name = path
        .file_name()
        .ok_or_else(|| io::Error::other("state file has no name"))?;
    let mut tmp_name = std::ffi::OsString::from(".");
    tmp_name.push(name);
    tmp_name.push(format!(".{}.tmp", std::process::id()));
    let tmp = dir.join(tmp_name);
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

fn write_new(path: &Path, bytes: &[u8]) -> io::Result<()> {
    let mut options = fs::OpenOptions::new();
    options.write(true).create(true).truncate(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        options.mode(0o600);
    }
    let mut file = options.open(path)?;
    file.write_all(bytes)
}

/// 启动时的侧栏：状态文件里有宽度就用它，没有用配置的；宽度夹到范围里。
pub fn initial_sidebar(state: &State, config_width: f32) -> SidebarState {
    SidebarState::new(
        state.sidebar_width.unwrap_or(config_width),
        state.sidebar_collapsed,
    )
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
        let state = State {
            sidebar_width: Some(240.4),
            sidebar_collapsed: true,
        };
        let text = render(&state);
        assert_eq!(
            text,
            format!("{HEADER}[sidebar]\nwidth = 240\ncollapsed = true\n")
        );
        assert_eq!(
            parse(&text),
            State {
                sidebar_width: Some(240.0),
                sidebar_collapsed: true
            }
        );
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
        let first = State {
            sidebar_width: Some(260.0),
            sidebar_collapsed: false,
        };
        save(&path, &first).unwrap();
        assert_eq!(load(&path), first);
        assert_eq!(mode(&path), 0o600);
        // 新建的目录（包括上一层）都是 0700
        assert_eq!(mode(path.parent().unwrap()), 0o700);
        assert_eq!(mode(&root.path().join("state")), 0o700);
        // 覆盖：内容换掉，没有临时文件留下
        let second = State {
            sidebar_width: Some(180.0),
            sidebar_collapsed: true,
        };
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

    #[test]
    fn the_state_file_wins_over_the_config_at_startup() {
        let none = State::default();
        assert_eq!(
            initial_sidebar(&none, 300.0),
            SidebarState::new(300.0, false)
        );
        let saved = State {
            sidebar_width: Some(250.0),
            sidebar_collapsed: true,
        };
        assert_eq!(
            initial_sidebar(&saved, 300.0),
            SidebarState::new(250.0, true)
        );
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
        let saved = State::from(SidebarState::new(260.0, true));
        assert_eq!(saved.sidebar_width, Some(260.0));
        assert!(saved.sidebar_collapsed);
    }
}
