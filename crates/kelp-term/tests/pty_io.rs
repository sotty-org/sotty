//! 用真实子进程验证 PTY I/O 线程：输出、输入、内核应答、resize、退出码、环境变量、关闭。
#![cfg(unix)]

use std::collections::HashMap;
use std::process::ExitStatus;
use std::sync::Arc;
use std::sync::mpsc::{self, Receiver, Sender};
use std::thread::JoinHandle;
use std::time::{Duration, Instant};

use kelp_core::TermEvent;
use kelp_term::io::{self, PtyHandler, PtyListener, PtyMsg, PtySender};
use kelp_term::pty::{self, Options, PtySize, Shell};
use kelp_term::sync::FairMutex;

const SIZE: PtySize = PtySize {
    num_lines: 24,
    num_cols: 80,
    cell_width: 8,
    cell_height: 16,
};
const TIMEOUT: Duration = Duration::from_secs(5);

/// 记下所有输出；看到 `PING` 就应答一行 `pong`，模拟内核应答能力查询。
#[derive(Default)]
struct Recorder {
    output: Vec<u8>,
    replies: Vec<u8>,
    damaged: bool,
    exited: bool,
}

impl PtyHandler for Recorder {
    fn advance(&mut self, bytes: &[u8], _now: Instant) {
        self.output.extend_from_slice(bytes);
        if bytes.windows(4).any(|w| w == b"PING") {
            self.replies.extend_from_slice(b"pong\n");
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
    let options = Options {
        shell: Some(Shell::new(
            "/bin/sh".into(),
            vec!["-c".into(), script.into()],
        )),
        drain_on_exit: true,
        env: env
            .iter()
            .map(|(k, v)| (k.to_string(), v.to_string()))
            .collect::<HashMap<_, _>>(),
        ..Default::default()
    };
    let pty = pty::new(&options, SIZE).expect("spawn pty");
    let child_pid = pty.child().id();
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
            "/nonexistent/kelp-test-shell".into(),
            Vec::new(),
        )),
        ..Default::default()
    };
    match pty::new(&options, SIZE) {
        Ok(pty) => {
            let pid = pty.child().id();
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
fn injects_kelp_env_and_not_alacritty_ids() {
    let script =
        r#"printf "%s|%s|%s" "$KELP_PANE_ID" "${ALACRITTY_WINDOW_ID-unset}" "${WINDOWID-unset}""#;
    let (_, output) = spawn_sh(script, &[("KELP_PANE_ID", "pane-1")]).wait_exit();
    // 如果测试本身跑在 alacritty 里，这两个变量会从父进程继承下来，那就只检查 KELP_PANE_ID。
    if std::env::var_os("ALACRITTY_WINDOW_ID").is_none() && std::env::var_os("WINDOWID").is_none() {
        assert!(output.contains("pane-1|unset|unset"), "output: {output:?}");
    } else {
        assert!(output.contains("pane-1|"), "output: {output:?}");
    }
}

/// 子进程只继承 0、1、2：app 里不带 CLOEXEC 的 fd（Metal 的缓存文件就是这样打开的，见
/// docs/design/kelp-app.md §2.2）不能漏给 shell。低号、高号各开一个；父进程自己的不动。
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

/// 经 `/usr/bin/login` 起用户的登录 shell（`shell: None` 的默认路径），确认注入的环境变量
/// 没有被 login 丢掉。login 是 setuid 程序，`ps eww` 读不到它后代的环境，所以让 shell
/// 自己把环境写进临时文件。会加载用户的 shell 配置，所以默认不跑：
/// `cargo test -p kelp-term --test pty_io -- --ignored login_shell`
#[test]
#[ignore = "启动用户的登录 shell，依赖本机配置"]
fn login_shell_keeps_injected_env() {
    let out = std::env::temp_dir().join(format!("kelp-login-env-{}", std::process::id()));
    let _ = std::fs::remove_file(&out);
    let options = Options {
        shell: None,
        drain_on_exit: true,
        env: HashMap::from([
            ("KELP_PANE_ID".to_owned(), "pane-login".to_owned()),
            ("KELP_TOKEN".to_owned(), "token-login".to_owned()),
            ("TERM_PROGRAM".to_owned(), "Kelp".to_owned()),
        ]),
        ..Default::default()
    };
    let pty = pty::new(&options, SIZE).expect("spawn login shell");
    let handler = Arc::new(FairMutex::new(Recorder::default()));
    let (tx, notes) = mpsc::channel();
    let (sender, thread) = io::spawn(pty, handler.clone(), Listener(tx), true).unwrap();
    let command = format!(
        // macOS 的 printenv 只认一个变量名，所以用 printf。
        "printf '%s\\n' \"${{KELP_PANE_ID-<unset>}}\" \"${{KELP_TOKEN-<unset>}}\" \"${{TERM_PROGRAM-<unset>}}\" > '{}'; exit\n",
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
    let _ = std::fs::remove_file(&out);
    assert_eq!(
        env.lines().collect::<Vec<_>>(),
        ["pane-login", "token-login", "Kelp"]
    );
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
