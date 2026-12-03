//! esctest2 的运行器：在 PTY 里起 esctest，把它的输出喂给被测的内核（sotty-vt 或 alacritty_terminal），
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

const USAGE: &str = "usage: esctest-runner [--engine NAME] [--esctest DIR] [--out DIR] [--deadline SECS] [--test-timeout SECS] [--one-process] [-- ESCTEST-ARGS...]
       esctest-runner --compare DIR DIR

  --engine NAME        sotty (default) or alacritty
  --esctest DIR        esctest2 checkout (default: experiments/.tools/esctest2)
  --out DIR            where esctest.log and summary.tsv go (default: experiments/esctest-runner/results/ENGINE)
  --deadline SECS      stop after this many seconds in total and write what has run (default: 3600)
  --test-timeout SECS  kill a test's esctest after this many seconds (default: 60)
  --one-process        run all tests in one esctest instead of one esctest per test
  --compare DIR DIR    compare two result directories, also on the tests that send no DECRQCRA

Arguments after -- go to esctest.py. The runner always adds --logfile and --no-print-logs,
and --expected-terminal=xterm, --timeout=0.2, --xterm-checksum=334 and --xterm-reverse-wrap=383
unless given.";

/// 运行器自己写进 esctest.log 的行的开头，summarize 靠它认出来。
const MARK: &str = "esctest-runner: ";

struct Args {
    engine: String,
    esctest: PathBuf,
    out: Option<PathBuf>,
    deadline: Duration,
    test_timeout: Duration,
    one_process: bool,
    compare: Option<(PathBuf, PathBuf)>,
    extra: Vec<OsString>,
}

fn parse_args() -> Result<Args, String> {
    let here = Path::new(env!("CARGO_MANIFEST_DIR"));
    let mut args = Args {
        engine: "sotty".into(),
        esctest: here.join("../.tools/esctest2"),
        out: None,
        deadline: Duration::from_secs(3600),
        test_timeout: Duration::from_secs(60),
        one_process: false,
        compare: None,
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
            Some(flag @ ("--deadline" | "--test-timeout")) => {
                let v = value(flag)?;
                let secs = v
                    .to_str()
                    .and_then(|s| s.parse().ok())
                    .ok_or(format!("bad {flag}: {v:?}"))?;
                if flag == "--deadline" {
                    args.deadline = Duration::from_secs(secs);
                } else {
                    args.test_timeout = Duration::from_secs(secs);
                }
            }
            Some("--one-process") => args.one_process = true,
            Some("--compare") => {
                let a = value("--compare")?.into();
                args.compare = Some((a, value("--compare")?.into()));
            }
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
    let result = match &args.compare {
        Some((a, b)) => compare(a, b),
        None => run(&args),
    };
    match result {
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
    // sotty-vt 当场应答，esctest 默认等 1 s，不认识的查询会把整轮拖得很长。
    if !given("--timeout") {
        esc_args.push("--timeout=0.2".into());
    }
    // 和 engine.rs 里 sotty 的校验和算法配套。
    if !given("--xterm-checksum") {
        esc_args.push("--xterm-checksum=334".into());
    }
    // 按 xterm 383 以后的反向折行测：?45 只退进软换行的行，?1045 才绕到底行，和 libghostty 一样。
    if !given("--xterm-reverse-wrap") {
        esc_args.push("--xterm-reverse-wrap=383".into());
    }
    esc_args.extend(args.extra.iter().cloned());

    let started = Instant::now();
    let deadline = started + args.deadline;
    let log = out.join("esctest.log");
    let summary = out.join("summary.tsv");
    let past_deadline = || {
        io::Error::other(format!(
            "the {} s deadline passed; unfinished tests are counted as such",
            args.deadline.as_secs()
        ))
    };
    if args.one_process {
        let run = run_esctest(&args.engine, &esc_args, &log, deadline)?;
        let text = fs::read_to_string(&log).unwrap_or_default();
        let mut notes = Vec::new();
        if let Some(why) = &run.killed {
            // 正在跑的测试日志里只有开头，本来就记成没跑完；这一行只是留下原因。
            notes.push(why.clone());
        } else if last_test_has_no_result(&text) {
            notes.push("unfinished: esctest exited without a result".to_string());
        }
        // 没有计数行就是 esctest 中途退出了，后面的测试在日志里一行都没有。
        let no_tally = esctest_tally(&text).is_none();
        if no_tally {
            notes.push("esctest exited before printing its counts".to_string());
        }
        if !notes.is_empty() {
            let mut f = fs::OpenOptions::new()
                .create(true)
                .append(true)
                .open(&log)?;
            for note in &notes {
                writeln!(f, "{MARK}{note}")?;
            }
        }
        eprintln!(
            "{} ran esctest in {:.0} s",
            args.engine,
            started.elapsed().as_secs_f64()
        );
        let unfinished = summarize(&log, &summary, true)?;
        return match run.killed {
            Some(why) => Err(io::Error::other(why)),
            None if no_tally || unfinished > 0 => Err(io::Error::other(format!(
                "esctest did not finish every test; the reasons are in {}",
                log.display()
            ))),
            None => Ok(()),
        };
    }

    let list = out.join("list.log");
    if let Some(why) = run_esctest(&args.engine, &esc_args, &list, deadline)?.killed {
        return Err(io::Error::other(format!(
            "listing the tests did not finish: {why}"
        )));
    }
    let list_text = fs::read_to_string(&list)?;
    let names = test_names(&list_text);
    // 测试名是从日志里认出来的；和 esctest 自己数的个数对不上，就是日志格式变了或者有测试没认出来。
    match esctest_tally(&list_text) {
        Some(n) if n == names.len() => {}
        n => {
            return Err(io::Error::other(format!(
                "found {} test names in {} but esctest counted {n:?}",
                names.len(),
                list.display()
            )));
        }
    }
    let one = out.join("one.log");
    let mut all = fs::File::create(&log)?;
    // ran：跑了几个；unfinished：其中没有结果的（被 kill 的、esctest 没写结果就退出的）。
    let (mut ran, mut unfinished) = (0, 0);
    for name in &names {
        if Instant::now() >= deadline {
            writeln!(
                all,
                "Run test: {name}\n{MARK}unfinished: not run, deadline passed"
            )?;
            continue;
        }
        ran += 1;
        let mut a = esc_args.clone();
        // 放在最后，盖过 ESCTEST-ARGS 里的 --include。测试名里只有字母、数字、下划线和点。
        a.push(format!("--include=^{}$", name.replace('.', "\\.")).into());
        let limit = deadline.min(Instant::now() + args.test_timeout);
        let run = run_esctest(&args.engine, &a, &one, limit)?;
        let text = fs::read_to_string(&one).unwrap_or_default();
        if !text.contains("Run test: ") {
            // esctest 没跑到这个测试就退出了，记成没跑完。
            writeln!(all, "Run test: {name}")?;
        }
        all.write_all(text.as_bytes())?;
        if run.checksum {
            writeln!(all, "{MARK}sent DECRQCRA")?;
        }
        let why = run.killed.or_else(|| {
            (!text.lines().any(|l| outcome_of(l).is_some()))
                .then(|| "esctest exited without a result".to_string())
        });
        if let Some(why) = why {
            unfinished += 1;
            writeln!(all, "{MARK}unfinished: {why}")?;
        }
    }
    let _ = fs::remove_file(&one);
    eprintln!(
        "{} ran {ran} of {} tests, one esctest each, in {:.0} s",
        args.engine,
        names.len(),
        started.elapsed().as_secs_f64()
    );
    summarize(&log, &summary, false)?;
    if ran < names.len() {
        return Err(past_deadline());
    }
    if unfinished > 0 {
        return Err(io::Error::other(format!(
            "{unfinished} tests did not finish; the reasons are in {}",
            log.display()
        )));
    }
    Ok(())
}

/// 一次 esctest 的结局。
struct Run {
    /// 运行器停掉了它（超时、写 PTY 出错），原因写在这里。
    killed: Option<String>,
    /// esctest 发过 DECRQCRA（靠校验和读屏幕）。
    checksum: bool,
}

/// 在新的 PTY 里用新的内核跑一次 esctest，日志写到 `log`。过了 `limit` 还没退出就 kill 掉。
fn run_esctest(engine: &str, esc_args: &[OsString], log: &Path, limit: Instant) -> io::Result<Run> {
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
    let mut buf = vec![0u8; 64 * 1024];
    let mut pending: Vec<u8> = Vec::new();
    let mut checksum = ChecksumScan::default();
    let started = Instant::now();
    let stop = |child: &mut std::process::Child, why: String, checksum: &ChecksumScan| {
        let _ = child.kill();
        let _ = child.wait();
        Ok(Run {
            killed: Some(why),
            checksum: checksum.seen,
        })
    };
    if let Err(e) = set_nonblocking(&master) {
        return stop(
            &mut child,
            format!("setting up the pty failed: {e}"),
            &checksum,
        );
    }
    loop {
        if Instant::now() > limit {
            let why = format!("killed after {:.0} s", started.elapsed().as_secs_f64());
            return stop(&mut child, why, &checksum);
        }
        let (readable, writable) = match wait(&master, !pending.is_empty(), 100) {
            Ok(w) => w,
            Err(e) => return stop(&mut child, format!("poll failed: {e}"), &checksum),
        };
        if writable {
            // SAFETY: pending 是有效的切片。
            let n =
                unsafe { libc::write(master.as_raw_fd(), pending.as_ptr().cast(), pending.len()) };
            if n > 0 {
                pending.drain(..n as usize);
            } else if !retry(n) {
                // 多半是 EIO：esctest 那一侧已经关了，应答没送到，这个测试的结果不可信。
                let why = format!("writing a reply failed: {}", io::Error::last_os_error());
                return stop(&mut child, why, &checksum);
            }
        }
        if !readable {
            match child.try_wait() {
                Ok(Some(_)) if !writable => break,
                Ok(_) => {}
                Err(e) => {
                    return stop(
                        &mut child,
                        format!("waiting for esctest failed: {e}"),
                        &checksum,
                    );
                }
            }
            continue;
        }
        // SAFETY: buf 是有效的可写缓冲区。
        let n = unsafe { libc::read(master.as_raw_fd(), buf.as_mut_ptr().cast(), buf.len()) };
        if n > 0 {
            checksum.scan(&buf[..n as usize]);
            engine.feed(&buf[..n as usize], &mut pending);
        } else if !retry(n) {
            // 子进程那一侧全关了：macOS 上读主端返回 EIO 或 0。
            break;
        }
    }
    if let Err(e) = child.wait() {
        return stop(
            &mut child,
            format!("waiting for esctest failed: {e}"),
            &checksum,
        );
    }
    Ok(Run {
        killed: None,
        checksum: checksum.seen,
    })
}

/// 在 esctest 的输出里找 DECRQCRA（`CSI Pi;Pg;Pt;Pl;Pb;Pr * y`），只认 7 位的 CSI。序列可能被
/// 切在两次 read 之间，状态跨 read 保留。
#[derive(Default)]
struct ChecksumScan {
    /// 0：其他；1：刚读到 ESC；2：在 CSI 的参数里；3：参数后面读到了 `*`。
    state: u8,
    seen: bool,
}

impl ChecksumScan {
    fn scan(&mut self, bytes: &[u8]) {
        for &b in bytes {
            self.state = match (self.state, b) {
                (_, 0x1b) => 1,
                (1, b'[') => 2,
                (2, b'0'..=b'9' | b';') => 2,
                (2, b'*') => 3,
                (3, b'y') => {
                    self.seen = true;
                    0
                }
                _ => 0,
            };
        }
    }
}

/// 日志里按顺序出现的测试名。
fn test_names(log: &str) -> Vec<String> {
    log.lines()
        .filter_map(|l| l.strip_prefix("Run test: "))
        .map(str::to_string)
        .collect()
}

/// esctest 最后一行（`*** N tests passed, M known bugs, K TESTS FAILED ***`）里的总数。跳过的测试
/// esctest 算在 known bug 里。
fn esctest_tally(log: &str) -> Option<usize> {
    let line = log
        .lines()
        .rfind(|l| l.starts_with("*** ") && l.ends_with(" ***"))?;
    line.split(|c: char| !c.is_ascii_digit())
        .filter(|s| !s.is_empty())
        .map(|s| s.parse::<usize>().ok())
        .sum()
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
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Outcome {
    Passed,
    Failed,
    /// esctest 的已知问题清单里记着 xterm 这里会失败，被测内核却通过了，esctest 报成失败
    /// （"Should have failed"）。不算内核的错，分诊时单独看。
    ShouldHaveFailed,
    /// esctest 的已知问题清单里记着这个终端会失败，也确实失败了。
    KnownBug,
    /// 需要的能力没打开（例如 --options 里没给），esctest 跳过。
    Skipped,
    /// 没有结果：esctest 中途退出、超时被 kill、应答写不进去，或者总时限到了没跑。
    Unfinished,
}

const OUTCOMES: [Outcome; 6] = [
    Outcome::Passed,
    Outcome::Failed,
    Outcome::ShouldHaveFailed,
    Outcome::KnownBug,
    Outcome::Skipped,
    Outcome::Unfinished,
];

impl Outcome {
    fn name(self) -> &'static str {
        match self {
            Outcome::Passed => "passed",
            Outcome::Failed => "failed",
            Outcome::ShouldHaveFailed => "should-have-failed",
            Outcome::KnownBug => "known-bug",
            Outcome::Skipped => "skipped",
            Outcome::Unfinished => "unfinished",
        }
    }
}

/// esctest 日志里写一个测试结果的那一行：通过、已知问题、跳过或失败。
fn outcome_of(line: &str) -> Option<Outcome> {
    if line == "Passed." {
        Some(Outcome::Passed)
    } else if line.starts_with("Fails as expected") {
        Some(Outcome::KnownBug)
    } else if line.starts_with("Skipped because") {
        Some(Outcome::Skipped)
    } else if line.starts_with("*** TEST ") && line.ends_with(" FAILED:") {
        Some(Outcome::Failed)
    } else {
        None
    }
}

/// 日志里最后开始的那个测试没有结果行（esctest 跑到一半退出了）。一个测试都没开始时返回 false。
fn last_test_has_no_result(log: &str) -> bool {
    match log.rfind("Run test: ") {
        Some(i) => !log[i..].lines().skip(1).any(|l| outcome_of(l).is_some()),
        None => false,
    }
}

/// 从日志里按顺序读出每个测试的结果，写成 TSV（测试名、结果、发没发 DECRQCRA），并打印各类的个数。
/// 不知道发没发 DECRQCRA 的，第三列写 `-`：`one_process` 时日志是一个 esctest 写的，分不清是哪个测试
/// 发的；被运行器停掉或者没跑的测试，没看到它全部的输出。`one_process` 时测试个数还要和 esctest 最后
/// 一行的计数对上。
fn summarize(log: &Path, out: &Path, one_process: bool) -> io::Result<usize> {
    let text = fs::read_to_string(log)?;
    // (测试名, 结果, 发没发 DECRQCRA；None 是不知道)
    let mut results: Vec<(String, Outcome, Option<bool>)> = Vec::new();
    for line in text.lines() {
        if let Some(name) = line.strip_prefix("Run test: ") {
            let checksum = (!one_process).then_some(false);
            results.push((name.to_string(), Outcome::Unfinished, checksum));
            continue;
        }
        let Some(last) = results.last_mut() else {
            continue;
        };
        if let Some(note) = line.strip_prefix(MARK) {
            if note == "sent DECRQCRA" {
                last.2 = last.2.map(|_| true);
            } else if note.starts_with("unfinished: ") {
                last.1 = Outcome::Unfinished;
                last.2 = None;
            }
            continue;
        }
        if last.1 == Outcome::Failed
            && line.starts_with("esctypes.InternalError: Should have failed")
        {
            last.1 = Outcome::ShouldHaveFailed;
            continue;
        }
        if let Some(outcome) = outcome_of(line)
            && last.1 == Outcome::Unfinished
        {
            last.1 = outcome;
        }
    }
    let mut tsv = String::new();
    for (name, outcome, checksum) in &results {
        let checksum = match checksum {
            None => "-",
            Some(true) => "yes",
            Some(false) => "no",
        };
        tsv.push_str(&format!("{name}\t{}\t{checksum}\n", outcome.name()));
    }
    fs::write(out, tsv)?;
    let count = |o, rs: &[&(String, Outcome, Option<bool>)]| rs.iter().filter(|r| r.1 == o).count();
    let all: Vec<_> = results.iter().collect();
    let mut stdout = io::stdout().lock();
    writeln!(stdout, "{} tests", results.len())?;
    for o in OUTCOMES {
        writeln!(stdout, "  {:<18} {}", o.name(), count(o, &all))?;
    }
    if !one_process {
        let plain: Vec<_> = results.iter().filter(|r| r.2 == Some(false)).collect();
        writeln!(
            stdout,
            "{} tests send no DECRQCRA, {} of them passed",
            plain.len(),
            count(Outcome::Passed, &plain)
        )?;
    }
    writeln!(stdout, "per-test results: {}", out.display())?;
    if one_process {
        match esctest_tally(&text) {
            None => {}
            Some(n) if n == results.len() => {}
            Some(n) => {
                return Err(io::Error::other(format!(
                    "found {} tests in {} but esctest counted {n}",
                    results.len(),
                    log.display()
                )));
            }
        }
    }
    Ok(count(Outcome::Unfinished, &all))
}

/// 比较两个引擎的 summary.tsv：全部测试上、和两边都没发 DECRQCRA 的测试上各通过几个，再列出 `b`
/// 通过而 `a` 没通过的测试。alacritty 没有 DECRQCRA，靠校验和读屏幕的测试它都超时失败，所以只看
/// 全部测试时它的基线偏低。第三列是 `-`（不知道）的测试不算进子集。
fn compare(a: &Path, b: &Path) -> io::Result<()> {
    // (测试名, 结果, 发没发 DECRQCRA)
    type Row = (String, String, String);
    let read = |dir: &Path| -> io::Result<Vec<Row>> {
        let path = dir.join("summary.tsv");
        fs::read_to_string(&path)?
            .lines()
            .map(|l| {
                let mut f = l.split('\t').map(str::to_string);
                match (f.next(), f.next(), f.next()) {
                    (Some(n), Some(o), Some(c)) if matches!(c.as_str(), "yes" | "no" | "-") => {
                        Ok((n, o, c))
                    }
                    _ => Err(io::Error::other(format!(
                        "{}: expected name, result and yes, no or - per line: {l:?}",
                        path.display()
                    ))),
                }
            })
            .collect()
    };
    let (ra, rb) = (read(a)?, read(b)?);
    if ra.len() != rb.len() || ra.iter().zip(&rb).any(|(x, y)| x.0 != y.0) {
        return Err(io::Error::other("the two runs have different tests"));
    }
    let name = |d: &Path| {
        d.file_name()
            .map_or(d.display().to_string(), |n| n.to_string_lossy().into())
    };
    let (na, nb) = (name(a), name(b));
    let both: Vec<_> = ra.iter().zip(&rb).collect();
    let plain: Vec<_> = both
        .iter()
        .filter(|(x, y)| x.2 == "no" && y.2 == "no")
        .copied()
        .collect();
    let passed = |rs: &[(&Row, &Row)]| {
        let a = rs.iter().filter(|(x, _)| x.1 == "passed").count();
        let b = rs.iter().filter(|(_, y)| y.1 == "passed").count();
        (a, b)
    };
    let mut stdout = io::stdout().lock();
    let w = na.len().max(6);
    writeln!(stdout, "{:<28} {na:>w$} {nb:>w$}", "passed")?;
    let (pa, pb) = passed(&both);
    writeln!(
        stdout,
        "{:<28} {pa:>w$} {pb:>w$}",
        format!("all {} tests", both.len())
    )?;
    let (pa, pb) = passed(&plain);
    writeln!(
        stdout,
        "{:<28} {pa:>w$} {pb:>w$}",
        format!("{} with no DECRQCRA", plain.len())
    )?;
    writeln!(stdout, "passed in {nb}, not in {na}:")?;
    for (x, y) in &both {
        if y.1 == "passed" && x.1 != "passed" {
            writeln!(stdout, "  {}\t{}", x.0, x.1)?;
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn checksum_scan_finds_decrqcra_split_across_reads() {
        let mut s = ChecksumScan::default();
        s.scan(b"\x1b[1;1;1;1;1");
        s.scan(b";1*");
        assert!(!s.seen);
        s.scan(b"y");
        assert!(s.seen);
    }

    #[test]
    fn checksum_scan_ignores_other_sequences() {
        let mut s = ChecksumScan::default();
        // XTCHECKSUM（CSI Ps # y）、DECRQM、不在 CSI 里的 `*y`。
        s.scan(b"\x1b[1#y\x1b[?69$p*y\x1b[1;2H*y");
        assert!(!s.seen);
    }

    #[test]
    fn outcome_of_reads_result_lines() {
        assert_eq!(outcome_of("Passed."), Some(Outcome::Passed));
        assert_eq!(
            outcome_of("Fails as expected: the reason"),
            Some(Outcome::KnownBug)
        );
        assert_eq!(
            outcome_of("Skipped because the terminal is not xterm"),
            Some(Outcome::Skipped)
        );
        assert_eq!(
            outcome_of("*** TEST CUPTests.test_CUP_ZeroIsTreatedAsOne FAILED:"),
            Some(Outcome::Failed)
        );
        assert_eq!(
            outcome_of("Run test: CUPTests.test_CUP_ZeroIsTreatedAsOne"),
            None
        );
    }

    #[test]
    fn last_test_without_a_result_is_unfinished() {
        assert!(last_test_has_no_result(
            "Run test: A.test_a\nPassed.\nRun test: A.test_b\n"
        ));
        assert!(!last_test_has_no_result(
            "Run test: A.test_a\nRun test: A.test_b\nPassed.\n"
        ));
        assert!(!last_test_has_no_result(""));
    }

    #[test]
    fn tally_sums_the_last_count_line() {
        let log = "Run test: A.test_a\nPassed.\n\
                   *** 330 tests passed, 41 known bugs, 196 TESTS FAILED ***\n";
        assert_eq!(esctest_tally(log), Some(567));
        let log = "*** 1 test passed, 0 known bugs, 0 tests failed ***\n";
        assert_eq!(esctest_tally(log), Some(1));
        assert_eq!(esctest_tally("*** TEST A.test_a FAILED:\n"), None);
    }
}
