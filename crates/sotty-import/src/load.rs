//! 读来源的文件，转成 [`Import`]：`sotty import` 命令和 [`crate::session`]（设置窗口）共用。
//! 路径和环境变量都从 [`Env`] 来，测试里换成临时目录。出错时返回给用户看的说明。

use std::ffi::OsString;
use std::fs;
use std::io;
use std::path::{Path, PathBuf};

use crate::Import;
use crate::ghostty::{self, GhosttyFile, Lookup};
use crate::input::{self, ReadError};
use crate::itermcolors;
use crate::otty::{self, OttyTheme};
use crate::report::clean_middle;

/// macOS 上 Ghostty 的第二个配置目录（在 `~` 下）。
pub(crate) const GHOSTTY_APP_SUPPORT: &str = "Library/Application Support/com.mitchellh.ghostty";

/// 用到的环境。
#[derive(Clone, Debug, Default)]
pub struct Env {
    pub home: Option<OsString>,
    pub xdg_config_home: Option<OsString>,
    /// Ghostty 的资源目录，自带主题在它的 `themes/` 里。没装 Ghostty 时为 None。
    pub ghostty_resources: Option<PathBuf>,
}

impl Env {
    pub fn current() -> Env {
        let home = std::env::var_os("HOME");
        // 在 Ghostty 里运行时它设了 GHOSTTY_RESOURCES_DIR；否则找装好的 Ghostty.app。
        let ghostty_resources = std::env::var_os("GHOSTTY_RESOURCES_DIR")
            .map(PathBuf::from)
            .into_iter()
            .chain(
                [Some(Path::new("/")), home.as_deref().map(Path::new)]
                    .into_iter()
                    .flatten()
                    .map(|root| root.join("Applications/Ghostty.app/Contents/Resources/ghostty")),
            )
            .find(|dir| dir.join("themes").is_dir());
        Env {
            home,
            xdg_config_home: std::env::var_os("XDG_CONFIG_HOME"),
            ghostty_resources,
        }
    }
}

/// Otty 的配置文件：`~/.config/otty/config.toml`。没有 HOME 时为 None。
pub(crate) fn otty_default(env: &Env) -> Option<PathBuf> {
    env.home
        .as_ref()
        .map(|h| Path::new(h).join(".config/otty/config.toml"))
}

/// `sotty import otty [PATH]`：PATH 是 `.ottytheme` 时只导入这一个主题。
pub(crate) fn otty(path: Option<PathBuf>, env: &Env) -> Result<Import, String> {
    let path = match path {
        Some(p) => p,
        None => otty_default(env)
            .ok_or_else(|| "HOME is not set; give the path to Otty's config.toml".to_owned())?,
    };
    let text = read(&path)?;
    let name = file_name(&path);
    if path.extension().is_some_and(|e| e == "ottytheme") {
        return Ok(otty::convert_theme(&OttyTheme {
            file_name: name,
            text,
        }));
    }
    // 主题在配置旁边的 themes/ 里。读不了的主题文件跳过（引用到它时报告里会说找不到）。
    let mut themes = Vec::new();
    if let Some(dir) = path.parent()
        && let Ok(entries) = fs::read_dir(dir.join("themes"))
    {
        let mut files: Vec<PathBuf> = entries
            .filter_map(|e| Some(e.ok()?.path()))
            .filter(|p| p.extension().is_some_and(|e| e == "ottytheme"))
            .collect();
        files.sort();
        for f in files {
            if let Ok(text) = read(&f) {
                themes.push(OttyTheme {
                    file_name: file_name(&f),
                    text,
                });
            }
        }
    }
    Ok(otty::convert(&text, &name, &themes))
}

/// Ghostty 的配置目录：`$XDG_CONFIG_HOME/ghostty`，没设（或者是空的）时 `~/.config/ghostty`。
/// 和 Ghostty 的 `xdg.config` 一样，不要求是绝对路径。
pub(crate) fn ghostty_dir(env: &Env) -> Option<PathBuf> {
    let base = env
        .xdg_config_home
        .as_ref()
        .filter(|x| !x.is_empty())
        .map(PathBuf::from)
        .or_else(|| env.home.as_ref().map(|h| Path::new(h).join(".config")))?;
    Some(base.join("ghostty"))
}

/// Ghostty 自己会读的默认配置文件，按它读的顺序：XDG 目录下的，再是 macOS 的 Application
/// Support 下的。只列路径，不看存不存在。
pub(crate) fn ghostty_defaults(env: &Env) -> Vec<PathBuf> {
    let mut candidates = Vec::new();
    if let Some(dir) = ghostty_dir(env) {
        candidates.push(dir.join("config"));
        candidates.push(dir.join("config.ghostty"));
    }
    if cfg!(target_os = "macos")
        && let Some(home) = &env.home
    {
        let app = Path::new(home).join(GHOSTTY_APP_SUPPORT);
        candidates.push(app.join("config"));
        candidates.push(app.join("config.ghostty"));
    }
    candidates
}

/// Ghostty 找主题的目录，按它找的顺序：用户的 `themes/`，再是 Ghostty.app 自带的。
fn ghostty_theme_dirs(env: &Env) -> Vec<PathBuf> {
    ghostty_dir(env)
        .into_iter()
        .chain(env.ghostty_resources.clone())
        .map(|d| d.join("themes"))
        .collect()
}

/// `sotty import ghostty [PATH]`。没给 PATH 时读 Ghostty 自己会读的默认文件，一个都没有时报错；
/// PATH 是主题文件时只导入这个主题。读过的文件记进 `read_from`。
pub(crate) fn ghostty(
    path: Option<PathBuf>,
    env: &Env,
    read_from: &mut Vec<String>,
) -> Result<Import, String> {
    let home = env.home.as_ref().map(PathBuf::from);
    let home = home.as_deref();
    let roots = match path {
        Some(p) => {
            let text = read(&p)?;
            let file = GhosttyFile {
                label: label(&p, home),
                path: p,
                text,
            };
            if ghostty::is_theme(&file.text) {
                read_from.push(clean_middle(&file.label, 200));
                let label = file_name(&file.path);
                return Ok(ghostty::convert_themes(&[GhosttyFile { label, ..file }]));
            }
            vec![file]
        }
        None => {
            let candidates = ghostty_defaults(env);
            let mut roots = Vec::new();
            for c in &candidates {
                match lookup(c, home) {
                    Lookup::Found(f) => roots.push(f),
                    Lookup::NotFound => {}
                    Lookup::Failed(why) => return Err(why),
                }
            }
            if roots.is_empty() {
                let looked: Vec<String> = candidates.iter().map(|c| label(c, home)).collect();
                return Err(format!(
                    "no Ghostty config found (looked for {}); give the path to the config file",
                    looked.join(", ")
                ));
            }
            roots
        }
    };
    let (files, include_report) =
        ghostty::follow_includes(roots, home, &mut |p: &Path| lookup(p, home), &|p: &Path| {
            fs::canonicalize(p)
        });
    read_from.extend(files.iter().map(|f| clean_middle(&f.label, 200)));

    let theme_dirs = ghostty_theme_dirs(env);
    let mut find_theme = |name: &str| {
        let paths = match (name.strip_prefix("~/"), home) {
            (Some(tail), Some(home)) => vec![home.join(tail)],
            _ if Path::new(name).is_absolute() => vec![PathBuf::from(name)],
            _ => theme_dirs.iter().map(|d| d.join(name)).collect(),
        };
        for path in paths {
            match lookup(&path, home) {
                Lookup::Found(mut f) => {
                    f.label = file_name(&f.path);
                    return Lookup::Found(f);
                }
                Lookup::NotFound => {}
                failed => return failed,
            }
        }
        Lookup::NotFound
    };
    let mut import = ghostty::convert(&files, &mut find_theme);
    let mut report = include_report;
    report.extend(import.report);
    import.report = report;
    Ok(import)
}

/// `sotty import ghostty --themes [DIR]`：DIR 里的每个主题，没给时是 Ghostty 能用的全部主题
/// （用户的和自带的，同名时用户的优先，和 Ghostty 一样）。
pub(crate) fn ghostty_themes(
    path: Option<PathBuf>,
    env: &Env,
    read_from: &mut Vec<String>,
) -> Result<Import, String> {
    let home = env.home.as_ref().map(PathBuf::from);
    let home = home.as_deref();
    let dirs = match path {
        Some(p) => vec![p],
        None => ghostty_theme_dirs(env),
    };
    let mut files: Vec<GhosttyFile> = Vec::new();
    let mut unreadable = Vec::new();
    for dir in &dirs {
        let Ok(entries) = fs::read_dir(dir) else {
            continue;
        };
        let mut paths: Vec<PathBuf> = entries
            .filter_map(|e| Some(e.ok()?.path()))
            .filter(|p| !file_name(p).starts_with('.') && p.is_file())
            .collect();
        paths.sort();
        let before = files.len();
        for p in paths {
            let name = file_name(&p);
            if files.iter().any(|f| f.label == name) {
                continue;
            }
            match read(&p) {
                Ok(text) => files.push(GhosttyFile {
                    path: p,
                    label: name,
                    text,
                }),
                Err(why) => unreadable.push((name, why)),
            }
        }
        read_from.push(format!(
            "{} ({} themes)",
            clean_middle(&label(dir, home), 200),
            files.len() - before
        ));
    }
    if files.is_empty() && unreadable.is_empty() {
        let looked: Vec<String> = dirs.iter().map(|d| label(d, home)).collect();
        return Err(format!("no Ghostty themes found in {}", looked.join(", ")));
    }
    let mut import = ghostty::convert_themes(&files);
    for (name, why) in unreadable {
        import.report.skipped(name, &why);
    }
    Ok(import)
}

/// 读一个可能不存在的文件。
fn lookup(path: &Path, home: Option<&Path>) -> Lookup {
    // 跟随符号链接：断掉的链接和不存在一样（Ghostty 打开时也是 FileNotFound）。
    match fs::metadata(path) {
        Err(e) if e.kind() == io::ErrorKind::NotFound => Lookup::NotFound,
        _ => match read(path) {
            Ok(text) => Lookup::Found(GhosttyFile {
                path: path.to_owned(),
                label: label(path, home),
                text,
            }),
            Err(why) => Lookup::Failed(why),
        },
    }
}

/// 打印用的路径：家目录换成 `~`。config-file 的相对路径取过 realpath，家目录本身带符号链接
/// 时（比如 macOS 的 /var → /private/var）也要认得出来，所以再拿家目录的 realpath 比一次。
pub(crate) fn label(path: &Path, home: Option<&Path>) -> String {
    let rest = home.and_then(|h| {
        path.strip_prefix(h).ok().map(Path::to_owned).or_else(|| {
            path.strip_prefix(fs::canonicalize(h).ok()?)
                .ok()
                .map(Path::to_owned)
        })
    });
    match rest {
        Some(rest) => format!("~/{}", rest.display()),
        None => path.display().to_string(),
    }
}

/// `sotty import itermcolors PATH`：只导入主题。
pub(crate) fn itermcolors(path: &Path) -> Result<Import, String> {
    let shown = shown(path);
    let bytes = input::read_limited(path).map_err(|e| read_failure(&shown, e, "a color preset"))?;
    if bytes.starts_with(b"bplist") {
        return Err(format!(
            "{shown} is a binary plist; convert it first with: plutil -convert xml1 -o converted.itermcolors <file>"
        ));
    }
    let text = String::from_utf8(bytes).map_err(|_| format!("{shown} is not UTF-8 text"))?;
    Ok(itermcolors::convert(&file_name(path), &text))
}

pub(crate) fn file_name(path: &Path) -> String {
    path.file_name()
        .map(|n| n.to_string_lossy().into_owned())
        .unwrap_or_else(|| path.display().to_string())
}

fn read(path: &Path) -> Result<String, String> {
    let shown = shown(path);
    let bytes = input::read_limited(path).map_err(|e| read_failure(&shown, e, "a config file"))?;
    String::from_utf8(bytes).map_err(|_| format!("{shown} is not UTF-8 text"))
}

fn read_failure(shown: &str, err: ReadError, what: &str) -> String {
    match err {
        ReadError::NotRegular => format!("{shown} is not a regular file"),
        ReadError::TooLarge => format!("{shown} is too large to be {what}"),
        ReadError::Io(e) => format!("cannot read {shown}: {e}"),
    }
}

/// 报告里显示的路径。很长时截掉中间，文件名留着。
pub(crate) fn shown(p: &Path) -> String {
    clean_middle(&p.display().to_string(), 200)
}
