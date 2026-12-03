//! `sotty import …`（`docs/design/sotty-shell.md` §9.3）。`sotty` 命令只把 `import` 后面的参数交给
//! [`main`]；路径和环境变量都从 [`Env`] 来，测试里换成临时目录。
//!
//! 不加 `--write` 时一个文件都不写：stdout 是生成的配置（或者主题），stderr 是报告。

use std::io::{self, Write};
use std::path::{Path, PathBuf};
use std::process::ExitCode;

use crate::load::{self, shown};
use crate::report::clean;
use crate::write::{self, Placed};
use crate::{Import, Origin, config_dir};

pub use crate::load::Env;

pub const USAGE: &str = "\
Usage:
  sotty import otty [<path>] [--write]
      Convert Otty's settings (default ~/.config/otty/config.toml) or one .ottytheme file.
  sotty import ghostty [<path>] [--write]
      Convert Ghostty's settings (default: the config files Ghostty reads) and the themes
      they use, from ~/.config/ghostty/themes or Ghostty.app, or one Ghostty theme file.
  sotty import ghostty --themes [<folder>] [--write]
      Convert every theme Ghostty has (its own and ~/.config/ghostty/themes), or every
      theme in <folder>, so you can pick them in Sotty.
  sotty import itermcolors <path> [--write]
      Convert an iTerm2 color preset (.itermcolors) to a Sotty theme.
  Without --write, prints the result and writes nothing.
";

/// `sotty import` 的入口，`args` 是 `import` 后面的参数。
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
            let _ = writeln!(err, "sotty import: {msg}");
            let _ = write!(err, "{USAGE}");
            2
        }
        Err(Failure::Io(msg)) => {
            let _ = writeln!(err, "sotty import: {msg}");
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
    let mut all_themes = false;
    let mut path: Option<PathBuf> = None;
    for &arg in rest {
        match arg {
            "--write" => write_files = true,
            "--themes" if format == "ghostty" => all_themes = true,
            _ if arg.starts_with('-') => {
                return Err(Failure::Usage(format!("unknown option {}", clean(arg, 40))));
            }
            _ if path.is_none() => path = Some(PathBuf::from(arg)),
            _ => return Err(Failure::Usage("give at most one path".into())),
        }
    }
    let mut read_from: Vec<String> = Vec::new();
    let import = match format {
        "otty" => load::otty(path, env).map_err(Failure::Io)?,
        "ghostty" if all_themes => {
            load::ghostty_themes(path, env, &mut read_from).map_err(Failure::Io)?
        }
        "ghostty" => load::ghostty(path, env, &mut read_from).map_err(Failure::Io)?,
        "itermcolors" => {
            let path = path
                .ok_or_else(|| Failure::Usage("give the path to the .itermcolors file".into()))?;
            load::itermcolors(&path).map_err(Failure::Io)?
        }
        other => {
            return Err(Failure::Usage(format!(
                "unknown format {}",
                clean(other, 40)
            )));
        }
    };
    let dir = config_dir(env.xdg_config_home.as_deref(), env.home.as_deref()).ok_or_else(|| {
        Failure::Io("cannot find the Sotty config directory; HOME is not set".into())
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

/// 主题多于这么多个（`--themes`）时，不一个一个列出来。
const LISTED: usize = 2;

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

fn preview(import: &Import, dir: &Path, out: &mut dyn Write, err: &mut dyn Write) {
    let (stems, config) = write::plan(import, dir);
    let _ = writeln!(err);
    match import.config_text(&stems, Origin::Command) {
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
        None if import.themes.len() > LISTED => {
            for (t, stem) in import.themes.iter().zip(&stems) {
                if stem != &t.stem {
                    let _ = writeln!(
                        err,
                        "{}.toml already exists with other content, so the theme would be saved as {stem}.toml",
                        t.stem
                    );
                }
            }
            let _ = writeln!(
                err,
                "Themes to write: {} in {}",
                stems.len(),
                shown(&dir.join("themes"))
            );
        }
        None => {
            // 只导入主题：stdout 是主题文件本身。
            for (t, stem) in import.themes.iter().zip(&stems) {
                let _ = write!(out, "{}", t.text(Origin::Command));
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
    let listed: &[Placed] = if w.themes.len() > LISTED {
        let wrote = w
            .themes
            .iter()
            .filter(|p| matches!(p, Placed::Wrote(_)))
            .count();
        let _ = writeln!(
            out,
            "Wrote {wrote} themes in {} ({} already there with the same content)",
            shown(&dir.join("themes")),
            w.themes.len() - wrote
        );
        &[]
    } else {
        &w.themes
    };
    for placed in listed.iter().chain(&w.config) {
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
            "sotty import: could not write {}: {e}",
            clean(what, 200)
        );
    }
    1
}
