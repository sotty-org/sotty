//! 用户配置：`$XDG_CONFIG_HOME/kelp/config.toml`（没设时 `~/.config/kelp/config.toml`）。
//! 没有这个文件时全用默认值。
//!
//! 读不出来、不是合法的 TOML、类型不对时**不崩溃**：用默认值启动，把问题交给调用方显示
//! （日志和窗口上的原生提示）。值超出范围时只把那一项换成默认值。
//!
//! 第一版只有字体三项。以后的热重载：监听文件变化，再调一次 [`load`]，把新的 [`Config`]
//! 交给 app 比较新旧、只重建变了的部分（字体变了重建字形缓存，主题变了换调色板）。所以这里
//! 只做"文件 → 值"，不碰窗口和渲染器，值本身可比较。

use std::path::{Path, PathBuf};

use serde::Deserialize;

/// 配置文件大于这个就不读：正常的配置只有几百字节。
const MAX_BYTES: u64 = 1 << 20;

pub const MIN_FONT_SIZE: f32 = 4.0;
pub const MAX_FONT_SIZE: f32 = 200.0;
/// 回退字体最多这么多个，字体名最多这么多个字符：再多不是正常配置，只会拖慢字体查找。
const MAX_FALLBACK: usize = 16;
const MAX_NAME_CHARS: usize = 256;
/// 最多报告这么多条问题（一份乱写的文件能有上万个不认识的键），多的合成一条。
pub const MAX_PROBLEMS: usize = 16;
/// 问题里引用的键名最多保留这么多个字符。
const MAX_KEY_CHARS: usize = 64;

#[derive(Clone, Debug, PartialEq)]
pub struct Config {
    pub font: Font,
}

#[derive(Clone, Debug, PartialEq)]
pub struct Font {
    pub family: String,
    /// pt。
    pub size: f32,
    /// 主字体没有某个字时，按顺序先试这些字体，再交给系统的回退。
    pub fallback: Vec<String>,
}

impl Default for Config {
    fn default() -> Self {
        Config {
            font: Font {
                family: "Menlo".to_owned(),
                size: 13.0,
                fallback: Vec::new(),
            },
        }
    }
}

/// 文件里的样子：每项都可省略，省略的用默认值。
#[derive(Debug, Default, Deserialize)]
#[serde(default)]
struct RawConfig {
    font: RawFont,
}

#[derive(Debug, Default, Deserialize)]
#[serde(default)]
struct RawFont {
    family: Option<String>,
    size: Option<f32>,
    fallback: Option<Vec<String>>,
}

/// 第一版认识的键，用来提示拼错的键（不认识的键不算错，只提示）。
const KNOWN: &[(&str, &[&str])] = &[("font", &["family", "size", "fallback"])];

/// 读配置的结果：用来启动的配置，加上要告诉用户的问题（空表示一切正常）。
#[derive(Debug, PartialEq)]
pub struct Loaded {
    pub config: Config,
    pub problems: Vec<String>,
}

/// `$XDG_CONFIG_HOME/kelp/config.toml`，没设（或者不是绝对路径）时 `~/.config/kelp/config.toml`。
pub fn default_path() -> Option<PathBuf> {
    path_from(
        std::env::var_os("XDG_CONFIG_HOME"),
        std::env::var_os("HOME"),
    )
}

/// XDG 规范：XDG_CONFIG_HOME 是相对路径时要忽略。
fn path_from(
    xdg_config_home: Option<std::ffi::OsString>,
    home: Option<std::ffi::OsString>,
) -> Option<PathBuf> {
    let base = xdg_config_home
        .map(PathBuf::from)
        .filter(|dir| dir.is_absolute())
        .or_else(|| home.map(|home| PathBuf::from(home).join(".config")))?;
    Some(base.join("kelp/config.toml"))
}

/// 读 `path`。文件不存在不算问题。
pub fn load(path: &Path) -> Loaded {
    let text = match read_capped(path) {
        Ok(Some(text)) => text,
        Ok(None) => {
            return Loaded {
                config: Config::default(),
                problems: Vec::new(),
            };
        }
        Err(err) => {
            return Loaded {
                config: Config::default(),
                problems: vec![format!("{}: {err}", path.display())],
            };
        }
    };
    let mut loaded = parse(&text);
    for problem in &mut loaded.problems {
        *problem = format!("{}: {problem}", path.display());
    }
    loaded
}

/// 文件不存在时是 `Ok(None)`。符号链接照常跟随（dotfiles 管理工具常这样放配置），但打开时
/// 带 `O_NONBLOCK`、再对 fd 做 fstat：路径是 FIFO 时 open 不会卡住启动，不是普通文件就不读。
fn read_capped(path: &Path) -> std::io::Result<Option<String>> {
    use std::io::Read;
    let Some(file) = open_regular(path)? else {
        return Ok(None);
    };
    let mut bytes = Vec::new();
    file.take(MAX_BYTES + 1).read_to_end(&mut bytes)?;
    if bytes.len() as u64 > MAX_BYTES {
        return Err(std::io::Error::other("file is larger than 1 MiB"));
    }
    String::from_utf8(bytes)
        .map(Some)
        .map_err(|_| std::io::Error::other("file is not valid UTF-8"))
}

/// 打开一个普通文件来读。`O_NONBLOCK` 只是为了 open 本身不被 FIFO 卡住；确认是普通文件
/// 以后清掉它，之后按普通的阻塞读来。`O_NOCTTY`：路径万一是终端设备，open 也不会让它成为
/// Kelp 的控制终端（随后会因为不是普通文件被拒）。
fn open_regular(path: &Path) -> std::io::Result<Option<std::fs::File>> {
    use std::os::fd::AsRawFd;
    use std::os::unix::fs::OpenOptionsExt;
    let file = match std::fs::OpenOptions::new()
        .read(true)
        .custom_flags(libc::O_NONBLOCK | libc::O_NOCTTY)
        .open(path)
    {
        Ok(file) => file,
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => return Ok(None),
        Err(err) => return Err(err),
    };
    if !file.metadata()?.is_file() {
        return Err(std::io::Error::other("not a regular file"));
    }
    let fd = file.as_raw_fd();
    // SAFETY: fd 属于活着的 file。
    let flags = unsafe { libc::fcntl(fd, libc::F_GETFL) };
    if flags < 0 || unsafe { libc::fcntl(fd, libc::F_SETFL, flags & !libc::O_NONBLOCK) } < 0 {
        return Err(std::io::Error::last_os_error());
    }
    Ok(Some(file))
}

/// 解析配置文本。语法或类型错误时整份用默认值；单项的值不合理时只换掉那一项。
pub fn parse(text: &str) -> Loaded {
    let mut problems = Vec::new();
    let table: toml::Table = match toml::from_str(text) {
        Ok(table) => table,
        Err(err) => {
            return Loaded {
                config: Config::default(),
                problems: vec![format!("{}; using defaults", err.message())],
            };
        }
    };
    problems.extend(unknown_keys(&table));
    let raw: RawConfig = match RawConfig::deserialize(toml::Value::Table(table)) {
        Ok(raw) => raw,
        Err(err) => {
            return Loaded {
                config: Config::default(),
                problems: vec![format!("{}; using defaults", err.message())],
            };
        }
    };
    let mut config = Config::default();
    if let Some(family) = raw.font.family {
        if family.trim().is_empty() {
            problems.push("font.family is empty; using the default".to_owned());
        } else if family.chars().count() > MAX_NAME_CHARS {
            problems.push(format!(
                "font.family is longer than {MAX_NAME_CHARS} characters; using the default"
            ));
        } else {
            config.font.family = family;
        }
    }
    if let Some(size) = raw.font.size {
        if (MIN_FONT_SIZE..=MAX_FONT_SIZE).contains(&size) {
            config.font.size = size;
        } else {
            problems.push(format!(
                "font.size {size} is outside {MIN_FONT_SIZE}–{MAX_FONT_SIZE}; using the default"
            ));
        }
    }
    if let Some(fallback) = raw.font.fallback {
        let mut names: Vec<String> = fallback
            .into_iter()
            .filter(|name| !name.trim().is_empty())
            .collect();
        let before = names.len();
        names.retain(|name| name.chars().count() <= MAX_NAME_CHARS);
        if names.len() < before {
            problems.push(format!(
                "{} font.fallback names are longer than {MAX_NAME_CHARS} characters and are ignored",
                before - names.len()
            ));
        }
        if names.len() > MAX_FALLBACK {
            problems.push(format!(
                "font.fallback lists {} fonts; only the first {MAX_FALLBACK} are used",
                names.len()
            ));
            names.truncate(MAX_FALLBACK);
        }
        config.font.fallback = names;
    }
    cap(&mut problems);
    Loaded { config, problems }
}

/// 最多留 [`MAX_PROBLEMS`] 条，多的合成最后一条。
fn cap(problems: &mut Vec<String>) {
    if problems.len() > MAX_PROBLEMS {
        let more = problems.len() - (MAX_PROBLEMS - 1);
        problems.truncate(MAX_PROBLEMS - 1);
        problems.push(format!("and {more} more problems"));
    }
}

/// 问题里引用的键名：截短，免得一个巨长的键撑大每一条消息。
fn key_name(key: &str) -> String {
    if key.chars().count() > MAX_KEY_CHARS {
        format!("{}…", key.chars().take(MAX_KEY_CHARS).collect::<String>())
    } else {
        key.to_owned()
    }
}

fn unknown_keys(table: &toml::Table) -> Vec<String> {
    let mut problems = Vec::new();
    for (key, value) in table {
        let Some((_, fields)) = KNOWN.iter().find(|(name, _)| name == key) else {
            problems.push(format!("unknown key `{}` is ignored", key_name(key)));
            continue;
        };
        if let toml::Value::Table(section) = value {
            for field in section.keys() {
                if !fields.contains(&field.as_str()) {
                    problems.push(format!(
                        "unknown key `{key}.{}` is ignored",
                        key_name(field)
                    ));
                }
            }
        }
    }
    problems
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_missing_file_means_defaults_and_no_problems() {
        let tmp = tempfile::tempdir().unwrap();
        let loaded = load(&tmp.path().join("config.toml"));
        assert_eq!(loaded.config, Config::default());
        assert!(loaded.problems.is_empty());
    }

    #[test]
    fn font_settings_are_read() {
        let loaded = parse(
            r#"
            [font]
            family = "JetBrainsMono Nerd Font"
            size = 14.5
            fallback = ["Symbols Nerd Font Mono", "", "PingFang SC"]
            "#,
        );
        assert!(loaded.problems.is_empty(), "{:?}", loaded.problems);
        let font = loaded.config.font;
        assert_eq!(font.family, "JetBrainsMono Nerd Font");
        assert_eq!(font.size, 14.5);
        assert_eq!(font.fallback, ["Symbols Nerd Font Mono", "PingFang SC"]);
        // 只写一部分，其余用默认值。
        let partial = parse("[font]\nsize = 15\n");
        assert_eq!(partial.config.font.size, 15.0);
        assert_eq!(partial.config.font.family, "Menlo");
        assert!(partial.problems.is_empty());
        assert_eq!(parse("").config, Config::default());
    }

    #[test]
    fn broken_files_fall_back_to_defaults_with_a_message() {
        for text in [
            "[font\nfamily = 1",              // 语法错误
            "[font]\nsize = \"big\"\n",       // 类型不对
            "font = 3\n",                     // 段落不是表
            "[font]\nfallback = \"Menlo\"\n", // 应该是数组
        ] {
            let loaded = parse(text);
            assert_eq!(loaded.config, Config::default(), "{text}");
            assert_eq!(loaded.problems.len(), 1, "{text}: {:?}", loaded.problems);
            assert!(
                loaded.problems[0].ends_with("using defaults"),
                "{:?}",
                loaded.problems
            );
        }
    }

    #[test]
    fn bad_values_only_reset_their_own_key() {
        let loaded =
            parse("[font]\nfamily = \" \"\nsize = 1000\nfallback = [\"Apple Color Emoji\"]\n");
        assert_eq!(loaded.config.font.family, "Menlo");
        assert_eq!(loaded.config.font.size, 13.0);
        assert_eq!(loaded.config.font.fallback, ["Apple Color Emoji"]);
        assert_eq!(loaded.problems.len(), 2, "{:?}", loaded.problems);
    }

    #[test]
    fn unknown_keys_are_reported_but_not_fatal() {
        let loaded = parse("[font]\nfamliy = \"Fira Code\"\nsize = 12\n[theme]\nname = \"x\"\n");
        assert_eq!(loaded.config.font.size, 12.0);
        assert_eq!(
            loaded.problems,
            [
                "unknown key `font.famliy` is ignored",
                "unknown key `theme` is ignored"
            ]
        );
    }

    /// 复查发现：配置文件的路径是 FIFO 时，之前的 File::open 会一直阻塞，Kelp 启动卡死。
    #[test]
    fn a_fifo_does_not_hang_startup() {
        let tmp = tempfile::tempdir().unwrap();
        let fifo = tmp.path().join("config.toml");
        let c = std::ffi::CString::new(fifo.as_os_str().as_encoded_bytes()).unwrap();
        assert_eq!(unsafe { libc::mkfifo(c.as_ptr(), 0o600) }, 0);
        let (tx, rx) = std::sync::mpsc::channel();
        std::thread::spawn(move || {
            let _ = tx.send(load(&fifo));
        });
        let loaded = rx
            .recv_timeout(std::time::Duration::from_secs(5))
            .expect("load returned instead of blocking on the FIFO");
        assert_eq!(loaded.config, Config::default());
        assert_eq!(loaded.problems.len(), 1, "{:?}", loaded.problems);
    }

    /// 复查要求：确认是普通文件以后清掉 O_NONBLOCK，按普通的阻塞读来。
    #[test]
    fn regular_files_are_read_in_blocking_mode() {
        use std::os::fd::AsRawFd;
        let tmp = tempfile::tempdir().unwrap();
        let path = tmp.path().join("config.toml");
        std::fs::write(&path, "[font]\n").unwrap();
        let file = open_regular(&path).unwrap().unwrap();
        let flags = unsafe { libc::fcntl(file.as_raw_fd(), libc::F_GETFL) };
        assert!(flags >= 0);
        assert_eq!(flags & libc::O_NONBLOCK, 0);
        assert!(
            open_regular(&tmp.path().join("none.toml"))
                .unwrap()
                .is_none()
        );
    }

    /// dotfiles 管理工具常把配置放成符号链接，要照常读。
    #[test]
    fn a_symlinked_config_is_followed() {
        let tmp = tempfile::tempdir().unwrap();
        let real = tmp.path().join("dotfiles.toml");
        std::fs::write(&real, "[font]\nsize = 16\n").unwrap();
        let link = tmp.path().join("config.toml");
        std::os::unix::fs::symlink(&real, &link).unwrap();
        let loaded = load(&link);
        assert!(loaded.problems.is_empty(), "{:?}", loaded.problems);
        assert_eq!(loaded.config.font.size, 16.0);
    }

    #[test]
    fn xdg_config_home_wins_when_absolute() {
        let os = |s: &str| Some(std::ffi::OsString::from(s));
        assert_eq!(
            path_from(os("/x/cfg"), os("/home/u")),
            Some(PathBuf::from("/x/cfg/kelp/config.toml"))
        );
        // 相对路径和空串按 XDG 规范忽略。
        for xdg in ["cfg", ""] {
            assert_eq!(
                path_from(os(xdg), os("/home/u")),
                Some(PathBuf::from("/home/u/.config/kelp/config.toml")),
                "{xdg:?}"
            );
        }
        assert_eq!(
            path_from(None, os("/home/u")),
            Some(PathBuf::from("/home/u/.config/kelp/config.toml"))
        );
        assert_eq!(path_from(None, None), None);
    }

    #[test]
    fn oversized_lists_names_and_problem_counts_are_capped() {
        let many: Vec<String> = (0..40).map(|i| format!("\"Font {i}\"")).collect();
        let long = "x".repeat(MAX_NAME_CHARS + 1);
        let loaded = parse(&format!(
            "[font]\nfamily = \"{long}\"\nfallback = [\"{long}\", {}]\n",
            many.join(", ")
        ));
        assert_eq!(loaded.config.font.family, "Menlo");
        assert_eq!(loaded.config.font.fallback.len(), MAX_FALLBACK);
        assert_eq!(loaded.config.font.fallback[0], "Font 0");
        assert_eq!(loaded.problems.len(), 3, "{:?}", loaded.problems);

        // 上万个不认识的键：问题最多 MAX_PROBLEMS 条，键名截短。
        let keys: String = (0..10_000)
            .map(|i| format!("{}{i} = 1\n", "k".repeat(500)))
            .collect();
        let loaded = parse(&keys);
        assert_eq!(loaded.problems.len(), MAX_PROBLEMS);
        assert!(loaded.problems.last().unwrap().contains("more problems"));
        assert!(
            loaded.problems.iter().all(|p| p.chars().count() < 120),
            "{:?}",
            loaded.problems[0]
        );
    }

    #[test]
    fn unreadable_files_are_problems_with_the_path() {
        let tmp = tempfile::tempdir().unwrap();
        let big = tmp.path().join("big.toml");
        std::fs::write(&big, vec![b'#'; (MAX_BYTES + 1) as usize]).unwrap();
        let loaded = load(&big);
        assert_eq!(loaded.config, Config::default());
        assert!(loaded.problems[0].starts_with(&big.display().to_string()));
        let binary = tmp.path().join("bin.toml");
        std::fs::write(&binary, [0xff, 0xfe, 0x00]).unwrap();
        assert_eq!(load(&binary).problems.len(), 1);
        // 一个目录也不是配置文件。
        assert_eq!(load(tmp.path()).problems.len(), 1);
    }
}
