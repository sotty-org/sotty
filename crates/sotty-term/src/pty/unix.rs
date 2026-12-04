// Vendored from alacritty_terminal 0.26.0 (src/tty/unix.rs).
// Copyright Alacritty contributors. Licensed under the Apache License, Version 2.0;
// see LICENSE-APACHE in this directory. Modified for Sotty; changes are marked "Sotty:".

//! TTY related functionality.

use std::ffi::{CStr, CString};
use std::fs::File;
use std::io::{Error, ErrorKind, Read, Result};
use std::mem::{ManuallyDrop, MaybeUninit};
use std::os::fd::OwnedFd;
use std::os::unix::ffi::OsStrExt;
use std::os::unix::io::AsRawFd;
use std::os::unix::net::UnixStream;
use std::os::unix::process::CommandExt;
// Sotty: for the exit status of an adopted child (`take_exit`).
#[cfg(target_os = "macos")]
use std::os::unix::process::ExitStatusExt;
#[cfg(target_os = "macos")]
use std::path::Path;
// Sotty: for `default_shell`.
use std::path::PathBuf;
// Sotty: `ExitStatus` for adopted children.
use std::process::{Child, Command, ExitStatus};
use std::sync::Arc;
// Sotty: for the hangup grace period in `Drop for Pty`.
use std::time::{Duration, Instant};
use std::{env, ptr};

use libc::{F_GETFL, F_SETFL, O_NONBLOCK, TIOCSCTTY, c_int, fcntl};
// Sotty: `warn` for children that ignore the hangup.
use log::{error, warn};
// Sotty: for `ExitWatch` and `Adopted`.
use log::debug;
use polling::{Event, PollMode, Poller};
use rustix_openpty::openpty;
use rustix_openpty::rustix::termios::Winsize;
#[cfg(any(target_os = "linux", target_os = "macos"))]
use rustix_openpty::rustix::termios::{self, InputModes, OptionalActions};
use signal_hook::low_level::{pipe as signal_pipe, unregister as unregister_signal};
use signal_hook::{SigId, consts as sigconsts};

use crate::pty::{OnResize, PtySize};
use crate::pty::{Argv0, ChildEvent, EventedPty, EventedReadWrite, Options};

// Interest in PTY read/writes.
pub(crate) const PTY_READ_WRITE_TOKEN: usize = 0;

// Interest in new child events.
pub(crate) const PTY_CHILD_EVENT_TOKEN: usize = 1;

macro_rules! die {
    ($($arg:tt)*) => {{
        error!($($arg)*);
        std::process::exit(1);
    }};
}

/// Really only needed on BSD, but should be fine elsewhere.
fn set_controlling_terminal(fd: c_int) -> Result<()> {
    let res = unsafe {
        // TIOSCTTY changes based on platform and the `ioctl` call is different
        // based on architecture (32/64). So a generic cast is used to make sure
        // there are no issues. To allow such a generic cast the clippy warning
        // is disabled.
        #[allow(clippy::cast_lossless)]
        libc::ioctl(fd, TIOCSCTTY as _, 0)
    };

    if res == 0 { Ok(()) } else { Err(Error::last_os_error()) }
}

#[derive(Debug)]
struct Passwd<'a> {
    name: &'a str,
    dir: &'a str,
    shell: &'a str,
}

/// Return a Passwd struct with pointers into the provided buf.
///
/// # Unsafety
///
/// If `buf` is changed while `Passwd` is alive, bad thing will almost certainly happen.
fn get_pw_entry(buf: &mut [i8; 1024]) -> Result<Passwd<'_>> {
    // Create zeroed passwd struct.
    let mut entry: MaybeUninit<libc::passwd> = MaybeUninit::uninit();

    let mut res: *mut libc::passwd = ptr::null_mut();

    // Try and read the pw file.
    let uid = unsafe { libc::getuid() };
    let status = unsafe {
        libc::getpwuid_r(uid, entry.as_mut_ptr(), buf.as_mut_ptr() as *mut _, buf.len(), &mut res)
    };
    let entry = unsafe { entry.assume_init() };

    if status < 0 {
        return Err(Error::other("getpwuid_r failed"));
    }

    if res.is_null() {
        return Err(Error::other("pw not found"));
    }

    // Sanity check.
    assert_eq!(entry.pw_uid, uid);

    // Build a borrowed Passwd struct.
    Ok(Passwd {
        name: unsafe { CStr::from_ptr(entry.pw_name).to_str().unwrap() },
        dir: unsafe { CStr::from_ptr(entry.pw_dir).to_str().unwrap() },
        shell: unsafe { CStr::from_ptr(entry.pw_shell).to_str().unwrap() },
    })
}

pub struct Pty {
    // Sotty: 自己起的子进程，或者升级交接时接过来的（见 `adopt`）。上游是 `Child` 加 SIGCHLD 的
    // 两个字段，挪进了 `ChildProc::Spawned`。
    child: ChildProc,
    // Sotty: `ManuallyDrop` so that `Drop for Pty` can close the master before waiting
    // (hence the `&*self.file` below).
    file: ManuallyDrop<File>,
}

/// Sotty: PTY 上的会话首进程（macOS 上默认是 login）。
enum ChildProc {
    /// 本进程起的：退出靠 SIGCHLD 加 `try_wait`，drop 时收尸。
    Spawned { child: Child, signals: UnixStream, sig_id: SigId },
    /// 升级交接时从旧进程接过来的（docs/design/upgrade-handoff.md §6）。
    Adopted(Adopted),
}

impl ChildProc {
    fn pid(&self) -> u32 {
        match self {
            ChildProc::Spawned { child, .. } => child.id(),
            ChildProc::Adopted(adopted) => adopted.pid,
        }
    }
}

/// Sotty: 交接时交给另一个进程的 PTY（见 [`Pty::into_handoff`]、[`adopt`]）。drop 只关 master，
/// 不发信号：另一个进程手里还有一份时 shell 照常；这是最后一份时内核挂断终端。
#[derive(Debug)]
pub struct Handoff {
    pub master: OwnedFd,
    /// PTY 上的会话首进程，也是它的进程组号（子进程里 setsid 过）。
    pub child_pid: u32,
}

impl Pty {
    /// Sotty: 子进程（会话首进程）的 pid。上游的 `child()` 交出 `Child`，接过来的子进程没有，
    /// 所以换成只给 pid。
    pub fn child_pid(&self) -> u32 {
        self.child.pid()
    }

    pub fn file(&self) -> &File {
        &self.file
    }

    /// Sotty: dup 一份 master，交接时发给新进程（经 SCM_RIGHTS）。自己这份照常读写，交接失败
    /// 时接着用（docs/design/upgrade-handoff.md §5.2）。
    pub fn dup_master(&self) -> Result<OwnedFd> {
        Ok(self.file.try_clone()?.into())
    }

    /// Sotty: 不挂断地交出 master：不发 SIGHUP，不关 master，不等子进程。先停掉 PTY 线程（见
    /// `crate::io::PtySender::pause`）。自己起的子进程这之后没人收尸：退出以后留成僵尸，直到本
    /// 进程退出。所以只在不会再管它的时候用：新进程放弃交接时，把接过来的 PTY 交出来关掉。
    pub fn into_handoff(self) -> Handoff {
        let mut this = ManuallyDrop::new(self);
        // SAFETY: `this` 不会再 drop，两个字段各取一次，之后不再碰 `this`。
        let (child, file) = unsafe { (ptr::read(&this.child), ManuallyDrop::take(&mut this.file)) };
        let child_pid = child.pid();
        if let ChildProc::Spawned { sig_id, .. } = &child {
            unregister_signal(*sig_id);
        }
        // `Child` 的 drop 不 kill 也不 wait；`Adopted` 的只关 kqueue。
        drop(child);
        Handoff { master: file.into(), child_pid }
    }

    /// Sotty: dup 一份 master fd，供其他线程查询前台进程组（设计草案 §6.3）。
    ///
    /// 用 dup 而不是裸 fd 号：PTY 线程退出、原 fd 关掉后，fd 号可能被复用成别的文件。
    ///
    /// 持有者（目前只有 sotty-appcore 的 `Pane`）不能比 `Pty` 活得久太多：master 的最后一个 fd
    /// 关掉时内核才会挂断终端（给前台进程组发 SIGHUP、读 tty 的进程拿到 EOF）。`Drop for Pty`
    /// 关掉自己那份之后，只要 dup 还开着，挂断就会推迟，shell 可能一直不退，PTY 线程也就卡在
    /// wait 上。`Pane` 关 tab 时在主线程上和 `Pty` 差不多同时 drop，所以没有问题。
    pub fn foreground_probe(&self) -> Result<ForegroundProbe> {
        Ok(ForegroundProbe(self.file.try_clone()?.into()))
    }
}

/// Sotty: 查询 PTY 前台进程组的句柄，可以跨线程使用。
#[derive(Debug)]
pub struct ForegroundProbe(OwnedFd);

impl ForegroundProbe {
    /// 前台进程组 id；子进程已经退出时返回 `None`。
    pub fn pgid(&self) -> Option<i32> {
        match unsafe { libc::tcgetpgrp(self.0.as_raw_fd()) } {
            pgid if pgid > 0 => Some(pgid),
            _ => None,
        }
    }
}

/// User information that is required for a new shell session.
struct ShellUser {
    user: String,
    home: String,
    shell: String,
}

impl ShellUser {
    /// look for shell, username, longname, and home dir in the respective environment variables
    /// before falling back on looking into `passwd`.
    fn from_env() -> Result<Self> {
        let mut buf = [0; 1024];
        let pw = get_pw_entry(&mut buf);

        let user = match env::var("USER") {
            Ok(user) => user,
            Err(_) => match pw {
                Ok(ref pw) => pw.name.to_owned(),
                Err(err) => return Err(err),
            },
        };

        let home = match env::var("HOME") {
            Ok(home) => home,
            Err(_) => match pw {
                Ok(ref pw) => pw.dir.to_owned(),
                Err(err) => return Err(err),
            },
        };

        let shell = match env::var("SHELL") {
            Ok(shell) => shell,
            Err(_) => match pw {
                Ok(ref pw) => pw.shell.to_owned(),
                Err(err) => return Err(err),
            },
        };

        Ok(Self { user, home, shell })
    }
}

/// Sotty: the shell [`new`] starts when [`Options::shell`] is `None`: `$SHELL`, else the login
/// shell from `passwd`. Empty when neither is available, in which case starting it fails too.
pub fn default_shell() -> PathBuf {
    ShellUser::from_env().map(|user| PathBuf::from(user.shell)).unwrap_or_default()
}

// Sotty: 加了 args，argv0 在这里不管。
#[cfg(not(target_os = "macos"))]
fn default_shell_command(
    shell: &str,
    _user: &str,
    _home: &str,
    args: &[String],
    _argv0: Argv0,
) -> Command {
    let mut command = Command::new(shell);
    command.args(args);
    command
}

#[cfg(target_os = "macos")]
fn default_shell_command(
    shell: &str,
    user: &str,
    home: &str,
    args: &[String],
    argv0: Argv0,
) -> Command {
    // On macOS, use the `login` command so the shell will appear as a tty session.
    let mut login_command = Command::new("/usr/bin/login");

    // Exec the shell with argv[0] prepended by '-' so it becomes a login shell.
    // `login` normally does this itself, but `-l` disables this.
    // Sotty: argv[0] 不一定带 '-'，后面可以跟参数；每一项都经 zsh_quote。
    let exec = default_shell_exec(shell, args, argv0);

    // Since we use -l, `login` will not change directory to the user's home. However,
    // `login` only checks the current working directory for a .hushlogin file, causing
    // it to miss any in the user's home directory. We can fix this by doing the check
    // ourselves and passing `-q`
    let has_home_hushlogin = Path::new(home).join(".hushlogin").exists();

    // -f: Bypasses authentication for the already-logged-in user.
    // -l: Skips changing directory to $HOME and prepending '-' to argv[0].
    // -p: Preserves the environment.
    // -q: Act as if `.hushlogin` exists.
    //
    // XXX: we use zsh here over sh due to `exec -a`.
    let flags = if has_home_hushlogin { "-qflp" } else { "-flp" };
    login_command.args([flags, user, "/bin/zsh", "-fc", &exec]);
    login_command
}

/// Sotty: macOS 上交给 `/bin/zsh -fc` 的那一行：`exec -a <argv0> <shell> <args…>`。
#[cfg(target_os = "macos")]
fn default_shell_exec(shell: &str, args: &[String], argv0: Argv0) -> String {
    let shell_name = shell.rsplit('/').next().unwrap();
    let argv0 = match argv0 {
        Argv0::Login => format!("-{shell_name}"),
        Argv0::Name => shell_name.to_owned(),
    };
    let mut exec = format!("exec -a {} {}", zsh_quote(&argv0), zsh_quote(shell));
    for arg in args {
        exec.push(' ');
        exec.push_str(&zsh_quote(arg));
    }
    exec
}

/// Sotty: 让 zsh 把 `s` 原样当成一个词。只含 `[A-Za-z0-9_./+-]` 的串不加引号（默认的
/// `exec -a -zsh /bin/zsh` 因此和以前一样），其余的用单引号包起来，里面的 `'` 写成 `'\''`。
#[cfg(target_os = "macos")]
fn zsh_quote(s: &str) -> std::borrow::Cow<'_, str> {
    let plain = |b: u8| b.is_ascii_alphanumeric() || b"_./+-".contains(&b);
    if !s.is_empty() && s.bytes().all(plain) {
        return s.into();
    }
    format!("'{}'", s.replace('\'', "'\\''")).into()
}

/// 运行中的 agent 会话给自己子进程设的变量（Claude Code 的 `CLAUDECODE`、`CLAUDE_CODE_*` 这些）。
fn agent_session_marker(key: &str) -> bool {
    matches!(key, "CLAUDECODE" | "CLAUDE_PID" | "CLAUDE_EFFORT" | "AI_AGENT") || key.starts_with("CLAUDE_CODE_")
}

// Sotty: 子进程要检查的 fd 号的上界（不含）。
//
// app 里有 fd 不带 CLOEXEC：Metal 的 shader 缓存文件就是这样打开的，会以读写方式漏进每个
// shell（docs/design/sotty-app.md §2.2）。不改用 posix_spawn 的 POSIX_SPAWN_CLOEXEC_DEFAULT：
// 拿控制终端要在子进程里 ioctl(TIOCSCTTY)，posix_spawn 本身不给。实测（macOS 27.0.1，被 spawn
// 的是测试程序自己，不经过 shell）：POSIX_SPAWN_SETSID 之后不管是 dup2 继承的 slave 还是按路径
// 重新打开，子进程都没有控制终端（打不开 /dev/tty，tcgetpgrp 是 -1）。
// 退路是在 pre_exec 里逐个设 CLOEXEC，可一直扫到 getdtablesize() 太慢：从调高过上限的 shell 里
// 启动时上限是 92160，扫一遍约 10 ms，开一个 tab 主线程就卡这么久。
//
// 所以先在父进程里读一次 /dev/fd，取现在最大的 fd 号，子进程扫到它再往上 `MARGIN` 个。新 fd
// 总是取最小的空闲号，读完到 fork 之间别的线程新开的 fd 不超过 `MARGIN` 个，就都在范围里。读不了
// /dev/fd 时退回 getdtablesize()。
fn inherited_fd_end() -> c_int {
    const MARGIN: c_int = 64;
    // SAFETY: getdtablesize 没有前置条件。
    let table = unsafe { libc::getdtablesize() };
    let highest = std::fs::read_dir("/dev/fd").ok().map(|entries| {
        entries
            .flatten()
            .filter_map(|entry| entry.file_name().to_str()?.parse::<c_int>().ok())
            .max()
            .unwrap_or(2)
    });
    match highest {
        Some(highest) => highest.saturating_add(1 + MARGIN).min(table),
        None => table,
    }
}

/// Create a new TTY and return a handle to interact with it.
pub fn new(config: &Options, window_size: PtySize) -> Result<Pty> {
    let pty = openpty(None, Some(&window_size.to_winsize()))?;
    let (master, slave) = (pty.controller, pty.user);
    from_fd(config, master, slave)
}

/// Create a new TTY from a PTY's file descriptors.
pub fn from_fd(config: &Options, master: OwnedFd, slave: OwnedFd) -> Result<Pty> {
    let master_fd = master.as_raw_fd();
    let slave_fd = slave.as_raw_fd();

    #[cfg(any(target_os = "linux", target_os = "macos"))]
    if let Ok(mut termios) = termios::tcgetattr(&master) {
        // Set character encoding to UTF-8.
        termios.input_modes.set(InputModes::IUTF8, true);
        let _ = termios::tcsetattr(&master, OptionalActions::Now, &termios);
    }

    let user = ShellUser::from_env()?;

    let mut builder = if let Some(shell) = config.shell.as_ref() {
        let mut cmd = Command::new(&shell.program);
        cmd.args(shell.args.as_slice());
        cmd
    } else {
        // Sotty: 默认 shell 也能带参数、选 argv[0]（shell integration）。
        default_shell_command(
            &user.shell,
            &user.user,
            &user.home,
            &config.default_shell_args,
            config.default_shell_argv0,
        )
    };

    // Setup child stdin/stdout/stderr as slave fd of PTY.
    builder.stdin(slave.try_clone()?);
    builder.stderr(slave.try_clone()?);
    builder.stdout(slave);

    // Setup shell environment.
    // Sotty: 不注入 ALACRITTY_WINDOW_ID / WINDOWID。
    builder.env("USER", user.user);
    builder.env("HOME", user.home);
    // Sotty: 从 agent 的 shell 里打开的 Sotty（`open -a Sotty`）环境里带着那个会话的标记，tab 里再起的
    // Claude Code 会当自己是它的子会话，不存对话（2026-12-03、12-04 各丢过一次）。shell 的配置文件
    // 和 config.env 里设的照样生效。
    for (key, _) in std::env::vars_os() {
        if key.to_str().is_some_and(agent_session_marker) {
            builder.env_remove(key);
        }
    }
    for (key, value) in &config.env {
        builder.env(key, value);
    }

    // Prevent child processes from inheriting linux-specific startup notification env.
    builder.env_remove("XDG_ACTIVATION_TOKEN");
    builder.env_remove("DESKTOP_STARTUP_ID");

    let working_directory = config
        .working_directory
        .as_ref()
        .and_then(|path| CString::new(path.as_os_str().as_bytes()).ok());

    // Sotty: 子进程只继承 0、1、2，见 `inherited_fd_end`。
    let fd_end = inherited_fd_end();

    unsafe {
        builder.pre_exec(move || {
            // Create a new process group.
            let err = libc::setsid();
            if err == -1 {
                return Err(Error::last_os_error());
            }

            // Set working directory, ignoring invalid paths.
            if let Some(working_directory) = working_directory.as_ref() {
                libc::chdir(working_directory.as_ptr());
            }

            set_controlling_terminal(slave_fd)?;

            // No longer need slave/master fds.
            libc::close(slave_fd);
            libc::close(master_fd);

            libc::signal(libc::SIGCHLD, libc::SIG_DFL);
            libc::signal(libc::SIGHUP, libc::SIG_DFL);
            libc::signal(libc::SIGINT, libc::SIG_DFL);
            libc::signal(libc::SIGQUIT, libc::SIG_DFL);
            libc::signal(libc::SIGTERM, libc::SIG_DFL);
            libc::signal(libc::SIGALRM, libc::SIG_DFL);

            // Sotty: 3 及以上的 fd 都设上 CLOEXEC，exec 时关掉。只用 fcntl（async-signal-safe）。
            // 不直接 close：std 用一个 CLOEXEC 管道把 exec 的错误报回父进程，关了它，exec 失败会被
            // 当成成功。
            for fd in 3..fd_end {
                let flags = libc::fcntl(fd, libc::F_GETFD);
                if flags >= 0 && flags & libc::FD_CLOEXEC == 0 {
                    libc::fcntl(fd, libc::F_SETFD, flags | libc::FD_CLOEXEC);
                }
            }

            Ok(())
        });
    }

    // Prepare signal handling before spawning child.
    let (signals, sig_id) = {
        let (sender, recv) = UnixStream::pair()?;

        // Register the recv end of the pipe for SIGCHLD.
        let sig_id = signal_pipe::register(sigconsts::SIGCHLD, sender)?;
        recv.set_nonblocking(true)?;
        (recv, sig_id)
    };

    match builder.spawn() {
        Ok(child) => {
            unsafe {
                // Maybe this should be done outside of this function so nonblocking
                // isn't forced upon consumers. Although maybe it should be?
                set_nonblocking(master_fd);
            }

            Ok(Pty {
                child: ChildProc::Spawned { child, signals, sig_id },
                file: ManuallyDrop::new(File::from(master)),
            })
        },
        // Sotty: 只带程序的文件名。路径可能在用户目录下，这个错误会写进日志。
        Err(err) => Err(Error::new(
            err.kind(),
            format!(
                "Failed to spawn command '{}': {}",
                Path::new(builder.get_program()).file_name().unwrap_or_default().to_string_lossy(),
                err
            ),
        )),
    }
}

/// Sotty: 接手另一个进程交过来的 PTY（升级交接，docs/design/upgrade-handoff.md §6）：不 spawn。
/// `child_pid` 是 PTY 上的会话首进程，不是本进程的子进程：收不到 SIGCHLD，也不能 wait，退出靠
/// kqueue（见 [`Adopted`]）。它在交接期间已经退出时照样接手，第一次 poll 就报退出。
///
/// `child_pid` 不是这个 PTY 的会话首进程时（它已经退出，pid 可能给了别的进程）也当作已经退出，
/// 之后不对这个 pid 发信号。
pub fn adopt(master: OwnedFd, child_pid: u32) -> Result<Pty> {
    if child_pid == 0 || child_pid > i32::MAX as u32 {
        return Err(Error::new(ErrorKind::InvalidInput, "bad child pid"));
    }
    // 经 SCM_RIGHTS 收到的 fd 不带 FD_CLOEXEC。不设的话它会漏进本进程以后起的子进程，master
    // 多开着一份，关 pane 时内核不挂断。
    // SAFETY: fcntl 只改这个 fd 的标记。
    if unsafe { fcntl(master.as_raw_fd(), libc::F_SETFD, libc::FD_CLOEXEC) } < 0 {
        return Err(Error::last_os_error());
    }
    let adopted = Adopted::new(child_pid, &master)?;
    unsafe {
        set_nonblocking(master.as_raw_fd());
    }
    Ok(Pty { child: ChildProc::Adopted(adopted), file: ManuallyDrop::new(File::from(master)) })
}

/// Sotty: 接过来的子进程。由 launchd 收尸（旧进程退出以后它归 launchd），这里只盯它退出。
struct Adopted {
    pid: u32,
    /// 登记了这个进程的 `EVFILT_PROC`；登记时它已经不在了的话，换成一个已经触发的
    /// `EVFILT_USER`。注册进 PTY 线程的 Poller，有事件就可读。
    kq: OwnedFd,
    /// 收到退出事件以后是 `Some`，里面是退出状态（拿不到时是 None）。之后不再对这个 pid 发信号：
    /// launchd 收了尸，pid 可能给了别人。
    exited: Option<Option<ExitStatus>>,
}

impl Adopted {
    fn new(pid: u32, master: &OwnedFd) -> Result<Self> {
        let mut kq = watch_exit(pid)?;
        // 先登记再核对：登记完它还是会话首进程，登记上的就是它。不是的话，它在交接期间退出了，
        // pid 可能给了别的进程，登记上的是那个进程：换成已经触发的事件，第一次 poll 就报退出。
        if !leads_session(master.as_raw_fd(), pid) {
            debug!("adopted child {pid} no longer leads the PTY's session; treating it as exited");
            kq = exited_already()?;
        }
        Ok(Self { pid, kq, exited: None })
    }

    /// 取一个退出事件，最多等 `timeout`。退出了（这次或者以前）返回 true。
    fn check(&mut self, timeout: Duration) -> Result<bool> {
        if self.exited.is_none()
            && let Some(status) = take_exit(&self.kq, timeout)?
        {
            self.exited = Some(status);
        }
        Ok(self.exited.is_some())
    }

    /// `next_child_event`：这次刚知道退出了时返回退出状态，只报一次。
    fn next_exit(&mut self) -> Option<Option<ExitStatus>> {
        if self.exited.is_some() {
            return None;
        }
        match self.check(Duration::ZERO) {
            Ok(true) => self.exited,
            Ok(false) => None,
            Err(err) => {
                error!("could not check adopted child {}: {err}", self.pid);
                None
            },
        }
    }

    /// 和 `hang_up_spawned` 一样先挂断再关 master、宽限期里补发 SIGHUP，但不等它退出：不是本
    /// 进程的子进程，不用收尸，宽限期过了还在就记 warn 返回。
    fn hang_up(&mut self, file: &mut ManuallyDrop<File>) {
        let pgid = self.pid as i32;
        let alive = |a: &mut Self| match a.check(Duration::ZERO) {
            Ok(exited) => !exited,
            // 不知道它还在不在：不再发信号。
            Err(err) => {
                debug!("could not check adopted child {} ({err}); not signalling it", a.pid);
                false
            },
        };
        let hang_up = |a: &mut Self| {
            if alive(a) {
                // SAFETY: killpg 没有内存方面的前置条件。
                unsafe { libc::killpg(pgid, libc::SIGHUP) };
            }
        };
        // 关 master 之前再核一次会话首进程。关了以后没法再核，补发只靠 `alive`：【推断】退出事件
        // 在进程退出时就送进 kqueue，早于收尸，pid 给别人之前 `alive` 已经看到它退出了。
        if leads_session(file.as_raw_fd(), self.pid) {
            hang_up(self);
        } else if self.exited.is_none() {
            debug!("adopted child {} no longer leads the PTY's session; not signalling it", self.pid);
            self.exited = Some(None);
        }
        // SAFETY: 这之后不再用 `file`，`ManuallyDrop` 也不会再 drop 一次。
        unsafe { ManuallyDrop::drop(file) };
        let closed = Instant::now();
        let mut next_hangup = HANGUP_RESEND;
        loop {
            if !alive(self) {
                return;
            }
            let waited = closed.elapsed();
            if waited >= HANGUP_GRACE {
                warn!("adopted child {} ignored the hangup; leaving it", self.pid);
                return;
            }
            if waited >= next_hangup {
                hang_up(self);
                next_hangup = waited + HANGUP_RESEND;
            }
            let _ = self.check(next_hangup.min(HANGUP_GRACE).saturating_sub(waited));
        }
    }
}

/// Sotty: 建 kqueue、登记 `pid` 的退出（带退出状态：对不是子进程的进程也给，macOS 27.0.1
/// 实测）。登记时它已经不在（ESRCH）的话，换成一个已经触发的 `EVFILT_USER`。
#[cfg(target_os = "macos")]
fn watch_exit(pid: u32) -> Result<OwnedFd> {
    let kq = new_kqueue()?;
    let proc_exit = kevent(
        pid as usize,
        libc::EVFILT_PROC,
        libc::EV_ADD | libc::EV_ONESHOT,
        libc::NOTE_EXIT | libc::NOTE_EXITSTATUS,
    );
    match kevent_change(&kq, &[proc_exit]) {
        Ok(()) => Ok(kq),
        Err(err) if err.raw_os_error() == Some(libc::ESRCH) => exited_already(),
        Err(err) => Err(err),
    }
}

/// Sotty: 一个已经触发了 `EVFILT_USER` 的 kqueue，代替 [`watch_exit`] 的：`take_exit` 马上取到
/// 一个拿不到退出状态的退出事件。
#[cfg(target_os = "macos")]
fn exited_already() -> Result<OwnedFd> {
    let kq = new_kqueue()?;
    kevent_change(
        &kq,
        &[
            kevent(0, libc::EVFILT_USER, libc::EV_ADD | libc::EV_ONESHOT, 0),
            kevent(0, libc::EVFILT_USER, 0, libc::NOTE_TRIGGER),
        ],
    )?;
    Ok(kq)
}

#[cfg(target_os = "macos")]
fn new_kqueue() -> Result<OwnedFd> {
    use std::os::fd::FromRawFd;

    // SAFETY: kqueue 没有前置条件，返回的 fd 归这里所有。
    let fd = unsafe { libc::kqueue() };
    if fd < 0 {
        return Err(Error::last_os_error());
    }
    // SAFETY: 刚建出来的 fd，没有别人持有。
    Ok(unsafe { OwnedFd::from_raw_fd(fd) })
}

#[cfg(target_os = "macos")]
fn kevent(ident: usize, filter: i16, flags: u16, fflags: u32) -> libc::kevent {
    libc::kevent { ident, filter, flags, fflags, data: 0, udata: ptr::null_mut() }
}

/// Sotty: 只登记 `changes`，不取事件。
#[cfg(target_os = "macos")]
fn kevent_change(kq: &OwnedFd, changes: &[libc::kevent]) -> Result<()> {
    // SAFETY: 只登记，不取事件，不用超时。
    let r = unsafe {
        libc::kevent(kq.as_raw_fd(), changes.as_ptr(), changes.len() as c_int, ptr::null_mut(), 0, ptr::null())
    };
    if r < 0 { Err(Error::last_os_error()) } else { Ok(()) }
}

/// Sotty: `pid` 是不是 `master` 这个 PTY 的会话首进程。它退出以后 tcgetsid 返回 -1（ENOTTY，
/// macOS 上实测过），pid 给了别的进程也对不上。
fn leads_session(master: c_int, pid: u32) -> bool {
    // SAFETY: tcgetsid 只读这个 fd。
    unsafe { libc::tcgetsid(master) == pid as libc::pid_t }
}

/// Sotty: 从 [`watch_exit`] 的 kqueue 里取退出事件，最多等 `timeout`。没有事件时返回 None；有事件
/// 时返回退出状态，拿不到（登记时已经不在了）是 `Some(None)`。
#[cfg(target_os = "macos")]
fn take_exit(kq: &OwnedFd, timeout: Duration) -> Result<Option<Option<ExitStatus>>> {
    let timeout = libc::timespec {
        tv_sec: timeout.as_secs() as libc::time_t,
        tv_nsec: timeout.subsec_nanos() as libc::c_long,
    };
    let mut event = MaybeUninit::<libc::kevent>::uninit();
    // SAFETY: 最多写一个事件到 `event`，不登记新的。
    let n = unsafe { libc::kevent(kq.as_raw_fd(), ptr::null(), 0, event.as_mut_ptr(), 1, &timeout) };
    if n < 0 {
        let err = Error::last_os_error();
        return if err.kind() == ErrorKind::Interrupted { Ok(None) } else { Err(err) };
    }
    if n == 0 {
        return Ok(None);
    }
    // SAFETY: kevent 返回 1，写好了一个事件。
    let event = unsafe { event.assume_init() };
    let status = (event.filter == libc::EVFILT_PROC && event.fflags & libc::NOTE_EXITSTATUS != 0)
        .then(|| ExitStatus::from_raw(event.data as c_int));
    Ok(Some(status))
}

// Sotty: 别的平台还没做（Linux 以后用 pidfd）。
#[cfg(not(target_os = "macos"))]
fn watch_exit(_pid: u32) -> Result<OwnedFd> {
    Err(Error::new(ErrorKind::Unsupported, "adopting a PTY is only implemented on macOS"))
}

#[cfg(not(target_os = "macos"))]
fn exited_already() -> Result<OwnedFd> {
    Err(Error::new(ErrorKind::Unsupported, "adopting a PTY is only implemented on macOS"))
}

#[cfg(not(target_os = "macos"))]
fn take_exit(_kq: &OwnedFd, _timeout: Duration) -> Result<Option<Option<ExitStatus>>> {
    Err(Error::new(ErrorKind::Unsupported, "adopting a PTY is only implemented on macOS"))
}

/// Sotty: 挂断之后等子进程自己退出的时间，过了就记一条 warn 再接着等。
const HANGUP_GRACE: Duration = Duration::from_secs(1);

/// Sotty: 关掉 master 以后子进程还在，宽限期里每隔这么久对进程组再发一次 SIGHUP，见
/// `Drop for Pty`。
const HANGUP_RESEND: Duration = Duration::from_millis(100);

/// Sotty: 宽限期过了以后补发的间隔从 `HANGUP_RESEND` 起每次翻倍，最长这么久。
const HANGUP_RESEND_MAX: Duration = Duration::from_secs(1);

/// Sotty: [`ExitWatch`] 用不了 kqueue 时，宽限期里按这个间隔看子进程退出没有。
const HANGUP_POLL: Duration = Duration::from_millis(10);

/// Sotty: 子进程开始退出以后，[`ExitWatch`] 按 1 ms 轮询最多这么久，之后退回调用方给的间隔。
/// 正常 1–2 ms 就能收尸；卡在退出途中的（比如等 tty 的输出排空）不能让 PTY 线程每秒空转
/// 1000 次。
const EXITING_FAST_POLL: Duration = Duration::from_millis(50);

/// Sotty: 等子进程退出。macOS 上用 kqueue 的 `EVFILT_PROC`/`NOTE_EXIT`，子进程一退出就醒；原来
/// 按 [`HANGUP_POLL`] 轮询，每次 drop 平均多等 10 ms 左右。login 是 root 的 setuid 程序，实测
/// 照样能注册。注册不了（建不出 kqueue、子进程已经退出）时退回轮询。
struct ExitWatch {
    #[cfg(target_os = "macos")]
    kq: Option<OwnedFd>,
    /// 什么时候知道子进程在退出：收到退出事件，或者登记时它已经在退出。之后还收不到尸的话
    /// 按 1 ms 轮询，最多 [`EXITING_FAST_POLL`]。
    exited: Option<Instant>,
}

impl ExitWatch {
    fn polling() -> Self {
        Self {
            #[cfg(target_os = "macos")]
            kq: None,
            exited: None,
        }
    }

    #[cfg(target_os = "macos")]
    fn new(pid: u32) -> Self {
        use std::os::fd::FromRawFd;

        // SAFETY: kqueue 没有前置条件，返回的 fd 归这里所有。
        let fd = unsafe { libc::kqueue() };
        if fd < 0 {
            debug!("kqueue failed ({}); polling for child {pid}", Error::last_os_error());
            return Self::polling();
        }
        // SAFETY: 刚建出来的 fd，没有别人持有。
        let kq = unsafe { OwnedFd::from_raw_fd(fd) };
        let change = libc::kevent {
            ident: pid as libc::uintptr_t,
            filter: libc::EVFILT_PROC,
            flags: libc::EV_ADD | libc::EV_ONESHOT,
            fflags: libc::NOTE_EXIT,
            data: 0,
            udata: ptr::null_mut(),
        };
        // SAFETY: 只登记一个事件，不取事件，不用超时。
        let r = unsafe { libc::kevent(kq.as_raw_fd(), &change, 1, ptr::null_mut(), 0, ptr::null()) };
        if r < 0 {
            let err = Error::last_os_error();
            // ESRCH：子进程已经在退出（实测挂断以后不到 1 ms 就会这样），但还不一定能收尸，按
            // 1 ms 轮询，不按 `HANGUP_POLL`。
            let exiting = err.raw_os_error() == Some(libc::ESRCH);
            if !exiting {
                debug!("could not watch child {pid} ({err}); polling");
            }
            return Self {
                kq: None,
                exited: exiting.then(Instant::now),
            };
        }
        Self {
            kq: Some(kq),
            exited: None,
        }
    }

    #[cfg(not(target_os = "macos"))]
    fn new(_pid: u32) -> Self {
        Self::polling()
    }

    /// 最多等 `limit`，子进程退出就提前返回；轮询时最多睡 `poll`。返回以后由调用方 `try_wait`。
    fn wait(&mut self, limit: Duration, poll: Duration) {
        #[cfg(target_os = "macos")]
        if let Some(kq) = &self.kq {
            let timeout = libc::timespec {
                tv_sec: limit.as_secs() as libc::time_t,
                tv_nsec: limit.subsec_nanos() as libc::c_long,
            };
            let mut event = MaybeUninit::<libc::kevent>::uninit();
            // SAFETY: 最多写一个事件到 `event`，不登记新的。
            let n = unsafe {
                libc::kevent(kq.as_raw_fd(), ptr::null(), 0, event.as_mut_ptr(), 1, &timeout)
            };
            if n > 0 {
                self.kq = None;
                self.exited = Some(Instant::now());
            } else if n < 0 && Error::last_os_error().kind() != ErrorKind::Interrupted {
                // 别的错误每次都会立刻返回，调用方会空转；改成轮询。
                debug!("kevent failed ({}); polling", Error::last_os_error());
                self.kq = None;
            }
            return;
        }
        let nap = match self.exited {
            Some(at) if at.elapsed() < EXITING_FAST_POLL => Duration::from_millis(1),
            _ => poll,
        };
        std::thread::sleep(limit.min(nap));
    }
}

// Sotty: drop 会先对子进程的进程组发 SIGHUP、关掉 master，再阻塞 `wait()` 到子进程退出。子进程
// 忽略 SIGHUP、又不读写 tty 时会一直卡住，所以 `Pty` 只能在 PTY 线程里 drop，绝不能在主线程（见
// `crate::io` 和设计草案 §4.5）。
//
// 关 master 之后补发一次：macOS 上子进程是 login，它 fork 出 `zsh -fc exec …` 再等它退出。master
// 关掉的时候 zsh 要是刚 fork 出来、还没打开 tty，就收不到挂断的 SIGHUP，之后打开 tty 又一直阻塞
// （从端还有人开着、master 已经关了），login 跟着一直等。关 master 之前发的那次可能早于 zsh
// 出生。实测（macOS 27.0.1，sotty-d9 2026-10-22，spawn 之后 0–60 ms 内 drop，各 62 次）：只在关之前
// 发，给 login 时 24 次、给进程组时 22 次留下 login 和 zsh；过 `HANGUP_RESEND` 再发一次，0 次。
// 补发只给 login 也是 0 次（【推断】login 把 SIGHUP 转给了 zsh），这里仍发给进程组（setsid 之后
// 组号就是子进程的 pid），不靠 login 的这个行为。
//
// 前台进程组也要发：【实测】（macOS 27，2026-10-27）关 master 只挂断会话首进程，前台进程组收不到。
// 首进程是 perl、接住 SIGHUP 不转发时，前台的 sleep 关之后一直留着（测试
// `the_foreground_job_is_hung_up_when_the_leader_does_not_pass_it_on`）。zsh、bash 平常会把 SIGHUP
// 转给作业，所以看不出来。关之前用 tcgetpgrp 取前台进程组，和子进程的组不同时一起发、一起补发。
// 每次发之前核对组里还有成员在这个会话里（[`group_in_session`]），一个都没有就不发：组号可能已经
// 给了别人；会话号在子进程收尸之前占着，不会被别的会话用上。这道核对第一次也要：【复查员实测】
// 前台组全部退出以后 tcgetpgrp 仍然返回原来的组号（会话首进程退出以后返回 0），取到的组号不一定
// 还有人。只看组长不够：`a | b` 里组长 a 先退出、b 还在时，组长的 getsid 已经查不到了。
//
// 发了以后行为上的变化【实测，同一天，走 login】：zsh 的后台作业（`sleep &`）也跟着没了（以前
// 前台还没退时 zsh 就处理挂断，后台的留下；现在前台先退，zsh 退出时照它的 HUP 选项挂断后台
// 作业），bash 的后台作业仍然留下。忽略 SIGHUP 的程序（`nohup`，或者 shell 里 `trap '' HUP`
// 以后起的程序，忽略会继承）照样留下，不发 SIGKILL。
//
// 只补发一次不够：机器忙的时候 login 可能过了 100 ms 才 fork 出 zsh，两次 SIGHUP 都早于 zsh
// 出生（2026-10-23 测试留下的孤儿：zsh 停在 `zsh -fc exec …`，还在 login 的进程组里，状态 S）。
// 所以子进程还活着就一直补发：宽限期里每 `HANGUP_RESEND` 一次，之后间隔翻倍到
// `HANGUP_RESEND_MAX`。zsh 什么时候出生都会收到。login 是 root，对组发信号时它那份是 EPERM，
// 组里的 zsh 照样收到。子进程正常几毫秒就退出，第一轮 `try_wait` 就返回，关 tab 不会变慢；忽略
// SIGHUP 的程序重复收到也没有作用，不发 SIGKILL。只在 `try_wait` 说子进程还活着时发：没收尸之前
// 它的 pid 和组号都占着，不会发给别人。
//
// app 退出时，sotty-appcore 的 `Session::shutdown` 用 `crate::io::PtyTracker` 等 PTY 线程，最多
// `PTY_EXIT_WAIT`（300 ms），到期不杀。还在补发的线程跟着进程一起没了，那之后才出生的 zsh 仍会
// 成为孤儿。【推断】补发在关 master 之后 100、200、300 ms，300 ms 那次多半已经过了等待的期限，
// 所以退出时大约只能盖住关 master 之后 200 ms 内出生的 zsh。
impl Drop for Pty {
    fn drop(&mut self) {
        // Sotty: 接过来的子进程另走一条，见 `Adopted::hang_up`。
        match &mut self.child {
            ChildProc::Spawned { child, sig_id, .. } => hang_up_spawned(child, *sig_id, &mut self.file),
            ChildProc::Adopted(adopted) => adopted.hang_up(&mut self.file),
        }
    }
}

/// Sotty: 进程组 `pgrp` 里还有成员在会话 `sid` 里（见 `HANGUP_RESEND` 那段注释）。组里超过 64 个
/// 进程时只看前 64 个，有一个在就够。
#[cfg(target_os = "macos")]
fn group_in_session(pgrp: i32, sid: i32) -> bool {
    let mut pids = [0 as libc::pid_t; 64];
    // SAFETY: 缓冲区和给的字节数对应，内核只往里面写。
    let n = unsafe {
        libc::proc_listpgrppids(
            pgrp,
            pids.as_mut_ptr().cast(),
            std::mem::size_of_val(&pids) as c_int,
        )
    };
    let n = usize::try_from(n).unwrap_or(0).min(pids.len());
    // SAFETY: getsid 没有内存方面的前置条件。
    pids[..n].iter().any(|&pid| pid > 0 && unsafe { libc::getsid(pid) } == sid)
}

/// Sotty: 别的平台只看组长。
#[cfg(not(target_os = "macos"))]
fn group_in_session(pgrp: i32, sid: i32) -> bool {
    // SAFETY: getsid 没有内存方面的前置条件。
    let leader_sid = unsafe { libc::getsid(pgrp) };
    leader_sid == sid
}

// Sotty: 上游 `Drop for Pty` 的本体，`self.child`、`self.sig_id`、`self.file` 换成参数。
fn hang_up_spawned(child: &mut Child, sig_id: SigId, file: &mut ManuallyDrop<File>) {
    {
        // Sotty: 已经收过尸的子进程不再发信号：pid 可能已经给了别的进程。
        let pgid = child.id() as i32;
        let reaped = !matches!(child.try_wait(), Ok(None));
        // Sotty: 前台进程组要在关 master 之前取，关了以后取不到（见上面 `HANGUP_RESEND` 那段注释）。
        let foreground = if reaped {
            None
        } else {
            // SAFETY: tcgetpgrp 没有内存方面的前置条件；`file` 这时还开着。
            match unsafe { libc::tcgetpgrp(file.as_raw_fd()) } {
                fg if fg > 0 && fg != pgid => Some(fg),
                _ => None,
            }
        };
        let hang_up = || {
            if !reaped {
                // SAFETY: killpg 没有内存方面的前置条件。
                unsafe { libc::killpg(pgid, libc::SIGHUP) };
                // Sotty: 前台进程组还有成员在这个会话里才发。
                if let Some(fg) = foreground
                    && group_in_session(fg, pgid)
                {
                    // SAFETY: killpg 没有内存方面的前置条件。
                    unsafe { libc::killpg(fg, libc::SIGHUP) };
                }
            }
        };
        // Sotty: 先发 SIGHUP 再关 master，不要倒过来：先关的话 bash 5.3 偶尔连 EXIT trap 都不跑
        // （docs/design/shell-integration.md §10.3 的实测）。
        hang_up();

        // Clear signal-hook handler.
        unregister_signal(sig_id);

        // Sotty: 先关 master 再 wait（上游是 wait 完才关）。本线程是 master 唯一的读者，
        // 不关的话：忽略 SIGHUP 的 shell 一直读 tty，不会退出；会话首进程退出时要等 tty 的
        // 输出排空，没人读就卡在退出途中，SIGKILL 也解不开（sotty-app.md §9 #5 的实测）。
        // 关掉以后内核只挂断会话首进程，前台进程组靠上面 `hang_up` 发（见 `HANGUP_RESEND` 那段
        // 注释）；读 tty 的进程拿到 EOF。
        // SAFETY: 这之后不再用 `self.file`，`ManuallyDrop` 也不会再 drop 一次。
        unsafe { ManuallyDrop::drop(file) };

        // Sotty: 子进程还活着就一直补发 SIGHUP（见上面 `HANGUP_RESEND` 那段注释），不再阻塞
        // `wait()`：晚出生的 zsh 在宽限期以后也能收到。不发 SIGKILL：忽略 SIGHUP 是子进程自己的
        // 选择（比如 `trap '' HUP`）。
        let closed = Instant::now();
        // Sotty: 在循环第一次 `try_wait` 之前登记：之后才退出的也会有事件，之前已经退出的由
        // `try_wait` 发现。已经收过尸的不登记，pid 可能已经是别人的。
        let mut exit = if reaped {
            ExitWatch::polling()
        } else {
            ExitWatch::new(child.id())
        };
        let mut next_hangup = HANGUP_RESEND;
        let mut every = HANGUP_RESEND;
        let mut warned = false;
        loop {
            match child.try_wait() {
                Ok(None) => {},
                _ => return,
            }
            let waited = closed.elapsed();
            if waited >= next_hangup {
                hang_up();
                if waited >= HANGUP_GRACE {
                    every = (every * 2).min(HANGUP_RESEND_MAX);
                }
                next_hangup = waited + every;
            }
            if !warned && waited >= HANGUP_GRACE {
                warned = true;
                warn!(
                    "child {} ignored the hangup; its PTY thread waits until it exits",
                    child.id()
                );
            }
            // Sotty: 等到下一次补发；子进程退出就提前醒。轮询时宽限期里每 `HANGUP_POLL` 看一次。
            let until_hangup = next_hangup.saturating_sub(waited);
            let poll = if waited < HANGUP_GRACE {
                HANGUP_POLL
            } else {
                until_hangup
            };
            exit.wait(until_hangup, poll);
        }
    }
}

impl EventedReadWrite for Pty {
    type Reader = File;
    type Writer = File;

    #[inline]
    unsafe fn register(
        &mut self,
        poll: &Arc<Poller>,
        mut interest: Event,
        poll_opts: PollMode,
    ) -> Result<()> {
        interest.key = PTY_READ_WRITE_TOKEN;
        unsafe {
            poll.add_with_mode(&*self.file, interest, poll_opts)?;
        }

        // Sotty: 自己起的子进程等 SIGCHLD 的管道，接过来的等 kqueue。
        match &self.child {
            ChildProc::Spawned { signals, .. } => unsafe {
                poll.add_with_mode(signals, Event::readable(PTY_CHILD_EVENT_TOKEN), PollMode::Level)
            },
            ChildProc::Adopted(adopted) => unsafe {
                poll.add_with_mode(&adopted.kq, Event::readable(PTY_CHILD_EVENT_TOKEN), PollMode::Level)
            },
        }
    }

    #[inline]
    fn reregister(
        &mut self,
        poll: &Arc<Poller>,
        mut interest: Event,
        poll_opts: PollMode,
    ) -> Result<()> {
        interest.key = PTY_READ_WRITE_TOKEN;
        poll.modify_with_mode(&*self.file, interest, poll_opts)?;

        let event = Event::readable(PTY_CHILD_EVENT_TOKEN);
        match &self.child {
            ChildProc::Spawned { signals, .. } => poll.modify_with_mode(signals, event, PollMode::Level),
            ChildProc::Adopted(adopted) => poll.modify_with_mode(&adopted.kq, event, PollMode::Level),
        }
    }

    #[inline]
    fn deregister(&mut self, poll: &Arc<Poller>) -> Result<()> {
        poll.delete(&*self.file)?;
        match &self.child {
            ChildProc::Spawned { signals, .. } => poll.delete(signals),
            ChildProc::Adopted(adopted) => poll.delete(&adopted.kq),
        }
    }

    #[inline]
    fn reader(&mut self) -> &mut File {
        &mut self.file
    }

    #[inline]
    fn writer(&mut self) -> &mut File {
        &mut self.file
    }
}

impl EventedPty for Pty {
    #[inline]
    fn next_child_event(&mut self) -> Option<ChildEvent> {
        // Sotty: 接过来的子进程见 `Adopted::next_exit`。
        let (child, signals) = match &mut self.child {
            ChildProc::Spawned { child, signals, .. } => (child, signals),
            ChildProc::Adopted(adopted) => return adopted.next_exit().map(ChildEvent::Exited),
        };

        // See if there has been a SIGCHLD.
        let mut buf = [0u8; 1];
        if let Err(err) = signals.read(&mut buf) {
            if err.kind() != ErrorKind::WouldBlock {
                error!("Error reading from signal pipe: {err}");
            }
            return None;
        }

        // Match on the child process.
        match child.try_wait() {
            Err(err) => {
                error!("Error checking child process termination: {err}");
                None
            },
            Ok(None) => None,
            Ok(exit_status) => Some(ChildEvent::Exited(exit_status)),
        }
    }
}

impl OnResize for Pty {
    /// Resize the PTY.
    ///
    /// Tells the kernel that the window size changed with the new pixel
    /// dimensions and line/column counts.
    fn on_resize(&mut self, window_size: PtySize) {
        let win = window_size.to_winsize();

        let res = unsafe { libc::ioctl(self.file.as_raw_fd(), libc::TIOCSWINSZ, &win as *const _) };

        if res < 0 {
            die!("ioctl TIOCSWINSZ failed: {}", Error::last_os_error());
        }
    }
}

/// Types that can produce a `Winsize`.
pub trait ToWinsize {
    /// Get a `Winsize`.
    fn to_winsize(self) -> Winsize;
}

impl ToWinsize for PtySize {
    fn to_winsize(self) -> Winsize {
        let ws_row = self.num_lines as libc::c_ushort;
        let ws_col = self.num_cols as libc::c_ushort;

        let ws_xpixel = ws_col * self.cell_width as libc::c_ushort;
        let ws_ypixel = ws_row * self.cell_height as libc::c_ushort;
        Winsize { ws_row, ws_col, ws_xpixel, ws_ypixel }
    }
}

unsafe fn set_nonblocking(fd: c_int) {
    let res = unsafe { fcntl(fd, F_SETFL, fcntl(fd, F_GETFL, 0) | O_NONBLOCK) };
    assert_eq!(res, 0);
}

#[test]
fn test_get_pw_entry() {
    let mut buf: [i8; 1024] = [0; 1024];
    let _pw = get_pw_entry(&mut buf).unwrap();
}

// Sotty: `ExitWatch` 用 kqueue 时，子进程一退出就醒，不睡满 `limit`。
#[cfg(target_os = "macos")]
#[test]
fn exit_watch_wakes_when_the_child_exits() {
    let mut child = Command::new("/bin/sleep").arg("30").spawn().unwrap();
    let mut exit = ExitWatch::new(child.id());
    assert!(exit.kq.is_some(), "could not watch a live child");
    child.kill().unwrap();
    let started = Instant::now();
    exit.wait(Duration::from_secs(5), Duration::from_secs(5));
    let took = started.elapsed();
    child.wait().unwrap();
    assert!(took < Duration::from_secs(2), "woke after {took:?}");
}

// Sotty: 登记时子进程已经不在了（ESRCH）：不按传进来的间隔睡，按 1 ms 轮询。这里用的是已经
// 收过尸的 pid（它一定不在了），代替"挂断以后正在退出、还收不到尸"的那一刻：那一刻很短，测试
// 里抓不稳，两种情况登记时都是 ESRCH。之后过了 `EXITING_FAST_POLL` 退回传进来的间隔。
#[cfg(target_os = "macos")]
#[test]
fn exit_watch_polls_quickly_for_a_child_that_is_gone() {
    let mut child = Command::new("/bin/sleep").arg("30").spawn().unwrap();
    child.kill().unwrap();
    child.wait().unwrap();
    let mut exit = ExitWatch::new(child.id());
    assert!(exit.kq.is_none() && exit.exited.is_some());
    let started = Instant::now();
    exit.wait(Duration::from_secs(5), Duration::from_secs(5));
    let took = started.elapsed();
    assert!(took < Duration::from_secs(2), "slept {took:?}");

    exit.exited = Some(Instant::now() - EXITING_FAST_POLL - Duration::from_millis(10));
    let started = Instant::now();
    exit.wait(Duration::from_secs(5), Duration::from_millis(300));
    let took = started.elapsed();
    assert!(took >= Duration::from_millis(250), "still polling fast after {took:?}");
}

// Sotty: 收到退出事件以后还收不到尸（这里故意不收）：不再等 kqueue（事件只来一次，再等就睡满
// `limit`），按 1 ms 轮询。
#[cfg(target_os = "macos")]
#[test]
fn exit_watch_polls_quickly_after_the_exit_event() {
    let mut child = Command::new("/bin/sleep").arg("30").spawn().unwrap();
    let mut exit = ExitWatch::new(child.id());
    child.kill().unwrap();
    exit.wait(Duration::from_secs(5), Duration::from_secs(5));
    assert!(exit.exited.is_some(), "no exit event");
    let started = Instant::now();
    exit.wait(Duration::from_secs(5), Duration::from_secs(5));
    let took = started.elapsed();
    child.wait().unwrap();
    assert!(took < Duration::from_secs(2), "slept {took:?}");
}

// Sotty: `into_handoff` 注销 SIGCHLD 的处理：子进程以后不归本进程管，不注销的话 signal-hook 里一直
// 留着它和管道的写端。子进程是测试程序自己（不跑任何测试就退出），不起 shell。
#[test]
fn into_handoff_unregisters_sigchld() {
    let exe = env::current_exe().unwrap().to_string_lossy().into_owned();
    let options = Options {
        shell: Some(crate::pty::Shell::new(exe, vec!["--exact".into(), "sotty-no-such-test".into()])),
        ..Options::default()
    };
    let size = PtySize { num_lines: 24, num_cols: 80, cell_width: 8, cell_height: 16 };
    let pty = new(&options, size).unwrap();
    let ChildProc::Spawned { sig_id, .. } = &pty.child else { unreachable!("spawned") };
    let sig_id = *sig_id;
    let pid = pty.child_pid() as libc::pid_t;
    drop(pty.into_handoff());
    assert!(!unregister_signal(sig_id), "into_handoff left SIGCHLD registered");
    // `into_handoff` 不收尸，这里收。
    // SAFETY: 只收这个 pid。
    assert_eq!(unsafe { libc::waitpid(pid, ptr::null_mut(), 0) }, pid);
}

// Sotty: 默认情况（不带参数、登录 shell）的 exec 行和加参数以前逐字节相同。
#[cfg(target_os = "macos")]
#[test]
fn default_shell_exec_is_unchanged_without_args() {
    assert_eq!(default_shell_exec("/bin/zsh", &[], Argv0::Login), "exec -a -zsh /bin/zsh");
    assert_eq!(
        default_shell_exec("/opt/homebrew/bin/fish", &[], Argv0::Login),
        "exec -a -fish /opt/homebrew/bin/fish"
    );
}

#[cfg(target_os = "macos")]
#[test]
fn zsh_quote_quotes_only_when_needed() {
    for plain in ["/bin/zsh", "-bash", "a_b.c+d-e/f"] {
        assert_eq!(zsh_quote(plain), plain);
    }
    for (raw, quoted) in [
        ("", "''"),
        ("/Applications/My Shells/bash", "'/Applications/My Shells/bash'"),
        ("it's", r"'it'\''s'"),
        ("$HOME", "'$HOME'"),
        ("`id`", "'`id`'"),
        ("a\nb", "'a\nb'"),
        ("~", "'~'"),
    ] {
        assert_eq!(zsh_quote(raw), quoted);
    }
}

// Sotty: 真的交给 `/bin/zsh -fc`，shell 收到的 argv[0] 和参数要和给的一字不差。shell 是指向 /bin/sh
// 的符号链接，放在名字带空格和单引号的目录里；`sh -c` 不带多余参数时 `$0` 就是 argv[0]。
#[cfg(target_os = "macos")]
#[test]
fn default_shell_exec_passes_argv_through_zsh_unchanged() {
    let dir = std::env::temp_dir().join(format!("sotty exec 'q' {}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    // 断言失败时也删掉目录。
    struct Rm(std::path::PathBuf);
    impl Drop for Rm {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.0);
        }
    }
    let _rm = Rm(dir.clone());
    let shell = dir.join("my sh");
    let _ = std::fs::remove_file(&shell);
    std::os::unix::fs::symlink("/bin/sh", &shell).unwrap();
    let shell = shell.to_str().unwrap();
    let print = r#"printf '%s|' "$0"; printf '%s\n' "$SOTTY_ARGS""#.to_owned();
    for argv0 in [Argv0::Login, Argv0::Name] {
        let exec = default_shell_exec(shell, &["-c".to_owned(), print.clone()], argv0);
        let out = Command::new("/bin/zsh")
            .args(["-fc", &exec])
            .env("SOTTY_ARGS", "ok")
            .output()
            .unwrap();
        let want = match argv0 {
            Argv0::Login => "-my sh|ok\n",
            Argv0::Name => "my sh|ok\n",
        };
        assert_eq!(String::from_utf8_lossy(&out.stdout), want, "{exec}");
    }
    // 参数逐个原样到达：用 `sh -c '…' zero a b …`，$@ 是后面那些。
    let args: Vec<String> = ["-c", r#"printf '<%s>' "$@""#, "zero", "a b", "it's", "$HOME", "`id`", "x\ny", ""]
        .map(str::to_owned)
        .to_vec();
    let exec = default_shell_exec(shell, &args, Argv0::Name);
    let out = Command::new("/bin/zsh").args(["-fc", &exec]).output().unwrap();
    assert_eq!(String::from_utf8_lossy(&out.stdout), "<a b><it's><$HOME><`id`><x\ny><>");
}

// Sotty: 组里有成员在这个会话里才算；收过尸、组里一个都不剩的组号不算。
#[cfg(target_os = "macos")]
#[test]
fn group_in_session_needs_a_member_in_the_session() {
    // SAFETY: getpgrp、getsid 没有内存方面的前置条件。
    let (pgrp, sid) = unsafe { (libc::getpgrp(), libc::getsid(0)) };
    assert!(group_in_session(pgrp, sid));
    assert!(!group_in_session(pgrp, sid + 1));
    let mut child = Command::new("/usr/bin/true").process_group(0).spawn().unwrap();
    let gone = child.id() as i32;
    child.wait().unwrap();
    assert!(!group_in_session(gone, sid));
}
