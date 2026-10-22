//! esctest2 的运行器：在 PTY 里起 esctest，把它的输出喂给被测的内核（kelp-vt 或 alacritty_terminal），
//! 内核的应答（DECRQCRA、CPR、DECRQM……）写回 PTY。跑完从 esctest 的日志里读出每个测试的结果。
//!
//! 默认每个测试单独起一个 esctest、配一个新的内核：一个测试中途失败时，没读走的应答会留在 PTY 里，
//! 同一个 esctest 里后面的测试一开始读应答就错位，接连失败。测试名从第一轮（全部测试在一个 esctest
//! 里跑）的日志里读。
//!
//! esctest2 是 GPL-2.0，只当外部程序运行：这里不含它的代码，也不列它的测试名，测试由 esctest 自己从
//! 它的目录里枚举。用法见 README.md。

use std::ffi::OsString;
use std::fs;
use std::io::{self, Write};
use std::os::fd::{AsRawFd, FromRawFd, OwnedFd};
use std::os::unix::process::CommandExt;
use std::path::{Path, PathBuf};
use std::process::{Command, ExitCode, Stdio};
use std::time::{Duration, Instant};

mod engine;

/// esctest 每个测试开头都把屏幕设成 80×25（XTWINOPS 8），两个内核都不支持改尺寸，一开始就用这个。
const COLS: u16 = 80;
const ROWS: u16 = 25;

const USAGE: &str = "usage: esctest-runner [--engine NAME] [--esctest DIR] [--out DIR] [--deadline SECS] [--one-process] [-- ESCTEST-ARGS...]

  --engine NAME    kelp (default) or alacritty
  --esctest DIR    esctest2 checkout (default: experiments/.tools/esctest2)
  --out DIR        where esctest.log and summary.tsv go (default: experiments/esctest-runner/results/ENGINE)
  --deadline SECS  give up after this many seconds in total (default: 3600)
  --one-process    run all tests in one esctest instead of one esctest per test

Arguments after -- go to esctest.py. The runner always adds --logfile and --no-print-logs,
and --expected-terminal=xterm, --timeout=0.2 and --xterm-checksum=334 unless given.";

struct Args {
    engine: String,
    esctest: PathBuf,
    out: Option<PathBuf>,
    deadline: Duration,
    one_process: bool,
    extra: Vec<OsString>,
}

fn parse_args() -> Result<Args, String> {
    let here = Path::new(env!("CARGO_MANIFEST_DIR"));
    let mut args = Args {
        engine: "kelp".into(),
        esctest: here.join("../.tools/esctest2"),
        out: None,
        deadline: Duration::from_secs(3600),
        one_process: false,
        extra: Vec::new(),
    };
    let mut it = std::env::args_os().skip(1);
    while let Some(a) = it.next() {
        let mut value = |name: &str| it.next().ok_or(format!("{name} needs a value"));
        match a.to_str() {
            Some("--engine") => {
                let v = value("--engine")?;
                args.engine = v
                    .into_string()
                    .map_err(|v| format!("bad --engine: {v:?}"))?;
            }
            Some("--esctest") => args.esctest = value("--esctest")?.into(),
            Some("--out") => args.out = Some(value("--out")?.into()),
            Some("--deadline") => {
                let v = value("--deadline")?;
                let secs = v
                    .to_str()
                    .and_then(|s| s.parse().ok())
                    .ok_or(format!("bad --deadline: {v:?}"))?;
                args.deadline = Duration::from_secs(secs);
            }
            Some("--one-process") => args.one_process = true,
            Some("-h" | "--help") => return Err(String::new()),
            Some("--") => {
                args.extra.extend(it);
                break;
            }
            _ => return Err(format!("unknown argument: {a:?}")),
        }
    }
    if args.out.is_none() {
        args.out = Some(here.join("results").join(&args.engine));
    }
    Ok(args)
}

fn main() -> ExitCode {
    let args = match parse_args() {
        Ok(a) => a,
        Err(e) => {
            if !e.is_empty() {
                eprintln!("{e}");
            }
            eprintln!("{USAGE}");
            return ExitCode::from(2);
        }
    };
    match run(&args) {
        Ok(()) => ExitCode::SUCCESS,
        Err(e) => {
            eprintln!("esctest-runner: {e}");
            ExitCode::FAILURE
        }
    }
}

fn run(args: &Args) -> io::Result<()> {
    if engine::new(&args.engine, COLS, ROWS).is_none() {
        return Err(io::Error::other(format!("unknown engine: {}", args.engine)));
    }
    let out = args.out.as_deref().expect("parse_args fills in --out");
    let script = args.esctest.join("esctest/esctest.py");
    if !script.is_file() {
        return Err(io::Error::other(format!(
            "{} not found; clone esctest2 there or pass --esctest",
            script.display()
        )));
    }
    fs::create_dir_all(out)?;

    let mut esc_args: Vec<OsString> = vec![script.into(), "--no-print-logs".into()];
    let given = |flag: &str| {
        args.extra
            .iter()
            .any(|a| a.to_str().is_some_and(|s| s.starts_with(flag)))
    };
    if !given("--expected-terminal") {
        esc_args.push("--expected-terminal=xterm".into());
    }
    // kelp-vt 当场应答，esctest 默认等 1 s，不认识的查询会把整轮拖得很长。
    if !given("--timeout") {
        esc_args.push("--timeout=0.2".into());
    }
    // 和 engine.rs 里 kelp 的校验和算法配套。
    if !given("--xterm-checksum") {
        esc_args.push("--xterm-checksum=334".into());
    }
    esc_args.extend(args.extra.iter().cloned());

    let started = Instant::now();
    let deadline = started + args.deadline;
    let log = out.join("esctest.log");
    let summary = out.join("summary.tsv");
    if args.one_process {
        run_esctest(&args.engine, &esc_args, &log, deadline)?;
        eprintln!(
            "{} ran esctest in {:.0} s",
            args.engine,
            started.elapsed().as_secs_f64()
        );
        return summarize(&log, &summary, true);
    }

    let list = out.join("list.log");
    run_esctest(&args.engine, &esc_args, &list, deadline)?;
    let names = test_names(&list)?;
    let one = out.join("one.log");
    let mut all = fs::File::create(&log)?;
    for name in &names {
        let mut a = esc_args.clone();
        // 放在最后，盖过 ESCTEST-ARGS 里的 --include。测试名里只有字母、数字、下划线和点。
        a.push(format!("--include=^{}$", name.replace('.', "\\.")).into());
        run_esctest(&args.engine, &a, &one, deadline)?;
        let text = fs::read_to_string(&one).unwrap_or_default();
        if !text.contains("Run test: ") {
            // esctest 没跑到这个测试就退出了，记成没跑完。
            writeln!(all, "Run test: {name}")?;
        }
        all.write_all(text.as_bytes())?;
    }
    let _ = fs::remove_file(&one);
    eprintln!(
        "{} ran {} tests, one esctest each, in {:.0} s",
        args.engine,
        names.len(),
        started.elapsed().as_secs_f64()
    );
    summarize(&log, &summary, false)
}

/// 在新的 PTY 里用新的内核跑一次 esctest，日志写到 `log`。
fn run_esctest(
    engine: &str,
    esc_args: &[OsString],
    log: &Path,
    deadline: Instant,
) -> io::Result<()> {
    let mut engine = engine::new(engine, COLS, ROWS).expect("run checks the engine name");
    let _ = fs::remove_file(log);
    let mut logfile = OsString::from("--logfile=");
    logfile.push(log);
    let mut a = esc_args.to_vec();
    a.insert(1, logfile);

    let (master, slave) = open_pty()?;
    let mut child = spawn(&a, &slave)?;
    drop(slave);

    // 主端不阻塞：esctest 不读应答时（例如内核答了它没在等的东西），阻塞的 write 会和 esctest 自己
    // 阻塞的 write 互相卡住。没写出去的应答留在 pending 里，能写时再写。
    set_nonblocking(&master)?;
    let mut buf = vec![0u8; 64 * 1024];
    let mut pending: Vec<u8> = Vec::new();
    loop {
        if Instant::now() > deadline {
            let _ = child.kill();
            let _ = child.wait();
            return Err(io::Error::other("deadline passed; esctest killed"));
        }
        let (readable, writable) = wait(&master, !pending.is_empty(), 100)?;
        if writable {
            // SAFETY: pending 是有效的切片。
            let n =
                unsafe { libc::write(master.as_raw_fd(), pending.as_ptr().cast(), pending.len()) };
            if n > 0 {
                pending.drain(..n as usize);
            } else if !retry(n) {
                return Err(io::Error::last_os_error());
            }
        }
        if !readable {
            if !writable && child.try_wait()?.is_some() {
                break;
            }
            continue;
        }
        // SAFETY: buf 是有效的可写缓冲区。
        let n = unsafe { libc::read(master.as_raw_fd(), buf.as_mut_ptr().cast(), buf.len()) };
        if n > 0 {
            engine.feed(&buf[..n as usize], &mut pending);
        } else if !retry(n) {
            // 子进程那一侧全关了：macOS 上读主端返回 EIO 或 0。
            break;
        }
    }
    child.wait()?;
    Ok(())
}

/// 日志里按顺序出现的测试名。
fn test_names(log: &Path) -> io::Result<Vec<String>> {
    Ok(fs::read_to_string(log)?
        .lines()
        .filter_map(|l| l.strip_prefix("Run test: "))
        .map(str::to_string)
        .collect())
}

fn open_pty() -> io::Result<(OwnedFd, OwnedFd)> {
    let mut master = -1;
    let mut slave = -1;
    let mut size = libc::winsize {
        ws_row: ROWS,
        ws_col: COLS,
        ws_xpixel: 0,
        ws_ypixel: 0,
    };
    // SAFETY: 指针都指向本函数里的局部变量。
    let r = unsafe {
        libc::openpty(
            &mut master,
            &mut slave,
            std::ptr::null_mut(),
            std::ptr::null_mut(),
            &mut size,
        )
    };
    if r != 0 {
        return Err(io::Error::last_os_error());
    }
    // SAFETY: openpty 成功时两个 fd 都是新打开、归我们所有的。
    Ok(unsafe { (OwnedFd::from_raw_fd(master), OwnedFd::from_raw_fd(slave)) })
}

fn spawn(args: &[OsString], slave: &OwnedFd) -> io::Result<std::process::Child> {
    let mut cmd = Command::new("python3");
    cmd.args(args)
        .env("TERM", "xterm")
        .stdin(Stdio::from(slave.try_clone()?))
        .stdout(Stdio::from(slave.try_clone()?))
        .stderr(Stdio::from(slave.try_clone()?));
    // SAFETY: 子进程里 exec 之前只调 async-signal-safe 的 setsid 和 ioctl。
    unsafe {
        cmd.pre_exec(|| {
            if libc::setsid() < 0 || libc::ioctl(0, libc::TIOCSCTTY as _, 0) < 0 {
                return Err(io::Error::last_os_error());
            }
            Ok(())
        });
    }
    cmd.spawn()
}

fn set_nonblocking(fd: &OwnedFd) -> io::Result<()> {
    // SAFETY: fd 是打开着的。
    let r = unsafe {
        let flags = libc::fcntl(fd.as_raw_fd(), libc::F_GETFL);
        libc::fcntl(fd.as_raw_fd(), libc::F_SETFL, flags | libc::O_NONBLOCK)
    };
    if r < 0 {
        return Err(io::Error::last_os_error());
    }
    Ok(())
}

/// 等 fd 可读，`want_write` 时也等可写，最多等 `timeout_ms`。返回 (可读, 可写)。
fn wait(fd: &OwnedFd, want_write: bool, timeout_ms: i32) -> io::Result<(bool, bool)> {
    let mut p = libc::pollfd {
        fd: fd.as_raw_fd(),
        events: libc::POLLIN | if want_write { libc::POLLOUT } else { 0 },
        revents: 0,
    };
    // SAFETY: p 是本函数里的局部变量。
    if unsafe { libc::poll(&mut p, 1, timeout_ms) } < 0 {
        let e = io::Error::last_os_error();
        return if e.kind() == io::ErrorKind::Interrupted {
            Ok((false, false))
        } else {
            Err(e)
        };
    }
    // POLLHUP、POLLERR 也算可读：接下来的 read 返回 0 或 EIO，循环就此结束。
    let readable = p.revents & (libc::POLLIN | libc::POLLHUP | libc::POLLERR) != 0;
    Ok((readable, p.revents & libc::POLLOUT != 0))
}

/// read、write 返回 `n` 以后，是不是只要下一轮再试（EAGAIN、EINTR）。
fn retry(n: isize) -> bool {
    n < 0
        && matches!(
            io::Error::last_os_error().kind(),
            io::ErrorKind::WouldBlock | io::ErrorKind::Interrupted
        )
}

/// esctest 日志里一个测试的结果。
#[derive(Clone, Copy, PartialEq, Eq)]
enum Outcome {
    Passed,
    Failed,
    /// esctest 的已知问题清单里记着这个终端会失败，也确实失败了。
    KnownBug,
    /// 需要的能力没打开（例如 --options 里没给），esctest 跳过。
    Skipped,
    /// 日志里只有开头没有结果：esctest 中途退出了。
    Unfinished,
}

impl Outcome {
    fn name(self) -> &'static str {
        match self {
            Outcome::Passed => "passed",
            Outcome::Failed => "failed",
            Outcome::KnownBug => "known-bug",
            Outcome::Skipped => "skipped",
            Outcome::Unfinished => "unfinished",
        }
    }
}

/// 从日志里按顺序读出 (测试名, 结果)，写成 TSV，并打印各类的个数。`esctest_total` 时也打印 esctest
/// 自己最后的计数（只有一个 esctest 时才是全部测试的）。
fn summarize(log: &Path, out: &Path, esctest_total: bool) -> io::Result<()> {
    let text = fs::read_to_string(log)?;
    let mut results: Vec<(String, Outcome)> = Vec::new();
    let mut tail = String::new();
    for line in text.lines() {
        if let Some(name) = line.strip_prefix("Run test: ") {
            results.push((name.to_string(), Outcome::Unfinished));
            continue;
        }
        let outcome = if line == "Passed." {
            Outcome::Passed
        } else if line.starts_with("Fails as expected") {
            Outcome::KnownBug
        } else if line.starts_with("Skipped because") {
            Outcome::Skipped
        } else if line.starts_with("*** TEST ") && line.ends_with(" FAILED:") {
            Outcome::Failed
        } else {
            if line.starts_with("*** ") {
                tail = line.to_string();
            }
            continue;
        };
        if let Some(last) = results.last_mut()
            && last.1 == Outcome::Unfinished
        {
            last.1 = outcome;
        }
    }
    let mut tsv = String::new();
    for (name, outcome) in &results {
        tsv.push_str(&format!("{name}\t{}\n", outcome.name()));
    }
    fs::write(out, tsv)?;
    let count = |o| results.iter().filter(|r| r.1 == o).count();
    let mut stdout = io::stdout().lock();
    writeln!(stdout, "{} tests", results.len())?;
    for o in [
        Outcome::Passed,
        Outcome::Failed,
        Outcome::KnownBug,
        Outcome::Skipped,
        Outcome::Unfinished,
    ] {
        writeln!(stdout, "  {:<10} {}", o.name(), count(o))?;
    }
    if esctest_total && !tail.is_empty() {
        writeln!(stdout, "esctest: {tail}")?;
    }
    writeln!(stdout, "per-test results: {}", out.display())?;
    Ok(())
}
