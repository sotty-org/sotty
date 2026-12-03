//! 用真实子进程验证 PTY I/O 线程：输出、输入、内核应答、resize、退出码、环境变量、关闭。
#![cfg(unix)]

use std::collections::HashMap;
use std::path::Path;
use std::process::ExitStatus;
use std::sync::Arc;
use std::sync::mpsc::{self, Receiver, Sender};
use std::thread::JoinHandle;
use std::time::{Duration, Instant};

use sotty_core::TermEvent;
use sotty_term::io::{self, PtyHandler, PtyListener, PtyMsg, PtySender};
use sotty_term::pty::{self, Options, PtySize, Shell};
use sotty_term::sync::FairMutex;

const SIZE: PtySize = PtySize {
    num_lines: 24,
    num_cols: 80,
    cell_width: 8,
    cell_height: 16,
};
const TIMEOUT: Duration = Duration::from_secs(5);

/// 看到 `BIGQ` 时应答的字节数：两批加起来超过 [`io::MAX_PENDING_REPLIES`]。
const BIG_REPLY: usize = io::MAX_PENDING_REPLIES * 2 / 3;

/// 记下所有输出；看到 `PING` 就应答一行 `pong`，模拟内核应答能力查询；看到 `BIGQ` 应答
/// [`BIG_REPLY`] 个 `x`。
#[derive(Default)]
struct Recorder {
    output: Vec<u8>,
    replies: Vec<u8>,
    damaged: bool,
    exited: bool,
}

impl PtyHandler for Recorder {
    fn resize(&mut self, _size: sotty_core::GridSize) -> std::io::Result<()> {
        Ok(())
    }
    fn advance(&mut self, bytes: &[u8], _now: Instant) {
        self.output.extend_from_slice(bytes);
        if bytes.windows(4).any(|w| w == b"PING") {
            self.replies.extend_from_slice(b"pong\n");
        }
        if bytes.windows(4).any(|w| w == b"BIGQ") {
            self.replies.resize(self.replies.len() + BIG_REPLY, b'x');
        }
        self.damaged = true;
    }

    fn take_replies(&mut self, out: &mut Vec<u8>) {
        out.append(&mut self.replies);
    }

    fn drain_events(&mut self, out: &mut Vec<TermEvent>) {
        if std::mem::take(&mut self.damaged) {
            out.push(TermEvent::Damage);
        }
        if self.exited {
            out.push(TermEvent::Bell);
            self.exited = false;
        }
    }

    fn tick(&mut self, _now: Instant) -> Option<Instant> {
        None
    }

    fn on_child_exit(&mut self) {
        self.exited = true;
    }
}

#[derive(Debug)]
enum Note {
    Wakeup,
    Events(Vec<TermEvent>),
    Exit(Option<ExitStatus>),
}

struct Listener(Sender<Note>);

impl PtyListener for Listener {
    fn wakeup(&self) {
        let _ = self.0.send(Note::Wakeup);
    }

    fn events(&self, events: Vec<TermEvent>) {
        let _ = self.0.send(Note::Events(events));
    }

    fn child_exit(&self, status: Option<ExitStatus>) {
        let _ = self.0.send(Note::Exit(status));
    }
}

struct Running {
    handler: Arc<FairMutex<Recorder>>,
    sender: PtySender,
    notes: Receiver<Note>,
    thread: JoinHandle<()>,
    child_pid: u32,
    probe: pty::ForegroundProbe,
}

fn spawn_sh(script: &str, env: &[(&str, &str)]) -> Running {
    spawn("/bin/sh", &["-c", script], env)
}

fn spawn(program: &str, args: &[&str], env: &[(&str, &str)]) -> Running {
    let options = Options {
        shell: Some(Shell::new(
            program.into(),
            args.iter().map(|arg| arg.to_string()).collect(),
        )),
        drain_on_exit: true,
        env: env
            .iter()
            .map(|(k, v)| (k.to_string(), v.to_string()))
            .collect::<HashMap<_, _>>(),
        ..Default::default()
    };
    let pty = pty::new(&options, SIZE).expect("spawn pty");
    let child_pid = pty.child_pid();
    let probe = pty.foreground_probe().expect("probe");
    let handler = Arc::new(FairMutex::new(Recorder::default()));
    let (tx, notes) = mpsc::channel();
    let (sender, thread) = io::spawn(pty, handler.clone(), Listener(tx), true).expect("spawn io");
    Running {
        handler,
        sender,
        notes,
        thread,
        child_pid,
        probe,
    }
}

impl Running {
    /// 等子进程退出，返回退出状态和全部输出。
    fn wait_exit(self) -> (Option<ExitStatus>, String) {
        let (status, output, _) = self.wait_exit_with_notes();
        (status, output)
    }

    /// 同上，另外返回退出之前收到的所有通知。
    fn wait_exit_with_notes(self) -> (Option<ExitStatus>, String, Vec<Note>) {
        let deadline = Instant::now() + TIMEOUT;
        let mut notes = Vec::new();
        let status = loop {
            let left = deadline.saturating_duration_since(Instant::now());
            match self
                .notes
                .recv_timeout(left)
                .expect("child did not exit in time")
            {
                Note::Exit(status) => break status,
                note => notes.push(note),
            }
        };
        self.thread.join().expect("io thread panicked");
        let output = String::from_utf8_lossy(&self.handler.lock().output).into_owned();
        (status, output, notes)
    }
}

/// exec 失败（程序不存在）要报给调用方，不能当成功。std 用一个 CLOEXEC 管道把 exec 的错误报回
/// 父进程，pre_exec 只给继承来的 fd 设 CLOEXEC、不 close 它们，这个管道才留得住
/// （`pty/unix.rs` 的 `inherited_fd_end` 一带）。
#[test]
fn a_shell_that_cannot_start_is_an_error() {
    let options = Options {
        shell: Some(Shell::new(
            "/nonexistent/sotty-test-shell".into(),
            Vec::new(),
        )),
        ..Default::default()
    };
    match pty::new(&options, SIZE) {
        Ok(pty) => {
            let pid = pty.child_pid();
            io::drop_in_background(pty);
            panic!("spawning a missing program succeeded (pid {pid})");
        }
        Err(err) => assert_eq!(err.kind(), std::io::ErrorKind::NotFound, "{err}"),
    }
}

#[test]
fn reads_output_and_reports_exit_code() {
    let (status, output) = spawn_sh("printf hello; exit 3", &[]).wait_exit();
    assert!(output.contains("hello"), "output: {output:?}");
    assert_eq!(status.and_then(|s| s.code()), Some(3));
}

#[test]
fn damage_becomes_wakeup_and_child_exit_reaches_core() {
    let (_, _, notes) = spawn_sh("printf hi", &[]).wait_exit_with_notes();
    assert!(
        notes.iter().any(|n| matches!(n, Note::Wakeup)),
        "notes: {notes:?}"
    );
    // Damage 只能变成 wakeup，不能混进事件列表。
    let events: Vec<_> = notes
        .iter()
        .filter_map(|n| match n {
            Note::Events(events) => Some(events),
            _ => None,
        })
        .flatten()
        .collect();
    assert!(!events.contains(&&TermEvent::Damage), "events: {events:?}");
    // on_child_exit 产生的事件要在 child_exit 通知之前送到。
    assert!(events.contains(&&TermEvent::Bell), "events: {events:?}");
}

#[test]
fn writes_input_from_main_thread() {
    let run = spawn_sh(r#"read -r x; printf "in:%s" "$x""#, &[]);
    run.sender
        .send(PtyMsg::Input(b"hello\n".as_slice().into()))
        .unwrap();
    let (_, output) = run.wait_exit();
    assert!(output.contains("in:hello"), "output: {output:?}");
}

#[test]
fn handler_replies_are_written_back_to_pty() {
    let (_, output) = spawn_sh(r#"printf PING; read -r x; printf "got:%s" "$x""#, &[]).wait_exit();
    assert!(output.contains("got:pong"), "output: {output:?}");
}

/// 应答写出去以后不再算在积压里：三批大应答一批一批读完，加起来超过上限也一批都不丢。
#[test]
fn written_replies_no_longer_count_against_the_cap() {
    let script = format!(
        "stty raw -echo; for i in 1 2 3; do printf BIGQ; head -c {BIG_REPLY} >/dev/null; \
         printf got$i; done; stty sane"
    );
    let (_, output) = spawn_sh(&script, &[]).wait_exit();
    assert!(
        output.contains("BIGQgot1BIGQgot2BIGQgot3"),
        "output: {output:?}"
    );
}

#[test]
fn flush_replies_writes_replies_queued_from_main_thread() {
    // 子进程只等输入、不再输出，所以应答只能靠 FlushReplies 送出去。
    let run = spawn_sh(r#"read -r x; printf "got:%s" "$x""#, &[]);
    run.handler.lock().replies.extend_from_slice(b"flushed\n");
    run.sender.send(PtyMsg::FlushReplies).unwrap();
    let (_, output) = run.wait_exit();
    assert!(output.contains("got:flushed"), "output: {output:?}");
}

#[test]
fn resize_reaches_child() {
    let run = spawn_sh("sleep 0.3; stty size", &[]);
    let size = PtySize {
        num_lines: 40,
        num_cols: 100,
        ..SIZE
    };
    run.sender.send(PtyMsg::Resize(size)).unwrap();
    let (_, output) = run.wait_exit();
    assert!(output.contains("40 100"), "output: {output:?}");
}

#[test]
fn injects_sotty_env_and_not_alacritty_ids() {
    let script =
        r#"printf "%s|%s|%s" "$SOTTY_PANE_ID" "${ALACRITTY_WINDOW_ID-unset}" "${WINDOWID-unset}""#;
    let (_, output) = spawn_sh(script, &[("SOTTY_PANE_ID", "pane-1")]).wait_exit();
    // 如果测试本身跑在 alacritty 里，这两个变量会从父进程继承下来，那就只检查 SOTTY_PANE_ID。
    if std::env::var_os("ALACRITTY_WINDOW_ID").is_none() && std::env::var_os("WINDOWID").is_none() {
        assert!(output.contains("pane-1|unset|unset"), "output: {output:?}");
    } else {
        assert!(output.contains("pane-1|"), "output: {output:?}");
    }
}

/// 子进程只继承 0、1、2：app 里不带 CLOEXEC 的 fd（Metal 的缓存文件就是这样打开的，见
/// docs/design/sotty-app.md §2.2）不能漏给 shell。低号、高号各开一个；父进程自己的不动。
#[test]
fn the_child_inherits_only_stdio() {
    // SAFETY: open、dup2、fcntl、close 只操作这里新开的 fd。
    let (low, high) = unsafe {
        let low = libc::open(c"/dev/null".as_ptr(), libc::O_RDONLY);
        assert!(low >= 3, "open: {}", std::io::Error::last_os_error());
        let high = libc::dup2(low, 900);
        assert_eq!(high, 900, "dup2: {}", std::io::Error::last_os_error());
        (low, high)
    };
    let script = format!(
        "for n in {low} {high}; do if [ -e /dev/fd/$n ]; then echo open:$n; fi; done; echo end"
    );
    let (_, output) = spawn_sh(&script, &[]).wait_exit();
    assert!(output.contains("end"), "{output:?}");
    assert!(
        !output.contains("open:"),
        "leaked into the child: {output:?}"
    );
    for fd in [low, high] {
        // SAFETY: 同上。
        let flags = unsafe { libc::fcntl(fd, libc::F_GETFD) };
        assert_eq!(flags & libc::FD_CLOEXEC, 0, "fd {fd} changed in the parent");
        unsafe { libc::close(fd) };
    }
}

#[test]
fn foreground_probe_sees_child_process_group() {
    let run = spawn_sh("sleep 0.5", &[]);
    // 子进程 setsid 之后自己就是进程组长。
    assert_eq!(run.probe.pgid(), Some(run.child_pid as i32));
    run.wait_exit();
}

/// macOS 上 PTY 线程是 user-initiated；起它的线程（这里是测试线程，app 里是主线程）的 QoS 不变。
#[cfg(target_os = "macos")]
#[test]
fn the_pty_thread_runs_at_user_initiated() {
    use std::os::unix::thread::JoinHandleExt;
    // qos_class_t 没有实现 PartialEq，按数值比。
    const INITIATED: u32 = libc::qos_class_t::QOS_CLASS_USER_INITIATED as u32;
    fn qos(thread: libc::pthread_t) -> u32 {
        let mut class = libc::qos_class_t::QOS_CLASS_UNSPECIFIED;
        let mut relative = 0;
        // SAFETY: thread 是活着的线程，两个出参都有效。
        let rc = unsafe { libc::pthread_get_qos_class_np(thread, &mut class, &mut relative) };
        assert_eq!(rc, 0);
        class as u32
    }
    // SAFETY: 取本线程的句柄。
    let me = unsafe { libc::pthread_self() };
    let before = qos(me);
    assert_ne!(before, INITIATED);

    let run = spawn_sh("sleep 30", &[]);
    // 线程一起来就设，设之前读到的是 unspecified，等它设好。
    let deadline = Instant::now() + TIMEOUT;
    while qos(run.thread.as_pthread_t()) != INITIATED {
        assert!(
            Instant::now() < deadline,
            "the PTY thread never became user-initiated"
        );
        std::thread::sleep(Duration::from_millis(10));
    }
    assert_eq!(qos(me), before);
    run.sender.send(PtyMsg::Shutdown).unwrap();
    run.thread.join().expect("io thread panicked");
}

#[test]
fn shutdown_hangs_up_child_and_joins() {
    let run = spawn_sh("sleep 30", &[]);
    let started = Instant::now();
    run.sender.send(PtyMsg::Shutdown).unwrap();
    run.thread.join().expect("io thread panicked");
    // drop Pty 时发了 SIGHUP，sleep 应该马上退出，而不是等 30 秒。
    assert!(
        started.elapsed() < Duration::from_secs(3),
        "took {:?}",
        started.elapsed()
    );
    assert!(
        run.sender
            .send(PtyMsg::Input(b"x".as_slice().into()))
            .is_err()
    );
}

/// `PtyTracker` 等的是 `Pty` 的 drop 返回：子进程半秒内不理挂断，PTY 线程收完尸之前一直算数，
/// `wait` 等到它为止。
#[test]
fn the_tracker_waits_until_the_child_is_reaped() {
    let options = Options {
        shell: Some(Shell::new(
            "/bin/sh".into(),
            vec![
                "-c".into(),
                "trap '' HUP; echo ready; sleep 0.5; trap - HUP; exec sleep 30".into(),
            ],
        )),
        ..Default::default()
    };
    let pty = pty::new(&options, SIZE).expect("spawn pty");
    let handler = Arc::new(FairMutex::new(Recorder::default()));
    let (tx, _notes) = mpsc::channel();
    let tracker = io::PtyTracker::default();
    let (sender, _thread) =
        io::spawn_tracked(pty, handler.clone(), Listener(tx), true, &tracker).expect("spawn io");
    wait_output(&handler, "ready");
    let started = Instant::now();
    sender.send(PtyMsg::Shutdown).unwrap();
    assert_eq!(tracker.wait(started + Duration::from_millis(200)), 1);
    assert_eq!(tracker.wait(started + TIMEOUT), 0);
    let waited = started.elapsed();
    assert!(
        waited >= Duration::from_millis(300),
        "returned after {waited:?}"
    );
}

/// 等输出里出现 `needle`，返回到那时为止的全部输出。
fn wait_output(handler: &FairMutex<Recorder>, needle: &str) -> String {
    let deadline = Instant::now() + TIMEOUT;
    loop {
        let output = String::from_utf8_lossy(&handler.lock().output).into_owned();
        if output.contains(needle) {
            return output;
        }
        assert!(
            Instant::now() < deadline,
            "never saw {needle:?}: {output:?}"
        );
        std::thread::sleep(Duration::from_millis(20));
    }
}

/// 等线程结束，最多等 `limit`。
fn joins_within(thread: &JoinHandle<()>, limit: Duration) -> bool {
    let deadline = Instant::now() + limit;
    while !thread.is_finished() && Instant::now() < deadline {
        std::thread::sleep(Duration::from_millis(10));
    }
    thread.is_finished()
}

/// 杀掉输出里 `PID=<n>` 报出来的进程所在的进程组（测试留下的后台作业）。
fn kill_reported(output: &str) {
    for pid in output.split("PID=").skip(1).filter_map(|rest| {
        rest.chars()
            .take_while(char::is_ascii_digit)
            .collect::<String>()
            .parse::<i32>()
            .ok()
    }) {
        unsafe { libc::killpg(pid, libc::SIGKILL) };
    }
}

/// #5：在交互式 zsh 里输入 `input`（要输出 `READY`），然后关 tab，PTY 线程要在 1 s 内结束。
///
/// zsh 用 `-f` 起，不读用户的 rc；`HISTFILE` 指向临时文件，不碰用户的历史。输入里写成
/// `RE''ADY`，免得回显的命令行先匹配上。
fn hangup_ends_zsh(input: &str) {
    if !Path::new("/bin/zsh").exists() {
        eprintln!("skipped: no /bin/zsh");
        return;
    }
    let hist = tempfile_path("zsh-hist");
    let Running {
        handler,
        sender,
        thread,
        child_pid,
        probe,
        ..
    } = spawn(
        "/bin/zsh",
        &["-f", "-i"],
        &[("HISTFILE", hist.to_str().unwrap())],
    );
    sender
        .send(PtyMsg::Input(format!("{input}\n").into_bytes().into()))
        .unwrap();
    let output = wait_output(&handler, "READY");
    let started = Instant::now();
    // 和 sotty-app 的 `Pane::drop` 一样：发 Shutdown，同时关掉 probe 持有的 master dup。
    // probe 不关的话 master 还开着，终端不会挂断（`Pty::foreground_probe` 的文档）。
    sender.send(PtyMsg::Shutdown).unwrap();
    drop(probe);
    let joined = joins_within(&thread, Duration::from_secs(1));
    let took = started.elapsed();
    kill_reported(&output);
    if !joined {
        unsafe { libc::killpg(child_pid as i32, libc::SIGKILL) };
    }
    let _ = std::fs::remove_file(&hist);
    assert!(joined, "PTY thread still running {took:?} after shutdown");
}

fn tempfile_path(tag: &str) -> std::path::PathBuf {
    use std::sync::atomic::{AtomicUsize, Ordering};
    static NEXT: AtomicUsize = AtomicUsize::new(0);
    std::env::temp_dir().join(format!(
        "sotty-test-{tag}-{}-{}",
        std::process::id(),
        NEXT.fetch_add(1, Ordering::Relaxed)
    ))
}

#[test]
fn hangup_ends_zsh_with_a_background_job() {
    hangup_ends_zsh("sleep 30 & echo PID=$! RE''ADY");
}

#[test]
fn hangup_ends_zsh_with_a_disowned_job() {
    hangup_ends_zsh("sleep 30 &! echo PID=$! RE''ADY");
}

/// 修之前卡住：zsh 停在退出途中（`ps` 显示 `?Es`），因为没人读 master。
#[test]
fn hangup_ends_zsh_with_a_nohup_job() {
    hangup_ends_zsh("nohup sleep 30 >/dev/null 2>&1 & echo PID=$! RE''ADY");
}

/// 修之前卡住：zsh 不理 SIGHUP，一直读 tty。关掉 master 后它读到 EOF 退出。
#[test]
fn hangup_ends_zsh_that_ignores_sighup() {
    hangup_ends_zsh("trap '' HUP; echo RE''ADY");
}

/// 修之前卡住，连 SIGKILL 都解不开。前台的程序自己忽略 SIGHUP，会活下来（这是它的选择），
/// 但 zsh 要能退出。
#[test]
fn hangup_ends_zsh_running_a_program_that_ignores_sighup() {
    hangup_ends_zsh(r#"sh -c 'trap "" HUP; echo PID=$$ RE""ADY; while :; do sleep 1; done'"#);
}

/// 子进程忽略 SIGHUP、又不碰 tty：挂断对它没用，PTY 线程会一直 wait。过了宽限期也不发
/// SIGKILL（用户定的）。这时内核和 scrollback 要已经放掉，卡住的只剩线程本身。
#[test]
fn a_child_that_outlives_the_hangup_does_not_hold_the_core() {
    let Running {
        handler,
        sender,
        thread,
        child_pid,
        probe,
        ..
    } = spawn_sh("trap '' HUP; echo READY; exec sleep 60", &[]);
    wait_output(&handler, "READY");
    let core = Arc::downgrade(&handler);
    drop(handler);
    sender.send(PtyMsg::Shutdown).unwrap();
    drop(probe);
    let deadline = Instant::now() + Duration::from_secs(1);
    while core.strong_count() > 0 && Instant::now() < deadline {
        std::thread::sleep(Duration::from_millis(10));
    }
    let released = core.strong_count() == 0;
    // 挂断之后等满宽限期（1 s）再多等一会儿：只记 warn，不发 SIGKILL，子进程还活着。
    std::thread::sleep(Duration::from_millis(1500));
    let alive = unsafe { libc::kill(child_pid as i32, 0) } == 0;
    let still_waiting = !thread.is_finished();
    unsafe { libc::killpg(child_pid as i32, libc::SIGKILL) };
    assert!(released, "the PTY thread still holds the core");
    assert!(alive, "the child was killed after the grace period");
    assert!(still_waiting, "the child should have outlived the hangup");
    assert!(
        joins_within(&thread, TIMEOUT),
        "PTY thread did not end after SIGKILL"
    );
}

/// 经 `/usr/bin/login` 起用户的登录 shell（`shell: None` 的默认路径），确认注入的环境变量
/// 没有被 login 丢掉。login 是 setuid 程序，`ps eww` 读不到它后代的环境，所以让 shell
/// 自己把环境写进临时文件。会跑真实的 login 和 /etc 下的 zsh 配置，所以默认不跑：
/// `cargo test -p sotty-term --test pty_io -- --ignored login_shell`
///
/// 不读用户的 rc，也不写用户的历史。login 会把 HOME 改回用户的真实目录，所以隔离只靠
/// ZDOTDIR：zsh 读这里的 rc；/etc/zshrc 把 HISTFILE 设成 `$ZDOTDIR/.zsh_history`，这里的 rc
/// 再 unset 掉。TERM_PROGRAM 用测试值，/etc/zshrc 不会 source 哪个终端自己的 rc。
#[test]
#[ignore = "启动真实的登录 shell，依赖本机配置"]
fn login_shell_keeps_injected_env() {
    let root = tempfile_path("login-env");
    let zdot = root.join("zdot");
    std::fs::create_dir_all(&zdot).unwrap();
    std::fs::write(zdot.join(".zshrc"), "unset HISTFILE\n").unwrap();
    let out = root.join("env");
    let options = Options {
        shell: None,
        drain_on_exit: true,
        env: HashMap::from([
            ("SOTTY_PANE_ID".to_owned(), "pane-login".to_owned()),
            ("SOTTY_TOKEN".to_owned(), "token-login".to_owned()),
            ("TERM_PROGRAM".to_owned(), "sotty-test".to_owned()),
            ("ZDOTDIR".to_owned(), zdot.to_str().unwrap().to_owned()),
        ]),
        ..Default::default()
    };
    let pty = pty::new(&options, SIZE).expect("spawn login shell");
    let handler = Arc::new(FairMutex::new(Recorder::default()));
    let (tx, notes) = mpsc::channel();
    let (sender, thread) = io::spawn(pty, handler.clone(), Listener(tx), true).unwrap();
    let command = format!(
        // macOS 的 printenv 只认一个变量名，所以用 printf。
        "printf '%s\\n' \"${{SOTTY_PANE_ID-<unset>}}\" \"${{SOTTY_TOKEN-<unset>}}\" \"${{TERM_PROGRAM-<unset>}}\" \"${{HISTFILE-<unset>}}\" > '{}'; exit\n",
        out.display()
    );
    sender
        .send(PtyMsg::Input(command.into_bytes().into()))
        .unwrap();

    let deadline = Instant::now() + Duration::from_secs(15);
    loop {
        let left = deadline.saturating_duration_since(Instant::now());
        if let Note::Exit(_) = notes.recv_timeout(left).expect("login shell did not exit") {
            break;
        }
    }
    thread.join().unwrap();
    let env = std::fs::read_to_string(&out).unwrap_or_else(|err| {
        let output = String::from_utf8_lossy(&handler.lock().output).into_owned();
        panic!("no env file ({err}); shell output: {output:?}")
    });
    let zdot_hist = zdot.join(".zsh_history").exists();
    let _ = std::fs::remove_dir_all(&root);
    // HISTFILE 没设，说明读了这里的 rc（不然 /etc/zshrc 会设成 ZDOTDIR 下的文件），退出时哪里都不写。
    assert_eq!(
        env.lines().collect::<Vec<_>>(),
        ["pane-login", "token-login", "sotty-test", "<unset>"]
    );
    assert!(!zdot_hist, "the shell wrote a history file under ZDOTDIR");
}

/// review #4：drop 会阻塞的值交给后台线程，调用方立刻返回，drop 稍后在别的线程上完成。
#[test]
fn drop_in_background_does_not_block_the_caller() {
    struct SlowDrop(Sender<std::thread::ThreadId>);
    impl Drop for SlowDrop {
        fn drop(&mut self) {
            std::thread::sleep(Duration::from_millis(500));
            let _ = self.0.send(std::thread::current().id());
        }
    }

    let (tx, rx) = mpsc::channel();
    let started = Instant::now();
    io::drop_in_background(SlowDrop(tx));
    assert!(
        started.elapsed() < Duration::from_millis(100),
        "caller blocked for {:?}",
        started.elapsed()
    );
    let dropped_on = rx
        .recv_timeout(TIMEOUT)
        .expect("value is dropped eventually");
    assert_ne!(dropped_on, std::thread::current().id());
}

/// 真实 PTY 验证：尺寸在输入前生效，应用看到同一个行列，receipt 仅确认 PTY 写入。
#[test]
fn guarded_resize_and_input_reach_the_real_child_in_order() {
    use sotty_term::input::{InputAuthority, InputStatus};
    let run = spawn_sh(
        r#"stty -echo; printf READY; read -r x; printf 'got:%s\n' "$x"; stty size"#,
        &[],
    );
    wait_output(&run.handler, "READY");
    let authority = InputAuthority::new(1024);
    let permit = authority.permit();
    let resize = run
        .sender
        .guarded_resize(
            sotty_core::GridSize {
                cols: 41,
                rows: 13,
                cell_width_px: 8,
                cell_height_px: 16,
            },
            &permit,
        )
        .unwrap();
    let input = run
        .sender
        .guarded_input(b"phone\n".to_vec(), &permit)
        .unwrap();
    let (_, output) = run.wait_exit();
    assert!(output.contains("got:phone"), "{output:?}");
    assert!(output.contains("13 41"), "{output:?}");
    assert_eq!(resize.status(), InputStatus::Written { bytes: 0 });
    assert_eq!(input.status(), InputStatus::Written { bytes: 6 });
}
