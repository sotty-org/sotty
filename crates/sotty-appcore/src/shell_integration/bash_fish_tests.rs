//! bash 和 fish 的注入，用真实的 shell 经 PTY 跑。`env -i` 起一个干净的环境：HOME 是临时目录，
//! 不读用户的启动文件，历史也写不到用户那里。机器上没有的 shell 跳过，并打印 skipped。

use std::ffi::OsStr;
use std::io::{ErrorKind, Read, Write};
use std::os::unix::ffi::OsStrExt;
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use sotty_term::pty::{self, Argv0, Options, PtySize, Shell};

use super::{ScriptDirs, find_dirs, fish_quote, injection};

fn scripts() -> ScriptDirs {
    find_dirs(None, Some(Path::new(env!("CARGO_MANIFEST_DIR"))))
}

/// 机器上有的 bash：macOS 自带的 3.2 和 Homebrew 的。
fn bashes() -> Vec<PathBuf> {
    let found: Vec<PathBuf> = ["/bin/bash", "/opt/homebrew/bin/bash", "/usr/local/bin/bash"]
        .into_iter()
        .map(PathBuf::from)
        .filter(|p| p.is_file())
        .collect();
    if found.len() < 2 {
        eprintln!("skipped: only {found:?} of the system bash and Homebrew's");
    }
    found
}

fn fish() -> Option<PathBuf> {
    let found = ["/opt/homebrew/bin/fish", "/usr/local/bin/fish"]
        .into_iter()
        .map(PathBuf::from)
        .find(|p| p.is_file());
    if found.is_none() {
        eprintln!("skipped: no fish");
    }
    found
}

struct Home {
    _dir: tempfile::TempDir,
    /// 物理路径：shell 的 $PWD 是 /private/var/…，HOME 要和它一致，标题才缩写成 `~`。
    path: PathBuf,
}

impl Home {
    fn new() -> Self {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().canonicalize().unwrap();
        Home { _dir: dir, path }
    }

    fn path(&self) -> &Path {
        &self.path
    }

    fn str(&self) -> &str {
        self.path.to_str().unwrap()
    }

    /// 在 HOME 下写文件，目录不存在就建。
    fn write(&self, rel: &str, text: &str) {
        let file = self.path.join(rel);
        std::fs::create_dir_all(file.parent().unwrap()).unwrap();
        std::fs::write(file, text).unwrap();
    }

    fn log(&self) -> Vec<String> {
        std::fs::read_to_string(self.path.join("log"))
            .unwrap_or_default()
            .lines()
            .map(str::to_owned)
            .collect()
    }

    fn mkdir(&self, rel: &str) -> String {
        let dir = self.path.join(rel);
        std::fs::create_dir_all(&dir).unwrap();
        dir.to_str().unwrap().to_owned()
    }
}

/// 经 `env -i` 起 `argv`（`vars` 是全部环境变量），等第一个提示符（输出里出现 `ready`）以后依次
/// 输入 `lines`，最后 `exit`。返回 PTY 上的全部输出。fish 4 启动时查询终端（DA1），这里替终端
/// 回答，它才画提示符。
fn run_pty(
    home: &Home,
    vars: &[(String, String)],
    argv: &[String],
    ready: &[u8],
    lines: &[&str],
) -> Vec<u8> {
    let pty = spawn(home, vars, argv);
    let mut file = pty.file().try_clone().unwrap();
    let mut input: String = lines.iter().map(|l| format!("{l}\n")).collect();
    input.push_str("exit\n");
    let mut sent = false;
    let mut out = Vec::new();
    let deadline = Instant::now() + Duration::from_secs(20);
    let mut buf = [0u8; 4096];
    loop {
        match file.read(&mut buf) {
            Ok(0) => break,
            Ok(n) => {
                let chunk = &buf[..n];
                if contains(chunk, b"\x1b[c") || contains(chunk, b"\x1b[0c") {
                    file.write_all(b"\x1b[?62;22c").unwrap();
                }
                out.extend_from_slice(chunk);
                if !sent && contains(&out, ready) {
                    file.write_all(input.as_bytes()).unwrap();
                    sent = true;
                }
            }
            Err(e) if e.kind() == ErrorKind::WouldBlock => {
                assert!(
                    Instant::now() < deadline,
                    "the shell did not exit: {}",
                    String::from_utf8_lossy(&out)
                );
                std::thread::sleep(Duration::from_millis(10));
            }
            // 子进程关掉 slave 后 macOS 报 EIO
            Err(_) => break,
        }
    }
    assert!(sent, "no prompt: {}", String::from_utf8_lossy(&out));
    assert_scripts_untouched();
    out
}

fn spawn(home: &Home, vars: &[(String, String)], argv: &[String]) -> pty::Pty {
    let mut env_args = vec!["-i".to_owned()];
    env_args.extend(vars.iter().map(|(k, v)| format!("{k}={v}")));
    env_args.extend(argv.iter().cloned());
    let options = Options {
        shell: Some(Shell::new("/usr/bin/env".to_owned(), env_args)),
        working_directory: Some(home.path().to_owned()),
        drain_on_exit: true,
        ..Default::default()
    };
    let size = PtySize {
        num_lines: 24,
        num_cols: 200,
        cell_width: 8,
        cell_height: 16,
    };
    pty::new(&options, size).unwrap()
}

/// 和 `run_pty` 一样起 shell、等到 `ready`，然后像关 tab 那样挂断：drop `Pty` 走的就是 Sotty 关 tab
/// 的路（给进程组发 SIGHUP、关 master），返回时 shell 已经退出。
fn hang_up_at(home: &Home, vars: &[(String, String)], argv: &[String], ready: &[u8]) {
    let pty = spawn(home, vars, argv);
    let mut file = pty.file().try_clone().unwrap();
    let mut out = Vec::new();
    let deadline = Instant::now() + Duration::from_secs(20);
    let mut buf = [0u8; 4096];
    while !contains(&out, ready) {
        match file.read(&mut buf) {
            Ok(0) => break,
            Ok(n) => out.extend_from_slice(&buf[..n]),
            Err(e) if e.kind() == ErrorKind::WouldBlock => {
                assert!(
                    Instant::now() < deadline,
                    "no prompt: {}",
                    String::from_utf8_lossy(&out)
                );
                std::thread::sleep(Duration::from_millis(10));
            }
            Err(_) => break,
        }
    }
    assert!(
        contains(&out, ready),
        "no prompt: {}",
        String::from_utf8_lossy(&out)
    );
    drop(file);
    drop(pty);
    assert_scripts_untouched();
}

/// shell 不能往脚本目录里写东西：打包后那是签过名的 .app。
fn assert_scripts_untouched() {
    let dirs = scripts();
    for (dir, files) in [
        (
            dirs.bash.unwrap(),
            &["LICENSE-vscode.txt", "sotty.bash"][..],
        ),
        (dirs.fish.unwrap(), &["sotty.fish"][..]),
    ] {
        let mut names: Vec<String> = std::fs::read_dir(dir)
            .unwrap()
            .map(|e| e.unwrap().file_name().to_string_lossy().into_owned())
            .collect();
        names.sort();
        assert_eq!(names, files);
    }
}

fn contains(haystack: &[u8], needle: &[u8]) -> bool {
    haystack.windows(needle.len()).any(|w| w == needle)
}

fn base_env(home: &Home) -> Vec<(String, String)> {
    [
        ("HOME", home.str()),
        ("PATH", "/usr/bin:/bin"),
        ("TERM", "xterm-256color"),
        ("LANG", "en_US.UTF-8"),
        ("USER", &std::env::var("USER").unwrap_or_default()),
    ]
    .into_iter()
    .map(|(k, v)| (k.to_owned(), v.to_owned()))
    .collect()
}

/// 照 Sotty 的方式起 bash：`login` 时带 SOTTY_BASH_LOGIN（macOS 上默认 shell 是登录 shell），否则是
/// 别的平台那样的非登录 shell。`extra` 是 Sotty 给 pane 设的其他变量。
fn run_bash(
    bash: &Path,
    home: &Home,
    login: bool,
    extra: &[(&str, &str)],
    lines: &[&str],
) -> Vec<u8> {
    run_bash_until(bash, home, login, extra, b"\x1b]133;A", lines)
}

fn run_bash_until(
    bash: &Path,
    home: &Home,
    login: bool,
    extra: &[(&str, &str)],
    ready: &[u8],
    lines: &[&str],
) -> Vec<u8> {
    let injected = injection(true, bash, &scripts(), None);
    assert_eq!(injected.argv0, Argv0::Name);
    let mut vars = base_env(home);
    // 不写历史文件。
    vars.push(("HISTFILE".to_owned(), "/dev/null".to_owned()));
    vars.extend(extra.iter().map(|(k, v)| (k.to_string(), v.to_string())));
    vars.extend(
        injected
            .env
            .into_iter()
            .filter(|(k, _)| login || k != "SOTTY_BASH_LOGIN"),
    );
    if login && !vars.iter().any(|(k, _)| k == "SOTTY_BASH_LOGIN") {
        vars.push(("SOTTY_BASH_LOGIN".to_owned(), "1".to_owned()));
    }
    run_pty(home, &vars, &bash_argv(bash, &injected.args), ready, lines)
}

/// 照 Sotty 的方式经 `/bin/zsh -fc 'exec -a bash …'` 起 bash，argv[0] 是 `bash`（Argv0::Name）。
fn bash_argv(bash: &Path, args: &[String]) -> Vec<String> {
    zsh_exec("bash", bash, args)
}

/// `/bin/zsh -fc 'exec -a <argv0> <program> <args…>'`，和 sotty-term 起默认 shell 一样。
fn zsh_exec(argv0: &str, program: &Path, args: &[String]) -> Vec<String> {
    let quote = |s: &str| format!("'{}'", s.replace('\'', r"'\''"));
    let mut exec = format!("exec -a {argv0} {}", quote(program.to_str().unwrap()));
    for arg in args {
        exec.push(' ');
        exec.push_str(&quote(arg));
    }
    vec!["/bin/zsh".to_owned(), "-fc".to_owned(), exec]
}

/// 照 Sotty 的方式起登录 bash（带 SOTTY_BASH_LOGIN），等第一个提示符，然后关 tab。
fn hang_up_bash(bash: &Path, home: &Home) {
    let injected = injection(true, bash, &scripts(), None);
    let mut vars = base_env(home);
    vars.push(("HISTFILE".to_owned(), "/dev/null".to_owned()));
    vars.extend(injected.env);
    hang_up_at(home, &vars, &bash_argv(bash, &injected.args), b"\x1b]133;A");
}

/// 按顺序抽出 OSC 序列的内容（BEL 或 ST 结尾）。
fn oscs(out: &[u8]) -> Vec<String> {
    let text = String::from_utf8_lossy(out);
    let mut found = Vec::new();
    let mut rest = &*text;
    while let Some(start) = rest.find("\x1b]") {
        rest = &rest[start + 2..];
        let end = [rest.find('\x07'), rest.find("\x1b\\")]
            .into_iter()
            .flatten()
            .min();
        let Some(end) = end else { break };
        found.push(rest[..end].to_owned());
        rest = &rest[end + 1..];
    }
    found
}

/// 每个 rc 文件把自己的名字记进 `$HOME/log`。
fn bash_rc_files(home: &Home, extra: &[(&str, &str)]) {
    for name in [
        ".bash_profile",
        ".bash_login",
        ".profile",
        ".bashrc",
        ".bash_logout",
    ] {
        let more: String = extra
            .iter()
            .filter(|(file, _)| *file == name)
            .map(|(_, text)| format!("{text}\n"))
            .collect();
        home.write(name, &format!("echo {name} >> \"$HOME/log\"\n{more}"));
    }
}

/// 登录 shell 读 /etc/profile，再读 ~/.bash_profile、~/.bash_login、~/.profile 里第一个存在的；
/// 退出时读 ~/.bash_logout。非登录 shell 只读 ~/.bashrc，退出时不读 ~/.bash_logout。
#[test]
fn bash_reads_the_users_files_like_a_login_shell() {
    for bash in bashes() {
        let home = Home::new();
        bash_rc_files(&home, &[]);
        let mut expected = [".bash_profile", ".bash_login", ".profile"].to_vec();
        while !expected.is_empty() {
            std::fs::remove_file(home.path().join("log")).ok();
            run_bash(&bash, &home, true, &[], &[]);
            assert_eq!(home.log(), [expected[0], ".bash_logout"], "{bash:?}");
            std::fs::remove_file(home.path().join(expected.remove(0))).unwrap();
        }
        std::fs::remove_file(home.path().join("log")).ok();
        run_bash(&bash, &home, true, &[], &[]);
        assert_eq!(
            home.log(),
            [".bash_logout"],
            "{bash:?}: none of the profiles"
        );

        let home = Home::new();
        bash_rc_files(&home, &[]);
        run_bash(&bash, &home, false, &[], &[]);
        assert_eq!(home.log(), [".bashrc"], "{bash:?}: non-login");
    }
}

/// 已知差异：bash 不是真的登录 shell，`shopt login_shell` 是 off，按它分支的写法会走另一边。
#[test]
fn bash_login_shell_option_is_off() {
    for bash in bashes() {
        let home = Home::new();
        home.write(
            ".bash_profile",
            "if shopt -q login_shell; then echo on >> \"$HOME/log\"; else echo off >> \"$HOME/log\"; fi",
        );
        run_bash(&bash, &home, true, &[], &[]);
        assert_eq!(home.log(), ["off"], "{bash:?}");
    }
}

/// 退出时先读 ~/.bash_logout，再跑用户启动文件里设的 EXIT trap，和真的登录 shell 一样；`logout`
/// 也能用。用户之后再设 EXIT trap 会盖掉 Sotty 的，~/.bash_logout 就不读了（已知差异）。
#[test]
fn bash_logout_runs_before_the_users_exit_trap() {
    for bash in bashes() {
        let home = Home::new();
        let trap = "trap 'echo usertrap >> \"$HOME/log\"' EXIT";
        bash_rc_files(&home, &[(".bash_profile", trap)]);
        run_bash(&bash, &home, true, &[], &[]);
        assert_eq!(
            home.log(),
            [".bash_profile", ".bash_logout", "usertrap"],
            "{bash:?}"
        );

        std::fs::remove_file(home.path().join("log")).unwrap();
        // `exit` 前先 logout：后面的 exit 不会执行
        run_bash(&bash, &home, true, &[], &["logout"]);
        assert_eq!(
            home.log(),
            [".bash_profile", ".bash_logout", "usertrap"],
            "{bash:?}: logout"
        );

        std::fs::remove_file(home.path().join("log")).unwrap();
        run_bash(
            &bash,
            &home,
            true,
            &[],
            &["trap 'echo late >> \"$HOME/log\"' EXIT"],
        );
        assert_eq!(
            home.log(),
            [".bash_profile", "late"],
            "{bash:?}: a later trap"
        );
    }
}

/// 用户自己定义了 logout（或 alias）：不覆盖。
#[test]
fn bash_keeps_a_logout_the_user_defined() {
    for bash in bashes() {
        let home = Home::new();
        home.write(
            ".bash_profile",
            "logout() { echo mine >> \"$HOME/log\"; builtin exit; }",
        );
        run_bash(&bash, &home, true, &[], &["logout"]);
        assert_eq!(home.log(), ["mine"], "{bash:?}");
    }
}

/// Sotty 的变量在用户的文件运行之前就清掉：用户的文件、从它们起的进程、提示符下跑的命令都看不到。
#[test]
fn bash_children_inherit_nothing() {
    for bash in bashes() {
        for login in [true, false] {
            let home = Home::new();
            let grab = "env > \"$HOME/env-rc\"; /bin/sh -c 'env > \"$HOME/env-child\"'";
            home.write(".bash_profile", grab);
            home.write(".bashrc", grab);
            run_bash(
                &bash,
                &home,
                login,
                &[],
                &["env > \"$HOME/env-prompt\"; set > \"$HOME/set-prompt\""],
            );
            for name in ["env-rc", "env-child", "env-prompt"] {
                let env = std::fs::read_to_string(home.path().join(name)).unwrap();
                assert!(!env.contains("SOTTY_"), "{bash:?} {login} {name}: {env}");
            }
            // 留在 shell 里的只有不导出的 SOTTY_SHELL_INTEGRATION
            let set = std::fs::read_to_string(home.path().join("set-prompt")).unwrap();
            let sotty: Vec<&str> = set.lines().filter(|l| l.starts_with("SOTTY_")).collect();
            assert_eq!(sotty, ["SOTTY_SHELL_INTEGRATION=1"], "{bash:?} {login}");
        }
    }
}

/// 用户的文件开了 `set -u`：后面照样都装好。
#[test]
fn bash_nounset_in_the_users_files_does_not_stop_startup() {
    for bash in bashes() {
        let home = Home::new();
        bash_rc_files(&home, &[(".bash_profile", "set -u")]);
        let out = run_bash(&bash, &home, true, &[], &["false"]);
        assert!(oscs(&out).iter().any(|s| s == "133;D;1"), "{bash:?}");
        assert_eq!(home.log(), [".bash_profile", ".bash_logout"], "{bash:?}");
    }
}

#[test]
fn bash_prompts_commands_and_directories_are_marked() {
    for bash in bashes() {
        let home = Home::new();
        home.write(".bash_profile", "PS1='> '");
        home.mkdir("a b/é");
        let out = run_bash(
            &bash,
            &home,
            true,
            &[],
            &["cd 'a b/é'", "true", "false", ""],
        );
        let text = String::from_utf8_lossy(&out);
        let seq: Vec<String> = oscs(&out)
            .into_iter()
            .filter(|s| s.starts_with("133;") || s.starts_with("7;") || s.starts_with("2;"))
            .collect();
        let host = |path: &str| {
            assert!(
                seq.iter()
                    .any(|s| s.starts_with("7;file://") && s.ends_with(path)),
                "{bash:?}: no OSC 7 ending {path}: {seq:?}"
            );
        };
        host(home.str());
        host("/a%20b/%C3%A9");
        assert!(seq[0].starts_with("7;file://"), "{bash:?}: {seq:?}");
        assert_eq!(seq[1], "2;~", "{bash:?}");
        assert!(seq.iter().any(|s| s == "2;~/a b/é"), "{bash:?}: {seq:?}");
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
            "{bash:?}: {text:?}"
        );
        // 提示符两边各一个标记
        assert!(
            text.contains("\x1b]133;A\x07> \x1b]133;B\x07"),
            "{bash:?}: {text:?}"
        );
        assert!(
            !text.contains("\x1b]133;A\x07\x1b]133;A\x07"),
            "{bash:?}: {text:?}"
        );
    }
}

/// 用户的 PROMPT_COMMAND 照样每个提示符都跑，`$?` 是命令留下的；用户的 DEBUG trap 照样每条命令
/// 都跑，看到的 `$?` 和不注入时一样：提示符之后的第一条命令看到的是 PROMPT_COMMAND 留下的 0。
/// 已知差异：用户的 DEBUG trap 不再为 PROMPT_COMMAND 里的命令跑（那些命令现在在 Sotty 的函数里）。
#[test]
fn bash_keeps_the_users_prompt_command_and_debug_trap() {
    for bash in bashes() {
        let home = Home::new();
        home.write(
            ".bash_profile",
            "PROMPT_COMMAND='echo \"pc:$?\" >> \"$HOME/log\"'\n\
             trap '[[ $BASH_COMMAND == echo* ]] && echo \"dbg:$?:$BASH_COMMAND\" >> \"$HOME/log\"' DEBUG",
        );
        let out = run_bash(
            &bash,
            &home,
            true,
            &[],
            &["false", "echo hi > /dev/null", ""],
        );
        assert_eq!(
            home.log(),
            ["pc:0", "pc:1", "dbg:0:echo hi > /dev/null", "pc:0", "pc:0",],
            "{bash:?}"
        );
        let marks: Vec<String> = oscs(&out)
            .into_iter()
            .filter(|s| s.starts_with("133;C") || s.starts_with("133;D"))
            .collect();
        assert_eq!(
            marks,
            ["133;C", "133;D;1", "133;C", "133;D;0", "133;C"],
            "{bash:?}"
        );
    }
}

/// `bash` 的版本是不是至少 5.1。
fn at_least_5_1(bash: &Path) -> bool {
    bash_version(bash) >= (5, 1)
}

fn bash_version(bash: &Path) -> (u32, u32) {
    let out = std::process::Command::new(bash)
        .args([
            "--norc",
            "--noprofile",
            "-c",
            "echo ${BASH_VERSINFO[0]} ${BASH_VERSINFO[1]}",
        ])
        .output()
        .unwrap();
    let text = String::from_utf8(out.stdout).unwrap();
    let mut parts = text.split_whitespace().map(|p| p.parse::<u32>().unwrap());
    (parts.next().unwrap(), parts.next().unwrap())
}

fn command_marks(out: &[u8]) -> Vec<String> {
    oscs(out)
        .into_iter()
        .filter(|s| s.starts_with("133;C") || s.starts_with("133;D"))
        .collect()
}

/// PROMPT_COMMAND 是数组时和 bash 自己一样：5.1 起每一项都跑，更早的版本只跑第 0 项。
#[test]
fn bash_runs_prompt_command_arrays_like_bash() {
    for bash in bashes() {
        let home = Home::new();
        home.write(
            ".bash_profile",
            "PROMPT_COMMAND=('echo a >> \"$HOME/log\"' 'echo b >> \"$HOME/log\"')",
        );
        run_bash(&bash, &home, true, &[], &[""]);
        let per_prompt: &[&str] = if at_least_5_1(&bash) {
            &["a", "b"]
        } else {
            &["a"]
        };
        assert_eq!(home.log(), per_prompt.repeat(2), "{bash:?}");
    }
}

/// 已知差异：`$0` 是 `bash`，不是登录 shell 的 `-bash`，按 `$0` 判断登录 shell 的写法会走另一边。
#[test]
fn bash_dollar_zero_is_bash() {
    for bash in bashes() {
        let home = Home::new();
        home.write(".bash_profile", "echo \"rc:$0\" >> \"$HOME/log\"");
        run_bash(
            &bash,
            &home,
            true,
            &[],
            &["echo \"prompt:$0\" >> \"$HOME/log\""],
        );
        assert_eq!(home.log(), ["rc:bash", "prompt:bash"], "{bash:?}");
    }
}

/// 关 tab（SIGHUP）时和真的登录 bash 一样只跑 EXIT trap，不读 `~/.bash_logout`。挂断时也不发
/// 命令标记：bash 3.2 往挂断的终端写不出去，写不出去的会留在缓冲里，跟着下一次输出写进它
/// 重定向到的文件。bash 3.2 挂断时多半什么都不跑，真的登录 shell 也一样（经 sotty-term 挂断，
/// 10 次里 0 次跑了 EXIT trap），所以 3.2 什么都不跑也算对。负载重时 3.2 偶尔在终端挂断之后、
/// master 关掉之前就跑 EXIT trap，这时终端还能写，会读 `~/.bash_logout`（整个 lib 并行跑 12 次
/// 碰到 1 次），这是已知差异，3.2 上也算过。
#[test]
fn bash_skips_bash_logout_when_its_tab_closes() {
    for bash in bashes() {
        let home = Home::new();
        home.write(
            ".bash_profile",
            "trap 'echo exittrap >> \"$HOME/log\"' EXIT",
        );
        home.write(".bash_logout", "echo logout >> \"$HOME/log\"");
        hang_up_bash(&bash, &home);
        let log = home.log();
        if bash_version(&bash) < (4, 0) && (log.is_empty() || log == ["logout", "exittrap"]) {
            continue;
        }
        assert_eq!(log, ["exittrap"], "{bash:?}");
    }
}

/// 挂断以后判断终端还能不能写：写不进去，也不留下字节。bash 3.2 往挂断的终端写失败时，字节留在
/// 缓冲里，跟着下一次输出写出去，所以这次写要在子 shell 里。挂断的情况关 tab 的用例测不稳（3.2
/// 多半不跑 EXIT trap），这里直接在挂断的终端上跑 sotty.bash 里的那个条件。
#[test]
fn bash_tty_check_after_hangup_leaves_nothing_behind() {
    let rc = std::fs::read_to_string(
        Path::new(env!("CARGO_MANIFEST_DIR")).join("shell-integration/bash/sotty.bash"),
    )
    .unwrap();
    let line = rc.lines().find(|l| l.contains(">/dev/tty")).unwrap().trim();
    let check = line
        .strip_prefix("if ")
        .and_then(|l| l.strip_suffix(" && [ -r ~/.bash_logout ]; then"))
        .unwrap_or_else(|| panic!("{line}"));
    for bash in bashes() {
        let home = Home::new();
        // 等 master 关掉再判断；SIGHUP 不理，好活到那时。
        let script = format!(
            "trap '' HUP; sleep 1; if {check}; then echo writable >> \"$HOME/log\"; fi; \
             echo after >> \"$HOME/log\""
        );
        let vars = base_env(&home);
        let argv = [
            bash.to_str().unwrap().to_owned(),
            "--norc".to_owned(),
            "--noprofile".to_owned(),
            "-c".to_owned(),
            script,
        ];
        let pty = spawn(&home, &vars, &argv);
        std::thread::sleep(Duration::from_millis(300));
        drop(pty);
        assert_eq!(home.log(), ["after"], "{bash:?}");
    }
}

/// 在提示符下按 Ctrl-D 退出：读 `~/.bash_logout`，bash 3.2 不多发命令标记。已知差异：bash 5.3
/// 会多发一个 133;C 和标题，分不出 EXIT trap 和新命令（见 sotty.bash 的 `__sotty_debug`）。只实测
/// 过 3.2 和 5.3，这里假定 4.0 起都和 5.3 一样。
#[test]
fn bash_end_of_input_at_a_prompt() {
    for bash in bashes() {
        let home = Home::new();
        home.write(".bash_profile", "PS1='> '");
        home.write(".bash_logout", "echo logout >> \"$HOME/log\"");
        let extra = bash_version(&bash) >= (4, 0);
        let out = run_bash(&bash, &home, true, &[], &["\x04"]);
        let want: &[&str] = if extra { &["133;C"] } else { &[] };
        assert_eq!(command_marks(&out), want, "{bash:?}: at the first prompt");
        assert_eq!(home.log(), ["logout"], "{bash:?}");
        let out = run_bash(&bash, &home, true, &[], &["true", "\x04"]);
        let want: &[&str] = if extra {
            &["133;C", "133;D;0", "133;C"]
        } else {
            &["133;C", "133;D;0"]
        };
        assert_eq!(command_marks(&out), want, "{bash:?}: after a command");
    }
}

/// 用户启动文件里设的 DEBUG trap 不为 sotty.bash 自己的命令跑：读完用户的文件就取下来，最后再接上。
/// 已知差异：取下来的那两条命令它还会看到。
#[test]
fn bash_users_debug_trap_skips_sottys_startup() {
    for bash in bashes() {
        let home = Home::new();
        home.write(
            ".bash_profile",
            "trap 'echo \"dbg:$BASH_COMMAND\" >> \"$HOME/log\"' DEBUG\ntrue rc",
        );
        run_bash(&bash, &home, true, &[], &["true typed"]);
        let log = home.log();
        let prompt = log
            .iter()
            .position(|l| l == "dbg:__sotty_prompt_cmd")
            .unwrap_or_else(|| panic!("{bash:?}: {log:?}"));
        assert_eq!(
            log[..prompt],
            [
                "dbg:true rc",
                "dbg:__sotty_user_debug_trap=$(__sotty_get_trap DEBUG)",
                "dbg:trap - DEBUG",
            ],
            "{bash:?}"
        );
        assert!(
            log.iter().any(|l| l == "dbg:true typed"),
            "{bash:?}: {log:?}"
        );
    }
}

/// 提示符下往 PROMPT_COMMAND 追加命令：从下一个提示符起它由 Sotty 跑，看到的 `$?` 是命令留下的，
/// 标记也对。已知差异：追加的那个提示符上，bash 在 Sotty 之后自己再跑一遍加上的命令，这一轮会多一个
/// 133;C，下一条命令就没有 133;C 了。
#[test]
fn bash_prompt_command_added_at_a_prompt() {
    for bash in bashes() {
        let home = Home::new();
        home.write(".bash_profile", "PS1='> '");
        let out = run_bash(
            &bash,
            &home,
            true,
            &[],
            &[
                "PROMPT_COMMAND+=$'\\n''echo \"added:$?\" >> \"$HOME/log\"'",
                "false",
                "false",
                "",
            ],
        );
        assert_eq!(
            home.log(),
            // 空回车不改 `$?`
            ["added:0", "added:1", "added:1", "added:1"],
            "{bash:?}"
        );
        assert_eq!(
            command_marks(&out),
            [
                "133;C", "133;D;0",
                // 追加的那一轮：bash 自己跑加上的命令
                "133;C", "133;D;1", "133;C", "133;D;1", "133;C",
            ],
            "{bash:?}"
        );
    }
}

/// PROMPT_COMMAND 是数组时追加一项（5.1 起 bash 每一项都跑），从下一个提示符起也由 Sotty 跑，
/// 标记也对。第 0 项没变，所以要看全部的项才知道它改了。
#[test]
fn bash_prompt_command_element_added_at_a_prompt() {
    for bash in bashes() {
        if !at_least_5_1(&bash) {
            continue;
        }
        let home = Home::new();
        let out = run_bash(
            &bash,
            &home,
            true,
            &[],
            &[
                "PROMPT_COMMAND+=('echo \"added:$?\" >> \"$HOME/log\"')",
                "false",
                "",
            ],
        );
        assert_eq!(home.log(), ["added:0", "added:1", "added:1"], "{bash:?}");
        assert_eq!(
            command_marks(&out),
            [
                "133;C", "133;D;0",
                // 追加的那一轮：bash 自己跑加上的那一项
                "133;C", "133;D;1", "133;C",
            ],
            "{bash:?}"
        );
    }
}

/// bash-preexec 装好以后，Sotty 挂进它的 precmd_functions、preexec_functions，不碰 PROMPT_COMMAND 和
/// DEBUG trap。这里用一个按 bash-preexec 的接口写的最小替身。
#[test]
fn bash_uses_bash_preexec_when_it_is_loaded() {
    let fake = r#"bash_preexec_imported=defined
precmd_functions=() preexec_functions=()
__fake_precmd() { local s=$? f; for f in "${precmd_functions[@]}"; do (exit $s); "$f"; done; __fake_ran=; }
__fake_debug() { [[ $BASH_COMMAND == __fake_precmd* || -n $__fake_ran ]] && return; __fake_ran=1; local f; for f in "${preexec_functions[@]}"; do "$f" "$BASH_COMMAND"; done; }
PROMPT_COMMAND=__fake_precmd
trap '__fake_debug' DEBUG"#;
    for bash in bashes() {
        let home = Home::new();
        home.write(".bash_profile", fake);
        let out = run_bash(
            &bash,
            &home,
            true,
            &[],
            &[
                "false",
                "echo \"$PROMPT_COMMAND|$(trap -p DEBUG)\" > \"$HOME/state\"",
            ],
        );
        let marks: Vec<String> = oscs(&out)
            .into_iter()
            .filter(|s| s.starts_with("133;C") || s.starts_with("133;D"))
            .collect();
        assert_eq!(
            marks,
            ["133;C", "133;D;1", "133;C", "133;D;0", "133;C"],
            "{bash:?}"
        );
        let state = std::fs::read_to_string(home.path().join("state")).unwrap();
        assert_eq!(
            state, "__fake_precmd|trap -- '__fake_debug' DEBUG\n",
            "{bash:?}"
        );
    }
}

/// 用户在启动文件里 unset SOTTY_SHELL_INTEGRATION：不装 hook，但登录 shell 的模拟照旧。
#[test]
fn bash_unsetting_the_flag_turns_the_hooks_off() {
    for bash in bashes() {
        let home = Home::new();
        bash_rc_files(
            &home,
            &[(
                ".bash_profile",
                "unset SOTTY_SHELL_INTEGRATION; PS1='ready> '",
            )],
        );
        let out = run_bash_until(&bash, &home, true, &[], b"ready> ", &["false"]);
        assert!(
            !oscs(&out)
                .iter()
                .any(|s| s.starts_with("133;") || s.starts_with("7;")),
            "{bash:?}"
        );
        assert_eq!(home.log(), [".bash_profile", ".bash_logout"], "{bash:?}");
    }
}

/// unset 开关时，读完用户文件取下来的 DEBUG trap 原样放回去。
#[test]
fn bash_unsetting_the_flag_keeps_the_users_debug_trap() {
    for bash in bashes() {
        let home = Home::new();
        home.write(
            ".bash_profile",
            "unset SOTTY_SHELL_INTEGRATION; PS1='ready> '\n\
             trap '[[ $BASH_COMMAND == true* ]] && echo \"dbg:$BASH_COMMAND\" >> \"$HOME/log\"' DEBUG",
        );
        run_bash_until(&bash, &home, true, &[], b"ready> ", &["true typed"]);
        assert_eq!(home.log(), ["dbg:true typed"], "{bash:?}");
    }
}

fn printed_path(out: &[u8], tag: &str) -> Vec<String> {
    let text = String::from_utf8_lossy(out);
    let marker = format!("42{tag}|");
    let line = text
        .split(['\r', '\n'])
        .find_map(|l| l.split_once(&marker).map(|(_, rest)| rest.to_owned()))
        .unwrap_or_else(|| panic!("no {marker} in {text:?}"));
    line.split(':').map(str::to_owned).collect()
}

/// `$((40+2))` 让结果行以 `42<tag>|` 开头，和回显的命令行区分开。bash 和 fish 都认。
fn print_path(tag: &str) -> String {
    format!("echo \"$((40+2)){tag}|$PATH\"")
}

/// $SOTTY_BIN_DIR 在第一个提示符时加到 PATH 最前面：用户的文件重设 PATH 也盖不掉，像 direnv 那样在
/// PROMPT_COMMAND 里把 PATH 放回去也不会丢；子 shell 继承 PATH，不再加一次；用户自己拿掉以后不加回来。
#[test]
fn bash_puts_the_sotty_bin_dir_first_in_path_once() {
    for bash in bashes() {
        let home = Home::new();
        let bin = home.mkdir("sotty-bin");
        let restore = "PATH=/usr/bin:/bin:/usr/sbin\n\
            __restore_path() { if [[ -z ${saved_path-} ]]; then saved_path=$PATH; else PATH=$saved_path; fi; }\n\
            PROMPT_COMMAND=__restore_path";
        home.write(".bash_profile", restore);
        let child = format!("{} -c '{}'", bash.display(), print_path("C"));
        let out = run_bash(
            &bash,
            &home,
            true,
            &[("SOTTY_BIN_DIR", &bin)],
            &[
                &print_path("A"),
                &print_path("B"),
                &child,
                "saved_path=/usr/bin:/bin:/usr/sbin",
                &print_path("D"),
            ],
        );
        let expected = [bin.as_str(), "/usr/bin", "/bin", "/usr/sbin"];
        assert_eq!(printed_path(&out, "A"), expected, "{bash:?}");
        assert_eq!(printed_path(&out, "B"), expected, "{bash:?}");
        assert_eq!(printed_path(&out, "C"), expected, "{bash:?}");
        assert_eq!(printed_path(&out, "D"), expected[1..], "{bash:?}");
    }
}

/// 已经在 PATH 里：不挪也不重复。没设、不存在、不是目录、带冒号：PATH 不动。
#[test]
fn bash_adds_the_sotty_bin_dir_only_when_missing_and_usable() {
    for bash in bashes() {
        let home = Home::new();
        let bin = home.mkdir("sotty-bin");
        let colon = home.mkdir("sotty:bin");
        home.write(".bash_profile", &format!("PATH=/usr/bin:{bin}:/bin"));
        let run = |extra: &[(&str, &str)]| {
            printed_path(
                &run_bash(&bash, &home, true, extra, &[&print_path("A")]),
                "A",
            )
        };
        let unchanged = ["/usr/bin", bin.as_str(), "/bin"];
        assert_eq!(run(&[("SOTTY_BIN_DIR", &bin)]), unchanged, "{bash:?}");
        assert_eq!(run(&[]), unchanged, "{bash:?}");
        let missing = format!("{}/missing", home.str());
        assert_eq!(run(&[("SOTTY_BIN_DIR", &missing)]), unchanged, "{bash:?}");
        let file = format!("{}/.bash_profile", home.str());
        assert_eq!(run(&[("SOTTY_BIN_DIR", &file)]), unchanged, "{bash:?}");
        assert_eq!(run(&[("SOTTY_BIN_DIR", "")]), unchanged, "{bash:?}");
        assert_eq!(run(&[("SOTTY_BIN_DIR", &colon)]), unchanged, "{bash:?}");
    }
}

/// sotty.bash 里某个函数的原文（从 `name() {` 到对应的 `}`）。
fn bash_function(name: &str) -> String {
    let rc = std::fs::read_to_string(
        Path::new(env!("CARGO_MANIFEST_DIR")).join("shell-integration/bash/sotty.bash"),
    )
    .unwrap();
    let start = rc.find(&format!("\n{name}() {{\n")).unwrap() + 1;
    let end = start + rc[start..].find("\n}\n").unwrap() + 3;
    rc[start..end].to_owned()
}

/// OSC 7 的路径编码：逐字节百分号编码，每个字节值都试一遍，非 UTF-8 的字节也一样。bash 3.2 把
/// 0x80 以上的字节当负数，这里会抓到。
#[test]
fn bash_cwd_is_percent_encoded_byte_by_byte() {
    let function = bash_function("__sotty_update_cwd");
    let tmp = tempfile::tempdir().unwrap();
    let base = tmp.path().canonicalize().unwrap();
    let names: [&[u8]; 6] = [
        b"plain/a-b_c.d~e",
        b"a b",
        b"50%",
        "测试 图".as_bytes(),
        b"q'\"`$!*?[]{}()<>|&;#^\\",
        b"\xff\x01\x7f",
    ];
    let mut dirs: Vec<PathBuf> = names
        .iter()
        .map(|name| base.join(OsStr::from_bytes(name)))
        .collect();
    dirs.extend(
        (1..=255u8)
            .filter(|&b| b != b'/')
            .map(|b| base.join(OsStr::from_bytes(&[b'x', b, b'y']))),
    );
    // 目录不用真的存在：直接设 $PWD。
    let script = format!(
        "{function}HOSTNAME=h\nfor d in \"$@\"; do PWD=$d; __sotty_update_cwd; printf '\\0'; done"
    );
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
    for bash in bashes() {
        for lang in ["en_US.UTF-8", "C"] {
            let out = std::process::Command::new(&bash)
                .args(["--norc", "--noprofile", "-c", &script, "bash"])
                .args(&dirs)
                .env_clear()
                .env("LANG", lang)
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
            for (dir, got) in dirs.iter().zip(&got) {
                assert_eq!(
                    String::from_utf8_lossy(got),
                    String::from_utf8_lossy(&encode(dir)),
                    "{bash:?} {lang} {dir:?}"
                );
            }
        }
    }
}

/// 标题只取第一行、去掉控制字符、最多 100 个字符。
#[test]
fn bash_titles_are_one_clean_line_of_100_characters() {
    let function = bash_function("__sotty_title");
    for bash in bashes() {
        let long = "é".repeat(150);
        for (arg, want) in [
            ("x\x07y\x1b[1mz".to_owned(), "xy[1mz".to_owned()),
            ("first\nsecond".to_owned(), "first".to_owned()),
            ("a b  c".to_owned(), "a b  c".to_owned()),
            (long.clone(), "é".repeat(100)),
        ] {
            let out = std::process::Command::new(&bash)
                .args([
                    "--norc",
                    "--noprofile",
                    "-c",
                    &format!("{function}__sotty_title \"$1\""),
                    "bash",
                    &arg,
                ])
                .env_clear()
                .env("LANG", "en_US.UTF-8")
                .output()
                .unwrap();
            assert_eq!(
                String::from_utf8_lossy(&out.stdout),
                format!("\x1b]2;{want}\x07"),
                "{bash:?}"
            );
        }
    }
}

/// fish 4 自己发提示符和命令的标记、OSC 7、标题：Sotty 不再发一份，每个提示符只有一个 133;A。
/// 注入以后仍是登录 shell，config.fish 先读完，-C 后跑。
#[test]
fn fish_marks_itself_and_stays_a_login_shell() {
    let Some(fish) = fish() else { return };
    let home = Home::new();
    home.write(
        ".config/fish/config.fish",
        "echo config >> $HOME/log\nstatus is-login; and echo login >> $HOME/log",
    );
    let out = run_fish(&fish, &home, &[], &["false", ""]);
    assert_eq!(home.log(), ["config", "login"]);
    let seq = oscs(&out);
    let a = seq.iter().filter(|s| s.starts_with("133;A")).count();
    let b = seq.iter().filter(|s| s.starts_with("133;B")).count();
    assert!(a >= 3 && a == b, "{seq:?}");
    assert!(seq.iter().any(|s| s == "133;D;1"), "{seq:?}");
    assert!(seq.iter().any(|s| s.starts_with("7;file://")), "{seq:?}");
}

/// 照 Sotty 的方式起 fish：经 `/bin/zsh -fc 'exec -a -fish …'`，和 sotty-term 起默认 shell 一样
/// argv[0] 是 `-fish`。历史不写（fish_history 为空）。
fn run_fish(fish: &Path, home: &Home, extra: &[(&str, &str)], lines: &[&str]) -> Vec<u8> {
    let injected = injection(true, fish, &scripts(), None);
    assert_eq!(injected.argv0, Argv0::Login);
    assert!(injected.env.is_empty());
    let mut vars = base_env(home);
    vars.push(("fish_history".to_owned(), String::new()));
    vars.extend(extra.iter().map(|(k, v)| (k.to_string(), v.to_string())));
    let argv = zsh_exec("-fish", fish, &injected.args);
    run_pty(home, &vars, &argv, b"\x1b]133;A", lines)
}

/// fish：$SOTTY_BIN_DIR 加到 PATH 最前面，在 config.fish 改过 PATH 之后；已经有、带冒号、不存在
/// 时不动。不写 universal 变量（fish_add_path 会写）。
#[test]
fn fish_puts_the_sotty_bin_dir_first_in_path() {
    let Some(fish) = fish() else { return };
    let home = Home::new();
    let bin = home.mkdir("sotty-bin");
    let colon = home.mkdir("sotty:bin");
    let run = |config: &str, extra: &[(&str, &str)]| {
        home.write(".config/fish/config.fish", config);
        let line = "echo (math 40+2)A\\|(string join : $PATH)";
        printed_path(&run_fish(&fish, &home, extra, &[line]), "A")
    };
    let set = "set -gx PATH /usr/bin /bin";
    assert_eq!(
        run(set, &[("SOTTY_BIN_DIR", &bin)]),
        [bin.as_str(), "/usr/bin", "/bin"]
    );
    let has = format!("set -gx PATH /usr/bin {bin} /bin");
    assert_eq!(
        run(&has, &[("SOTTY_BIN_DIR", &bin)]),
        ["/usr/bin", bin.as_str(), "/bin"]
    );
    assert_eq!(run(set, &[("SOTTY_BIN_DIR", &colon)]), ["/usr/bin", "/bin"]);
    let missing = format!("{}/missing", home.str());
    assert_eq!(
        run(set, &[("SOTTY_BIN_DIR", &missing)]),
        ["/usr/bin", "/bin"]
    );
    assert_eq!(run(set, &[]), ["/usr/bin", "/bin"]);
    assert!(
        !home.path().join(".config/fish/fish_variables").exists(),
        "fish wrote universal variables"
    );
}

/// fish 真的把引号里的路径读成原样。
#[test]
fn fish_quote_round_trips_through_fish() {
    let Some(fish) = fish() else { return };
    for raw in [
        "/a b/c",
        "it's",
        r"back\slash",
        r"\'",
        "$HOME",
        "(echo x)",
        "a\nb",
        "*",
        "",
    ] {
        let out = std::process::Command::new(&fish)
            .args([
                "--no-config",
                "-c",
                &format!("printf %s {}", fish_quote(raw)),
            ])
            .env_clear()
            .env("HOME", "/nonexistent")
            .output()
            .unwrap();
        assert_eq!(String::from_utf8_lossy(&out.stdout), raw, "{raw:?}");
    }
}
