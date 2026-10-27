// Vendored from alacritty_terminal 0.26.0 (src/tty/unix.rs).
// Copyright Alacritty contributors. Licensed under the Apache License, Version 2.0;
// see LICENSE-APACHE in this directory. Modified for Kelp; changes are marked "Kelp:".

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
#[cfg(target_os = "macos")]
use std::path::Path;
// Kelp: for `default_shell`.
use std::path::PathBuf;
use std::process::{Child, Command};
use std::sync::Arc;
// Kelp: for the hangup grace period in `Drop for Pty`.
use std::time::{Duration, Instant};
use std::{env, ptr};

use libc::{F_GETFL, F_SETFL, O_NONBLOCK, TIOCSCTTY, c_int, fcntl};
// Kelp: `warn` for children that ignore the hangup.
use log::{error, warn};
// Kelp: for `ExitWatch`, whose kqueue code is macOS only.
#[cfg(target_os = "macos")]
use log::debug;
use polling::{Event, PollMode, Poller};
use rustix_openpty::openpty;
use rustix_openpty::rustix::termios::Winsize;
#[cfg(any(target_os = "linux", target_os = "macos"))]
use rustix_openpty::rustix::termios::{self, InputModes, OptionalActions};
use signal_hook::low_level::{pipe as signal_pipe, unregister as unregister_signal};
use signal_hook::{SigId, consts as sigconsts};

use crate::pty::{OnResize, PtySize};
use crate::pty::{ChildEvent, EventedPty, EventedReadWrite, Options};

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
    child: Child,
    // Kelp: `ManuallyDrop` so that `Drop for Pty` can close the master before waiting
    // (hence the `&*self.file` below).
    file: ManuallyDrop<File>,
    signals: UnixStream,
    sig_id: SigId,
}

impl Pty {
    pub fn child(&self) -> &Child {
        &self.child
    }

    pub fn file(&self) -> &File {
        &self.file
    }

    /// Kelp: dup 一份 master fd，供其他线程查询前台进程组（设计草案 §6.3）。
    ///
    /// 用 dup 而不是裸 fd 号：PTY 线程退出、原 fd 关掉后，fd 号可能被复用成别的文件。
    ///
    /// 持有者（目前只有 kelp-appcore 的 `Pane`）不能比 `Pty` 活得久太多：master 的最后一个 fd
    /// 关掉时内核才会挂断终端（给前台进程组发 SIGHUP、读 tty 的进程拿到 EOF）。`Drop for Pty`
    /// 关掉自己那份之后，只要 dup 还开着，挂断就会推迟，shell 可能一直不退，PTY 线程也就卡在
    /// wait 上。`Pane` 关 tab 时在主线程上和 `Pty` 差不多同时 drop，所以没有问题。
    pub fn foreground_probe(&self) -> Result<ForegroundProbe> {
        Ok(ForegroundProbe(self.file.try_clone()?.into()))
    }
}

/// Kelp: 查询 PTY 前台进程组的句柄，可以跨线程使用。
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

/// Kelp: the shell [`new`] starts when [`Options::shell`] is `None`: `$SHELL`, else the login
/// shell from `passwd`. Empty when neither is available, in which case starting it fails too.
pub fn default_shell() -> PathBuf {
    ShellUser::from_env().map(|user| PathBuf::from(user.shell)).unwrap_or_default()
}

#[cfg(not(target_os = "macos"))]
fn default_shell_command(shell: &str, _user: &str, _home: &str) -> Command {
    Command::new(shell)
}

#[cfg(target_os = "macos")]
fn default_shell_command(shell: &str, user: &str, home: &str) -> Command {
    let shell_name = shell.rsplit('/').next().unwrap();

    // On macOS, use the `login` command so the shell will appear as a tty session.
    let mut login_command = Command::new("/usr/bin/login");

    // Exec the shell with argv[0] prepended by '-' so it becomes a login shell.
    // `login` normally does this itself, but `-l` disables this.
    let exec = format!("exec -a -{} {}", shell_name, shell);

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

// Kelp: 子进程要检查的 fd 号的上界（不含）。
//
// app 里有 fd 不带 CLOEXEC：Metal 的 shader 缓存文件就是这样打开的，会以读写方式漏进每个
// shell（docs/design/kelp-app.md §2.2）。不改用 posix_spawn 的 POSIX_SPAWN_CLOEXEC_DEFAULT：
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
        default_shell_command(&user.shell, &user.user, &user.home)
    };

    // Setup child stdin/stdout/stderr as slave fd of PTY.
    builder.stdin(slave.try_clone()?);
    builder.stderr(slave.try_clone()?);
    builder.stdout(slave);

    // Setup shell environment.
    // Kelp: 不注入 ALACRITTY_WINDOW_ID / WINDOWID。
    builder.env("USER", user.user);
    builder.env("HOME", user.home);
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

    // Kelp: 子进程只继承 0、1、2，见 `inherited_fd_end`。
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

            // Kelp: 3 及以上的 fd 都设上 CLOEXEC，exec 时关掉。只用 fcntl（async-signal-safe）。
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

            Ok(Pty { child, file: ManuallyDrop::new(File::from(master)), signals, sig_id })
        },
        // Kelp: 只带程序的文件名。路径可能在用户目录下，这个错误会写进日志。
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

/// Kelp: 挂断之后等子进程自己退出的时间，过了就记一条 warn 再接着等。
const HANGUP_GRACE: Duration = Duration::from_secs(1);

/// Kelp: 关掉 master 以后子进程还在，宽限期里每隔这么久对进程组再发一次 SIGHUP，见
/// `Drop for Pty`。
const HANGUP_RESEND: Duration = Duration::from_millis(100);

/// Kelp: 宽限期过了以后补发的间隔从 `HANGUP_RESEND` 起每次翻倍，最长这么久。
const HANGUP_RESEND_MAX: Duration = Duration::from_secs(1);

/// Kelp: [`ExitWatch`] 用不了 kqueue 时，宽限期里按这个间隔看子进程退出没有。
const HANGUP_POLL: Duration = Duration::from_millis(10);

/// Kelp: 子进程开始退出以后，[`ExitWatch`] 按 1 ms 轮询最多这么久，之后退回调用方给的间隔。
/// 正常 1–2 ms 就能收尸；卡在退出途中的（比如等 tty 的输出排空）不能让 PTY 线程每秒空转
/// 1000 次。
const EXITING_FAST_POLL: Duration = Duration::from_millis(50);

/// Kelp: 等子进程退出。macOS 上用 kqueue 的 `EVFILT_PROC`/`NOTE_EXIT`，子进程一退出就醒；原来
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

// Kelp: drop 会先对子进程的进程组发 SIGHUP、关掉 master，再阻塞 `wait()` 到子进程退出。子进程
// 忽略 SIGHUP、又不读写 tty 时会一直卡住，所以 `Pty` 只能在 PTY 线程里 drop，绝不能在主线程（见
// `crate::io` 和设计草案 §4.5）。
//
// 关 master 之后补发一次：macOS 上子进程是 login，它 fork 出 `zsh -fc exec …` 再等它退出。master
// 关掉的时候 zsh 要是刚 fork 出来、还没打开 tty，就收不到挂断的 SIGHUP，之后打开 tty 又一直阻塞
// （从端还有人开着、master 已经关了），login 跟着一直等。关 master 之前发的那次可能早于 zsh
// 出生。实测（macOS 27.0.1，kelp-d9 2026-10-22，spawn 之后 0–60 ms 内 drop，各 62 次）：只在关之前
// 发，给 login 时 24 次、给进程组时 22 次留下 login 和 zsh；过 `HANGUP_RESEND` 再发一次，0 次。
// 补发只给 login 也是 0 次（【推断】login 把 SIGHUP 转给了 zsh），这里仍发给进程组（setsid 之后
// 组号就是子进程的 pid），不靠 login 的这个行为；组里的进程本来也会收到挂断的 SIGHUP。
//
// 只补发一次不够：机器忙的时候 login 可能过了 100 ms 才 fork 出 zsh，两次 SIGHUP 都早于 zsh
// 出生（2026-10-23 测试留下的孤儿：zsh 停在 `zsh -fc exec …`，还在 login 的进程组里，状态 S）。
// 所以子进程还活着就一直补发：宽限期里每 `HANGUP_RESEND` 一次，之后间隔翻倍到
// `HANGUP_RESEND_MAX`。zsh 什么时候出生都会收到。login 是 root，对组发信号时它那份是 EPERM，
// 组里的 zsh 照样收到。子进程正常几毫秒就退出，第一轮 `try_wait` 就返回，关 tab 不会变慢；忽略
// SIGHUP 的程序重复收到也没有作用，不发 SIGKILL。只在 `try_wait` 说子进程还活着时发：没收尸之前
// 它的 pid 和组号都占着，不会发给别人。
//
// app 退出时，kelp-appcore 的 `Session::shutdown` 用 `crate::io::PtyTracker` 等 PTY 线程，最多
// `PTY_EXIT_WAIT`（300 ms），到期不杀。还在补发的线程跟着进程一起没了，那之后才出生的 zsh 仍会
// 成为孤儿。【推断】补发在关 master 之后 100、200、300 ms，300 ms 那次多半已经过了等待的期限，
// 所以退出时大约只能盖住关 master 之后 200 ms 内出生的 zsh。
impl Drop for Pty {
    fn drop(&mut self) {
        // Kelp: 已经收过尸的子进程不再发信号：pid 可能已经给了别的进程。
        let pgid = self.child.id() as i32;
        let reaped = !matches!(self.child.try_wait(), Ok(None));
        let hang_up = || {
            if !reaped {
                // SAFETY: killpg 没有内存方面的前置条件。
                unsafe { libc::killpg(pgid, libc::SIGHUP) };
            }
        };
        hang_up();

        // Clear signal-hook handler.
        unregister_signal(self.sig_id);

        // Kelp: 先关 master 再 wait（上游是 wait 完才关）。本线程是 master 唯一的读者，
        // 不关的话：忽略 SIGHUP 的 shell 一直读 tty，不会退出；会话首进程退出时要等 tty 的
        // 输出排空，没人读就卡在退出途中，SIGKILL 也解不开（kelp-app.md §9 #5 的实测）。
        // 关掉以后内核挂断终端，前台进程组收到 SIGHUP，读 tty 的进程拿到 EOF。
        // SAFETY: 这之后不再用 `self.file`，`ManuallyDrop` 也不会再 drop 一次。
        unsafe { ManuallyDrop::drop(&mut self.file) };

        // Kelp: 子进程还活着就一直补发 SIGHUP（见上面 `HANGUP_RESEND` 那段注释），不再阻塞
        // `wait()`：晚出生的 zsh 在宽限期以后也能收到。不发 SIGKILL：忽略 SIGHUP 是子进程自己的
        // 选择（比如 `trap '' HUP`）。
        let closed = Instant::now();
        // Kelp: 在循环第一次 `try_wait` 之前登记：之后才退出的也会有事件，之前已经退出的由
        // `try_wait` 发现。已经收过尸的不登记，pid 可能已经是别人的。
        let mut exit = if reaped {
            ExitWatch::polling()
        } else {
            ExitWatch::new(self.child.id())
        };
        let mut next_hangup = HANGUP_RESEND;
        let mut every = HANGUP_RESEND;
        let mut warned = false;
        loop {
            match self.child.try_wait() {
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
                    self.child.id()
                );
            }
            // Kelp: 等到下一次补发；子进程退出就提前醒。轮询时宽限期里每 `HANGUP_POLL` 看一次。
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

        unsafe {
            poll.add_with_mode(
                &self.signals,
                Event::readable(PTY_CHILD_EVENT_TOKEN),
                PollMode::Level,
            )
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

        poll.modify_with_mode(
            &self.signals,
            Event::readable(PTY_CHILD_EVENT_TOKEN),
            PollMode::Level,
        )
    }

    #[inline]
    fn deregister(&mut self, poll: &Arc<Poller>) -> Result<()> {
        poll.delete(&*self.file)?;
        poll.delete(&self.signals)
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
        // See if there has been a SIGCHLD.
        let mut buf = [0u8; 1];
        if let Err(err) = self.signals.read(&mut buf) {
            if err.kind() != ErrorKind::WouldBlock {
                error!("Error reading from signal pipe: {err}");
            }
            return None;
        }

        // Match on the child process.
        match self.child.try_wait() {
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

// Kelp: `ExitWatch` 用 kqueue 时，子进程一退出就醒，不睡满 `limit`。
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

// Kelp: 登记时子进程已经不在了（ESRCH）：不按传进来的间隔睡，按 1 ms 轮询。这里用的是已经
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

// Kelp: 收到退出事件以后还收不到尸（这里故意不收）：不再等 kqueue（事件只来一次，再等就睡满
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
