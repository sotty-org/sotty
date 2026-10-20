//! `kelp import …`（`docs/design/kelp-shell.md` §9.3）。`kelp` 命令只把 `import` 后面的参数交给
//! [`main`]；路径和环境变量都从 [`Env`] 来，测试里换成临时目录。
//!
//! 不加 `--write` 时一个文件都不写：stdout 是生成的配置（或者主题），stderr 是报告。

use std::ffi::OsString;
use std::fs;
use std::io::{self, Write};
use std::path::{Path, PathBuf};
use std::process::ExitCode;

use crate::otty::{self, OttyTheme};
use crate::report::clean;
use crate::write::{self, Placed};
use crate::{Import, config_dir};

/// 读的文件最多这么大：配置和主题都只有几 KB，再大多半是读错了文件。
const MAX_FILE_BYTES: u64 = 1 << 20;

pub const USAGE: &str = "\
Usage:
  kelp import otty [<path>] [--write]
      Convert Otty's settings (default ~/.config/otty/config.toml) or one .ottytheme file.
      Without --write, prints the result and writes nothing.
";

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
    let import = match format {
        "otty" => otty_import(path, env)?,
        "ghostty" | "itermcolors" => {
            return Err(Failure::Usage(format!(
                "importing from {format} is not available yet"
            )));
        }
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

fn file_name(path: &Path) -> String {
    path.file_name()
        .map(|n| n.to_string_lossy().into_owned())
        .unwrap_or_else(|| path.display().to_string())
}

fn read(path: &Path) -> Result<String, Failure> {
    let shown = clean(&path.display().to_string(), 200);
    let meta = fs::metadata(path).map_err(|e| Failure::Io(format!("cannot read {shown}: {e}")))?;
    if meta.len() > MAX_FILE_BYTES {
        return Err(Failure::Io(format!(
            "{shown} is too large to be a config file"
        )));
    }
    fs::read_to_string(path).map_err(|e| Failure::Io(format!("cannot read {shown}: {e}")))
}

fn shown(p: &Path) -> String {
    clean(&p.display().to_string(), 200)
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
            // 只导入一个主题：stdout 是主题文件本身。
            for (t, stem) in import.themes.iter().zip(&stems) {
                let _ = write!(out, "{}", t.text);
                let path = dir.join("themes").join(format!("{stem}.toml"));
                let _ = writeln!(
                    err,
                    "Theme to write: {}\nUse it with: theme = \"{stem}\"",
                    shown(&path)
                );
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
    if import.settings.is_none() {
        for stem in &w.stems {
            let _ = writeln!(err, "Use it with: theme = \"{stem}\"");
        }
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
