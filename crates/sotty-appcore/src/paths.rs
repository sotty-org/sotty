//! 资源路径：shell integration 的脚本目录和命令行工具（`docs/design/macos-shell.md` §3.9）。
//!
//! Swift 外壳从自己的 bundle 里取好交进来（[`Paths::from_host`]），winit 前端按可执行文件的
//! 位置推断（[`Paths::infer`]）。Session 持有一份，开 tab 时交给 [`crate::shell_integration::injection`]，
//! 启动时交给 [`crate::bin_dir::setup`]。显式传值而不是设一个全局目录：没有"必须赶在第一次用之前设"
//! 的顺序问题，测试也能直接给临时目录。

use std::path::{Path, PathBuf};

use log::warn;

use crate::shell_integration::ScriptDirs;

/// 找不到的项是 None：新 tab 不注入 shell integration、不设 `SOTTY_BIN_DIR`。
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Paths {
    /// 各 shell 的脚本目录。
    pub scripts: ScriptDirs,
    /// 命令行工具。
    pub cli: Option<PathBuf>,
}

/// 不在 .app 里时找脚本的回退目录：编译时的 crate 目录（测试，以及不在 .app 里跑的开发构建）。
/// 打包构建（`package-macos.sh` 设 `SOTTY_PACKAGED=1`）里没有：路径字面量不进二进制，strings
/// 检查不用放行。
const CRATE_DIR: Option<&str> = match option_env!("SOTTY_PACKAGED") {
    None => Some(env!("CARGO_MANIFEST_DIR")),
    Some(_) => None,
};

impl Paths {
    /// 宿主给的路径：`resources_dir` 是 bundle 的 Resources 目录，脚本在它下面的
    /// `shell-integration/<shell>`；`cli` 是命令行工具本身。不合格（没给、没有入口文件、不是普通
    /// 文件、就是本进程的可执行文件）的记成 None，写一条 warn，不按可执行文件的位置再推断。
    pub fn from_host(resources_dir: Option<&Path>, cli: Option<&Path>) -> Paths {
        let exe = std::env::current_exe().and_then(std::fs::canonicalize).ok();
        Self::from_host_with(resources_dir, cli, exe.as_deref())
    }

    fn from_host_with(
        resources_dir: Option<&Path>,
        cli: Option<&Path>,
        exe: Option<&Path>,
    ) -> Paths {
        let scripts = match resources_dir {
            Some(resources) => {
                let scripts = ScriptDirs::in_root(&resources.join("shell-integration"));
                let missing = scripts.missing();
                if !missing.is_empty() {
                    warn!(
                        "shell integration scripts for {} not found in {}; new tabs of those shells start without them",
                        missing.join(", "),
                        resources.display()
                    );
                }
                scripts
            }
            None => {
                warn!(
                    "the host gave no resources directory; new tabs start without shell integration"
                );
                ScriptDirs::default()
            }
        };
        let cli = match cli {
            Some(cli) => {
                let usable = is_tool(cli, exe);
                if !usable {
                    warn!(
                        "command line tool {} is not a file other than the app; SOTTY_BIN_DIR is not set",
                        cli.display()
                    );
                }
                usable.then(|| cli.to_owned())
            }
            None => {
                warn!("the host gave no command line tool; SOTTY_BIN_DIR is not set");
                None
            }
        };
        Paths { scripts, cli }
    }

    /// 按本进程可执行文件的位置推断：在 `*.app/Contents/MacOS/` 里时脚本只认
    /// `Contents/Resources/shell-integration`；不在 .app 里时，用编译时 crate 目录下的，
    /// 打包构建没有这条回退。命令行工具在可执行文件同目录下找 `sotty-cli`，再找 `sotty`。
    pub fn infer() -> Paths {
        let exe = std::env::current_exe().and_then(std::fs::canonicalize);
        let scripts =
            crate::shell_integration::find_dirs(exe.as_deref().ok(), CRATE_DIR.map(Path::new));
        let missing = scripts.missing();
        if !missing.is_empty() {
            let why = if CRATE_DIR.is_none() {
                " (packaged builds look for them only inside the app bundle)"
            } else {
                ""
            };
            warn!(
                "shell integration scripts for {} not found{why}; new tabs of those shells start without them",
                missing.join(", ")
            );
        }
        Paths {
            scripts,
            cli: infer_cli(exe),
        }
    }
}

#[cfg(unix)]
fn infer_cli(exe: std::io::Result<PathBuf>) -> Option<PathBuf> {
    use crate::bin_dir::ENV;
    let exe = match exe {
        Ok(exe) => exe,
        Err(err) => {
            warn!("command line tool not linked, cannot locate the app: {err}");
            return None;
        }
    };
    let cli = crate::bin_dir::find_cli(&exe);
    if cli.is_none() {
        warn!(
            "command line tool not found next to {}; {ENV} is not set",
            exe.display()
        );
    }
    cli
}

#[cfg(not(unix))]
fn infer_cli(_exe: std::io::Result<PathBuf>) -> Option<PathBuf> {
    None
}

#[cfg(unix)]
fn is_tool(cli: &Path, exe: Option<&Path>) -> bool {
    crate::bin_dir::is_other_file(
        cli,
        exe.and_then(|exe| std::fs::metadata(exe).ok()).as_ref(),
    )
}

#[cfg(not(unix))]
fn is_tool(cli: &Path, _exe: Option<&Path>) -> bool {
    std::fs::metadata(cli).is_ok_and(|meta| meta.is_file())
}

#[cfg(test)]
mod tests {
    use std::fs;

    use super::*;

    fn tool(dir: &Path, name: &str) -> PathBuf {
        let path = dir.join(name);
        fs::write(&path, "#!/bin/sh\n").unwrap();
        path
    }

    #[test]
    fn the_host_scripts_need_a_zshrc() {
        let tmp = tempfile::tempdir().unwrap();
        let resources = tmp.path().join("Resources");
        let zsh = resources.join("shell-integration/zsh");
        fs::create_dir_all(&zsh).unwrap();
        let got = |res| Paths::from_host_with(res, None, None).scripts.zsh;
        assert_eq!(got(Some(&resources)), None);
        fs::write(zsh.join(".zshrc"), "").unwrap();
        assert_eq!(got(Some(&resources)), Some(zsh));
        assert_eq!(got(None), None);
        // 给的是脚本目录本身而不是 Resources：不认，也不往下找。
        assert_eq!(got(Some(&resources.join("shell-integration/zsh"))), None);
    }

    /// bash、fish 各自看自己的入口文件，一种缺了不影响别的。
    #[test]
    fn the_host_scripts_are_found_per_shell() {
        let tmp = tempfile::tempdir().unwrap();
        let resources = tmp.path().join("Resources");
        let root = resources.join("shell-integration");
        for dir in ["bash", "fish"] {
            fs::create_dir_all(root.join(dir)).unwrap();
        }
        let got = || Paths::from_host_with(Some(&resources), None, None).scripts;
        assert_eq!(got(), ScriptDirs::default());
        fs::write(root.join("bash/sotty.bash"), "").unwrap();
        assert_eq!(
            got(),
            ScriptDirs {
                bash: Some(root.join("bash")),
                ..Default::default()
            }
        );
        fs::write(root.join("fish/sotty.fish"), "").unwrap();
        assert_eq!(got().fish, Some(root.join("fish")));
        assert_eq!(got().missing(), ["zsh"]);
    }

    #[test]
    fn the_host_tool_must_be_a_file_other_than_the_app() {
        let tmp = tempfile::tempdir().unwrap();
        let exe = tool(tmp.path(), "Sotty");
        let cli = tool(tmp.path(), "sotty-cli");
        let got = |cli: Option<&Path>| Paths::from_host_with(None, cli, Some(&exe)).cli;
        assert_eq!(got(Some(&cli)), Some(cli.clone()));
        assert_eq!(got(None), None);
        assert_eq!(got(Some(&tmp.path().join("missing"))), None);
        assert_eq!(got(Some(tmp.path())), None, "a directory");
        assert_eq!(got(Some(&exe)), None, "the app itself");
        // 硬链接到 app 的也是 app 自己。
        let linked = tmp.path().join("linked");
        fs::hard_link(&exe, &linked).unwrap();
        assert_eq!(got(Some(&linked)), None);
        // 不知道 app 在哪时只看是不是普通文件。
        assert_eq!(
            Paths::from_host_with(None, Some(&linked), None).cli,
            Some(linked)
        );
    }

    /// 测试不在 .app 里：脚本回退到 crate 目录下的。`cargo test --release` 也一样，日常用的
    /// release 构建不能丢掉 shell integration。
    #[test]
    fn infer_falls_back_to_the_crate_unless_packaged() {
        let got = Paths::infer().scripts;
        let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("shell-integration");
        assert_eq!(
            got,
            ScriptDirs {
                zsh: Some(root.join("zsh")),
                bash: Some(root.join("bash")),
                fish: Some(root.join("fish")),
            }
        );
    }
}
