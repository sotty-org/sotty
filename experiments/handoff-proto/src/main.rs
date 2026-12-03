//! 升级时把 PTY 交给新进程的原型（docs/research/handoff-proto.md）。
//!
//! 子命令：
//!   run      驱动：起旧进程，等交接和输出流结束，核对字节、SIGHUP、残留进程，打一行结果
//!   old      旧进程：开 PTY、起写端、读到第 `--at` 字节停读，起新进程，交出 fd 和状态
//!   new      新进程：接过 fd 和状态，按协议回话，接着读到结束
//!   writer   PTY 从端上的写端：输出 `--lines` 行和 END，等读端回一个字节再退出
//!   bufsize  量 PTY 缓冲多大（没人读时写端写多少就阻塞）
//!   xfer     交接时间：N 个 fd 加 N × M MiB 状态，经 Unix socket 或管道交给子进程
//!
//! 协议：旧进程停读 → HELLO（fd + 每个 pane 的状态）→ 新进程回 READY（此前不读）→ 旧进程回
//! COMMIT。提交方式 A：旧进程发完 COMMIT 就关 fd、退出。B：旧进程留着 fd 不读，等新进程读了
//! `--started-ms` 毫秒回 STARTED 才退出；新进程在这之前没了，旧进程接着读。

mod stream;
mod sys;

use std::collections::HashMap;
use std::fs;
use std::io::{self, Read, Write};
use std::os::fd::{AsRawFd, FromRawFd, OwnedFd, RawFd};
use std::os::unix::net::{UnixListener, UnixStream};
use std::os::unix::process::CommandExt;
use std::path::Path;
use std::process::{Child, Command, ExitCode, Stdio};
use std::sync::atomic::{AtomicPtr, Ordering};
use std::time::{Duration, Instant};

use stream::{LINE, Verifier};
use sys::{COMMIT, HELLO, NAK, READY, STARTED, now_ns};

const VERSION: u32 = 1;
const SOCK: &str = "h.sock";
const WRITER_EXIT: i32 = 7;

fn main() -> ExitCode {
    let mut args: Vec<String> = std::env::args().skip(1).collect();
    if args.is_empty() {
        eprintln!("usage: handoff-proto run|old|new|writer|bufsize|xfer [--key value]...");
        return ExitCode::from(2);
    }
    let cmd = args.remove(0);
    let opts = Opts::parse(&args);
    let r = match cmd.as_str() {
        "run" => run(&opts),
        "old" => old(&opts),
        "new" => new(&opts),
        "writer" => writer(&opts),
        "bufsize" => bufsize(),
        "xfer" => xfer(&opts),
        "xfer-recv" => xfer_recv(&opts),
        _ => Err(io::Error::other(format!("unknown command {cmd}"))),
    };
    match r {
        Ok(()) => ExitCode::SUCCESS,
        Err(e) => {
            eprintln!("handoff-proto {cmd}: {e}");
            // 经 open 起的旧、新进程没有终端，错误也写进它们的目录。
            if matches!(cmd.as_str(), "old" | "new") {
                let _ = fs::write(format!("{cmd}.err"), e.to_string());
            }
            ExitCode::FAILURE
        }
    }
}

struct Opts(HashMap<String, String>);

impl Opts {
    fn parse(args: &[String]) -> Opts {
        let mut m = HashMap::new();
        let mut it = args.iter();
        while let Some(k) = it.next() {
            let k = k.trim_start_matches("--").to_string();
            m.insert(k, it.next().cloned().unwrap_or_default());
        }
        Opts(m)
    }
    fn str(&self, k: &str, d: &str) -> String {
        self.0.get(k).cloned().unwrap_or_else(|| d.to_string())
    }
    fn num(&self, k: &str, d: u64) -> u64 {
        self.0.get(k).map(|v| parse_size(v)).unwrap_or(d)
    }
    fn flag(&self, k: &str) -> bool {
        self.num(k, 0) != 0
    }
}

fn parse_size(v: &str) -> u64 {
    let (n, mul) = match v.as_bytes().last() {
        Some(b'K') => (&v[..v.len() - 1], 1 << 10),
        Some(b'M') => (&v[..v.len() - 1], 1 << 20),
        Some(b'G') => (&v[..v.len() - 1], 1 << 30),
        _ => (v, 1),
    };
    n.parse::<u64>().expect("number") * mul
}

fn le_u32(b: &mut &[u8]) -> io::Result<u32> {
    let s = stream::take(b, 4).ok_or_else(|| io::Error::other("short frame"))?;
    Ok(u32::from_le_bytes(s.try_into().unwrap()))
}

// ---------------------------------------------------------------- writer

static HUP_MARKER: AtomicPtr<libc::c_char> = AtomicPtr::new(std::ptr::null_mut());

extern "C" fn on_hup(_: libc::c_int) {
    let path = HUP_MARKER.load(Ordering::Relaxed);
    // SAFETY: open、close、_exit 都是 async-signal-safe 的。
    unsafe {
        let fd = libc::open(path, libc::O_CREAT | libc::O_WRONLY, 0o644);
        libc::close(fd);
        libc::_exit(129);
    }
}

/// 读一下目录，结果追加到 `log`：`<时刻> <目录> ok` 或 `<时刻> <目录> errno=<n>`。
/// 受保护的目录（Documents、Desktop）第一次读时系统会弹权限框，读的调用等用户回答。
fn probe(when: &str, dir: &str, log: &str) -> io::Result<()> {
    let r = match fs::read_dir(dir) {
        Ok(_) => "ok".to_string(),
        Err(e) => format!("errno={}", e.raw_os_error().unwrap_or(-1)),
    };
    let mut f = fs::OpenOptions::new().create(true).append(true).open(log)?;
    writeln!(f, "{when} {dir} {r} pid={}", std::process::id())
}

fn writer(o: &Opts) -> io::Result<()> {
    let lines = o.num("lines", 0);
    let probe_log = o.0.get("probe-log");
    let marker = sys::cstr(&o.str("hup", "hup"));
    HUP_MARKER.store(marker.into_raw(), Ordering::Relaxed);
    // SAFETY: 装信号处理函数；termios 是有效的输出参数。
    unsafe {
        let mut sa: libc::sigaction = std::mem::zeroed();
        sa.sa_sigaction = on_hup as extern "C" fn(libc::c_int) as usize;
        libc::sigaction(libc::SIGHUP, &sa, std::ptr::null_mut());
        // 不回显、逐字节读（读端回的那个字节不能回显进输出流）；`--raw 1` 时关掉 OPOST。
        let mut t: libc::termios = std::mem::zeroed();
        sys::cvt(libc::tcgetattr(0, &mut t))?;
        t.c_lflag &= !(libc::ECHO | libc::ICANON);
        if o.flag("raw") {
            t.c_oflag &= !libc::OPOST;
        }
        sys::cvt(libc::tcsetattr(0, libc::TCSANOW, &t))?;
    }
    // SAFETY: fd 1 在进程结束前一直开着；ManuallyDrop 不关它。
    let mut out = std::mem::ManuallyDrop::new(unsafe { fs::File::from_raw_fd(1) });
    if let Some(log) = probe_log {
        probe("before", &o.str("probe-before", ""), log)?;
    }
    let mut buf = Vec::with_capacity(LINE * 1024);
    let mut n = 0;
    while n < lines {
        buf.clear();
        let end = (n + 1024).min(lines);
        for k in n..end {
            stream::line(k, &mut buf);
        }
        out.write_all(&buf)?;
        n = end;
    }
    let mut b = [0u8; 1];
    if let Some(log) = probe_log {
        // 等读端回 `p`（旧进程已经退出）再读第二个目录。
        // SAFETY: 读一个字节到栈上。
        while unsafe { libc::read(0, b.as_mut_ptr().cast(), 1) } == 1 && b[0] != b'p' {}
        probe("after", &o.str("probe-after", ""), log)?;
    }
    out.write_all(b"END\n")?;
    // SAFETY: 读一个字节到栈上。
    unsafe { libc::read(0, b.as_mut_ptr().cast(), 1) };
    std::process::exit(WRITER_EXIT);
}

// ---------------------------------------------------------------- 读端

struct Pane {
    master: OwnedFd,
    v: Verifier,
    pid: i32,
    quit_sent: bool,
    closed: bool,
}

/// 等最多 `wait_ms`，把能读的 pane 各读一次。`limit(i)` 给出 pane i 这次最多读多少（停在指定的
/// 字节上用），0 就不读。读到 END 后回一个字节让写端退出；读到 EOF/EIO 算关了。返回这次读的字节数。
fn pump_once(
    panes: &mut [Pane],
    wait_ms: i32,
    limit: impl Fn(usize, &Pane) -> u64,
) -> io::Result<u64> {
    let mut buf = [0u8; 64 * 1024];
    let open: Vec<usize> = (0..panes.len()).filter(|&i| !panes[i].closed).collect();
    let mut fds: Vec<libc::pollfd> = open
        .iter()
        .map(|&i| libc::pollfd {
            fd: panes[i].master.as_raw_fd(),
            events: libc::POLLIN,
            revents: 0,
        })
        .collect();
    // SAFETY: fds 有效。
    let r = unsafe { libc::poll(fds.as_mut_ptr(), fds.len() as _, wait_ms) };
    if r < 0 {
        let e = io::Error::last_os_error();
        return if e.kind() == io::ErrorKind::Interrupted {
            Ok(0)
        } else {
            Err(e)
        };
    }
    let mut total = 0;
    for (pfd, &i) in fds.iter().zip(&open) {
        if pfd.revents == 0 {
            continue;
        }
        let p = &mut panes[i];
        let want = limit(i, p).min(buf.len() as u64) as usize;
        if want == 0 {
            continue;
        }
        // SAFETY: buf 至少 want 字节。
        let n = unsafe { libc::read(p.master.as_raw_fd(), buf.as_mut_ptr().cast(), want) };
        if n > 0 {
            p.v.feed(&buf[..n as usize]);
            total += n as u64;
            if p.v.end && !p.quit_sent {
                // SAFETY: 写一个字节。
                unsafe { libc::write(p.master.as_raw_fd(), b"q".as_ptr().cast(), 1) };
                p.quit_sent = true;
            }
        } else if n == 0 || io::Error::last_os_error().raw_os_error() == Some(libc::EIO) {
            p.closed = true;
        }
    }
    Ok(total)
}

const ALL: fn(usize, &Pane) -> u64 = |_, _| u64::MAX;

fn stats(i: usize, v: &Verifier, out: &mut String) {
    *out += &format!(
        "pane{i}.raw={}\npane{i}.next={}\npane{i}.cr={}\npane{i}.skipped={}\npane{i}.bad={}\npane{i}.resync_dropped={}\npane{i}.end={}\n",
        v.raw, v.next, v.cr, v.skipped, v.bad, v.resync_dropped, v.end
    );
}

fn write_result(path: &str, body: &str) -> io::Result<()> {
    // 先写临时文件再改名：驱动看到文件就是完整的。
    let tmp = format!("{path}.tmp");
    fs::write(&tmp, body)?;
    fs::rename(tmp, path)
}

fn append_pid(pid: i32) -> io::Result<()> {
    let mut f = fs::OpenOptions::new()
        .create(true)
        .append(true)
        .open("pids")?;
    writeln!(f, "{pid}")
}

// ---------------------------------------------------------------- old

fn old(o: &Opts) -> io::Result<()> {
    let lines = o.num("lines", 1 << 14);
    let n_panes = o.num("panes", 1) as usize;
    let at = o.num("at", 0);
    let mode = o.str("mode", "B");
    let timeout = Duration::from_millis(o.num("timeout-ms", 3000));
    if let Some(d) = o.0.get("cwd") {
        std::env::set_current_dir(d)?;
    }
    let exe = std::env::current_exe()?.to_string_lossy().into_owned();
    let cwd = std::env::current_dir()?;
    let mut res = String::new();
    append_pid(std::process::id() as i32)?;

    let mut panes = Vec::new();
    let mut children: Vec<Child> = Vec::new();
    for i in 0..n_panes {
        let hup = cwd.join(format!("hup.{i}"));
        let mut w = vec![
            exe.clone(),
            "writer".into(),
            "--lines".into(),
            lines.to_string(),
            "--raw".into(),
            o.str("raw", "1"),
            "--hup".into(),
            hup.to_string_lossy().into_owned(),
        ];
        if o.str("scenario", "") == "probe" {
            let home = std::env::var("HOME").map_err(io::Error::other)?;
            for (k, v) in [
                (
                    "--probe-before",
                    o.str("probe-before", &format!("{home}/Documents")),
                ),
                (
                    "--probe-after",
                    o.str("probe-after", &format!("{home}/Documents")),
                ),
                (
                    "--probe-log",
                    cwd.join("probe.log").to_string_lossy().into_owned(),
                ),
            ] {
                w.push(k.into());
                w.push(v);
            }
        }
        if o.flag("login") {
            // 和 Sotty 开 tab 一样经 login：login 是 PTY 上的会话首进程，写端是它的孙子。
            let user = std::env::var("USER").map_err(io::Error::other)?;
            let quoted: Vec<String> = w.iter().map(|a| format!("'{a}'")).collect();
            w = vec![
                "/usr/bin/login".into(),
                "-qflp".into(),
                user,
                "/bin/zsh".into(),
                "-fc".into(),
                format!("exec {}", quoted.join(" ")),
            ];
        }
        let (master, child) = sys::spawn_on_pty(&w)?;
        append_pid(child.id() as i32)?;
        panes.push(Pane {
            master,
            v: Verifier::default(),
            pid: child.id() as i32,
            quit_sent: false,
            closed: false,
        });
        children.push(child);
    }

    // 读到 pane 0 的第 `at` 字节停下；别的 pane 照常读。
    while panes[0].v.raw < at && !panes[0].closed {
        pump_once(&mut panes, 100, |i, p| {
            if i == 0 { at - p.v.raw } else { u64::MAX }
        })?;
    }
    res += &format!("handed_at={}\nstop_ns={}\n", panes[0].v.raw, now_ns());

    let _ = fs::remove_file(SOCK);
    let listener = UnixListener::bind(SOCK)?;
    let (mut new_child, new_pid) = launch_new(o, &exe, &cwd)?;
    append_pid(new_pid)?;
    res += &format!("new_pid={new_pid}\n");

    let outcome = match handshake(&listener, &panes, o, &mode, timeout, &mut res) {
        Ok(Handshake::Handed) => {
            res += "outcome=handed\n";
            write_result("old.result", &res)?;
            // 不 wait 写端、不发 SIGHUP：进程退出，手里的 fd 跟着关掉，就是交出去了。
            std::mem::forget(children);
            return Ok(());
        }
        Ok(Handshake::Nak) => "nak",
        Ok(Handshake::LostBeforeReady) => "fallback-before-ready",
        Ok(Handshake::LostBeforeStarted) => "fallback-before-started",
        Err(e) => {
            res += &format!("handshake_error={e}\n");
            "fallback-before-ready"
        }
    };
    // 回退：新进程要是还在，先杀掉（它手里有 fd 的副本，不能让它接着读），再接着读。
    // SAFETY: 发信号给自己起的子进程，还没 wait 过，pid 不会给别人。
    unsafe { libc::kill(new_pid, libc::SIGKILL) };
    match new_child.as_mut() {
        Some(c) => drop(c.wait()),
        None => {
            while sys::alive(new_pid) {
                std::thread::sleep(Duration::from_millis(1));
            }
        }
    }
    res += &format!("outcome={outcome}\nresume_ns={}\n", now_ns());
    if outcome == "fallback-before-started" {
        // 新进程可能已经读走了一段，从下一个完整的行接着核对。读走多少由新进程自己记在 new.read。
        let taken: u64 = fs::read_to_string("new.read")
            .ok()
            .and_then(|s| s.trim().parse().ok())
            .unwrap_or(0);
        res += &format!("new_read={taken}\n");
        if taken > 0 {
            for p in &mut panes {
                p.v.resync = true;
            }
        }
    }
    while !panes.iter().all(|p| p.closed) {
        pump_once(&mut panes, 1000, ALL)?;
    }
    for (i, (p, c)) in panes.iter().zip(children.iter_mut()).enumerate() {
        let status = c.wait()?;
        stats(i, &p.v, &mut res);
        res += &format!("pane{i}.exit={}\n", status.code().unwrap_or(-1));
    }
    write_result("old.result", &res)
}

/// 起新进程。默认是自己的子进程（新会话）；`--new-open 1` 时经 `open -g -n` 起同一个 .app 的新实例，
/// 和真的升级一样由 launchd 起，不是旧进程的子进程，pid 由新进程自己写进 new.pid。
fn launch_new(o: &Opts, exe: &str, cwd: &Path) -> io::Result<(Option<Child>, i32)> {
    let mut args = vec![
        "new".to_string(),
        "--cwd".into(),
        cwd.to_string_lossy().into_owned(),
    ];
    for k in ["scenario", "mode", "started-ms"] {
        if let Some(v) = o.0.get(k) {
            args.push(format!("--{k}"));
            args.push(v.clone());
        }
    }
    if !o.flag("new-open") {
        let mut argv = vec![exe.to_string()];
        argv.extend(args);
        let child = sys::spawn_detached(&argv, Path::new("new.log"))?;
        let pid = child.id() as i32;
        return Ok((Some(child), pid));
    }
    // exe 是 X.app/Contents/MacOS/handoff-proto。
    let app = Path::new(exe)
        .ancestors()
        .nth(3)
        .ok_or_else(|| io::Error::other("not in a bundle"))?;
    let status = Command::new("/usr/bin/open")
        .args(["-g", "-n"])
        .arg(app)
        .arg("--args")
        .args(&args)
        .status()?;
    if !status.success() {
        return Err(io::Error::other(format!("open failed: {status}")));
    }
    let deadline = Instant::now() + Duration::from_secs(10);
    loop {
        if let Some(pid) = fs::read_to_string("new.pid")
            .ok()
            .and_then(|s| s.trim().parse().ok())
        {
            return Ok((None, pid));
        }
        if Instant::now() > deadline {
            return Err(io::Error::other("the new process did not start"));
        }
        std::thread::sleep(Duration::from_millis(1));
    }
}

enum Handshake {
    Handed,
    Nak,
    LostBeforeReady,
    LostBeforeStarted,
}

fn handshake(
    listener: &UnixListener,
    panes: &[Pane],
    o: &Opts,
    mode: &str,
    timeout: Duration,
    res: &mut String,
) -> io::Result<Handshake> {
    let mut sock = accept_within(listener, timeout)?;
    sock.set_read_timeout(Some(timeout))?;
    let mut body = Vec::new();
    let version = if o.str("scenario", "") == "nak" {
        VERSION + 1
    } else {
        VERSION
    };
    body.extend_from_slice(&version.to_le_bytes());
    body.extend_from_slice(&(panes.len() as u32).to_le_bytes());
    for p in panes {
        body.extend_from_slice(&p.pid.to_le_bytes());
        p.v.encode(&mut body);
    }
    let fds: Vec<RawFd> = panes.iter().map(|p| p.master.as_raw_fd()).collect();
    sys::send_frame(&mut sock, HELLO, &body, &fds)?;
    *res += &format!("hello_ns={}\n", now_ns());
    let kind = match sys::recv_frame(&mut sock, 0) {
        Ok((k, _, _)) => k,
        Err(e) => {
            *res += &format!("ready_error={e}\n");
            return Ok(Handshake::LostBeforeReady);
        }
    };
    *res += &format!("ready_ns={}\n", now_ns());
    match kind {
        READY => {}
        NAK => return Ok(Handshake::Nak),
        _ => return Ok(Handshake::LostBeforeReady),
    }
    sys::send_frame(&mut sock, COMMIT, &[], &[])?;
    *res += &format!("commit_ns={}\n", now_ns());
    if mode == "A" {
        return Ok(Handshake::Handed);
    }
    // B：留着 fd 不读，等 STARTED。新进程读满 started-ms 才回，所以多等这么久。
    let started = Duration::from_millis(o.num("started-ms", 1000));
    sock.set_read_timeout(Some(timeout + started))?;
    match sys::recv_frame(&mut sock, 0) {
        Ok((STARTED, _, _)) => {
            *res += &format!("started_ns={}\n", now_ns());
            Ok(Handshake::Handed)
        }
        other => {
            *res += &format!("started_error={:?}\n", other.err());
            Ok(Handshake::LostBeforeStarted)
        }
    }
}

fn accept_within(listener: &UnixListener, timeout: Duration) -> io::Result<UnixStream> {
    listener.set_nonblocking(true)?;
    let deadline = Instant::now() + timeout;
    loop {
        match listener.accept() {
            Ok((s, _)) => {
                s.set_nonblocking(false)?;
                return Ok(s);
            }
            Err(e) if e.kind() == io::ErrorKind::WouldBlock && Instant::now() < deadline => {
                std::thread::sleep(Duration::from_millis(1));
            }
            Err(e) => return Err(e),
        }
    }
}

// ---------------------------------------------------------------- new

fn new(o: &Opts) -> io::Result<()> {
    let scenario = o.str("scenario", "normal");
    let mode = o.str("mode", "B");
    let started_after = Duration::from_millis(o.num("started-ms", 1000));
    if let Some(d) = o.0.get("cwd") {
        std::env::set_current_dir(d)?;
    }
    let me = std::process::id() as i32;
    write_result("new.pid", &me.to_string())?;
    // SAFETY: getppid 没有前置条件。
    let mut res = format!("new_ppid={}\n", unsafe { libc::getppid() });
    let deadline = Instant::now() + Duration::from_secs(5);
    let mut sock = loop {
        match UnixStream::connect(SOCK) {
            Ok(s) => break s,
            Err(_) if Instant::now() < deadline => std::thread::sleep(Duration::from_millis(1)),
            Err(e) => return Err(e),
        }
    };
    let (kind, body, fds) = sys::recv_frame(&mut sock, 256)?;
    if kind != HELLO {
        return Err(io::Error::other("expected HELLO"));
    }
    let mut b = body.as_slice();
    let version = le_u32(&mut b)?;
    if version != VERSION {
        sys::send_frame(&mut sock, NAK, &[], &[])?;
        return write_result("new.result", &format!("outcome=nak\nversion={version}\n"));
    }
    let n = le_u32(&mut b)? as usize;
    if fds.len() != n {
        return Err(io::Error::other(format!("{} fds for {n} panes", fds.len())));
    }
    let watch = sys::ProcWatch::new()?;
    let mut panes = Vec::new();
    for (i, master) in fds.into_iter().enumerate() {
        let pid = i32::from_le_bytes(stream::take(&mut b, 4).unwrap().try_into().unwrap());
        let v = Verifier::decode(&mut b).ok_or_else(|| io::Error::other("bad state"))?;
        res += &format!("pane{i}.kq_register_errno={}\n", watch.add(pid));
        panes.push(Pane {
            master,
            v,
            pid,
            quit_sent: false,
            closed: false,
        });
    }
    match scenario.as_str() {
        "crash-before-ready" => std::process::abort(),
        "silent" => std::thread::sleep(Duration::from_secs(120)),
        s if s.starts_with("delay-ready=") => std::thread::sleep(Duration::from_millis(
            s["delay-ready=".len()..].parse().unwrap(),
        )),
        _ => {}
    }
    sys::send_frame(&mut sock, READY, &[], &[])?;
    let (kind, _, _) = sys::recv_frame(&mut sock, 0)?;
    if kind != COMMIT {
        return Err(io::Error::other("expected COMMIT"));
    }
    res += &format!("commit_seen_ns={}\n", now_ns());
    if scenario == "crash-after-commit" {
        std::process::abort();
    }
    let crash_after: Option<u64> = scenario.strip_prefix("crash-after-bytes=").map(parse_size);

    let begin = Instant::now();
    let mut taken = 0u64;
    let mut first_byte_ns = 0;
    let mut started_sent = mode != "B";
    let mut probe_sent = false;
    while !panes.iter().all(|p| p.closed) {
        let room = crash_after.map_or(u64::MAX, |c| c - taken);
        let got = pump_once(&mut panes, 100, |_, _| room)?;
        if got > 0 && first_byte_ns == 0 {
            first_byte_ns = now_ns();
        }
        taken += got;
        if crash_after.is_some_and(|c| taken >= c) {
            fs::write("new.read", taken.to_string())?;
            std::process::abort();
        }
        if scenario == "probe" && started_sent && !probe_sent {
            // 旧进程（pids 第一行）退出以后，让写端读第二个目录。
            let old_pid: i32 = fs::read_to_string("pids")?
                .lines()
                .next()
                .and_then(|l| l.parse().ok())
                .unwrap_or(0);
            if !sys::alive(old_pid) {
                res += &format!("probe_sent_ns={}\n", now_ns());
                for p in &panes {
                    // SAFETY: 写一个字节。
                    unsafe { libc::write(p.master.as_raw_fd(), b"p".as_ptr().cast(), 1) };
                }
                probe_sent = true;
            }
        }
        let all_ended = panes.iter().all(|p| p.v.end);
        if !started_sent && (begin.elapsed() >= started_after || all_ended) {
            if scenario == "crash-before-started" {
                // 最坏的情况：读满整个窗口，正要回 STARTED 时崩溃。
                fs::write("new.read", taken.to_string())?;
                std::process::abort();
            }
            sys::send_frame(&mut sock, STARTED, &[], &[])?;
            res += &format!("started_sent_ns={}\n", now_ns());
            started_sent = true;
        }
    }
    res += &format!("first_byte_ns={first_byte_ns}\nnew_read={taken}\n");
    // 写端不是这个进程的子进程：退出码只能看 kqueue 给不给。
    for _ in 0..panes.len() {
        match watch.wait(3000) {
            Some((pid, fflags, data)) => {
                let i = panes
                    .iter()
                    .position(|p| p.pid == pid)
                    .unwrap_or(usize::MAX);
                res += &format!("pane{i}.kq_fflags={fflags:#x}\npane{i}.kq_data={data}\n");
            }
            None => res += "kq_timeout=1\n",
        }
    }
    for (i, p) in panes.iter().enumerate() {
        stats(i, &p.v, &mut res);
    }
    res += "outcome=done\n";
    write_result("new.result", &res)
}

// ---------------------------------------------------------------- run

fn read_kv(path: &Path) -> Option<HashMap<String, String>> {
    let s = fs::read_to_string(path).ok()?;
    Some(
        s.lines()
            .filter_map(|l| l.split_once('='))
            .map(|(k, v)| (k.to_string(), v.to_string()))
            .collect(),
    )
}

/// 经 open 起的测试包是自己的 responsible process：它碰到 ~/Documents、~/Desktop、~/Downloads
/// 里的路径（包括 cwd）系统就弹权限框。自动测试不许这样，所以这几个目录下的结果目录直接拒绝。
fn refuse_protected(dir: &Path) -> io::Result<()> {
    let dir = fs::canonicalize(dir)?;
    let home = std::env::var("HOME").map_err(io::Error::other)?;
    for name in ["Documents", "Desktop", "Downloads"] {
        let Ok(protected) = fs::canonicalize(Path::new(&home).join(name)) else {
            continue;
        };
        if dir.starts_with(&protected) {
            return Err(io::Error::other(format!(
                "{} is inside ~/{name}; the test bundle would trigger a permission prompt",
                dir.display()
            )));
        }
    }
    Ok(())
}

struct Rng(u64);
impl Rng {
    fn next(&mut self) -> u64 {
        self.0 ^= self.0 << 13;
        self.0 ^= self.0 >> 7;
        self.0 ^= self.0 << 17;
        self.0
    }
}

/// 一轮或多轮交接。每轮一行，制表符分隔：
/// round mode raw login scenario at outcome ok bytes_ok lines_ok skipped bad extra_cr hup exit
/// stop_to_ready_ms commit_to_first_byte_ms lost leftover
fn run(o: &Opts) -> io::Result<()> {
    let dir = std::path::PathBuf::from(o.str("dir", "results/run"));
    let rounds = o.num("rounds", 1);
    let lines = o.num("lines", 1 << 14);
    let panes = o.num("panes", 1) as usize;
    let raw = o.flag("raw");
    let mut rng = Rng(o.num("seed", 1).max(1));
    let total = Verifier::expected_raw(lines);
    let exe = std::env::current_exe()?;
    fs::create_dir_all(&dir)?;
    if o.0.contains_key("app") {
        refuse_protected(&dir)?;
    }
    let mut failures = 0;
    for r in 0..rounds {
        let rd = dir.join(format!("r{r}"));
        let _ = fs::remove_dir_all(&rd);
        fs::create_dir_all(&rd)?;
        let at = match o.0.get("at") {
            Some(v) => parse_size(v),
            None => 1 + rng.next() % (total - 1),
        };
        // `--app X.app`：旧进程经 `open -g -n -W` 由 launchd 起（包里是这个程序本身）。
        let app = o.0.get("app");
        let mut cmd = match app {
            Some(app) => {
                let mut c = Command::new("/usr/bin/open");
                c.args(["-g", "-n", "-W", app, "--args", "old", "--cwd"])
                    .arg(fs::canonicalize(&rd)?);
                c
            }
            None => {
                let mut c = Command::new(&exe);
                c.arg("old");
                c
            }
        };
        cmd.current_dir(&rd).stdin(Stdio::null());
        cmd.stdout(fs::File::create(rd.join("old.log"))?);
        cmd.stderr(fs::File::create(rd.join("old.err"))?);
        for (k, v) in &o.0 {
            if !matches!(
                k.as_str(),
                "dir" | "rounds" | "seed" | "at" | "app" | "wait-s"
            ) {
                cmd.arg(format!("--{k}")).arg(v);
            }
        }
        cmd.arg("--at").arg(at.to_string());
        let status = cmd.status()?;
        let oldr = read_kv(&rd.join("old.result")).unwrap_or_default();
        let handed = oldr.get("outcome").map(String::as_str) == Some("handed");
        // 交出去了等新进程写结果；没交出去，旧进程自己读完了。
        let fin = if handed {
            let new_pid: i32 = oldr
                .get("new_pid")
                .and_then(|v| v.parse().ok())
                .unwrap_or(0);
            let deadline = Instant::now() + Duration::from_secs(o.num("wait-s", 600));
            loop {
                if let Some(kv) = read_kv(&rd.join("new.result")) {
                    break kv;
                }
                // 新进程没写结果就没了（崩溃的场景），或者超时。
                if !sys::alive(new_pid) && read_kv(&rd.join("new.result")).is_none()
                    || Instant::now() > deadline
                {
                    break HashMap::new();
                }
                std::thread::sleep(Duration::from_millis(20));
            }
        } else {
            oldr.clone()
        };
        // 等写端都退出（交出去以后它们不是谁的子进程了，按 pid 看）。
        let pids: Vec<i32> = fs::read_to_string(rd.join("pids"))
            .unwrap_or_default()
            .lines()
            .filter_map(|l| l.trim().parse().ok())
            .collect();
        let deadline = Instant::now() + Duration::from_secs(5);
        while pids.iter().any(|&p| sys::alive(p)) && Instant::now() < deadline {
            std::thread::sleep(Duration::from_millis(10));
        }
        let leftover: Vec<i32> = pids.iter().copied().filter(|&p| sys::alive(p)).collect();
        for &p in &leftover {
            // SAFETY: 本轮自己起的进程；到这里还活着就是测试没收干净，按 pid 结束。
            unsafe { libc::kill(p, libc::SIGKILL) };
        }

        let get = |k: &str| fin.get(k).cloned().unwrap_or_else(|| "-".into());
        let num = |k: &str| fin.get(k).and_then(|v| v.parse::<u64>().ok()).unwrap_or(0);
        let mut ok = status.success();
        let (mut bytes_ok, mut lines_ok, mut skipped, mut bad, mut cr, mut hup) =
            (true, true, 0, 0, 0, 0);
        for i in 0..panes {
            let p = |k: &str| num(&format!("pane{i}.{k}"));
            // 关了 OPOST：字节数精确等于 total，没有 `\r`。开着：每行至少一个 `\r`，字节数等于
            // total 加 `\r` 的个数。
            bytes_ok &= if raw {
                p("raw") == total && p("cr") == 0
            } else {
                p("cr") > lines && p("raw") == total + p("cr")
            };
            lines_ok &= p("next") == lines && get(&format!("pane{i}.end")) == "true";
            skipped += p("skipped");
            bad += p("bad");
            cr += p("cr").saturating_sub(if raw { 0 } else { lines + 1 });
            hup += u64::from(rd.join(format!("hup.{i}")).exists());
        }
        let outcome = format!("{}{}", get("outcome"), if handed { "" } else { "(old)" });
        // 按场景判：A 方式下新进程在 COMMIT 后崩溃，pane 就丢了（写端收到 SIGHUP），这是 A 已知的
        // 丢失窗口；B 方式下新进程读了一段再崩溃，丢的就是那一段，其余照常核对；别的场景一个字节都不能少。
        let scenario = o.str("scenario", "normal");
        ok &= if scenario == "crash-after-commit" && o.str("mode", "B") == "A" {
            fin.is_empty() && hup == panes as u64
        } else if fin.is_empty() {
            false
        } else if scenario.starts_with("crash-after-bytes=") || scenario == "crash-before-started" {
            lines_ok && bad == 0 && hup == 0
        } else {
            bytes_ok && lines_ok && skipped == 0 && bad == 0 && hup == 0
        };
        ok &= leftover.is_empty();
        let ms =
            |a: &str, ka: &HashMap<String, String>, b: &str, kb: &HashMap<String, String>| match (
                ka.get(a).and_then(|v| v.parse::<f64>().ok()),
                kb.get(b).and_then(|v| v.parse::<f64>().ok()),
            ) {
                (Some(x), Some(y)) if x > 0.0 && y > 0.0 => format!("{:.3}", (y - x) / 1e6),
                _ => "-".into(),
            };
        let exits: Vec<String> = (0..panes)
            .map(|i| {
                fin.get(&format!("pane{i}.exit"))
                    .or_else(|| fin.get(&format!("pane{i}.kq_data")))
                    .cloned()
                    .unwrap_or_else(|| "-".into())
            })
            .collect();
        let lost = fin
            .get("new_read")
            .filter(|_| !handed)
            .cloned()
            .unwrap_or_else(|| "0".into());
        if !ok {
            failures += 1;
        }
        println!(
            "{r}\t{}\t{}\t{}\t{}\t{at}\t{outcome}\t{}\t{bytes_ok}\t{lines_ok}\t{skipped}\t{bad}\t{cr}\t{hup}\t{}\t{}\t{}\t{lost}\t{}",
            o.str("mode", "B"),
            u8::from(raw),
            u8::from(o.flag("login")),
            o.str("scenario", "normal"),
            if ok { "OK" } else { "FAIL" },
            exits.join(","),
            ms("stop_ns", &oldr, "ready_ns", &oldr),
            ms("commit_ns", &oldr, "first_byte_ns", &fin),
            leftover.len(),
        );
        io::stdout().flush()?;
    }
    println!(
        "VERDICT {} {failures}/{rounds} failed",
        if failures == 0 { "PASS" } else { "FAIL" }
    );
    Ok(())
}

// ---------------------------------------------------------------- bufsize

/// 从端不读也不关，往从端一直写到 EAGAIN：写端最多能写出多少还没被读走。分 OPOST 开和关两种。
fn bufsize() -> io::Result<()> {
    for raw in [true, false] {
        let (master, slave) = sys::openpty()?;
        // SAFETY: 改从端的 termios 和标志。
        unsafe {
            let mut t: libc::termios = std::mem::zeroed();
            sys::cvt(libc::tcgetattr(slave.as_raw_fd(), &mut t))?;
            if raw {
                t.c_oflag &= !libc::OPOST;
            }
            sys::cvt(libc::tcsetattr(slave.as_raw_fd(), libc::TCSANOW, &t))?;
            let fl = libc::fcntl(slave.as_raw_fd(), libc::F_GETFL);
            libc::fcntl(slave.as_raw_fd(), libc::F_SETFL, fl | libc::O_NONBLOCK);
        }
        let chunk = [b'x'; 256];
        let mut total = 0usize;
        loop {
            // SAFETY: 写栈上的数组。
            let n = unsafe { libc::write(slave.as_raw_fd(), chunk.as_ptr().cast(), chunk.len()) };
            if n <= 0 {
                break;
            }
            total += n as usize;
        }
        // 再从 master 读出来，核对读得到的就是写进去的。
        // SAFETY: 改 master 的标志。
        unsafe {
            let fl = libc::fcntl(master.as_raw_fd(), libc::F_GETFL);
            libc::fcntl(master.as_raw_fd(), libc::F_SETFL, fl | libc::O_NONBLOCK);
        }
        let mut readable = 0usize;
        let mut buf = [0u8; 4096];
        loop {
            // SAFETY: 读到栈上。
            let n = unsafe { libc::read(master.as_raw_fd(), buf.as_mut_ptr().cast(), buf.len()) };
            if n <= 0 {
                break;
            }
            readable += n as usize;
        }
        println!(
            "opost={} written_before_eagain={total} readable_from_master={readable}",
            u8::from(!raw)
        );
    }
    Ok(())
}

// ---------------------------------------------------------------- xfer

/// N 个 PTY 的 master 用 SCM_RIGHTS 交给子进程，再交 N × M MiB 的状态（经 socket 或管道），
/// 子进程收齐回一个字节。计时从开始发 fd 到收到回音。状态是同样大小的字节，没算序列化。
fn xfer(o: &Opts) -> io::Result<()> {
    let n = o.num("panes", 50) as usize;
    let mib = o.num("mib", 50);
    let via = o.str("via", "socket");
    let exe = std::env::current_exe()?;
    let ptys: Vec<(OwnedFd, OwnedFd)> =
        (0..n).map(|_| sys::openpty()).collect::<io::Result<_>>()?;
    let (mut ours, theirs) = UnixStream::pair()?;
    let (pipe_r, pipe_w) = {
        let mut fds = [0; 2];
        // SAFETY: 输出数组长度 2。
        sys::cvt(unsafe { libc::pipe(fds.as_mut_ptr()) })?;
        sys::set_cloexec(fds[0])?;
        sys::set_cloexec(fds[1])?;
        // SAFETY: pipe 刚给的 fd。
        unsafe { (OwnedFd::from_raw_fd(fds[0]), OwnedFd::from_raw_fd(fds[1])) }
    };
    let pipe_raw = pipe_r.as_raw_fd();
    let mut cmd = Command::new(&exe);
    cmd.args([
        "xfer-recv",
        "--panes",
        &n.to_string(),
        "--mib",
        &mib.to_string(),
        "--via",
        &via,
    ]);
    cmd.stdin(Stdio::from(OwnedFd::from(theirs)));
    // SAFETY: pre_exec 里只调 dup2。
    unsafe {
        cmd.pre_exec(move || {
            sys::cvt(libc::dup2(pipe_raw, 3))?;
            Ok(())
        });
    }
    let mut child = cmd.spawn()?;
    drop(pipe_r);
    let mut pipe_w = fs::File::from(pipe_w);
    // 等子进程起来（它先回一个字节），免得把进程启动的时间算进去。
    let mut b = [0u8; 1];
    ours.read_exact(&mut b)?;

    let t0 = now_ns();
    let fds: Vec<RawFd> = ptys.iter().map(|(m, _)| m.as_raw_fd()).collect();
    sys::send_frame(&mut ours, HELLO, &(n as u32).to_le_bytes(), &fds)?;
    ours.read_exact(&mut b)?;
    let t_fd = now_ns();
    let chunk = vec![0x5au8; 1 << 20];
    for _ in 0..n as u64 * mib {
        if via == "pipe" {
            pipe_w.write_all(&chunk)?
        } else {
            ours.write_all(&chunk)?
        }
    }
    ours.read_exact(&mut b)?;
    let t1 = now_ns();
    child.wait()?;
    let bytes = (n as u64 * mib) << 20;
    let secs = (t1 - t_fd) as f64 / 1e9;
    println!(
        "via={via} panes={n} mib={mib} fds_ms={:.3} state_ms={:.1} total_ms={:.1} gib_per_s={:.2}",
        (t_fd - t0) as f64 / 1e6,
        secs * 1e3,
        (t1 - t0) as f64 / 1e6,
        bytes as f64 / secs / (1u64 << 30) as f64,
    );
    Ok(())
}

fn xfer_recv(o: &Opts) -> io::Result<()> {
    let n = o.num("panes", 50) as usize;
    let bytes = (o.num("panes", 50) * o.num("mib", 50)) << 20;
    let via = o.str("via", "socket");
    // SAFETY: fd 0 是父进程给的 socket，fd 3 是管道的读端。
    let mut sock = unsafe { UnixStream::from_raw_fd(0) };
    let mut pipe = unsafe { fs::File::from_raw_fd(3) };
    sock.write_all(b"r")?;
    let (_, _, fds) = sys::recv_frame(&mut sock, n + 8)?;
    if fds.len() != n {
        return Err(io::Error::other(format!("got {} fds", fds.len())));
    }
    sock.write_all(b"f")?;
    let mut buf = vec![0u8; 1 << 20];
    let mut got = 0u64;
    while got < bytes {
        let k = if via == "pipe" {
            pipe.read(&mut buf)?
        } else {
            sock.read(&mut buf)?
        };
        if k == 0 {
            return Err(io::Error::other("short state"));
        }
        got += k as u64;
    }
    sock.write_all(b"d")?;
    Ok(())
}
