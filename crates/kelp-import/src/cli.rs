//! `kelp import …`（`docs/design/kelp-shell.md` §9.3）。`kelp` 命令只把 `import` 后面的参数交给
//! [`main`]；路径和环境变量都从 [`Env`] 来，测试里换成临时目录。
//!
//! 不加 `--write` 时一个文件都不写：stdout 是生成的配置（或者主题），stderr 是报告。

use std::ffi::OsString;
use std::fs;
use std::io::{self, Write};
use std::path::{Path, PathBuf};
use std::process::ExitCode;

use crate::ghostty::{self, GhosttyFile, Lookup};
use crate::input::{self, ReadError};
use crate::itermcolors;
use crate::otty::{self, OttyTheme};
use crate::report::{clean, clean_middle};
use crate::write::{self, Placed};
use crate::{Import, config_dir};

pub const USAGE: &str = "\
Usage:
  kelp import otty [<path>] [--write]
      Convert Otty's settings (default ~/.config/otty/config.toml) or one .ottytheme file.
  kelp import ghostty [<path>] [--write]
      Convert Ghostty's settings (default: the config files Ghostty reads) and the themes
      they use from ~/.config/ghostty/themes.
  kelp import itermcolors <path> [--write]
      Convert an iTerm2 color preset (.itermcolors) to a Kelp theme.
  Without --write, prints the result and writes nothing.
";

/// macOS 上 Ghostty 的第二个配置目录（在 `~` 下）。
const GHOSTTY_APP_SUPPORT: &str = "Library/Application Support/com.mitchellh.ghostty";

/// 用到的环境。
#[derive(Clone, Debug, Default)]
pub struct Env {
    pub home: Option<OsString>,
    pub xdg_config_home: Option<OsString>,
}

impl Env {
    pub fn current() -> Env {
        Env {
            home: std::env::var_os("HOME"),
            xdg_config_home: std::env::var_os("XDG_CONFIG_HOME"),
        }
    }
}

/// `kelp import` 的入口，`args` 是 `import` 后面的参数。
pub fn main(args: &[&str]) -> ExitCode {
    let code = run(
        args,
        &Env::current(),
        &mut io::stdout().lock(),
        &mut io::stderr().lock(),
    );
    ExitCode::from(code)
}

/// 返回退出码：0 成功（有没导入的项也算），1 读、解析或写失败，2 用法错误。
pub fn run(args: &[&str], env: &Env, out: &mut dyn Write, err: &mut dyn Write) -> u8 {
    match run_inner(args, env, out, err) {
        Ok(code) => code,
        Err(Failure::Usage(msg)) => {
            let _ = writeln!(err, "kelp import: {msg}");
            let _ = write!(err, "{USAGE}");
            2
        }
        Err(Failure::Io(msg)) => {
            let _ = writeln!(err, "kelp import: {msg}");
            1
        }
    }
}

enum Failure {
    Usage(String),
    Io(String),
}

fn run_inner(
    args: &[&str],
    env: &Env,
    out: &mut dyn Write,
    err: &mut dyn Write,
) -> Result<u8, Failure> {
    let (format, rest) = match args {
        [] => return Err(Failure::Usage("say which terminal to import from".into())),
        ["--help" | "-h" | "help", ..] => {
            let _ = write!(out, "{USAGE}");
            return Ok(0);
        }
        [format, rest @ ..] => (*format, rest),
    };
    let mut write_files = false;
    let mut path: Option<PathBuf> = None;
    for &arg in rest {
        match arg {
            "--write" => write_files = true,
            _ if arg.starts_with('-') => {
                return Err(Failure::Usage(format!("unknown option {}", clean(arg, 40))));
            }
            _ if path.is_none() => path = Some(PathBuf::from(arg)),
            _ => return Err(Failure::Usage("give at most one path".into())),
        }
    }
    let mut read_from: Vec<String> = Vec::new();
    let import = match format {
        "otty" => otty_import(path, env)?,
        "ghostty" => ghostty_import(path, env, &mut read_from)?,
        "itermcolors" => itermcolors_import(path)?,
        other => {
            return Err(Failure::Usage(format!(
                "unknown format {}",
                clean(other, 40)
            )));
        }
    };
    let dir = config_dir(env.xdg_config_home.as_deref(), env.home.as_deref()).ok_or_else(|| {
        Failure::Io("cannot find the Kelp config directory; HOME is not set".into())
    })?;

    for label in &read_from {
        let _ = writeln!(err, "Read {label}");
    }
    if !read_from.is_empty() {
        let _ = writeln!(err);
    }
    let _ = write!(err, "{}", import.report);
    if write_files {
        Ok(write_out(&import, &dir, out, err))
    } else {
        preview(&import, &dir, out, err);
        Ok(0)
    }
}

/// `kelp import otty [PATH]`：PATH 是 `.ottytheme` 时只导入这一个主题。
fn otty_import(path: Option<PathBuf>, env: &Env) -> Result<Import, Failure> {
    let path = match path {
        Some(p) => p,
        None => env
            .home
            .as_ref()
            .map(|h| Path::new(h).join(".config/otty/config.toml"))
            .ok_or_else(|| {
                Failure::Io("HOME is not set; give the path to Otty's config.toml".into())
            })?,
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
fn ghostty_dir(env: &Env) -> Option<PathBuf> {
    let base = env
        .xdg_config_home
        .as_ref()
        .filter(|x| !x.is_empty())
        .map(PathBuf::from)
        .or_else(|| env.home.as_ref().map(|h| Path::new(h).join(".config")))?;
    Some(base.join("ghostty"))
}

/// `kelp import ghostty [PATH]`。没给 PATH 时读 Ghostty 自己会读的默认文件，一个都没有时报错。
/// 读过的文件记进 `read_from`。
fn ghostty_import(
    path: Option<PathBuf>,
    env: &Env,
    read_from: &mut Vec<String>,
) -> Result<Import, Failure> {
    let home = env.home.as_ref().map(PathBuf::from);
    let home = home.as_deref();
    let dir = ghostty_dir(env);
    let roots = match path {
        Some(p) => {
            let text = read(&p)?;
            vec![GhosttyFile {
                label: label(&p, home),
                path: p,
                text,
            }]
        }
        None => {
            let mut candidates: Vec<PathBuf> = Vec::new();
            if let Some(dir) = &dir {
                candidates.push(dir.join("config"));
                candidates.push(dir.join("config.ghostty"));
            }
            if cfg!(target_os = "macos")
                && let Some(home) = home
            {
                let app = home.join(GHOSTTY_APP_SUPPORT);
                candidates.push(app.join("config"));
                candidates.push(app.join("config.ghostty"));
            }
            let mut roots = Vec::new();
            for c in &candidates {
                match lookup(c, home) {
                    Lookup::Found(f) => roots.push(f),
                    Lookup::NotFound => {}
                    Lookup::Failed(why) => return Err(Failure::Io(why)),
                }
            }
            if roots.is_empty() {
                let looked: Vec<String> = candidates.iter().map(|c| label(c, home)).collect();
                return Err(Failure::Io(format!(
                    "no Ghostty config found (looked for {}); give the path to the config file",
                    looked.join(", ")
                )));
            }
            roots
        }
    };
    let (files, include_report) =
        ghostty::follow_includes(roots, home, &mut |p: &Path| lookup(p, home), &|p: &Path| {
            fs::canonicalize(p)
        });
    read_from.extend(files.iter().map(|f| clean_middle(&f.label, 200)));

    let themes_dir = dir.map(|d| d.join("themes"));
    let mut find_theme = |name: &str| {
        let path = match (name.strip_prefix("~/"), home) {
            (Some(tail), Some(home)) => home.join(tail),
            _ if Path::new(name).is_absolute() => PathBuf::from(name),
            _ => match &themes_dir {
                Some(d) => d.join(name),
                None => return Lookup::NotFound,
            },
        };
        match lookup(&path, home) {
            Lookup::Found(mut f) => {
                f.label = file_name(&f.path);
                Lookup::Found(f)
            }
            other => other,
        }
    };
    let mut import = ghostty::convert(&files, &mut find_theme);
    let mut report = include_report;
    report.extend(import.report);
    import.report = report;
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
            Err(Failure::Io(why) | Failure::Usage(why)) => Lookup::Failed(why),
        },
    }
}

/// 打印用的路径：家目录换成 `~`。config-file 的相对路径取过 realpath，家目录本身带符号链接
/// 时（比如 macOS 的 /var → /private/var）也要认得出来，所以再拿家目录的 realpath 比一次。
fn label(path: &Path, home: Option<&Path>) -> String {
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

/// `kelp import itermcolors PATH`：只导入主题。
fn itermcolors_import(path: Option<PathBuf>) -> Result<Import, Failure> {
    let path =
        path.ok_or_else(|| Failure::Usage("give the path to the .itermcolors file".into()))?;
    let shown = shown(&path);
    let bytes =
        input::read_limited(&path).map_err(|e| read_failure(&shown, e, "a color preset"))?;
    if bytes.starts_with(b"bplist") {
        return Err(Failure::Io(format!(
            "{shown} is a binary plist; convert it first with: plutil -convert xml1 -o converted.itermcolors <file>"
        )));
    }
    let text =
        String::from_utf8(bytes).map_err(|_| Failure::Io(format!("{shown} is not UTF-8 text")))?;
    Ok(itermcolors::convert(&file_name(&path), &text))
}

/// 只导入主题时，怎么在配置里用：一个主题写名字，两个（浅色、深色）写成跟随系统。
fn use_with(stems: &[String]) -> Option<String> {
    match stems {
        [one] => Some(format!("theme = \"{one}\"")),
        [light, dark] => Some(format!(
            "theme = {{ light = \"{light}\", dark = \"{dark}\" }}"
        )),
        _ => None,
    }
}

fn file_name(path: &Path) -> String {
    path.file_name()
        .map(|n| n.to_string_lossy().into_owned())
        .unwrap_or_else(|| path.display().to_string())
}

fn read(path: &Path) -> Result<String, Failure> {
    let shown = shown(path);
    let bytes = input::read_limited(path).map_err(|e| read_failure(&shown, e, "a config file"))?;
    String::from_utf8(bytes).map_err(|_| Failure::Io(format!("{shown} is not UTF-8 text")))
}

fn read_failure(shown: &str, err: ReadError, what: &str) -> Failure {
    Failure::Io(match err {
        ReadError::NotRegular => format!("{shown} is not a regular file"),
        ReadError::TooLarge => format!("{shown} is too large to be {what}"),
        ReadError::Io(e) => format!("cannot read {shown}: {e}"),
    })
}

/// 报告里显示的路径。很长时截掉中间，文件名留着。
fn shown(p: &Path) -> String {
    clean_middle(&p.display().to_string(), 200)
}

fn preview(import: &Import, dir: &Path, out: &mut dyn Write, err: &mut dyn Write) {
    let (stems, config) = write::plan(import, dir);
    let _ = writeln!(err);
    match import.config_text(&stems) {
        Some(text) => {
            let _ = write!(out, "{text}");
            for (t, stem) in import.themes.iter().zip(&stems) {
                let path = dir.join("themes").join(format!("{stem}.toml"));
                if stem != &t.stem {
                    let _ = writeln!(
                        err,
                        "{}.toml already exists with other content, so the theme would be saved as {}",
                        t.stem,
                        shown(&path)
                    );
                } else {
                    let _ = writeln!(err, "Theme to write: {}", shown(&path));
                }
            }
            if let Some(config) = config {
                let _ = writeln!(err, "Config to write: {}", shown(&config));
            }
        }
        None => {
            // 只导入主题：stdout 是主题文件本身。
            for (t, stem) in import.themes.iter().zip(&stems) {
                let _ = write!(out, "{}", t.text);
                let path = dir.join("themes").join(format!("{stem}.toml"));
                let _ = writeln!(err, "Theme to write: {}", shown(&path));
            }
            if let Some(hint) = use_with(&stems) {
                let _ = writeln!(err, "Use it with: {hint}");
            }
        }
    }
    let _ = writeln!(
        err,
        "Nothing was written. Run again with --write to write these files."
    );
}

fn write_out(import: &Import, dir: &Path, out: &mut dyn Write, err: &mut dyn Write) -> u8 {
    let w = write::write(import, dir);
    let _ = writeln!(err);
    for placed in w.themes.iter().chain(&w.config) {
        let line = match placed {
            Placed::Wrote(p) => format!("Wrote {}", shown(p)),
            Placed::Reused(p) => format!("Already there with the same content: {}", shown(p)),
        };
        let _ = writeln!(out, "{line}");
    }
    for (t, stem) in import.themes.iter().zip(&w.stems) {
        if stem != &t.stem {
            let _ = writeln!(
                err,
                "{}.toml already exists with other content, so the theme was saved as {stem}.toml",
                t.stem
            );
        }
    }
    if import.settings.is_none()
        && let Some(hint) = use_with(&w.stems)
    {
        let _ = writeln!(err, "Use it with: {hint}");
    }
    if let Some(Placed::Wrote(p) | Placed::Reused(p)) = &w.config
        && p.file_name().is_some_and(|n| n != "config.toml")
    {
        let _ = writeln!(
            err,
            "config.toml already exists. Merge {} into it yourself.",
            shown(p)
        );
    }
    if w.failed.is_empty() {
        return 0;
    }
    for (what, e) in &w.failed {
        let _ = writeln!(
            err,
            "kelp import: could not write {}: {e}",
            clean(what, 200)
        );
    }
    1
}
