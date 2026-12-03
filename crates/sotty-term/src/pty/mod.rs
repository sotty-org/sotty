// Vendored from alacritty_terminal 0.26.0 (src/tty/mod.rs).
// Copyright Alacritty contributors. Licensed under the Apache License, Version 2.0;
// see LICENSE-APACHE in this directory. Modified for Sotty; changes are marked "Sotty:".

//! PTY：创建子进程、非阻塞读写、子进程退出通知（设计草案 §2）。
//!
//! Sotty: 去掉了上游的 `setup_env()`（它会把 `TERM` 设成 `alacritty`）和 `window_id` 参数
//! （它会注入 `ALACRITTY_WINDOW_ID` / `WINDOWID`）。环境变量全部由调用方通过 `Options.env` 给出。

use std::collections::HashMap;
use std::path::PathBuf;
use std::process::ExitStatus;
use std::sync::Arc;
use std::io;

use polling::{Event, PollMode, Poller};

#[cfg(not(windows))]
mod unix;
#[cfg(not(windows))]
pub use self::unix::*;

// TODO(windows): 未编译验证。Sotty 的改动在 Windows 上只做了机械替换，没有跑过 cargo check。
#[cfg(windows)]
pub mod windows;
#[cfg(windows)]
pub use self::windows::*;

/// Configuration for the `Pty` interface.
// Sotty: Debug 手写，见下面。
#[derive(Clone, PartialEq, Eq, Default)]
pub struct Options {
    /// Shell options.
    ///
    /// [`None`] will use the default shell.
    pub shell: Option<Shell>,

    /// Shell startup directory.
    pub working_directory: Option<PathBuf>,

    /// Drain the child process output before exiting the terminal.
    pub drain_on_exit: bool,

    /// Extra environment variables.
    pub env: HashMap<String, String>,

    /// Sotty: 只在 `shell` 是 [`None`]、起默认 shell 时用：加在默认 shell 后面的参数（shell
    /// integration 用它让 bash 读 Sotty 的启动脚本）。
    pub default_shell_args: Vec<String>,

    /// Sotty: 只在 `shell` 是 [`None`] 时用：默认 shell 的 argv[0]，macOS 以外忽略。
    pub default_shell_argv0: Argv0,

    /// Specifies whether the Windows shell arguments should be escaped.
    ///
    /// - When `true`: Arguments will be escaped according to the standard C runtime rules.
    /// - When `false`: Arguments will be passed raw without additional escaping.
    #[cfg(target_os = "windows")]
    pub escape_args: bool,
}

/// Sotty: 默认 shell 的 argv[0]。默认是 [`Argv0::Login`]，没写这个字段的 `..Default::default()`
/// 仍然起登录 shell。
#[derive(Clone, Copy, PartialEq, Eq, Debug, Default)]
pub enum Argv0 {
    /// `-` 加上 shell 的文件名，shell 按登录 shell 启动。
    #[default]
    Login,
    /// 只用 shell 的文件名。bash 作为登录 shell 时不认 `--init-file`，注入时用这个。
    Name,
}

/// Shell options.
// Sotty: Debug 手写，见下面。
#[derive(Clone, PartialEq, Eq, Default)]
pub struct Shell {
    /// Path to a shell program to run on startup.
    pub(crate) program: String,
    /// Arguments passed to shell.
    pub(crate) args: Vec<String>,
}

// Sotty: 环境变量里有 SOTTY_TOKEN，目录、参数可能带用户的路径和命令行：环境变量只给名字，
// 目录和参数只给字节数。
impl std::fmt::Debug for Options {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        let Self {
            shell,
            working_directory,
            drain_on_exit,
            env,
            default_shell_args,
            default_shell_argv0,
            #[cfg(target_os = "windows")]
            escape_args,
        } = self;
        let mut env: Vec<&str> = env.keys().map(String::as_str).collect();
        env.sort_unstable();
        let mut s = f.debug_struct("Options");
        s.field("shell", shell)
            .field(
                "working_directory_bytes",
                &working_directory.as_ref().map(|d| d.as_os_str().len()),
            )
            .field("drain_on_exit", drain_on_exit)
            .field("env_names", &env)
            .field("default_shell_args_len", &default_shell_args.len())
            .field("default_shell_argv0", default_shell_argv0);
        #[cfg(target_os = "windows")]
        s.field("escape_args", escape_args);
        s.finish()
    }
}

// Sotty: 见 Options 的 Debug。
impl std::fmt::Debug for Shell {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        let Self { program, args } = self;
        f.debug_struct("Shell")
            .field("program_bytes", &program.len())
            .field(
                "args_bytes",
                &args.iter().map(String::len).collect::<Vec<_>>(),
            )
            .finish()
    }
}

impl Shell {
    pub fn new(program: String, args: Vec<String>) -> Self {
        Self { program, args }
    }
}

/// Stream read and/or write behavior.
///
/// This defines an abstraction over polling's interface in order to allow either
/// one read/write object or a separate read and write object.
pub trait EventedReadWrite {
    type Reader: io::Read;
    type Writer: io::Write;

    /// # Safety
    ///
    /// The underlying sources must outlive their registration in the `Poller`.
    unsafe fn register(&mut self, _: &Arc<Poller>, _: Event, _: PollMode) -> io::Result<()>;
    fn reregister(&mut self, _: &Arc<Poller>, _: Event, _: PollMode) -> io::Result<()>;
    fn deregister(&mut self, _: &Arc<Poller>) -> io::Result<()>;

    fn reader(&mut self) -> &mut Self::Reader;
    fn writer(&mut self) -> &mut Self::Writer;
}

/// Events concerning TTY child processes.
#[derive(Debug, PartialEq, Eq)]
pub enum ChildEvent {
    /// Indicates the child has exited.
    Exited(Option<ExitStatus>),
}

/// A pseudoterminal (or PTY).
///
/// This is a refinement of EventedReadWrite that also provides a channel through which we can be
/// notified if the PTY child process does something we care about (other than writing to the TTY).
/// In particular, this allows for race-free child exit notification on UNIX (cf. `SIGCHLD`).
pub trait EventedPty: EventedReadWrite {
    /// Tries to retrieve an event.
    ///
    /// Returns `Some(event)` on success, or `None` if there are no events to retrieve.
    fn next_child_event(&mut self) -> Option<ChildEvent>;
}

/// Sotty: 替代上游 `crate::event::WindowSize`。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct PtySize {
    pub num_lines: u16,
    pub num_cols: u16,
    pub cell_width: u16,
    pub cell_height: u16,
}

/// Sotty: 替代上游 `crate::event::OnResize`。
pub trait OnResize {
    fn on_resize(&mut self, size: PtySize);
}

// Sotty: Debug 不带出 token、目录和命令行。
#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    // Windows 上还有 escape_args。
    #[cfg_attr(not(windows), allow(clippy::needless_update))]
    fn debug_leaves_out_env_values_paths_and_args() {
        let options = Options {
            shell: Some(Shell::new(
                "/bin/zsh".to_owned(),
                vec!["-c".to_owned(), "deploy --password hunter2".to_owned()],
            )),
            working_directory: Some(PathBuf::from("/Users/me/secret")),
            drain_on_exit: true,
            env: HashMap::from([
                ("SOTTY_TOKEN".to_owned(), "tok-123456".to_owned()),
                ("TERM".to_owned(), "xterm-256color".to_owned()),
            ]),
            default_shell_args: vec!["--init-file".to_owned(), "/Users/me/rc-dir/sotty.bash".to_owned()],
            default_shell_argv0: Argv0::Name,
            ..Default::default()
        };
        let shown = format!("{options:?}");
        for raw in ["tok-123456", "xterm-256color", "secret", "hunter2", "/bin/zsh", "rc-dir", "--init-file"] {
            assert!(!shown.contains(raw), "{raw} leaked: {shown}");
        }
        for want in [
            "env_names: [\"SOTTY_TOKEN\", \"TERM\"]",
            "working_directory_bytes: Some(16)",
            "program_bytes: 8",
            "args_bytes: [2, 25]",
            "drain_on_exit: true",
            "default_shell_args_len: 2",
            "default_shell_argv0: Name",
        ] {
            assert!(shown.contains(want), "{want} missing: {shown}");
        }
    }

    /// 起不来时的错误会写进日志：只带程序的文件名，不带它所在的目录。
    #[test]
    #[cfg(unix)]
    fn a_spawn_error_names_only_the_program_file() {
        let options = Options {
            shell: Some(Shell::new("/nonexistent/secret-dir/myshell".to_owned(), vec![])),
            ..Default::default()
        };
        let size = PtySize {
            num_lines: 24,
            num_cols: 80,
            cell_width: 8,
            cell_height: 16,
        };
        let Err(err) = new(&options, size) else {
            panic!("a missing program started");
        };
        let shown = err.to_string();
        assert!(!shown.contains("secret-dir"), "{shown}");
        assert!(shown.contains("'myshell'"), "{shown}");
    }
}
