//! `sotty-rec record`：在 PTY 里跑子进程，转发输入输出，同时写录制文件。
//!
//! 结构：
//! - 用 libc `openpty` 开 PTY，`std::process::Command` 加 `pre_exec`（setsid + TIOCSCTTY）启动子进程；
//! - 宿主 stdin 是 tty 时切 raw 模式，用 [`RawModeGuard`] 和 panic hook 保证恢复；
//! - 信号（SIGWINCH/SIGCHLD/SIGINT/SIGTERM/SIGHUP）通过 self-pipe 送进主循环；
//! - 主循环用 `select(2)`：macOS 的 `poll(2)` 文档写明不支持设备文件，tty 和 pty 用 select 更稳。

use std::error::Error;
use std::ffi::c_int;
use std::fs::{self, File, OpenOptions};
use std::io::{self, BufWriter, Write};
use std::os::fd::{AsRawFd, FromRawFd, OwnedFd, RawFd};
use std::os::unix::fs::{OpenOptionsExt, PermissionsExt};
use std::os::unix::process::{CommandExt, ExitStatusExt};
use std::path::PathBuf;
use std::process::{Child, Command, ExitStatus, Stdio};
use std::sync::OnceLock;
use std::sync::atomic::{AtomicBool, AtomicI32, Ordering};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use sotty_rec::format::format_rfc3339_utc;
use sotty_rec::probe::reply_7501;
use sotty_rec::{Event, FORMAT_VERSION, Header, HostInfo, QueryFilter, Writer};

/// 子进程退出后，等 PTY 里剩余输出的空闲窗口。期间有新数据就顺延。
const DRAIN_IDLE: Duration = Duration::from_millis(200);
/// 子进程退出后最多再等多久（孙进程一直占着 PTY 时兜底）。
const DRAIN_MAX: Duration = Duration::from_secs(3);
/// 待写入子进程的缓冲上限。超过就暂停读 stdin，形成背压。
const MAX_PENDING_INPUT: usize = 1 << 20;
const READ_BUF: usize = 64 * 1024;

/// 默认从子进程环境中删掉的宿主终端身份变量（前缀匹配以 `_` 结尾的项）。
/// 目的是让 agent CLI 看到的终端身份只有 `TERM_PROGRAM`，和 Sotty 里的真实情况一致。
const HOST_ENV: &[&str] = &[
    "GHOSTTY_",
    "ITERM_",
    "KITTY_",
    "WEZTERM_",
    "ALACRITTY_",
    "KONSOLE_",
    "WARP_",
    "ZELLIJ",
    "LC_TERMINAL",
    "LC_TERMINAL_VERSION",
    "TERM_SESSION_ID",
    "VTE_VERSION",
    "WT_SESSION",
    "WT_PROFILE_ID",
    "TMUX",
    "TMUX_PANE",
    "STY",
];

pub struct Options {
    pub output: Option<PathBuf>,
    pub record_input: bool,
    pub term_program: String,
    pub term_program_version: String,
    pub keep_host_env: bool,
    /// 允许覆盖已有的录制文件。默认不允许，避免一次录制冲掉上一次。
    pub force: bool,
    pub cmd: Vec<String>,
}

pub fn run(opts: Options) -> Result<u8, Box<dyn Error>> {
    if opts.record_input {
        eprintln!(
            "sotty-rec: warning: --record-input is on; keystrokes (including passwords) will be saved to the recording"
        );
    }
    let start_wall = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_micros() as u64)
        .unwrap_or(0);
    let output = opts
        .output
        .clone()
        .unwrap_or_else(|| PathBuf::from(format!("sotty-rec-{}.sottyrec", file_stamp(start_wall))));

    let (cols, rows) = host_size().unwrap_or((80, 24));

    // 子进程环境。
    let mut cmd = Command::new(&opts.cmd[0]);
    cmd.args(&opts.cmd[1..]);
    let mut stripped = Vec::new();
    if !opts.keep_host_env {
        // 宿主 TERM_PROGRAM 派生的前缀，比如 `ghostty` -> `GHOSTTY_`、`iTerm.app` -> `ITERM_`。
        // VS Code 例外：它的 VSCODE_* 里有 git askpass 之类的功能性变量。
        let host_prefix = std::env::var("TERM_PROGRAM")
            .ok()
            .map(|tp| {
                tp.chars()
                    .take_while(|c| c.is_ascii_alphanumeric())
                    .collect::<String>()
                    .to_ascii_uppercase()
            })
            .filter(|p| !p.is_empty() && p != "VSCODE")
            .map(|p| p + "_");
        for (k, _) in std::env::vars_os() {
            let Some(k) = k.to_str() else { continue };
            let hit = HOST_ENV.iter().any(|p| {
                if p.ends_with('_') {
                    k.starts_with(p)
                } else {
                    k == *p
                }
            }) || host_prefix.as_deref().is_some_and(|p| k.starts_with(p));
            if hit {
                stripped.push(k.to_string());
                cmd.env_remove(k);
            }
        }
        stripped.sort();
        cmd.env("TERM", "xterm-256color");
        cmd.env("COLORTERM", "truecolor");
    } else if std::env::var_os("TERM").is_none() {
        cmd.env("TERM", "xterm-256color");
    }
    cmd.env("TERM_PROGRAM", &opts.term_program);
    cmd.env("TERM_PROGRAM_VERSION", &opts.term_program_version);
    let child_term = if opts.keep_host_env {
        std::env::var("TERM").ok()
    } else {
        None
    }
    .unwrap_or_else(|| "xterm-256color".to_string());

    let header = Header {
        version: FORMAT_VERSION,
        start: format_rfc3339_utc(start_wall),
        cmd: opts.cmd.clone(),
        cols,
        rows,
        term: Some(child_term),
        term_program: Some(opts.term_program.clone()),
        term_program_version: Some(opts.term_program_version.clone()),
        host: detect_host(),
        recorder: format!("sotty-rec {}", env!("CARGO_PKG_VERSION")),
        record_input: opts.record_input,
        stripped_env: stripped,
    };

    let mut open = OpenOptions::new();
    open.write(true).mode(0o600);
    if opts.force {
        open.create(true).truncate(true);
    } else {
        open.create_new(true);
    }
    let file = open.open(&output).map_err(|e| match e.kind() {
        std::io::ErrorKind::AlreadyExists => format!(
            "{} already exists; pick another -o or pass --force to overwrite",
            output.display()
        )
        .into(),
        _ => Box::<dyn Error>::from(e),
    })?;
    // 文件原先就存在时 mode 不生效，这里再强制一次。
    fs::set_permissions(&output, fs::Permissions::from_mode(0o600))?;
    let mut rec = Writer::new(BufWriter::new(file), &header)?;
    rec.flush()?;

    let signals = SignalPipe::install()?;
    let (master, slave) = open_pty(cols, rows)?;

    cmd.stdin(Stdio::from(slave.try_clone()?))
        .stdout(Stdio::from(slave.try_clone()?))
        .stderr(Stdio::from(slave.try_clone()?));
    // SAFETY: pre_exec 在 fork 后、exec 前运行，只调用 async-signal-safe 的 setsid 和 ioctl。
    unsafe {
        cmd.pre_exec(move || {
            if libc::setsid() < 0 {
                return Err(io::Error::last_os_error());
            }
            // stdio 已经 dup2 到 0/1/2，把 PTY slave 设成控制终端。
            if libc::ioctl(0, libc::TIOCSCTTY as _, 0) < 0 {
                return Err(io::Error::last_os_error());
            }
            Ok(())
        });
    }
    let child = cmd
        .spawn()
        .map_err(|e| format!("cannot start {:?}: {e}", opts.cmd[0]))?;
    // 父进程必须关掉 slave，否则子进程退出后 master 读不到 EOF/EIO。
    drop(slave);
    drop(cmd);

    let raw_guard = RawModeGuard::enable()?;
    set_nonblocking(master.as_raw_fd())?;

    let mut session = Session {
        master,
        rec,
        filter: QueryFilter::new(),
        start: Instant::now(),
        record_input: opts.record_input,
        to_child: Vec::new(),
        stdout_ok: true,
        size: (cols, rows),
    };
    let result = session.pump(child, &signals);
    drop(raw_guard);

    let (status, t_exit) = result?;
    let (code, signal) = match status {
        Some(s) => (s.code(), s.signal()),
        None => (None, None),
    };
    session.rec.write_event(&Event::Exit {
        t: t_exit,
        code,
        signal,
    })?;
    session.rec.flush()?;
    eprintln!("sotty-rec: saved {}", output.display());
    Ok(exit_code(status))
}

fn exit_code(status: Option<ExitStatus>) -> u8 {
    match status {
        Some(s) => match (s.code(), s.signal()) {
            (Some(c), _) => c as u8,
            (None, Some(sig)) => (128 + sig) as u8,
            _ => 1,
        },
        None => 1,
    }
}

struct Session {
    master: OwnedFd,
    rec: Writer<BufWriter<File>>,
    filter: QueryFilter,
    start: Instant,
    record_input: bool,
    to_child: Vec<u8>,
    stdout_ok: bool,
    size: (u16, u16),
}

impl Session {
    fn now(&self) -> u64 {
        self.start.elapsed().as_micros() as u64
    }

    fn record(&mut self, event: Event) -> io::Result<()> {
        self.rec.write_event(&event).map_err(io::Error::other)?;
        // 每条事件都 flush：进程被杀时文件仍可读，测试也能据此观察进度。
        self.rec.flush().map_err(io::Error::other)
    }

    /// 主循环。返回子进程退出状态（被二次终止信号打断时为 None）和退出时刻。
    fn pump(
        &mut self,
        mut child: Child,
        signals: &SignalPipe,
    ) -> io::Result<(Option<ExitStatus>, u64)> {
        let master = self.master.as_raw_fd();
        let mut stdin_open = true;
        let mut master_open = true;
        let mut status: Option<ExitStatus> = None;
        let mut t_exit = 0;
        let mut exited_at: Option<Instant> = None;
        let mut last_data = Instant::now();
        let mut term_signals = 0;
        let mut buf = vec![0u8; READ_BUF];

        loop {
            if status.is_none()
                && let Some(s) = child.try_wait()?
            {
                status = Some(s);
                t_exit = self.now();
                exited_at = Some(Instant::now());
                last_data = Instant::now();
            }
            if !master_open {
                if status.is_none() {
                    status = Some(child.wait()?);
                    t_exit = self.now();
                }
                break;
            }
            let timeout = match exited_at {
                Some(at) => {
                    let now = Instant::now();
                    if now >= at + DRAIN_MAX || now >= last_data + DRAIN_IDLE {
                        break;
                    }
                    Some((last_data + DRAIN_IDLE).min(at + DRAIN_MAX) - now)
                }
                // 兜底轮询 try_wait，防止 SIGCHLD 丢失。
                None => Some(Duration::from_millis(500)),
            };

            let want_stdin = stdin_open && self.to_child.len() < MAX_PENDING_INPUT;
            let mut sel = Select::new();
            sel.read(master);
            sel.read(signals.read_fd());
            if want_stdin {
                sel.read(libc::STDIN_FILENO);
            }
            if !self.to_child.is_empty() {
                sel.write(master);
            }
            match sel.wait(timeout) {
                Ok(_) => {}
                Err(e) if e.kind() == io::ErrorKind::Interrupted => continue,
                Err(e) => return Err(e),
            }

            if sel.is_readable(signals.read_fd()) {
                for sig in signals.drain() {
                    match sig {
                        libc::SIGWINCH => self.on_resize()?,
                        libc::SIGCHLD => {}
                        libc::SIGINT | libc::SIGTERM | libc::SIGHUP => {
                            term_signals += 1;
                            if term_signals >= 2 {
                                // 第二次终止信号：不再等子进程，直接收尾。
                                // SAFETY: kill 只发信号，pid 来自我们自己 spawn 的子进程。
                                unsafe { libc::kill(-(child.id() as i32), libc::SIGKILL) };
                                return Ok((None, self.now()));
                            }
                            // 转发给子进程所在的进程组（子进程是会话首进程，pgid == pid）。
                            // SAFETY: 同上。
                            unsafe {
                                if libc::kill(-(child.id() as i32), sig) < 0 {
                                    libc::kill(child.id() as i32, sig);
                                }
                            }
                        }
                        _ => {}
                    }
                }
            }

            if sel.is_readable(master) {
                match read_fd(master, &mut buf) {
                    Ok(0) => master_open = false,
                    Ok(n) => {
                        last_data = Instant::now();
                        let data = buf[..n].to_vec();
                        self.on_output(data)?;
                    }
                    Err(e) if is_retry(&e) => {}
                    // Linux 上 slave 全部关闭后 master 读返回 EIO。
                    Err(e) if e.raw_os_error() == Some(libc::EIO) => master_open = false,
                    Err(e) => return Err(e),
                }
            }

            if want_stdin && sel.is_readable(libc::STDIN_FILENO) {
                match read_fd(libc::STDIN_FILENO, &mut buf) {
                    // stdin 结束（非 tty 场景常见）：不再读，但继续录到子进程退出。
                    Ok(0) => stdin_open = false,
                    Ok(n) => {
                        let data = buf[..n].to_vec();
                        self.to_child.extend_from_slice(&data);
                        if self.record_input {
                            let t = self.now();
                            self.record(Event::Input { t, data })?;
                        }
                    }
                    Err(e) if is_retry(&e) => {}
                    Err(_) => stdin_open = false,
                }
            }

            self.flush_to_child()?;
        }

        let mut tail = Vec::new();
        self.filter.finish(&mut tail);
        self.write_stdout(&tail);
        Ok((status, t_exit))
    }

    fn on_output(&mut self, data: Vec<u8>) -> io::Result<()> {
        let mut forward = Vec::with_capacity(data.len());
        let found = self.filter.feed(&data, &mut forward);
        // 先把应答排进写队列，保证它排在宿主对后续查询（如 DA1）的应答之前。
        for term in &found {
            self.to_child.extend_from_slice(&reply_7501(*term));
        }
        self.flush_to_child()?;
        let t = self.now();
        self.record(Event::Output { t, data })?;
        for term in found {
            self.record(Event::Query {
                t,
                terminator: term,
                reply: reply_7501(term),
            })?;
        }
        self.write_stdout(&forward);
        Ok(())
    }

    fn write_stdout(&mut self, bytes: &[u8]) {
        if bytes.is_empty() || !self.stdout_ok {
            return;
        }
        let mut out = io::stdout().lock();
        // stdout 断了（比如管道被关）也继续录制，只是不再转发。
        if out.write_all(bytes).and_then(|_| out.flush()).is_err() {
            self.stdout_ok = false;
        }
    }

    fn flush_to_child(&mut self) -> io::Result<()> {
        while !self.to_child.is_empty() {
            match write_fd(self.master.as_raw_fd(), &self.to_child) {
                Ok(n) => {
                    self.to_child.drain(..n);
                }
                Err(e) if is_retry(&e) => break,
                Err(e) if e.raw_os_error() == Some(libc::EIO) => {
                    self.to_child.clear();
                    break;
                }
                Err(e) => return Err(e),
            }
        }
        Ok(())
    }

    fn on_resize(&mut self) -> io::Result<()> {
        let Some((cols, rows)) = host_size() else {
            return Ok(());
        };
        if (cols, rows) == self.size {
            return Ok(());
        }
        self.size = (cols, rows);
        set_winsize(self.master.as_raw_fd(), cols, rows)?;
        let t = self.now();
        self.record(Event::Resize { t, cols, rows })
    }
}

fn is_retry(e: &io::Error) -> bool {
    matches!(
        e.kind(),
        io::ErrorKind::WouldBlock | io::ErrorKind::Interrupted
    )
}

fn read_fd(fd: RawFd, buf: &mut [u8]) -> io::Result<usize> {
    // SAFETY: buf 是有效的可写缓冲区。
    let n = unsafe { libc::read(fd, buf.as_mut_ptr().cast(), buf.len()) };
    if n < 0 {
        Err(io::Error::last_os_error())
    } else {
        Ok(n as usize)
    }
}

fn write_fd(fd: RawFd, buf: &[u8]) -> io::Result<usize> {
    // SAFETY: buf 是有效的只读缓冲区。
    let n = unsafe { libc::write(fd, buf.as_ptr().cast(), buf.len()) };
    if n < 0 {
        Err(io::Error::last_os_error())
    } else {
        Ok(n as usize)
    }
}

fn set_nonblocking(fd: RawFd) -> io::Result<()> {
    // SAFETY: fcntl 作用于我们持有的 fd。
    unsafe {
        let flags = libc::fcntl(fd, libc::F_GETFL);
        if flags < 0 || libc::fcntl(fd, libc::F_SETFL, flags | libc::O_NONBLOCK) < 0 {
            return Err(io::Error::last_os_error());
        }
    }
    Ok(())
}

fn set_cloexec(fd: RawFd) -> io::Result<()> {
    // SAFETY: 同上。
    unsafe {
        let flags = libc::fcntl(fd, libc::F_GETFD);
        if flags < 0 || libc::fcntl(fd, libc::F_SETFD, flags | libc::FD_CLOEXEC) < 0 {
            return Err(io::Error::last_os_error());
        }
    }
    Ok(())
}

fn winsize(cols: u16, rows: u16) -> libc::winsize {
    libc::winsize {
        ws_row: rows,
        ws_col: cols,
        ws_xpixel: 0,
        ws_ypixel: 0,
    }
}

fn set_winsize(fd: RawFd, cols: u16, rows: u16) -> io::Result<()> {
    let ws = winsize(cols, rows);
    // SAFETY: TIOCSWINSZ 读取一个 winsize 结构体。
    if unsafe { libc::ioctl(fd, libc::TIOCSWINSZ, &ws) } < 0 {
        return Err(io::Error::last_os_error());
    }
    Ok(())
}

/// 宿主窗口尺寸：依次试 stdin、stdout、stderr。都不是 tty 时返回 None。
fn host_size() -> Option<(u16, u16)> {
    for fd in [libc::STDIN_FILENO, libc::STDOUT_FILENO, libc::STDERR_FILENO] {
        let mut ws = winsize(0, 0);
        // SAFETY: TIOCGWINSZ 写入一个 winsize 结构体。
        if unsafe { libc::ioctl(fd, libc::TIOCGWINSZ, &mut ws) } == 0
            && ws.ws_col > 0
            && ws.ws_row > 0
        {
            return Some((ws.ws_col, ws.ws_row));
        }
    }
    None
}

fn open_pty(cols: u16, rows: u16) -> io::Result<(OwnedFd, OwnedFd)> {
    let mut master: c_int = -1;
    let mut slave: c_int = -1;
    let mut ws = winsize(cols, rows);
    // SAFETY: openpty 写入两个 fd；name 和 termios 传空指针表示不需要/用默认值。
    let r = unsafe {
        libc::openpty(
            &mut master,
            &mut slave,
            std::ptr::null_mut(),
            std::ptr::null_mut(),
            &mut ws,
        )
    };
    if r < 0 {
        return Err(io::Error::last_os_error());
    }
    // SAFETY: openpty 成功后两个 fd 归我们所有。
    let (master, slave) = unsafe { (OwnedFd::from_raw_fd(master), OwnedFd::from_raw_fd(slave)) };
    // 不让子进程继承 master；slave 会通过 dup2 进 0/1/2，dup 出来的 fd 不带 CLOEXEC。
    set_cloexec(master.as_raw_fd())?;
    set_cloexec(slave.as_raw_fd())?;
    Ok((master, slave))
}

/// 从环境变量推断宿主终端。
fn detect_host() -> HostInfo {
    let var = |k: &str| std::env::var(k).ok().filter(|v| !v.is_empty());
    let term = var("TERM");
    let term_program = var("TERM_PROGRAM");
    let name = if var("TMUX").is_some() {
        Some("tmux".to_string())
    } else if let Some(tp) = &term_program {
        Some(tp.clone())
    } else if var("GHOSTTY_RESOURCES_DIR").is_some() || term.as_deref() == Some("xterm-ghostty") {
        Some("ghostty".to_string())
    } else if var("KITTY_WINDOW_ID").is_some() || term.as_deref() == Some("xterm-kitty") {
        Some("kitty".to_string())
    } else if var("WEZTERM_EXECUTABLE").is_some() {
        Some("WezTerm".to_string())
    } else if var("ALACRITTY_WINDOW_ID").is_some() || term.as_deref() == Some("alacritty") {
        Some("alacritty".to_string())
    } else if var("WT_SESSION").is_some() {
        Some("windows-terminal".to_string())
    } else if var("VTE_VERSION").is_some() {
        Some("vte".to_string())
    } else {
        None
    };
    HostInfo {
        name,
        term,
        term_program,
        term_program_version: var("TERM_PROGRAM_VERSION"),
    }
}

/// 默认文件名用的本地无关时间戳（UTC）：`20261020-080000`。
fn file_stamp(unix_us: u64) -> String {
    let s = format_rfc3339_utc(unix_us);
    // 2026-10-20T08:00:00.000000Z -> 20261020-080000
    let digits: String = s[..19].chars().filter(|c| c.is_ascii_digit()).collect();
    format!("{}-{}", &digits[..8], &digits[8..])
}

// ---------------------------------------------------------------------------
// raw 模式

static SAVED_TERMIOS: OnceLock<libc::termios> = OnceLock::new();
static RAW_ACTIVE: AtomicBool = AtomicBool::new(false);

fn restore_termios() {
    if RAW_ACTIVE.swap(false, Ordering::SeqCst)
        && let Some(t) = SAVED_TERMIOS.get()
    {
        // SAFETY: 恢复之前保存的终端属性。
        unsafe { libc::tcsetattr(libc::STDIN_FILENO, libc::TCSADRAIN, t) };
    }
}

/// stdin 是 tty 时切到 raw 模式，drop 时恢复。stdin 不是 tty（测试、管道）时什么也不做。
struct RawModeGuard;

impl RawModeGuard {
    fn enable() -> io::Result<Option<RawModeGuard>> {
        // SAFETY: isatty/tcgetattr/tcsetattr 只操作 stdin 的终端属性。
        unsafe {
            if libc::isatty(libc::STDIN_FILENO) != 1 {
                return Ok(None);
            }
            let mut t: libc::termios = std::mem::zeroed();
            if libc::tcgetattr(libc::STDIN_FILENO, &mut t) < 0 {
                return Err(io::Error::last_os_error());
            }
            let _ = SAVED_TERMIOS.set(t);
            let mut raw = t;
            libc::cfmakeraw(&mut raw);
            // panic 时也恢复终端，然后交给原来的 hook 打印信息。
            let prev = std::panic::take_hook();
            std::panic::set_hook(Box::new(move |info| {
                restore_termios();
                prev(info);
            }));
            RAW_ACTIVE.store(true, Ordering::SeqCst);
            if libc::tcsetattr(libc::STDIN_FILENO, libc::TCSANOW, &raw) < 0 {
                RAW_ACTIVE.store(false, Ordering::SeqCst);
                return Err(io::Error::last_os_error());
            }
        }
        Ok(Some(RawModeGuard))
    }
}

impl Drop for RawModeGuard {
    fn drop(&mut self) {
        restore_termios();
    }
}

// ---------------------------------------------------------------------------
// 信号：self-pipe

static SIGNAL_WRITE_FD: AtomicI32 = AtomicI32::new(-1);
const HANDLED_SIGNALS: [c_int; 5] = [
    libc::SIGWINCH,
    libc::SIGCHLD,
    libc::SIGINT,
    libc::SIGTERM,
    libc::SIGHUP,
];

extern "C" fn on_signal(sig: c_int) {
    let fd = SIGNAL_WRITE_FD.load(Ordering::Relaxed);
    if fd >= 0 {
        // 只调用 async-signal-safe 的 write，并保住 errno。
        let saved = io::Error::last_os_error().raw_os_error().unwrap_or(0);
        let b = sig as u8;
        // SAFETY: 向非阻塞 pipe 写一个字节；满了就丢，主循环反正会被唤醒。
        unsafe {
            libc::write(fd, (&b as *const u8).cast(), 1);
            set_errno(saved);
        }
    }
}

#[cfg(target_os = "macos")]
unsafe fn set_errno(v: c_int) {
    // SAFETY: __error 返回当前线程 errno 的地址。
    unsafe { *libc::__error() = v };
}

#[cfg(not(target_os = "macos"))]
unsafe fn set_errno(v: c_int) {
    // SAFETY: __errno_location 返回当前线程 errno 的地址。
    unsafe { *libc::__errno_location() = v };
}

struct SignalPipe {
    read: OwnedFd,
    _write: OwnedFd,
}

impl SignalPipe {
    fn install() -> io::Result<SignalPipe> {
        let mut fds = [0 as c_int; 2];
        // SAFETY: pipe 写入两个 fd。
        if unsafe { libc::pipe(fds.as_mut_ptr()) } < 0 {
            return Err(io::Error::last_os_error());
        }
        // SAFETY: pipe 成功后 fd 归我们所有。
        let (read, write) = unsafe { (OwnedFd::from_raw_fd(fds[0]), OwnedFd::from_raw_fd(fds[1])) };
        for fd in [read.as_raw_fd(), write.as_raw_fd()] {
            set_nonblocking(fd)?;
            set_cloexec(fd)?;
        }
        SIGNAL_WRITE_FD.store(write.as_raw_fd(), Ordering::SeqCst);
        for sig in HANDLED_SIGNALS {
            // SAFETY: 安装只做 write 的信号处理函数。exec 后处理函数自动恢复为默认，子进程不受影响。
            unsafe {
                let mut sa: libc::sigaction = std::mem::zeroed();
                sa.sa_sigaction = on_signal as extern "C" fn(c_int) as libc::sighandler_t;
                sa.sa_flags = libc::SA_RESTART;
                libc::sigemptyset(&mut sa.sa_mask);
                if libc::sigaction(sig, &sa, std::ptr::null_mut()) < 0 {
                    return Err(io::Error::last_os_error());
                }
            }
        }
        Ok(SignalPipe {
            read,
            _write: write,
        })
    }

    fn read_fd(&self) -> RawFd {
        self.read.as_raw_fd()
    }

    fn drain(&self) -> Vec<c_int> {
        let mut buf = [0u8; 64];
        let mut out = Vec::new();
        while let Ok(n) = read_fd(self.read.as_raw_fd(), &mut buf) {
            if n == 0 {
                break;
            }
            out.extend(buf[..n].iter().map(|&b| b as c_int));
        }
        out
    }
}

impl Drop for SignalPipe {
    fn drop(&mut self) {
        SIGNAL_WRITE_FD.store(-1, Ordering::SeqCst);
    }
}

// ---------------------------------------------------------------------------
// select(2) 的薄封装

struct Select {
    rd: libc::fd_set,
    wr: libc::fd_set,
    max: RawFd,
}

impl Select {
    fn new() -> Select {
        // SAFETY: fd_set 是普通位图，FD_ZERO 初始化它。
        unsafe {
            let mut rd: libc::fd_set = std::mem::zeroed();
            let mut wr: libc::fd_set = std::mem::zeroed();
            libc::FD_ZERO(&mut rd);
            libc::FD_ZERO(&mut wr);
            Select { rd, wr, max: -1 }
        }
    }

    fn read(&mut self, fd: RawFd) {
        assert!(fd >= 0 && (fd as usize) < libc::FD_SETSIZE);
        // SAFETY: fd 在 FD_SETSIZE 范围内。
        unsafe { libc::FD_SET(fd, &mut self.rd) };
        self.max = self.max.max(fd);
    }

    fn write(&mut self, fd: RawFd) {
        assert!(fd >= 0 && (fd as usize) < libc::FD_SETSIZE);
        // SAFETY: 同上。
        unsafe { libc::FD_SET(fd, &mut self.wr) };
        self.max = self.max.max(fd);
    }

    fn wait(&mut self, timeout: Option<Duration>) -> io::Result<usize> {
        let mut tv = timeout.map(|d| libc::timeval {
            tv_sec: d.as_secs() as libc::time_t,
            tv_usec: d.subsec_micros() as libc::suseconds_t,
        });
        let tvp = tv
            .as_mut()
            .map_or(std::ptr::null_mut(), |t| t as *mut libc::timeval);
        // SAFETY: 所有指针都指向本结构体内有效的 fd_set/timeval。
        let n = unsafe {
            libc::select(
                self.max + 1,
                &mut self.rd,
                &mut self.wr,
                std::ptr::null_mut(),
                tvp,
            )
        };
        if n < 0 {
            Err(io::Error::last_os_error())
        } else {
            Ok(n as usize)
        }
    }

    fn is_readable(&self, fd: RawFd) -> bool {
        // SAFETY: 只读位图。
        unsafe { libc::FD_ISSET(fd, &self.rd) }
    }
}
