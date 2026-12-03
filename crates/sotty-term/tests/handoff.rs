//! 升级交接的 PTY 部分（docs/design/upgrade-handoff.md §6、§10.1 的 H2）：停下 PTY 线程、交出 master，
//! 另一个进程 `pty::adopt` 接着读写；字节不丢不重、不挂断，子进程退出时接手的一方知道。
//!
//! 只起自己的辅助程序（`sotty-term-handoff-helper`），不起 shell。临时文件都在 /private/tmp 下。
#![cfg(target_os = "macos")]

#[path = "../src/bin/sotty-term-handoff-helper/common.rs"]
mod common;

use std::borrow::Cow;
use std::io::{ErrorKind, Read, Write};
use std::os::fd::{AsRawFd, OwnedFd};
use std::os::unix::net::{UnixListener, UnixStream};
use std::os::unix::process::CommandExt;
use std::path::{Path, PathBuf};
use std::process::{Child, Command};
use std::sync::atomic::{AtomicU32, Ordering};
use std::sync::{Arc, mpsc};
use std::time::{Duration, Instant};

use common::*;
use sotty_term::io::{self, PtyMsg};
use sotty_term::pty::{self, Options, Pty, PtySize, Shell};
use sotty_term::sync::FairMutex;

const HELPER: &str = env!("CARGO_BIN_EXE_sotty-term-handoff-helper");

const SIZE: PtySize = PtySize {
    num_lines: 24,
    num_cols: 80,
    cell_width: 8,
    cell_height: 16,
};

const TIMEOUT: Duration = Duration::from_secs(10);

/// /private/tmp 下的临时目录，drop 时删掉。
struct TempDir(PathBuf);

impl TempDir {
    fn new() -> TempDir {
        static N: AtomicU32 = AtomicU32::new(0);
        let dir = PathBuf::from(format!(
            "/private/tmp/sotty-test-handoff-{}-{}",
            std::process::id(),
            N.fetch_add(1, Ordering::Relaxed)
        ));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        TempDir(dir)
    }
}

impl Drop for TempDir {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

/// PTY 上的子进程。测试失败时按进程组杀掉、收尸，不留进程。
struct Kid(u32);

impl Kid {
    /// 等它退出并收尸，最多 `limit`。返回 wait 状态。
    fn reap_within(&self, limit: Duration) -> Option<i32> {
        let deadline = Instant::now() + limit;
        loop {
            let mut status = 0;
            // SAFETY: 只收这个 pid。
            let r = unsafe { libc::waitpid(self.0 as i32, &mut status, libc::WNOHANG) };
            if r == self.0 as i32 {
                return Some(status);
            }
            if r < 0 || Instant::now() >= deadline {
                return None;
            }
            std::thread::sleep(Duration::from_millis(5));
        }
    }
}

impl Drop for Kid {
    fn drop(&mut self) {
        // SAFETY: 只发给自己起的进程组；收过尸的 pid 这里 waitpid 失败，killpg 之前先试一次。
        unsafe {
            if libc::waitpid(self.0 as i32, std::ptr::null_mut(), libc::WNOHANG) == 0 {
                libc::killpg(self.0 as i32, libc::SIGKILL);
                libc::waitpid(self.0 as i32, std::ptr::null_mut(), 0);
            }
        }
    }
}

/// 辅助程序当 PTY 的子进程。
fn spawn_kid(args: &[&str]) -> (Pty, Kid) {
    let options = Options {
        shell: Some(Shell::new(
            HELPER.to_owned(),
            args.iter().map(|a| (*a).to_owned()).collect(),
        )),
        ..Options::default()
    };
    let pty = pty::new(&options, SIZE).unwrap();
    let kid = Kid(pty.child_pid());
    (pty, kid)
}

struct Running {
    handler: Arc<FairMutex<Recorder>>,
    sender: io::PtySender,
    exits: mpsc::Receiver<Option<std::process::ExitStatus>>,
}

fn run(pty: Pty) -> Running {
    let handler = Arc::new(FairMutex::new(Recorder::default()));
    let (tx, exits) = mpsc::channel();
    let (sender, _thread) = io::spawn(pty, handler.clone(), ExitListener(tx), true).unwrap();
    Running {
        handler,
        sender,
        exits,
    }
}

fn wait_for(what: &str, mut done: impl FnMut() -> bool) {
    let deadline = Instant::now() + TIMEOUT;
    while !done() {
        assert!(Instant::now() < deadline, "timed out waiting for {what}");
        std::thread::sleep(Duration::from_millis(2));
    }
}

/// 读端进程：辅助程序的 `reader` 模式，和它连着的 socket。
struct Reader {
    child: Child,
    sock: UnixStream,
}

impl Drop for Reader {
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

impl Reader {
    /// 起读端，把 `ptys` 交给它（读端回 `A` 以后才 drop 这边的 master）。
    fn hand_over(dir: &Path, mode: &str, handoffs: Vec<pty::Handoff>) -> Reader {
        let path = dir.join("sock");
        let listener = UnixListener::bind(&path).unwrap();
        let child = Command::new(HELPER)
            .args(["reader", path.to_str().unwrap(), mode])
            .spawn()
            .unwrap();
        let (mut sock, _) = listener.accept().unwrap();
        sock.set_read_timeout(Some(Duration::from_secs(40)))
            .unwrap();
        write_u64(&mut sock, handoffs.len() as u64).unwrap();
        for h in &handoffs {
            send_fd(&sock, h.master.as_raw_fd(), &h.child_pid.to_le_bytes()).unwrap();
        }
        let mut ack = [0u8; 1];
        sock.read_exact(&mut ack).unwrap();
        assert_eq!(&ack, b"A");
        drop(handoffs);
        Reader { child, sock }
    }

    fn bytes(&mut self) -> Vec<u8> {
        let n = read_u64(&mut self.sock).unwrap() as usize;
        let mut out = vec![0u8; n];
        self.sock.read_exact(&mut out).unwrap();
        out
    }
}

/// 简单的伪随机数，种子打印出来，失败时可以重放。
struct Rng(u64);

impl Rng {
    fn new() -> Rng {
        let seed = std::env::var("SOTTY_HANDOFF_SEED")
            .ok()
            .and_then(|s| s.parse().ok())
            .unwrap_or_else(|| {
                std::time::SystemTime::now()
                    .duration_since(std::time::UNIX_EPOCH)
                    .unwrap()
                    .as_nanos() as u64
                    | 1
            });
        eprintln!("SOTTY_HANDOFF_SEED={seed}");
        Rng(seed)
    }

    fn below(&mut self, n: u64) -> u64 {
        self.0 ^= self.0 << 13;
        self.0 ^= self.0 >> 7;
        self.0 ^= self.0 << 17;
        self.0 % n
    }
}

/// 写端收到了几次 SIGHUP。
fn hangups(marker: &Path) -> usize {
    std::fs::read(marker)
        .map(|b| b.len() / HANGUP_RECORD)
        .unwrap_or(0)
}

/// 写端第一次收到 SIGHUP 时的 [`now_ns`]。
fn first_hangup(marker: &Path) -> Option<u64> {
    let b = std::fs::read(marker).ok()?;
    let record = b.get(..HANGUP_RECORD)?;
    Some(u64::from_le_bytes(record[1..].try_into().unwrap()))
}

/// 起 `panes` 个写端，各自读到随机的位置停下、交出去，读端接着读到结束标记，再让写端以 7 退出：
/// 两边的字节拼起来正好是写端写的，SIGHUP 0 次，读端拿到退出码 7（它不是写端的父进程）。
fn hand_over_and_exit(panes: usize, rounds: usize) {
    const LINES: u64 = 2000;
    let mut rng = Rng::new();
    for round in 0..rounds {
        let dir = TempDir::new();
        let mut kids = Vec::new();
        let mut olds = Vec::new();
        let mut handoffs = Vec::new();
        let mut markers = Vec::new();
        let mut running = Vec::new();
        // 交接点：0 到大约写完的 3/4，多半落在一行中间。写端写到这里停下，等读端发 `go`。
        let splits: Vec<usize> = (0..panes)
            .map(|_| rng.below(LINES * LINE as u64 * 3 / 4) as usize)
            .collect();
        for (i, split) in splits.iter().enumerate() {
            let marker = dir.0.join(format!("hup-{i}"));
            let (pty, kid) = spawn_kid(&[
                "writer",
                &LINES.to_string(),
                &split.to_string(),
                marker.to_str().unwrap(),
                "7",
            ]);
            kids.push(kid);
            markers.push(marker);
            running.push(run(pty));
        }
        for (r, &split) in running.iter().zip(&splits) {
            wait_for("the first part", || r.handler.lock().output.len() >= split);
            let paused = r
                .sender
                .pause::<Pty>()
                .unwrap()
                .recv_timeout(TIMEOUT)
                .unwrap();
            assert!(
                paused.unwritten.is_empty(),
                "round {round}: nothing was typed"
            );
            let old = std::mem::take(&mut r.handler.lock().output);
            assert_eq!(
                old.len(),
                split,
                "round {round}: the writer stops at the split"
            );
            olds.push(old);
            handoffs.push(paused.pty.into_handoff());
            assert!(
                r.exits.try_recv().is_err(),
                "round {round}: a paused PTY reported an exit"
            );
        }

        let mut reader = Reader::hand_over(&dir.0, "exit", handoffs);
        let want = lines(1, LINES);
        for (i, old) in olds.iter().enumerate() {
            let mut all = old.clone();
            let new = reader.bytes();
            assert!(
                !new.is_empty(),
                "round {round} pane {i}: the reader got nothing, so nothing was handed over"
            );
            all.extend(new);
            assert!(
                all == want,
                "round {round} pane {i}: {} bytes before, {} in all, want {}",
                old.len(),
                all.len(),
                want.len()
            );
        }
        for i in 0..panes {
            let status = read_u64(&mut reader.sock).unwrap();
            assert_eq!(status, 7, "round {round} pane {i}: exit status");
        }
        for (i, kid) in kids.iter().enumerate() {
            let status = kid.reap_within(TIMEOUT).expect("the writer exited");
            assert_eq!(libc::WEXITSTATUS(status), 7);
            assert_eq!(
                hangups(&markers[i]),
                0,
                "round {round} pane {i}: the writer got SIGHUP"
            );
        }
    }
}

#[test]
fn a_handed_over_pty_loses_no_bytes_and_reports_the_exit() {
    hand_over_and_exit(1, 20);
}

#[test]
fn fifty_panes_are_handed_over_together() {
    hand_over_and_exit(50, 1);
}

/// 新进程放弃：接过来的 PTY `into_handoff` 再 drop，只关 fd。旧的一边（这里是测试自己留的一份
/// master）接着读写，写端没收到 SIGHUP。
#[test]
fn abandoning_an_adopted_pty_does_not_hang_up() {
    let dir = TempDir::new();
    let marker = dir.0.join("hup");
    // 交接点在第 201 行中间。
    let split = (200 * LINE + 10).to_string();
    let (pty, kid) = spawn_kid(&["writer", "500", &split, marker.to_str().unwrap(), "3"]);
    let r = run(pty);
    wait_for("the first part", || {
        r.handler.lock().output.len() >= 200 * LINE + 10
    });
    let paused = r
        .sender
        .pause::<Pty>()
        .unwrap()
        .recv_timeout(TIMEOUT)
        .unwrap();
    let mut seen = std::mem::take(&mut r.handler.lock().output);
    let handoff = paused.pty.into_handoff();
    let kept: OwnedFd = handoff.master.try_clone().unwrap();
    let mut reader = Reader::hand_over(&dir.0, "abandon", vec![handoff]);
    let new = reader.bytes();
    assert!(!new.is_empty(), "nothing was handed over");
    seen.extend(new);
    assert_eq!(seen, lines(1, 500));
    let mut ack = [0u8; 1];
    reader.sock.read_exact(&mut ack).unwrap();
    assert_eq!(&ack, b"B");
    drop(reader);

    let mut master = std::fs::File::from(kept);
    master.write_all(b"more 10\n").unwrap();
    let want = lines(501, 10);
    let mut got = Vec::new();
    let mut buf = [0u8; 4096];
    let deadline = Instant::now() + TIMEOUT;
    while got.len() < want.len() {
        assert!(
            Instant::now() < deadline,
            "only {} bytes after abandoning",
            got.len()
        );
        match master.read(&mut buf) {
            Ok(n) => got.extend_from_slice(&buf[..n]),
            Err(err) if err.kind() == ErrorKind::WouldBlock => {
                std::thread::sleep(Duration::from_millis(2))
            }
            Err(err) => panic!("{err}"),
        }
    }
    assert_eq!(got, want);
    assert_eq!(hangups(&marker), 0, "abandoning hung up the writer");
    master.write_all(b"exit\n").unwrap();
    let status = kid.reap_within(TIMEOUT).expect("the writer exited");
    assert_eq!(libc::WEXITSTATUS(status), 3);
}

/// 新进程里照常关掉接过来的 pane：挂断写端，线程很快结束（不等它收尸，它不是子进程）。
#[test]
fn dropping_an_adopted_pty_hangs_up() {
    let dir = TempDir::new();
    let marker = dir.0.join("hup");
    // 交接点在第 201 行中间。
    let split = (200 * LINE + 10).to_string();
    let (pty, kid) = spawn_kid(&["writer", "500", &split, marker.to_str().unwrap(), "3"]);
    let r = run(pty);
    wait_for("the first part", || {
        r.handler.lock().output.len() >= 200 * LINE + 10
    });
    let paused = r
        .sender
        .pause::<Pty>()
        .unwrap()
        .recv_timeout(TIMEOUT)
        .unwrap();
    let mut seen = std::mem::take(&mut r.handler.lock().output);
    let mut reader = Reader::hand_over(&dir.0, "drop", vec![paused.pty.into_handoff()]);
    let new = reader.bytes();
    assert!(!new.is_empty(), "nothing was handed over");
    seen.extend(new);
    assert_eq!(seen, lines(1, 500));
    let ms = read_u64(&mut reader.sock).unwrap();
    let sent = read_u64(&mut reader.sock).unwrap();
    // 写端一退出就不再等：远不到宽限期（1 s）。
    assert!(ms < 500, "the PTY thread took {ms} ms to finish");
    // 读端这时还活着，手里另有一份 master：写端退出只能是 drop 发的 SIGHUP，不是内核的挂断。
    let status = kid
        .reap_within(TIMEOUT)
        .expect("the writer exited after the hangup");
    assert_eq!(libc::WEXITSTATUS(status), 129);
    // 关 master 之前先发一次：比关 master 以后 100 ms 的第一次补发早。
    let first = first_hangup(&marker).expect("the writer got SIGHUP");
    let after = Duration::from_nanos(first.saturating_sub(sent));
    assert!(
        after < Duration::from_millis(100),
        "the first SIGHUP came {after:?} after the shutdown"
    );
}

/// 接过来的子进程不理 SIGHUP：drop 补发到宽限期（1 s）就放手，不等它退出，也不杀它。
#[test]
fn dropping_an_adopted_pty_lets_a_stubborn_child_go() {
    let dir = TempDir::new();
    let marker = dir.0.join("hup");
    let (pty, kid) = spawn_kid(&["stubborn", marker.to_str().unwrap()]);
    let r = run(pty);
    wait_for("the child", || {
        r.handler.lock().output.ends_with(b"READY\n")
    });
    let paused = r
        .sender
        .pause::<Pty>()
        .unwrap()
        .recv_timeout(TIMEOUT)
        .unwrap();
    let mut reader = Reader::hand_over(&dir.0, "drop", vec![paused.pty.into_handoff()]);
    assert_eq!(reader.bytes(), END);
    let ms = read_u64(&mut reader.sock).unwrap();
    assert!(
        (1000..3000).contains(&ms),
        "the PTY thread took {ms} ms to finish"
    );
    assert!(hangups(&marker) >= 2, "SIGHUP was not sent again");
    assert_eq!(
        kid.reap_within(Duration::ZERO),
        None,
        "the child is still running"
    );
    // 读端退出，最后几份 master 关掉：子进程读到 EOF，自己退出。
    drop(reader);
    let status = kid.reap_within(TIMEOUT).expect("the child exited");
    assert_eq!(libc::WEXITSTATUS(status), 0);
}

/// 接手时子进程已经退出（交接期间刚好退出）：照样接手，马上报退出，拿不到退出码。
#[test]
fn adopting_a_child_that_already_exited_reports_the_exit() {
    let (pty, kid) = spawn_kid(&["quit", "4"]);
    // 等它退出，不收尸：僵尸的 pid 还占着，和交接时的情况一样登记不上。
    // SAFETY: waitid 只看这个 pid，WNOWAIT 不收尸。
    let r = unsafe {
        let mut info: libc::siginfo_t = std::mem::zeroed();
        libc::waitid(libc::P_PID, kid.0, &mut info, libc::WEXITED | libc::WNOWAIT)
    };
    assert_eq!(r, 0);
    let handoff = pty.into_handoff();
    let adopted = pty::adopt(handoff.master, handoff.child_pid).unwrap();
    let r = run(adopted);
    assert_eq!(r.exits.recv_timeout(TIMEOUT).unwrap(), None);
    kid.reap_within(TIMEOUT).unwrap();
}

/// 停下时写队列里还有输入：原样交还；接着用同一个 PTY 起线程（交接失败、旧进程回退），先把它们
/// 写出去，子进程按原样收到全部输入，退出码照常报，由本进程收尸。
#[test]
fn pausing_returns_unwritten_input_and_the_pty_can_resume() {
    const N: usize = 200_000;
    let (pty, kid) = spawn_kid(&["sink", &N.to_string(), "5"]);
    let r = run(pty);
    wait_for("the sink", || r.handler.lock().output.ends_with(b"READY\n"));
    let input = sink_bytes(N);
    for chunk in input.chunks(4096) {
        r.sender
            .send(PtyMsg::Input(Cow::Owned(chunk.to_vec())))
            .unwrap();
    }
    let paused = r
        .sender
        .pause::<Pty>()
        .unwrap()
        .recv_timeout(TIMEOUT)
        .unwrap();
    assert!(
        !paused.unwritten.is_empty(),
        "the sink sleeps, so input must be waiting"
    );
    assert!(
        input.ends_with(&paused.unwritten),
        "unwritten bytes are the tail of the input"
    );
    assert!(
        format!("{paused:?}").contains(&format!("unwritten_bytes: {}", paused.unwritten.len()))
    );

    let r2 = run(paused.pty);
    r2.sender
        .send(PtyMsg::Input(Cow::Owned(paused.unwritten)))
        .unwrap();
    let want = format!("GOT {N} {:016x}\n", fnv(&input));
    wait_for("the sink's report", || {
        r2.handler.lock().output.ends_with(want.as_bytes())
    });
    let status = r2.exits.recv_timeout(TIMEOUT).unwrap();
    assert_eq!(status.and_then(|s| s.code()), Some(5));
    // 线程 drop 了 Pty，收过尸：再收就是 ECHILD。
    wait_for("the reap", || {
        // SAFETY: 只看这个 pid。
        let r = unsafe { libc::waitpid(kid.0 as i32, std::ptr::null_mut(), libc::WNOHANG) };
        r < 0 && std::io::Error::last_os_error().raw_os_error() == Some(libc::ECHILD)
    });
}

/// 停下时内核里攒着还没取的应答：先取出来排进写队列，随没写出去的字节一起交还。
#[test]
fn pausing_collects_pending_replies() {
    let dir = TempDir::new();
    let marker = dir.0.join("hup");
    let (pty, kid) = spawn_kid(&["writer", "10", "1000000", marker.to_str().unwrap(), "6"]);
    let r = run(pty);
    wait_for("the output", || r.handler.lock().output.ends_with(END));
    // 线程这时闲着：写端写完了，在等输入。
    r.handler.lock().replies.extend_from_slice(b"\x1b[0n");
    let paused = r
        .sender
        .pause::<Pty>()
        .unwrap()
        .recv_timeout(TIMEOUT)
        .unwrap();
    assert_eq!(paused.unwritten, b"\x1b[0n");
    drop(paused);
    drop(kid);
}

/// 接手时给的 pid 不是 PTY 的会话首进程（它退出了，pid 给了别人）：当作已经退出，马上报退出，
/// drop 时不对那个 pid 发信号。接过来的 master 设上 FD_CLOEXEC。
#[test]
fn adopting_a_pid_that_does_not_lead_the_session_reports_an_exit() {
    let dir = TempDir::new();
    let marker = dir.0.join("hup");
    let (pty, kid) = spawn_kid(&["writer", "1", "1000000", marker.to_str().unwrap(), "0"]);
    // 活着、但和这个 PTY 无关的进程，代替拿到了旧 pid 的进程。自成一个进程组：错发的 killpg
    // 会打到它。
    let mut other = Command::new(HELPER)
        .process_group(0)
        .args(["sink", "1", "0"])
        .stdin(std::process::Stdio::piped())
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::null())
        .spawn()
        .unwrap();
    let handoff = pty.into_handoff();
    // 经 SCM_RIGHTS 收到的 fd 不带 FD_CLOEXEC，这里去掉它来模拟。
    // SAFETY: 只改这个 fd 的标记。
    unsafe { libc::fcntl(handoff.master.as_raw_fd(), libc::F_SETFD, 0) };
    let adopted = pty::adopt(handoff.master, other.id()).unwrap();
    // SAFETY: 只读这个 fd 的标记。
    let flags = unsafe { libc::fcntl(adopted.file().as_raw_fd(), libc::F_GETFD) };
    assert_ne!(
        flags & libc::FD_CLOEXEC,
        0,
        "the adopted master is inherited"
    );
    let r = run(adopted);
    assert_eq!(r.exits.recv_timeout(TIMEOUT).unwrap(), None);
    assert!(
        other.try_wait().unwrap().is_none(),
        "the unrelated process was signalled"
    );
    drop(other.stdin.take());
    other.wait().unwrap();
    drop(kid);
}

/// 要的 PTY 类型不对：线程记 error、接着跑，`pause` 的 Receiver 断开。
#[test]
fn pausing_with_the_wrong_type_keeps_running() {
    let dir = TempDir::new();
    let marker = dir.0.join("hup");
    let (pty, kid) = spawn_kid(&["writer", "10", "1000000", marker.to_str().unwrap(), "6"]);
    let r = run(pty);
    assert!(
        r.sender
            .pause::<String>()
            .unwrap()
            .recv_timeout(TIMEOUT)
            .is_err()
    );
    r.sender
        .send(PtyMsg::Input(Cow::Borrowed(b"more 5\n")))
        .unwrap();
    wait_for("more output", || {
        r.handler.lock().output.ends_with(&lines(11, 5))
    });
    r.sender
        .send(PtyMsg::Input(Cow::Borrowed(b"exit\n")))
        .unwrap();
    assert_eq!(
        r.exits
            .recv_timeout(TIMEOUT)
            .unwrap()
            .and_then(|s| s.code()),
        Some(6)
    );
    drop(kid);
}
