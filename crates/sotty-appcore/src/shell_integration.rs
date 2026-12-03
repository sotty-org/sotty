//! shell integration：新 tab 起默认 shell 时注入 Sotty 的脚本，发 OSC 7、OSC 133 和标题。
//! - zsh：把 `ZDOTDIR` 指到 Sotty 的脚本目录，脚本先照常加载用户自己的启动文件，再装上 hook，
//!   最后把 `ZDOTDIR` 还原；
//! - bash：作为登录 shell 时不认 `--init-file`，所以改用 argv[0] `bash` 加 `--init-file`，脚本
//!   自己按登录 shell 的顺序读用户的文件；
//! - fish：4.0 起自己发这些序列，`-C` 只把命令行工具的目录加进 PATH。
//!
//! 设计见 docs/design/shell-integration.md，脚本在 `shell-integration/<shell>/`。

use std::ffi::OsStr;
use std::path::{Path, PathBuf};

use sotty_term::pty::Argv0;

/// 各 shell 的脚本目录。找不到的是 None，那种 shell 不注入。
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct ScriptDirs {
    /// 里面有 `.zshrc`。
    pub zsh: Option<PathBuf>,
    /// 里面有 `sotty.bash`。
    pub bash: Option<PathBuf>,
    /// 里面有 `sotty.fish`。
    pub fish: Option<PathBuf>,
}

impl ScriptDirs {
    /// `root` 是 `shell-integration` 目录。每种 shell 的子目录里有它的入口文件才算。
    pub fn in_root(root: &Path) -> ScriptDirs {
        let dir = |shell: &str, entry: &str| {
            let dir = root.join(shell);
            dir.join(entry).is_file().then_some(dir)
        };
        ScriptDirs {
            zsh: dir("zsh", ".zshrc"),
            bash: dir("bash", "sotty.bash"),
            fish: dir("fish", "sotty.fish"),
        }
    }

    /// 缺了的 shell 的名字，写 warn 用。
    pub fn missing(&self) -> Vec<&'static str> {
        let ScriptDirs { zsh, bash, fish } = self;
        [("zsh", zsh), ("bash", bash), ("fish", fish)]
            .into_iter()
            .filter(|(_, dir)| dir.is_none())
            .map(|(name, _)| name)
            .collect()
    }
}

/// 起默认 shell 时要加的东西：环境变量、shell 后面的参数、argv[0]。不注入时是默认值（没有
/// 变量和参数，登录 shell），和不经过这里一样。
#[derive(Clone, Default, PartialEq, Eq)]
pub struct Injection {
    pub env: Vec<(String, String)>,
    pub args: Vec<String>,
    pub argv0: Argv0,
}

// 值里有安装路径和用户的 ZDOTDIR：环境变量只给名字，参数只给个数。
impl std::fmt::Debug for Injection {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        let Self { env, args, argv0 } = self;
        let env: Vec<&str> = env.iter().map(|(name, _)| name.as_str()).collect();
        f.debug_struct("Injection")
            .field("env_names", &env)
            .field("args_len", &args.len())
            .field("argv0", argv0)
            .finish()
    }
}

/// 新 tab 的默认 shell 要怎么注入。`shell` 是最终会启动的 shell，按文件名认 `zsh`、`bash`、
/// `fish`，别的不注入。`inherited_zdotdir` 是 Sotty 自己环境里的 `ZDOTDIR`，空值当作没设。路径
/// 不是 UTF-8 时不注入（环境变量和参数按 `String` 传）。
pub fn injection(
    enabled: bool,
    shell: &Path,
    dirs: &ScriptDirs,
    inherited_zdotdir: Option<&OsStr>,
) -> Injection {
    if !enabled {
        return Injection::default();
    }
    match shell.file_name().and_then(OsStr::to_str) {
        Some("zsh") => Injection {
            env: zsh_env(dirs.zsh.as_deref(), inherited_zdotdir),
            ..Default::default()
        },
        Some("bash") => bash(dirs.bash.as_deref()),
        Some("fish") => fish(dirs.fish.as_deref()),
        _ => Injection::default(),
    }
}

/// zsh 的环境变量；`dir` 是脚本目录。
fn zsh_env(dir: Option<&Path>, inherited_zdotdir: Option<&OsStr>) -> Vec<(String, String)> {
    let Some(dir) = dir.and_then(Path::to_str) else {
        return Vec::new();
    };
    let user = match inherited_zdotdir.filter(|z| !z.is_empty()) {
        Some(zdotdir) => match zdotdir.to_str() {
            Some(zdotdir) => ("SOTTY_USER_ZDOTDIR", zdotdir),
            None => return Vec::new(),
        },
        None => ("SOTTY_ZDOTDIR_UNSET", "1"),
    };
    [("ZDOTDIR", dir), ("SOTTY_INJECTION", "1"), user]
        .into_iter()
        .map(|(key, value)| (key.to_owned(), value.to_owned()))
        .collect()
}

/// bash：`bash --init-file <dir>/sotty.bash`。macOS 上默认 shell 本来是登录 shell，SOTTY_BASH_LOGIN
/// 让脚本照登录 shell 的顺序读用户的文件；别的平台本来就不是，脚本读 `~/.bashrc`。
fn bash(dir: Option<&Path>) -> Injection {
    let Some(dir) = dir.and_then(Path::to_str) else {
        return Injection::default();
    };
    let mut env = vec![("SOTTY_INJECTION".to_owned(), "1".to_owned())];
    if cfg!(target_os = "macos") {
        env.push(("SOTTY_BASH_LOGIN".to_owned(), "1".to_owned()));
    }
    Injection {
        env,
        args: vec!["--init-file".to_owned(), format!("{dir}/sotty.bash")],
        argv0: Argv0::Name,
    }
}

/// fish：`fish -C 'source <dir>/sotty.fish'`，仍是登录 shell（fish 作为登录 shell 也执行 `-C`）。
fn fish(dir: Option<&Path>) -> Injection {
    let Some(dir) = dir.and_then(Path::to_str) else {
        return Injection::default();
    };
    let script = fish_quote(&format!("{dir}/sotty.fish"));
    Injection {
        args: vec!["-C".to_owned(), format!("source {script}")],
        ..Default::default()
    }
}

/// fish 的单引号串：里面只有 `\` 和 `'` 要加反斜杠。
fn fish_quote(s: &str) -> String {
    format!("'{}'", s.replace('\\', "\\\\").replace('\'', "\\'"))
}

/// 可执行文件在 `*.app/Contents/MacOS/` 里时用 `Contents/Resources/shell-integration`，否则用
/// `fallback`（编译时的 crate 目录，`cargo run`、测试；打包构建没有）下的。
pub(crate) fn find_dirs(exe: Option<&Path>, fallback: Option<&Path>) -> ScriptDirs {
    let bundle = exe
        .and_then(Path::parent)
        .filter(|dir| dir.ends_with("Contents/MacOS"))
        .and_then(Path::parent);
    let root = match bundle {
        Some(contents) => contents.join("Resources/shell-integration"),
        None => match fallback {
            Some(fallback) => fallback.join("shell-integration"),
            None => return ScriptDirs::default(),
        },
    };
    ScriptDirs::in_root(&root)
}

#[cfg(test)]
mod bash_fish_tests;

#[cfg(test)]
mod tests {
    use super::*;

    fn pairs(env: &[(String, String)]) -> Vec<(&str, &str)> {
        env.iter().map(|(k, v)| (k.as_str(), v.as_str())).collect()
    }

    /// 只给了 zsh 目录时的 [`injection`] 的环境变量（原来的 `env`）。
    fn env(
        enabled: bool,
        shell: &Path,
        dir: Option<&Path>,
        inherited_zdotdir: Option<&OsStr>,
    ) -> Vec<(String, String)> {
        let dirs = ScriptDirs {
            zsh: dir.map(Path::to_owned),
            ..Default::default()
        };
        injection(enabled, shell, &dirs, inherited_zdotdir).env
    }

    fn find_zsh_dir(exe: Option<&Path>, fallback: Option<&Path>) -> Option<PathBuf> {
        find_dirs(exe, fallback).zsh
    }

    #[test]
    fn env_only_for_zsh_when_enabled() {
        let dir = Path::new("/Sotty.app/Contents/Resources/shell-integration/zsh");
        let unset = vec![
            ("ZDOTDIR", dir.to_str().unwrap()),
            ("SOTTY_INJECTION", "1"),
            ("SOTTY_ZDOTDIR_UNSET", "1"),
        ];
        for zsh in ["/bin/zsh", "/opt/homebrew/bin/zsh", "zsh"] {
            assert_eq!(pairs(&env(true, Path::new(zsh), Some(dir), None)), unset);
        }
        for other in [
            "/bin/bash",
            "/opt/homebrew/bin/fish",
            "/bin/zsh5",
            "/bin/sh",
            "",
        ] {
            assert!(
                env(true, Path::new(other), Some(dir), None).is_empty(),
                "{other}"
            );
        }
        assert!(env(false, Path::new("/bin/zsh"), Some(dir), None).is_empty());
        assert!(env(true, Path::new("/bin/zsh"), None, None).is_empty());
    }

    #[test]
    fn env_passes_the_inherited_zdotdir_on() {
        let dir = Path::new("/a dir/zsh");
        let got = env(
            true,
            Path::new("/bin/zsh"),
            Some(dir),
            Some(OsStr::new("/Users/me/.config/zsh")),
        );
        assert_eq!(
            pairs(&got),
            [
                ("ZDOTDIR", "/a dir/zsh"),
                ("SOTTY_INJECTION", "1"),
                ("SOTTY_USER_ZDOTDIR", "/Users/me/.config/zsh"),
            ]
        );
        // 空的 ZDOTDIR 当作没设
        let got = env(true, Path::new("/bin/zsh"), Some(dir), Some(OsStr::new("")));
        assert_eq!(got[2], ("SOTTY_ZDOTDIR_UNSET".to_owned(), "1".to_owned()));
    }

    #[test]
    fn env_skips_paths_that_are_not_utf8() {
        use std::os::unix::ffi::OsStrExt;
        let bad = OsStr::from_bytes(b"/tmp/\xff");
        let zsh = Path::new("/bin/zsh");
        assert!(env(true, zsh, Some(Path::new(bad)), None).is_empty());
        assert!(env(true, zsh, Some(Path::new("/ok")), Some(bad)).is_empty());
    }

    fn all_dirs(root: &str) -> ScriptDirs {
        let root = Path::new(root);
        ScriptDirs {
            zsh: Some(root.join("zsh")),
            bash: Some(root.join("bash")),
            fish: Some(root.join("fish")),
        }
    }

    fn strings(items: &[&str]) -> Vec<String> {
        items.iter().map(|s| s.to_string()).collect()
    }

    /// zsh 只加环境变量：没有参数，仍是登录 shell，和加 bash、fish 以前一样。
    #[test]
    fn zsh_gets_only_environment_variables() {
        let dirs = all_dirs("/Sotty.app/Contents/Resources/shell-integration");
        let got = injection(true, Path::new("/bin/zsh"), &dirs, None);
        assert_eq!(
            got,
            Injection {
                env: vec![
                    (
                        "ZDOTDIR".to_owned(),
                        "/Sotty.app/Contents/Resources/shell-integration/zsh".to_owned()
                    ),
                    ("SOTTY_INJECTION".to_owned(), "1".to_owned()),
                    ("SOTTY_ZDOTDIR_UNSET".to_owned(), "1".to_owned()),
                ],
                args: Vec::new(),
                argv0: Argv0::Login,
            }
        );
    }

    #[test]
    fn bash_reads_sottys_init_file_as_a_non_login_shell() {
        let dirs = all_dirs("/a dir/shell-integration");
        for bash in ["/bin/bash", "/opt/homebrew/bin/bash", "bash"] {
            let got = injection(true, Path::new(bash), &dirs, Some(OsStr::new("/z")));
            let mut env = vec![("SOTTY_INJECTION", "1")];
            if cfg!(target_os = "macos") {
                env.push(("SOTTY_BASH_LOGIN", "1"));
            }
            assert_eq!(pairs(&got.env), env, "{bash}");
            assert_eq!(
                got.args,
                strings(&["--init-file", "/a dir/shell-integration/bash/sotty.bash"])
            );
            assert_eq!(got.argv0, Argv0::Name);
        }
    }

    #[test]
    fn fish_sources_sottys_file_after_its_config() {
        let dirs = all_dirs(r"/it's \ here/shell-integration");
        let got = injection(true, Path::new("/opt/homebrew/bin/fish"), &dirs, None);
        assert_eq!(
            got,
            Injection {
                env: Vec::new(),
                args: strings(&[
                    "-C",
                    r"source '/it\'s \\ here/shell-integration/fish/sotty.fish'"
                ]),
                argv0: Argv0::Login,
            }
        );
    }

    /// 关掉、不认识的 shell、没有那种 shell 的目录、路径不是 UTF-8：都和不注入一样。
    #[test]
    fn no_injection_looks_like_a_plain_login_shell() {
        use std::os::unix::ffi::OsStrExt;
        let none = Injection::default();
        assert_eq!(none.argv0, Argv0::Login);
        assert!(none.env.is_empty() && none.args.is_empty());
        let dirs = all_dirs("/r");
        for shell in ["/bin/zsh", "/bin/bash", "/opt/homebrew/bin/fish"] {
            assert_eq!(
                injection(false, Path::new(shell), &dirs, None),
                none,
                "{shell}"
            );
            assert_eq!(
                injection(true, Path::new(shell), &ScriptDirs::default(), None),
                none,
                "{shell}"
            );
        }
        for other in [
            "/bin/sh",
            "/bin/zsh5",
            "/bin/bash3",
            "/usr/bin/nu",
            "/bin/fish.sh",
            "",
        ] {
            assert_eq!(
                injection(true, Path::new(other), &dirs, None),
                none,
                "{other}"
            );
        }
        let bad = Path::new(OsStr::from_bytes(b"/tmp/\xff"));
        let bad_dirs = ScriptDirs {
            zsh: Some(bad.join("zsh")),
            bash: Some(bad.join("bash")),
            fish: Some(bad.join("fish")),
        };
        for shell in ["/bin/zsh", "/bin/bash", "/opt/homebrew/bin/fish"] {
            assert_eq!(
                injection(true, Path::new(shell), &bad_dirs, None),
                none,
                "{shell}"
            );
        }
    }

    /// Debug 进日志：不带安装路径和用户的 ZDOTDIR。
    #[test]
    fn injection_debug_leaves_out_paths() {
        let dirs = all_dirs("/Users/me/secret");
        for shell in ["/bin/zsh", "/bin/bash", "/opt/homebrew/bin/fish"] {
            let got = injection(
                true,
                Path::new(shell),
                &dirs,
                Some(OsStr::new("/Users/me/zdot")),
            );
            let shown = format!("{got:?}");
            assert!(
                !shown.contains("secret") && !shown.contains("zdot"),
                "{shown}"
            );
        }
        let shown = format!("{:?}", injection(true, Path::new("/bin/bash"), &dirs, None));
        assert!(
            shown.contains("args_len: 2") && shown.contains("argv0: Name"),
            "{shown}"
        );
    }

    #[test]
    fn each_shell_needs_its_own_entry_file() {
        let root = tempfile::tempdir().unwrap();
        let root = root.path();
        assert_eq!(ScriptDirs::in_root(root), ScriptDirs::default());
        let entries = [
            ("zsh", ".zshrc"),
            ("bash", "sotty.bash"),
            ("fish", "sotty.fish"),
        ];
        for (dir, own) in entries {
            std::fs::create_dir_all(root.join(dir)).unwrap();
            // 别的 shell 的入口文件放进来不算
            for (_, other) in entries.iter().filter(|(_, file)| *file != own) {
                std::fs::write(root.join(dir).join(other), "").unwrap();
            }
        }
        assert_eq!(ScriptDirs::in_root(root).missing(), ["zsh", "bash", "fish"]);
        std::fs::write(root.join("bash/sotty.bash"), "").unwrap();
        let got = ScriptDirs::in_root(root);
        assert_eq!(got.bash, Some(root.join("bash")));
        assert_eq!(got.missing(), ["zsh", "fish"]);
        std::fs::write(root.join("zsh/.zshrc"), "").unwrap();
        std::fs::write(root.join("fish/sotty.fish"), "").unwrap();
        assert!(ScriptDirs::in_root(root).missing().is_empty());
    }

    #[test]
    fn finds_the_scripts_in_the_bundle_or_the_crate() {
        let root = tempfile::tempdir().unwrap();
        let make = |dir: &Path| {
            std::fs::create_dir_all(dir).unwrap();
            std::fs::write(dir.join(".zshrc"), "").unwrap();
        };
        let app = root.path().join("Sotty.app/Contents");
        let manifest = root.path().join("crate");
        let exe = app.join("MacOS/Sotty");
        let other_exe = root.path().join("target/debug/sotty");

        assert_eq!(find_zsh_dir(Some(&exe), Some(&manifest)), None);
        make(&manifest.join("shell-integration/zsh"));
        // 在 .app 里只认 Resources 下的
        assert_eq!(find_zsh_dir(Some(&exe), Some(&manifest)), None);
        make(&app.join("Resources/shell-integration/zsh"));
        assert_eq!(
            find_zsh_dir(Some(&exe), Some(&manifest)),
            Some(app.join("Resources/shell-integration/zsh"))
        );
        assert_eq!(
            find_zsh_dir(Some(&other_exe), Some(&manifest)),
            Some(manifest.join("shell-integration/zsh"))
        );
        assert_eq!(
            find_zsh_dir(None, Some(&manifest)),
            Some(manifest.join("shell-integration/zsh"))
        );
        // 打包构建没有回退：不在 .app 里就没有，在 .app 里照旧。
        assert_eq!(find_zsh_dir(Some(&other_exe), None), None);
        assert_eq!(find_zsh_dir(None, None), None);
        assert_eq!(
            find_zsh_dir(Some(&exe), None),
            Some(app.join("Resources/shell-integration/zsh"))
        );
    }

    #[test]
    fn the_crate_ships_the_scripts() {
        let dirs = find_dirs(None, Some(Path::new(env!("CARGO_MANIFEST_DIR"))));
        let zsh = dirs.zsh.unwrap();
        for file in [
            ".zshenv",
            ".zprofile",
            ".zshrc",
            ".zlogin",
            "LICENSE-vscode.txt",
        ] {
            assert!(zsh.join(file).is_file(), "{file}");
        }
        let bash = dirs.bash.unwrap();
        for file in ["sotty.bash", "LICENSE-vscode.txt"] {
            assert!(bash.join(file).is_file(), "bash/{file}");
        }
        assert!(dirs.fish.unwrap().join("sotty.fish").is_file());
    }

    /// Xcode 工程拷的、许可脚本登记的都是这个 crate 下的目录：目录再挪时，不用打包就能发现脚本漏改。
    ///
    /// 按原样匹配脚本里的文本：工程 Run Script 里的 `$SRCROOT/../<目录>`（由
    /// scripts/gen-xcodeproj.py 生成），third-party-licenses.sh 里以 `|<目录>/<shell>/LICENSE-vscode.txt`
    /// 结尾的行（zsh 和 bash 是移植的）。脚本换了写法（比如换成变量），这个测试要一起改。
    #[test]
    fn the_scripts_point_at_this_crate() {
        let manifest = Path::new(env!("CARGO_MANIFEST_DIR"))
            .canonicalize()
            .unwrap();
        let root = manifest.parent().and_then(Path::parent).unwrap();
        let dir = manifest
            .strip_prefix(root)
            .unwrap()
            .join("shell-integration");
        let dir = dir.to_str().unwrap();
        let read =
            |script: &str| std::fs::read_to_string(root.join("scripts").join(script)).unwrap();
        let pbxproj =
            std::fs::read_to_string(root.join("macos/Sotty.xcodeproj/project.pbxproj")).unwrap();
        assert!(
            pbxproj.contains(&format!("src=\\\"$SRCROOT/../{dir}\\\"")),
            "the Xcode project does not copy {dir}"
        );
        let licenses = read("third-party-licenses.sh");
        for shell in ["zsh", "bash"] {
            assert!(
                licenses.contains(&format!("|{dir}/{shell}/LICENSE-vscode.txt\n")),
                "third-party-licenses.sh does not register {dir}/{shell}"
            );
        }
    }

    /// Xcode 工程的 Run Script 逐个文件拷脚本，输入输出也逐个声明（脚本沙盒只让碰声明过的）。
    /// 这里加了文件、工程没跟着改，Swift 外壳的包里就少文件，只有打包后才会发现。
    #[test]
    fn the_xcode_project_copies_every_script() {
        let manifest = Path::new(env!("CARGO_MANIFEST_DIR"));
        let pbxproj =
            std::fs::read_to_string(manifest.join("../../macos/Sotty.xcodeproj/project.pbxproj"))
                .unwrap();
        let mut files: Vec<String> = ["zsh", "bash", "fish"]
            .into_iter()
            .flat_map(|shell| {
                std::fs::read_dir(manifest.join("shell-integration").join(shell))
                    .unwrap()
                    .map(move |e| {
                        format!("{shell}/{}", e.unwrap().file_name().into_string().unwrap())
                    })
            })
            .collect();
        files.sort();
        // shellScript 在 pbxproj 里是一行带转义的字符串：`for file in a b c; do`。
        let list = pbxproj
            .split_once("for file in ")
            .and_then(|(_, rest)| rest.split_once("; do"))
            .unwrap()
            .0;
        let mut copied: Vec<&str> = list.split_whitespace().collect();
        copied.sort();
        assert_eq!(copied, files);
        for file in &files {
            for declared in [
                format!("\"$(SRCROOT)/../crates/sotty-appcore/shell-integration/{file}\""),
                format!(
                    "\"$(TARGET_BUILD_DIR)/$(UNLOCALIZED_RESOURCES_FOLDER_PATH)/shell-integration/{file}\""
                ),
            ] {
                assert!(pbxproj.contains(&declared), "{declared} is not declared");
            }
        }
    }

    /// 用真实的 zsh 经 PTY 跑。`env -i` 起一个干净的环境：HOME 是临时目录，不读用户的 rc，
    /// 也不继承跑测试的终端的 `TERM_PROGRAM`、`ZDOTDIR`。
    mod zsh {
        use std::io::{ErrorKind, Read, Write};
        use std::path::{Path, PathBuf};
        use std::time::{Duration, Instant};

        use sotty_term::pty::{self, Options, PtySize, Shell};

        const ZSH: &str = "/bin/zsh";
        /// 把 zsh 的状态打成一行。`$((6*7))` 让结果行以 `42R` 开头，和回显的命令行区分开。
        const REPORT: &str = r#"print -r -- "$((6*7))R|${ZDOTDIR-unset}|${(t)ZDOTDIR-}|${HISTFILE-}|${(j:,:)${(k)parameters[(I)SOTTY_*]}}|$(env | grep -c -e SOTTY_ -e ZDOTDIR)""#;

        pub struct Home {
            _dir: tempfile::TempDir,
            /// 物理路径：zsh 的 $PWD 是 /private/var/…，HOME 要和它一致，`%~` 才缩写成 `~`。
            path: PathBuf,
        }

        impl Home {
            pub fn new() -> Option<Self> {
                if !Path::new(ZSH).exists() {
                    eprintln!("skipped: no {ZSH}");
                    return None;
                }
                let dir = tempfile::tempdir().unwrap();
                let path = dir.path().canonicalize().unwrap();
                Some(Home { _dir: dir, path })
            }

            pub fn path(&self) -> &Path {
                &self.path
            }

            /// 在 `dir`（相对 HOME）下写四个启动文件，每个把自己的名字记进 `$HOME/log`，
            /// `extra` 追加在对应文件末尾。
            pub fn rc_files(&self, dir: &str, extra: &[(&str, &str)]) -> PathBuf {
                let dir = self.path().join(dir);
                std::fs::create_dir_all(&dir).unwrap();
                for name in [".zshenv", ".zprofile", ".zshrc", ".zlogin"] {
                    let more: String = extra
                        .iter()
                        .filter(|(file, _)| *file == name)
                        .map(|(_, text)| format!("{text}\n"))
                        .collect();
                    std::fs::write(
                        dir.join(name),
                        format!("print -r -- {name} >> \"$HOME/log\"\n{more}"),
                    )
                    .unwrap();
                }
                dir
            }

            pub fn log(&self) -> Vec<String> {
                std::fs::read_to_string(self.path().join("log"))
                    .unwrap_or_default()
                    .lines()
                    .map(str::to_owned)
                    .collect()
            }

            /// 照 Sotty 的方式注入（`inherited` 是 Sotty 环境里的 ZDOTDIR），跑 `args`，依次输入
            /// `lines`，最后 `exit`。返回 PTY 上的全部输出。
            pub fn run(&self, inherited: Option<&Path>, args: &[&str], lines: &[&str]) -> Vec<u8> {
                self.run_with(&[], inherited, args, lines)
            }

            /// 同 [`Home::run`]，另外把 `extra` 放进 zsh 的环境（Sotty 给 pane 设的其他变量）。
            pub fn run_with(
                &self,
                extra: &[(&str, &str)],
                inherited: Option<&Path>,
                args: &[&str],
                lines: &[&str],
            ) -> Vec<u8> {
                let dir = super::find_zsh_dir(None, Some(Path::new(env!("CARGO_MANIFEST_DIR"))));
                let injected = super::env(
                    true,
                    Path::new(ZSH),
                    dir.as_deref(),
                    inherited.map(Path::as_os_str),
                );
                assert!(!injected.is_empty());
                let home = self.path().to_str().unwrap();
                let mut env_args = vec![
                    "-i".to_owned(),
                    format!("HOME={home}"),
                    "PATH=/usr/bin:/bin".to_owned(),
                    "TERM=xterm-256color".to_owned(),
                    "LANG=en_US.UTF-8".to_owned(),
                    format!("USER={}", std::env::var("USER").unwrap_or_default()),
                ];
                if let Some(inherited) = inherited {
                    env_args.push(format!("ZDOTDIR={}", inherited.display()));
                }
                env_args.extend(extra.iter().map(|(k, v)| format!("{k}={v}")));
                env_args.extend(injected.iter().map(|(k, v)| format!("{k}={v}")));
                env_args.push(ZSH.to_owned());
                env_args.extend(args.iter().map(|a| a.to_string()));
                let options = Options {
                    shell: Some(Shell::new("/usr/bin/env".to_owned(), env_args)),
                    working_directory: Some(self.path().to_owned()),
                    drain_on_exit: true,
                    ..Default::default()
                };
                let size = PtySize {
                    num_lines: 24,
                    num_cols: 200,
                    cell_width: 8,
                    cell_height: 16,
                };
                let pty = pty::new(&options, size).unwrap();
                let mut file = pty.file().try_clone().unwrap();
                let mut input: String = lines.iter().map(|l| format!("{l}\n")).collect();
                input.push_str("exit\n");
                // 先输入的字节留在 tty 里，zsh 读完启动文件再读。
                if args.contains(&"-i") || args.is_empty() {
                    file.write_all(input.as_bytes()).unwrap();
                }
                let mut out = Vec::new();
                let deadline = Instant::now() + Duration::from_secs(15);
                let mut buf = [0u8; 4096];
                loop {
                    match file.read(&mut buf) {
                        Ok(0) => break,
                        Ok(n) => out.extend_from_slice(&buf[..n]),
                        Err(e) if e.kind() == ErrorKind::WouldBlock => {
                            assert!(
                                Instant::now() < deadline,
                                "zsh did not exit: {}",
                                String::from_utf8_lossy(&out)
                            );
                            std::thread::sleep(Duration::from_millis(10));
                        }
                        // 子进程关掉 slave 后 macOS 报 EIO
                        Err(_) => break,
                    }
                }
                // zsh 不能往脚本目录里写东西（历史、.zcompdump）：打包后那是签过名的 .app。
                let mut names: Vec<String> = std::fs::read_dir(dir.as_deref().unwrap())
                    .unwrap()
                    .map(|e| e.unwrap().file_name().to_string_lossy().into_owned())
                    .collect();
                names.sort();
                assert_eq!(
                    names,
                    [
                        ".zlogin",
                        ".zprofile",
                        ".zshenv",
                        ".zshrc",
                        "LICENSE-vscode.txt"
                    ]
                );
                out
            }
        }

        pub fn report_line() -> String {
            REPORT.to_owned()
        }

        /// 结果行：`[ZDOTDIR, 类型, HISTFILE, SOTTY_* 变量, env 里的个数]`。
        pub fn report(out: &[u8]) -> Vec<String> {
            let text = String::from_utf8_lossy(out);
            let line = text
                .split(['\r', '\n'])
                .find_map(|l| l.split_once("42R|").map(|(_, rest)| rest.to_owned()))
                .unwrap_or_else(|| panic!("no report in {text:?}"));
            line.split('|').map(str::to_owned).collect()
        }

        /// 按顺序抽出 OSC 序列的内容（BEL 结尾）。
        pub fn oscs(out: &[u8]) -> Vec<String> {
            let text = String::from_utf8_lossy(out);
            let mut found = Vec::new();
            let mut rest = &*text;
            while let Some(start) = rest.find("\x1b]") {
                rest = &rest[start + 2..];
                let Some(end) = rest.find('\x07') else { break };
                found.push(rest[..end].to_owned());
                rest = &rest[end + 1..];
            }
            found
        }
    }

    use zsh::{Home, oscs, report, report_line};

    const LOGIN: &[&str] = &["-l", "-i"];

    #[test]
    fn login_shell_reads_every_user_file_once_and_restores_zdotdir() {
        let Some(home) = Home::new() else { return };
        home.rc_files(".", &[]);
        let out = home.run(None, LOGIN, &[&report_line()]);
        assert_eq!(home.log(), [".zshenv", ".zprofile", ".zshrc", ".zlogin"]);
        let h = home.path().display();
        assert_eq!(
            report(&out),
            [
                "unset".to_owned(),
                String::new(),
                format!("{h}/.zsh_history"),
                "SOTTY_SHELL_INTEGRATION".to_owned(),
                "0".to_owned(),
            ]
        );
    }

    #[test]
    fn an_inherited_zdotdir_with_spaces_comes_back_exported() {
        let Some(home) = Home::new() else { return };
        let user = home.rc_files("my zsh", &[]);
        let out = home.run(Some(&user), LOGIN, &[&report_line()]);
        assert_eq!(home.log(), [".zshenv", ".zprofile", ".zshrc", ".zlogin"]);
        let r = report(&out);
        assert_eq!(r[0], user.display().to_string());
        assert_eq!(r[1], "scalar-export");
        assert_eq!(r[2], format!("{}/.zsh_history", user.display()));
        // env 里只有用户自己的 ZDOTDIR
        assert_eq!(r[4], "1");
    }

    #[test]
    fn a_zdotdir_set_in_the_users_zshenv_is_kept_unexported() {
        let Some(home) = Home::new() else { return };
        home.rc_files(".", &[(".zshenv", "ZDOTDIR=\"$HOME/cfg\"")]);
        // 用户的 .zprofile、.zshrc 里看到的 ZDOTDIR 是用户的（compinit 的 .zcompdump 写在那里）
        let cfg = home.rc_files(
            "cfg",
            &[
                (
                    ".zprofile",
                    "print -r -- \"profile sees $ZDOTDIR\" >> \"$HOME/log\"",
                ),
                (
                    ".zshrc",
                    "print -r -- \"rc sees $ZDOTDIR\" >> \"$HOME/log\"",
                ),
            ],
        );
        let out = home.run(None, LOGIN, &[&report_line()]);
        assert_eq!(
            home.log(),
            [
                ".zshenv".to_owned(),
                ".zprofile".to_owned(),
                format!("profile sees {}", cfg.display()),
                ".zshrc".to_owned(),
                format!("rc sees {}", cfg.display()),
                ".zlogin".to_owned(),
            ]
        );
        let r = report(&out);
        assert_eq!(r[..2], [cfg.display().to_string(), "scalar".to_owned()]);
        assert_eq!(r[4], "0");
    }

    /// 继承的 ZDOTDIR=cfg，cfg/.zshenv 里 unset ZDOTDIR：和普通 zsh 一样，之后从 HOME 读，最后
    /// ZDOTDIR 是 unset 的。
    #[test]
    fn a_zdotdir_unset_by_the_users_zshenv_falls_back_to_home() {
        let Some(home) = Home::new() else { return };
        home.rc_files(".", &[]);
        let cfg = home.path().join("cfg");
        std::fs::create_dir(&cfg).unwrap();
        std::fs::write(
            cfg.join(".zshenv"),
            "print -r -- cfg/.zshenv >> \"$HOME/log\"\nunset ZDOTDIR\n",
        )
        .unwrap();
        let out = home.run(Some(&cfg), LOGIN, &[&report_line()]);
        assert_eq!(
            home.log(),
            ["cfg/.zshenv", ".zprofile", ".zshrc", ".zlogin"]
        );
        let r = report(&out);
        assert_eq!(
            r[..3],
            [
                "unset".to_owned(),
                String::new(),
                format!("{}/.zsh_history", home.path().display())
            ]
        );
        assert_eq!(r[4], "0");
    }

    /// 用户的文件里开了 NO_UNSET：后面的文件照样都读，ZDOTDIR 和 HISTFILE 照样还原，历史不会
    /// 写进 Sotty 的目录（打包后就是 .app 里）。
    #[test]
    fn nounset_in_the_users_files_does_not_stop_startup() {
        for file in [".zshenv", ".zprofile"] {
            let Some(home) = Home::new() else { return };
            home.rc_files(".", &[(file, "setopt nounset")]);
            let out = home.run(None, LOGIN, &[&report_line()]);
            assert_eq!(
                home.log(),
                [".zshenv", ".zprofile", ".zshrc", ".zlogin"],
                "{file}"
            );
            let r = report(&out);
            assert_eq!(r[0], "unset", "{file}");
            assert_eq!(
                r[2],
                format!("{}/.zsh_history", home.path().display()),
                "{file}"
            );
            assert_eq!(r[3], "SOTTY_SHELL_INTEGRATION", "{file}");
            assert!(oscs(&out).iter().any(|s| s == "133;C"), "{file}: hooks run");
        }
        // 没有 .zshrc 时 zsh 会读 Sotty 的 .zlogin，它也不能被 NO_UNSET 打断
        let Some(home) = Home::new() else { return };
        let dir = home.rc_files(".", &[(".zprofile", "setopt nounset")]);
        std::fs::remove_file(dir.join(".zshrc")).unwrap();
        let out = home.run(None, LOGIN, &[&report_line()]);
        assert_eq!(home.log(), [".zshenv", ".zprofile", ".zlogin"]);
        assert_eq!(report(&out)[0], "unset");
    }

    #[test]
    fn without_a_user_zshrc_the_user_zlogin_still_runs() {
        let Some(home) = Home::new() else { return };
        let dir = home.rc_files(".", &[]);
        std::fs::remove_file(dir.join(".zshrc")).unwrap();
        let out = home.run(None, LOGIN, &[&report_line()]);
        assert_eq!(home.log(), [".zshenv", ".zprofile", ".zlogin"]);
        assert_eq!(report(&out)[0], "unset");
        assert_eq!(report(&out)[3], "SOTTY_SHELL_INTEGRATION");
    }

    #[test]
    fn no_rcs_in_the_users_zshenv_restores_right_away() {
        let Some(home) = Home::new() else { return };
        home.rc_files(".", &[(".zshenv", "setopt no_rcs")]);
        let out = home.run(None, LOGIN, &[&report_line()]);
        assert_eq!(home.log(), [".zshenv"]);
        let r = report(&out);
        assert_eq!(r[0], "unset");
        assert_eq!(r[3], "", "no Sotty variables at all");
        assert_eq!(r[4], "0");
        assert!(!oscs(&out).iter().any(|s| s.starts_with("133;")));
    }

    /// `print` 出来的 PATH：`4$((1+1))<tag>|` 让结果行以 `42<tag>|` 开头，和回显的命令行区分开。
    fn printed_path(out: &[u8], tag: &str) -> Vec<String> {
        let text = String::from_utf8_lossy(out);
        let marker = format!("42{tag}|");
        let line = text
            .split(['\r', '\n'])
            .find_map(|l| l.split_once(&marker).map(|(_, rest)| rest.to_owned()))
            .unwrap_or_else(|| panic!("no {marker} in {text:?}"));
        line.split(':').map(str::to_owned).collect()
    }

    fn print_path(tag: &str) -> String {
        format!("print -r -- \"4$((1+1)){tag}|$PATH\"")
    }

    /// $SOTTY_BIN_DIR 在第一个提示符时加到 PATH 最前面：用户的 .zshrc、.zlogin 重设 PATH 也盖不掉，
    /// 之后的提示符不再加，子 shell 继承 PATH 但不再加一次。
    #[test]
    fn the_sotty_bin_dir_goes_first_in_path_once() {
        let Some(home) = Home::new() else { return };
        let bin = home.path().join("sotty-bin");
        std::fs::create_dir(&bin).unwrap();
        let bin = bin.to_str().unwrap();
        home.rc_files(
            ".",
            &[
                (".zshrc", "PATH=/usr/bin:/bin:/usr/sbin"),
                (".zlogin", "path=(/sbin $path)"),
            ],
        );
        let child = format!("/bin/zsh -c '{}'", print_path("C"));
        let out = home.run_with(
            &[("SOTTY_BIN_DIR", bin)],
            None,
            LOGIN,
            &[
                &print_path("A"),
                &print_path("B"),
                &child,
                "path=(${path:#$SOTTY_BIN_DIR})",
                &print_path("D"),
            ],
        );
        let expected = [bin, "/sbin", "/usr/bin", "/bin", "/usr/sbin"];
        assert_eq!(printed_path(&out, "A"), expected);
        assert_eq!(printed_path(&out, "B"), expected);
        assert_eq!(printed_path(&out, "C"), expected);
        // 用户自己拿掉以后，之后的提示符不再加回来。
        assert_eq!(printed_path(&out, "D"), expected[1..]);
        // 非登录 shell 不读 .zlogin，同样在最前面。
        let out = home.run_with(
            &[("SOTTY_BIN_DIR", bin)],
            None,
            &["-i"],
            &[&print_path("A")],
        );
        assert_eq!(
            printed_path(&out, "A"),
            [bin, "/usr/bin", "/bin", "/usr/sbin"]
        );
    }

    /// 用户自己已经把它放进 PATH：不挪也不重复。没设、不是目录：PATH 不动。
    #[test]
    fn the_sotty_bin_dir_is_added_only_when_missing_and_present() {
        let Some(home) = Home::new() else { return };
        let bin = home.path().join("sotty-bin");
        std::fs::create_dir(&bin).unwrap();
        let bin = bin.to_str().unwrap();
        home.rc_files(".", &[(".zshrc", &format!("PATH=/usr/bin:{bin}:/bin"))]);
        let run = |extra: &[(&str, &str)]| {
            printed_path(&home.run_with(extra, None, LOGIN, &[&print_path("A")]), "A")
        };
        assert_eq!(run(&[("SOTTY_BIN_DIR", bin)]), ["/usr/bin", bin, "/bin"]);
        assert_eq!(run(&[]), ["/usr/bin", bin, "/bin"]);
        let missing = home.path().join("missing");
        assert_eq!(
            run(&[("SOTTY_BIN_DIR", missing.to_str().unwrap())]),
            ["/usr/bin", bin, "/bin"]
        );
        let file = home.path().join("log");
        assert_eq!(
            run(&[("SOTTY_BIN_DIR", file.to_str().unwrap())]),
            ["/usr/bin", bin, "/bin"]
        );
        assert_eq!(run(&[("SOTTY_BIN_DIR", "")]), ["/usr/bin", bin, "/bin"]);
        // 写法不同（多了 //）的同一个目录：按规范化的路径比，已经在 PATH 里就不加。
        let doubled = bin.replacen("/sotty-bin", "//sotty-bin", 1);
        assert_eq!(
            run(&[("SOTTY_BIN_DIR", &doubled)]),
            ["/usr/bin", bin, "/bin"]
        );
    }

    /// 加进 PATH 的是去掉 // 的路径，不解析符号链接。
    #[test]
    fn the_sotty_bin_dir_is_added_without_double_slashes() {
        let Some(home) = Home::new() else { return };
        let bin = home.path().join("sotty-bin");
        std::fs::create_dir(&bin).unwrap();
        std::os::unix::fs::symlink(&bin, home.path().join("link")).unwrap();
        home.rc_files(".", &[(".zshrc", "PATH=/usr/bin:/bin")]);
        let home_str = home.path().to_str().unwrap();
        let given = format!("{home_str}//link/");
        let out = home.run_with(
            &[("SOTTY_BIN_DIR", &given)],
            None,
            LOGIN,
            &[&print_path("A")],
        );
        assert_eq!(
            printed_path(&out, "A"),
            [&format!("{home_str}/link"), "/usr/bin", "/bin"]
        );
    }

    /// PATH 里的空项（等于当前目录）原样保留。
    #[test]
    fn adding_the_sotty_bin_dir_keeps_empty_path_entries() {
        let Some(home) = Home::new() else { return };
        let bin = home.path().join("sotty-bin");
        std::fs::create_dir(&bin).unwrap();
        let bin = bin.to_str().unwrap();
        home.rc_files(".", &[(".zshrc", "PATH=:/usr/bin::/bin")]);
        let out = home.run_with(&[("SOTTY_BIN_DIR", bin)], None, LOGIN, &[&print_path("A")]);
        assert_eq!(printed_path(&out, "A"), [bin, "", "/usr/bin", "", "/bin"]);
    }

    /// 用户 PATH 里的那一项写法不同（`bin//`、`bin/.`）：规范化以后是同一个目录，不再加。
    #[test]
    fn the_sotty_bin_dir_written_differently_in_path_is_not_added() {
        let Some(home) = Home::new() else { return };
        let bin = home.path().join("sotty-bin");
        std::fs::create_dir(&bin).unwrap();
        let bin = bin.to_str().unwrap();
        for entry in [format!("{bin}//"), format!("{bin}/.")] {
            home.rc_files(".", &[(".zshrc", &format!("PATH=/usr/bin:{entry}:/bin"))]);
            let out = home.run_with(&[("SOTTY_BIN_DIR", bin)], None, LOGIN, &[&print_path("A")]);
            assert_eq!(
                printed_path(&out, "A"),
                ["/usr/bin", entry.as_str(), "/bin"]
            );
        }
    }

    /// 目录名里有 `:`：放进 PATH 会变成两项，不加。
    #[test]
    fn a_sotty_bin_dir_with_a_colon_is_left_out() {
        let Some(home) = Home::new() else { return };
        let bin = home.path().join("sotty:bin");
        std::fs::create_dir(&bin).unwrap();
        home.rc_files(".", &[(".zshrc", "PATH=/usr/bin:/bin")]);
        let out = home.run_with(
            &[("SOTTY_BIN_DIR", bin.to_str().unwrap())],
            None,
            LOGIN,
            &[&print_path("A")],
        );
        assert_eq!(printed_path(&out, "A"), ["/usr/bin", "/bin"]);
    }

    /// 像 direnv 那样，在自己的 precmd 里记下第一次看到的 PATH、之后放回去：Sotty 的目录要在它
    /// 记之前就加好，否则第二个提示符起就没了。它把自己放在 precmd_functions 最前面，和 direnv
    /// 的 hook 一样。
    #[test]
    fn a_precmd_that_restores_path_keeps_the_sotty_bin_dir() {
        let Some(home) = Home::new() else { return };
        let bin = home.path().join("sotty-bin");
        std::fs::create_dir(&bin).unwrap();
        let bin = bin.to_str().unwrap();
        let restore = r#"PATH=/usr/bin:/bin
__restore_path() { if [[ -z ${saved_path-} ]]; then saved_path=$PATH; else PATH=$saved_path; fi }
precmd_functions=(__restore_path ${precmd_functions[@]})"#;
        home.rc_files(".", &[(".zshrc", restore)]);
        let out = home.run_with(
            &[("SOTTY_BIN_DIR", bin)],
            None,
            LOGIN,
            &[&print_path("A"), &print_path("B")],
        );
        assert_eq!(printed_path(&out, "A"), [bin, "/usr/bin", "/bin"]);
        assert_eq!(printed_path(&out, "B"), [bin, "/usr/bin", "/bin"]);
    }

    #[test]
    fn children_of_the_users_files_inherit_nothing() {
        let Some(home) = Home::new() else { return };
        let grab = "env > \"$HOME/env-rc\"; /bin/zsh -c 'env > \"$HOME/env-child\"'";
        home.rc_files(
            ".",
            &[(".zshenv", "env > \"$HOME/env-zshenv\""), (".zshrc", grab)],
        );
        home.run(None, LOGIN, &[]);
        for name in ["env-zshenv", "env-rc", "env-child"] {
            let env = std::fs::read_to_string(home.path().join(name)).unwrap();
            assert!(
                !env.contains("SOTTY_") && !env.contains("ZDOTDIR"),
                "{name}: {env}"
            );
        }
    }

    #[test]
    fn a_non_interactive_zsh_restores_before_running() {
        let Some(home) = Home::new() else { return };
        home.rc_files(".", &[]);
        let out = home.run(None, &["-c", &report_line()], &[]);
        assert_eq!(home.log(), [".zshenv"]);
        let r = report(&out);
        assert_eq!(r[0], "unset");
        assert_eq!(r[3], "");
        assert_eq!(r[4], "0");
    }

    #[test]
    fn a_non_login_shell_restores_at_the_end_of_zshrc() {
        let Some(home) = Home::new() else { return };
        home.rc_files(".", &[]);
        let out = home.run(None, &["-i"], &[&report_line()]);
        assert_eq!(home.log(), [".zshenv", ".zshrc"]);
        let r = report(&out);
        assert_eq!(r[0], "unset");
        assert_eq!(r[3], "SOTTY_SHELL_INTEGRATION");
    }

    #[test]
    fn a_histfile_set_by_the_user_is_left_alone() {
        // 不读 /etc/zshrc（Homebrew 的 zsh 也不读）：用户在 .zprofile 设的 HISTFILE 不能被改掉
        let Some(home) = Home::new() else { return };
        home.rc_files(
            ".",
            &[
                (".zshenv", "setopt no_global_rcs"),
                (".zprofile", "HISTFILE=/dev/null"),
            ],
        );
        assert_eq!(
            report(&home.run(None, LOGIN, &[&report_line()]))[2],
            "/dev/null"
        );
        // 也没设时保持没设
        let home = Home::new().unwrap();
        home.rc_files(".", &[(".zshenv", "setopt no_global_rcs")]);
        assert_eq!(report(&home.run(None, LOGIN, &[&report_line()]))[2], "");
    }

    #[test]
    fn prompts_commands_and_directories_are_marked() {
        let Some(home) = Home::new() else { return };
        home.rc_files(".", &[(".zshrc", "PS1='> '")]);
        std::fs::create_dir_all(home.path().join("a b/é")).unwrap();
        let out = home.run(None, LOGIN, &["cd 'a b/é'", "true", "false", ""]);
        let text = String::from_utf8_lossy(&out);
        // 加载阶段 Sotty 不输出：第一个 OSC 之前没有别的 OSC，而它来自 precmd
        let seq: Vec<String> = oscs(&out)
            .into_iter()
            .filter(|s| s.starts_with("133;") || s.starts_with("7;") || s.starts_with("2;"))
            .collect();
        let host = |path: &str| {
            let s = seq
                .iter()
                .find(|s| s.starts_with("7;") && s.ends_with(path));
            assert!(s.is_some(), "no OSC 7 ending {path}: {seq:?}");
        };
        host(&home.path().display().to_string());
        host("/a%20b/%C3%A9");
        assert!(seq[0].starts_with("7;file://"), "{seq:?}");
        assert_eq!(seq[1], "2;~");
        // 命令的标记：C、标题、D 和退出码
        let commands: Vec<&str> = seq
            .iter()
            .map(String::as_str)
            .filter(|s| s.starts_with("133;C") || s.starts_with("133;D") || s.starts_with("2;"))
            .filter(|s| *s != "2;~" && !s.starts_with("2;~/"))
            .collect();
        assert_eq!(
            commands,
            [
                "133;C",
                "2;cd 'a b/é'",
                "133;D;0",
                "133;C",
                "2;true",
                "133;D;0",
                "133;C",
                "2;false",
                "133;D;1",
                // 空行：没有 C 和 D
                "133;C",
                "2;exit",
            ],
            "{text:?}"
        );
        // 提示符两边各一个标记
        assert!(text.contains("\x1b]133;A\x07> \x1b]133;B\x07"), "{text:?}");
        assert!(!text.contains("\x1b]133;A\x07\x1b]133;A\x07"), "{text:?}");
    }

    /// OSC 7 的路径编码：只有安全字符时原样输出（快路径），否则走替换，两种都要和逐字节
    /// 百分号编码的结果一模一样。直接用 `zsh -f` 调 `.zshrc` 里的函数，cd 进真实的目录。
    /// 仓库里 `.zshrc` 的 `__sotty_update_cwd` 原文。没有 /bin/zsh 时是 `None`。
    #[cfg(unix)]
    fn update_cwd_function() -> Option<String> {
        if !Path::new("/bin/zsh").exists() {
            eprintln!("skipped: no /bin/zsh");
            return None;
        }
        let rc = std::fs::read_to_string(
            Path::new(env!("CARGO_MANIFEST_DIR")).join("shell-integration/zsh/.zshrc"),
        )
        .unwrap();
        let start = rc.find("__sotty_update_cwd() {").unwrap();
        let end = start + rc[start..].find("\n}\n").unwrap() + 3;
        Some(rc[start..end].to_owned())
    }

    #[cfg(unix)]
    #[test]
    fn cwd_is_percent_encoded_byte_by_byte() {
        use std::ffi::OsStr;
        use std::os::unix::ffi::OsStrExt;

        let Some(function) = update_cwd_function() else {
            return;
        };
        let zsh = Path::new("/bin/zsh");

        let tmp = tempfile::tempdir().unwrap();
        // 物理路径，和 cd 以后的 $PWD 一致
        let base = tmp.path().canonicalize().unwrap();
        let names: [&[u8]; 8] = [
            b"plain/a-b_c.d~e",
            b"a b",
            b"50%",
            "测试 图".as_bytes(),
            b"two\nlines",
            b"q'\"`$!*?[]{}()<>|&;#^\\",
            b"\xff\x01\x7f",
            // 快路径的字符和要编码的字符在同一个路径里：替换用的字符集漏掉哪个都会被抓到
            b"a-b_c.d~e f",
        ];
        let mut dirs: Vec<PathBuf> = names
            .iter()
            .map(|name| base.join(OsStr::from_bytes(name)))
            .collect();
        // 每个字节值各一个目录（'/' 除外）
        dirs.extend(
            (1..=255u8)
                .filter(|&b| b != b'/')
                .map(|b| base.join(OsStr::from_bytes(&[b'x', b, b'y']))),
        );
        for dir in &dirs {
            // APFS 只接受 UTF-8 的文件名（EILSEQ）。这样的路径下面直接设 $PWD。
            if let Err(err) = std::fs::create_dir_all(dir) {
                assert_eq!(err.raw_os_error(), Some(libc::EILSEQ), "{dir:?}: {err}");
            }
        }

        let script = format!(
            "{function}HOST=h\nfor d in \"$@\"; do if [[ -d $d ]]; then builtin cd -q -- \"$d\"; else PWD=$d; fi; __sotty_update_cwd; print -n '\\0'; done"
        );
        let out = std::process::Command::new(zsh)
            .args(["-f", "-c", &script, "zsh"])
            .args(&dirs)
            .output()
            .unwrap();
        assert!(
            out.status.success(),
            "{}",
            String::from_utf8_lossy(&out.stderr)
        );
        let got: Vec<&[u8]> = out
            .stdout
            .strip_suffix(b"\0")
            .unwrap()
            .split(|&b| b == 0)
            .collect();
        assert_eq!(got.len(), dirs.len());

        let encode = |path: &Path| {
            let mut seq = b"\x1b]7;file://h".to_vec();
            for &b in path.as_os_str().as_bytes() {
                if b.is_ascii_alphanumeric() || b"/._~-".contains(&b) {
                    seq.push(b);
                } else {
                    seq.extend(format!("%{b:02X}").bytes());
                }
            }
            seq.push(0x07);
            seq
        };
        for (dir, got) in dirs.iter().zip(&got) {
            assert_eq!(
                String::from_utf8_lossy(got),
                String::from_utf8_lossy(&encode(dir)),
                "{dir:?}"
            );
            assert_eq!(*got, encode(dir), "{dir:?}");
        }
        // 快路径原样输出；其余几个按字节编码
        let tail = |i: usize| {
            String::from_utf8_lossy(got[i])
                .rsplit_once('/')
                .unwrap()
                .1
                .to_owned()
        };
        assert_eq!(tail(0), "a-b_c.d~e\x07");
        assert_eq!(tail(2), "50%25\x07");
        assert_eq!(tail(3), "%E6%B5%8B%E8%AF%95%20%E5%9B%BE\x07");
        assert_eq!(tail(4), "two%0Alines\x07");
        assert_eq!(tail(6), "%FF%01%7F\x07");
        assert_eq!(tail(7), "a-b_c.d~e%20f\x07");
    }

    /// 替换用的 `(#m)` 会设 MATCH、MBEGIN、MEND。用户把 MATCH 设成整数或只读时，编码照样对，
    /// 用户原来的值也不变。直接调用，不经过管道（管道里是子 shell，看不出改没改）。
    #[cfg(unix)]
    #[test]
    fn cwd_encoding_leaves_the_users_match_alone() {
        let Some(function) = update_cwd_function() else {
            return;
        };
        let cases = [
            ("typeset -i MATCH=5", "5|integer|unset|unset"),
            ("typeset -r MATCH=keep", "keep|scalar-readonly|unset|unset"),
            ("MATCH=keep MBEGIN=1 MEND=2", "keep|scalar|1|2"),
        ];
        for (setup, kept) in cases {
            let script = format!(
                "{function}HOST=h\n{setup}\nPWD='/a b~c'\n__sotty_update_cwd\nprint -rn -- \"|$MATCH|${{(t)MATCH}}|${{MBEGIN-unset}}|${{MEND-unset}}\""
            );
            let out = std::process::Command::new("/bin/zsh")
                .args(["-f", "-c", &script])
                .output()
                .unwrap();
            assert_eq!(
                String::from_utf8_lossy(&out.stdout),
                format!("\x1b]7;file://h/a%20b~c\x07|{kept}"),
                "{setup}: {}",
                String::from_utf8_lossy(&out.stderr)
            );
            assert!(
                out.stderr.is_empty(),
                "{setup}: {}",
                String::from_utf8_lossy(&out.stderr)
            );
        }
    }

    #[test]
    fn titles_are_cut_to_one_line_of_100_characters() {
        let Some(home) = Home::new() else { return };
        home.rc_files(".", &[]);
        let long = format!(": {}", "x".repeat(150));
        let out = home.run(None, LOGIN, &[&long]);
        let title = format!("2;{}", &long[..100]);
        assert!(oscs(&out).contains(&title), "{:?}", oscs(&out));
    }

    /// 命令行里的控制字符不进标题：BEL 会提前结束 OSC 2，后面的字就漏到屏幕上。
    #[test]
    fn titles_drop_control_characters() {
        let Some(home) = Home::new() else { return };
        home.rc_files(".", &[]);
        // 往 PTY 里提前敲控制字符不可靠（tty 的规范模式会先处理 ^V），所以直接调设标题的函数，
        // 参数里是真的 BEL 和 ESC。
        let out = home.run(None, LOGIN, &[r"__sotty_title $'x\ay\e[1mz'"]);
        assert!(
            oscs(&out).iter().any(|s| s == "2;xy[1mz"),
            "{:?}",
            oscs(&out)
        );
    }

    #[test]
    fn a_framework_that_rebuilds_ps1_is_wrapped_once_per_prompt() {
        let Some(home) = Home::new() else { return };
        // 框架的 precmd 每次都重写 PS1，排在 Sotty 前面。p10k 不是这样，见下一个测试。
        let rewrite = "fw() { PS1='fw> ' }; precmd_functions+=(fw)";
        home.rc_files(".", &[(".zshrc", rewrite)]);
        let out = home.run(None, LOGIN, &["true", "true"]);
        let text = String::from_utf8_lossy(&out);
        assert_eq!(
            text.matches("\x1b]133;A\x07fw> \x1b]133;B\x07").count(),
            text.matches("fw> ").count(),
            "{text:?}"
        );
        assert!(text.matches("fw> ").count() >= 3, "{text:?}");
    }

    /// p10k 风格的框架。照 powerlevel10k d05a1b00 的 `internal/p10k.zsh` 的行为重写（行号见
    /// shell-integration.md §5），个别表达式和上游相同（p10k，MIT）：
    /// - 函数名是 `_p9k_precmd`，每次把自己挪到 `precmd_functions` 最后，并整个重写 PS1；
    /// - 初始化（`__fw_init`，`__fw_inits` 记次数）在 precmd 里做。参数签名（`POWERLEVEL9K_*` 的名字
    ///   和值，加上 `__p9k_force_term_shell_integration`）变了就重新初始化，
    ///   `POWERLEVEL9K_DISABLE_HOT_RELOAD=true` 时只初始化一次；
    /// - 第一次初始化时除了 MODE、CONFIG_FILE、GITSTATUS_DIR 没有任何 `POWERLEVEL9K_*`，就是要走
    ///   配置向导（`__fw_wizard` 记下来，不真的跑）；
    /// - `POWERLEVEL9K_TERM_SHELL_INTEGRATION=true` 或者 `__p9k_force_term_shell_integration` 为 1 时
    ///   `_POWERLEVEL9K_TERM_SHELL_INTEGRATION=1`：在提示符两边加 133;A、133;B，preexec 发 `133;C;`
    ///   （真实 p10k 的 C 多一个分号，和 Sotty 的 `133;C` 分得开），之后每个 precmd 发
    ///   `133;D;<状态>`，没跑命令（空回车）时先补一个 `133;C;`（`_p9k_iterm2_precmd`）。
    const P10K_STYLE: &str = r#"typeset -gi __fw_inits=0 __fw_wizard=0 __fw_iterm_cmd=0
__fw_sig() {
  setopt local_options extended_glob
  local name sig=${__p9k_force_term_shell_integration-}
  for name in ${(o)${(k)parameters[(I)POWERLEVEL9K_*]}}; do
    sig+="|$name=${(P)name}"
  done
  print -r -- $sig
}
__fw_must_init() {
  [[ ${POWERLEVEL9K_DISABLE_HOT_RELOAD-} == true && -n ${__fw_last-} ]] && return 1
  local sig=$(__fw_sig)
  [[ $sig != ${__fw_last-} ]] || return 1
  typeset -g __fw_last=$sig
}
__fw_init() {
  setopt local_options extended_glob
  if (( ! __fw_inits )) && [[ -z ${parameters[(I)POWERLEVEL9K_*~POWERLEVEL9K_(MODE|CONFIG_FILE|GITSTATUS_DIR)]} ]]; then
    __fw_wizard=1
  fi
  (( ++__fw_inits ))
  typeset -gi _POWERLEVEL9K_TERM_SHELL_INTEGRATION=0 __fw_iterm_cmd=0
  if [[ ${POWERLEVEL9K_TERM_SHELL_INTEGRATION-} == true || ${__p9k_force_term_shell_integration-} == 1 ]]; then
    _POWERLEVEL9K_TERM_SHELL_INTEGRATION=1
  fi
}
_p9k_precmd() {
  local st=$?
  precmd_functions=(${precmd_functions:#_p9k_precmd} _p9k_precmd)
  __fw_must_init && __fw_init
  if (( _POWERLEVEL9K_TERM_SHELL_INTEGRATION )); then
    if (( __fw_iterm_cmd )); then
      (( __fw_iterm_cmd == 1 )) && print -n $'\e]133;C;\a'
      print -n $'\e]133;D;'$st$'\a'
    fi
    __fw_iterm_cmd=1
    PS1=$'%{\e]133;A\a%}fw> %{\e]133;B\a%}'
  else
    PS1='fw> '
  fi
}
_p9k_preexec() {
  (( _POWERLEVEL9K_TERM_SHELL_INTEGRATION )) || return 0
  print -n $'\e]133;C;\a'
  __fw_iterm_cmd=2
}
precmd_functions+=(_p9k_precmd)
preexec_functions+=(_p9k_preexec)"#;

    /// `~/.p10k.zsh` 的样子：开头清掉全部 `POWERLEVEL9K_*`（向导的模板都这样），再设自己的。
    /// 写成一行，测试里能当一条命令输入。
    const P10K_CONFIG: &str =
        "unset -m 'POWERLEVEL9K_*'; typeset -g POWERLEVEL9K_LEFT_PROMPT_ELEMENTS=(dir)";

    /// 装了 p10k、也有配置的用户。
    fn p10k_user(more: &str) -> String {
        format!("{P10K_STYLE}\n{P10K_CONFIG}\n{more}")
    }

    /// 带标记的 p10k 风格提示符有几个。
    fn marked_prompts(out: &[u8]) -> usize {
        String::from_utf8_lossy(out)
            .matches("\x1b]133;A\x07fw> \x1b]133;B\x07")
            .count()
    }

    /// 每个提示符都带 A、B，133 全是框架发的：Sotty 的 `133;C` 一个也没有，D 的个数等于第一个提示符
    /// 之后的提示符数（框架每个都发，Sotty 只在跑过命令后发，两边都发就会多）。
    fn assert_the_framework_sends_every_mark(out: &[u8]) {
        let text = String::from_utf8_lossy(out);
        let prompts = text.matches("fw> ").count();
        assert!(prompts >= 3, "{text:?}");
        assert_eq!(marked_prompts(out), prompts, "{text:?}");
        let seq = oscs(out);
        assert!(!seq.iter().any(|s| s == "133;C"), "{seq:?}");
        assert_eq!(
            seq.iter().filter(|s| s.starts_with("133;D")).count(),
            prompts - 1,
            "{seq:?}"
        );
        assert_eq!(
            seq.iter().filter(|s| *s == "133;A").count(),
            prompts,
            "{seq:?}"
        );
    }

    /// p10k 风格的框架从第二个提示符起排在 Sotty 后面，把 Sotty 加在 PS1 上的标记重写掉
    /// （shell-integration.md §5）。Sotty 在用户的 .zshrc 之前设了 p10k 的强制开关，由框架自己发 133，
    /// Sotty 不再发；框架只初始化一次。空回车时框架也发一对 C、D，和真实 p10k 一样。
    #[test]
    fn a_p10k_style_framework_is_asked_to_send_the_marks() {
        let Some(home) = Home::new() else { return };
        home.rc_files(".", &[(".zshrc", &p10k_user(""))]);
        let out = home.run(
            None,
            LOGIN,
            &[
                "",
                "true",
                "",
                "false",
                "print -r -- inits-$((__fw_inits*7)) wizard-$((__fw_wizard*7))",
            ],
        );
        assert_the_framework_sends_every_mark(&out);
        let text = String::from_utf8_lossy(&out);
        assert!(text.contains("inits-7 wizard-0"), "{text:?}");
        let seq = oscs(&out);
        // 两个空回车各一个，三条命令各一个，加上测试最后的 exit
        assert_eq!(seq.iter().filter(|s| *s == "133;C;").count(), 6, "{seq:?}");
        let ds: Vec<_> = seq.iter().filter(|s| s.starts_with("133;D")).collect();
        assert_eq!(
            ds,
            ["133;D;0", "133;D;0", "133;D;0", "133;D;1", "133;D;0"],
            "{seq:?}"
        );
    }

    /// 新装 p10k、还没有配置：Sotty 不设任何 `POWERLEVEL9K_*`，第一次初始化照常走向导的条件。
    #[test]
    fn a_new_p10k_user_still_gets_the_wizard() {
        let Some(home) = Home::new() else { return };
        home.rc_files(".", &[(".zshrc", P10K_STYLE)]);
        let out = home.run(
            None,
            LOGIN,
            &[
                "",
                "print -r -- wizard-$((__fw_wizard*7)) \"p9k-[${(k)parameters[(I)POWERLEVEL9K_*]}]\"",
            ],
        );
        let text = String::from_utf8_lossy(&out);
        assert!(text.contains("wizard-7 p9k-[]"), "{text:?}");
        assert_the_framework_sends_every_mark(&out);
    }

    /// 重新 source `~/.p10k.zsh` 会 `unset -m 'POWERLEVEL9K_*'`，强制开关不在其中：标记不丢，
    /// 参数签名没变，也不重新初始化。
    #[test]
    fn re_sourcing_the_p10k_config_keeps_the_marks() {
        let Some(home) = Home::new() else { return };
        home.rc_files(".", &[(".zshrc", &p10k_user(""))]);
        let out = home.run(
            None,
            LOGIN,
            &[
                "true",
                P10K_CONFIG,
                "true",
                "print -r -- inits-$((__fw_inits*7))",
            ],
        );
        assert_the_framework_sends_every_mark(&out);
        assert!(String::from_utf8_lossy(&out).contains("inits-7"));
    }

    /// 用户显式写了 false：强制开关照样打开框架的标记，和 p10k 在 kitty、Warp、VS Code 里一样
    /// （已知限制，sotty-shell.md §12.1）。
    #[test]
    fn an_explicit_false_is_overridden_like_kitty_does() {
        let Some(home) = Home::new() else { return };
        home.rc_files(
            ".",
            &[(
                ".zshrc",
                &p10k_user("POWERLEVEL9K_TERM_SHELL_INTEGRATION=false"),
            )],
        );
        let out = home.run(None, LOGIN, &["", "true", "true"]);
        assert_the_framework_sends_every_mark(&out);
    }

    /// `POWERLEVEL9K_DISABLE_HOT_RELOAD=true`（向导的默认），并且框架在 .zshrc 末尾就初始化完：
    /// 开关在用户的 .zshrc 之前就设好了，那一次初始化读到的就是它。
    #[test]
    fn p10k_initialized_at_the_end_of_zshrc_sends_the_marks() {
        let Some(home) = Home::new() else { return };
        home.rc_files(
            ".",
            &[(
                ".zshrc",
                &p10k_user("POWERLEVEL9K_DISABLE_HOT_RELOAD=true\n__fw_must_init && __fw_init"),
            )],
        );
        let out = home.run(
            None,
            LOGIN,
            &["", "true", "print -r -- inits-$((__fw_inits*7))"],
        );
        assert_the_framework_sends_every_mark(&out);
        assert!(String::from_utf8_lossy(&out).contains("inits-7"));
    }

    /// 防御：假设框架在 Sotty 的 .zshrc 之前（用户的 .zshenv 里）加载时就初始化完，没读到开关。真实
    /// p10k 没有这条路径（总是在第一个 precmd 才初始化，shell-integration.md §5）。热重载关着时
    /// 框架一直不发，Sotty 自己发：第一个提示符带 A、B（之后被框架重写掉，已知限制），C、D 都是
    /// Sotty 的。热重载开着时框架在第一个 precmd 看到签名变了，重新初始化，之后全由框架发。
    #[test]
    fn p10k_initialized_before_sotty_falls_back_to_sottys_marks() {
        let Some(home) = Home::new() else { return };
        home.rc_files(
            ".",
            &[(
                ".zshenv",
                &p10k_user("POWERLEVEL9K_DISABLE_HOT_RELOAD=true\n__fw_must_init && __fw_init"),
            )],
        );
        let out = home.run(None, LOGIN, &["", "true", "true"]);
        let text = String::from_utf8_lossy(&out);
        assert!(text.matches("fw> ").count() >= 4, "{text:?}");
        assert_eq!(marked_prompts(&out), 1, "{text:?}");
        let seq = oscs(&out);
        assert!(!seq.iter().any(|s| s == "133;C;"), "{seq:?}");
        // 两条命令，加上测试最后的 exit
        assert_eq!(seq.iter().filter(|s| *s == "133;C").count(), 3, "{seq:?}");
        assert_eq!(
            seq.iter().filter(|s| s.starts_with("133;D")).count(),
            2,
            "{seq:?}"
        );

        let home = Home::new().unwrap();
        home.rc_files(
            ".",
            &[(".zshenv", &p10k_user("__fw_must_init && __fw_init"))],
        );
        let out = home.run(
            None,
            LOGIN,
            &["true", "print -r -- inits-$((__fw_inits*7))"],
        );
        assert_the_framework_sends_every_mark(&out);
        assert!(String::from_utf8_lossy(&out).contains("inits-14"));
    }

    /// 开关在 Sotty 之前就设过（这里是只读的 0）：Sotty 不动它，启动时不报 read-only，框架不开
    /// 集成，标记由 Sotty 自己发。
    #[test]
    fn a_switch_set_before_sotty_is_left_alone() {
        let Some(home) = Home::new() else { return };
        home.rc_files(
            ".",
            &[
                (
                    ".zshenv",
                    "typeset -gri __p9k_force_term_shell_integration=0",
                ),
                (".zshrc", &p10k_user("")),
            ],
        );
        let out = home.run(
            None,
            LOGIN,
            &[
                "true",
                "print -r -- force-$__p9k_force_term_shell_integration",
            ],
        );
        let text = String::from_utf8_lossy(&out);
        assert!(!text.contains("read-only"), "{text:?}");
        assert!(text.contains("force-0"), "{text:?}");
        let seq = oscs(&out);
        assert!(seq.iter().any(|s| s == "133;C"), "{seq:?}");
        assert!(!seq.iter().any(|s| s == "133;C;"), "{seq:?}");
    }

    #[test]
    fn p10k_integration_and_title_opt_outs_are_respected() {
        // p10k 在场并且已经开了自己的集成：Sotty 不发 133，目录和标题照发
        let Some(home) = Home::new() else { return };
        home.rc_files(
            ".",
            &[(
                ".zshrc",
                "_POWERLEVEL9K_TERM_SHELL_INTEGRATION=1\n_p9k_precmd() { }\nprecmd_functions+=(_p9k_precmd)",
            )],
        );
        let seq = oscs(&home.run(None, LOGIN, &["true"]));
        assert!(!seq.iter().any(|s| s.starts_with("133;")), "{seq:?}");
        assert!(seq.iter().any(|s| s.starts_with("7;")), "{seq:?}");
        assert!(seq.iter().any(|s| s.starts_with("2;")), "{seq:?}");
        // p10k 不在了（precmd 没了），只剩它的内部变量：Sotty 照发
        let home = Home::new().unwrap();
        home.rc_files(".", &[(".zshrc", "_POWERLEVEL9K_TERM_SHELL_INTEGRATION=1")]);
        let seq = oscs(&home.run(None, LOGIN, &["true"]));
        assert!(seq.iter().any(|s| s == "133;A"), "{seq:?}");
        assert!(seq.iter().any(|s| s == "133;C"), "{seq:?}");
        // 开关是不导出的整数，Sotty 也不设任何 POWERLEVEL9K_*
        let home = Home::new().unwrap();
        home.rc_files(".", &[]);
        let out = home.run(
            None,
            LOGIN,
            &["print -r -- force-${(t)__p9k_force_term_shell_integration}-$__p9k_force_term_shell_integration \"p9k-[${(k)parameters[(I)POWERLEVEL9K_*]}]\" sotty-${+__sotty_p10k_forced}"],
        );
        let text = String::from_utf8_lossy(&out);
        assert!(text.contains("force-integer-1 p9k-[] sotty-0"), "{text:?}");

        for opt_out in ["DISABLE_AUTO_TITLE=true", "omz_termsupport_precmd() { }"] {
            let home = Home::new().unwrap();
            home.rc_files(".", &[(".zshrc", opt_out)]);
            let seq = oscs(&home.run(None, LOGIN, &["true"]));
            assert!(
                !seq.iter().any(|s| s.starts_with("2;")),
                "{opt_out}: {seq:?}"
            );
            assert!(
                seq.iter().any(|s| s.starts_with("133;C")),
                "{opt_out}: {seq:?}"
            );
        }
    }

    #[test]
    fn unsetting_the_flag_in_zshrc_turns_the_hooks_off() {
        let Some(home) = Home::new() else { return };
        home.rc_files(".", &[(".zshrc", "unset SOTTY_SHELL_INTEGRATION")]);
        let out = home.run(None, LOGIN, &[&report_line()]);
        assert!(oscs(&out).is_empty(), "{:?}", oscs(&out));
        let r = report(&out);
        assert_eq!(r[0], "unset");
        assert_eq!(r[3], "");
        // shell 自己发标记：也不再让 p10k 发
        let out = home.run(
            None,
            LOGIN,
            &["print -r -- force-${+__p9k_force_term_shell_integration}${+__sotty_p10k_forced}"],
        );
        assert!(String::from_utf8_lossy(&out).contains("force-00"));
    }
}
