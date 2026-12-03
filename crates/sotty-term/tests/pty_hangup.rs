//! 关 PTY（关 tab）时的挂断：默认的 login 启动方式下，刚开出来就关的，子进程的进程组要在几秒内
//! 清空，不能留下 login 和还没 exec 的 zsh；会话首进程不转发 SIGHUP 时，前台作业也要挂断
//! （`Drop for Pty` 的注释）。
#![cfg(target_os = "macos")]

use std::collections::HashMap;
use std::io::Read;
use std::path::{Path, PathBuf};
use std::thread::JoinHandle;
use std::time::{Duration, Instant};

use sotty_term::pty::{self, Options, PtySize};

const SIZE: PtySize = PtySize {
    num_lines: 24,
    num_cols: 80,
    cell_width: 8,
    cell_height: 16,
};

/// 进程组清空的期限：正常是几十 ms，补发 SIGHUP 的那种约 100 ms。
const GONE_WITHIN: Duration = Duration::from_secs(3);

/// 进程组 SIGKILL 以后，drop 的线程要在这么久里结束。
const KILLED_DROP_RETURNS_WITHIN: Duration = Duration::from_secs(5);

/// 进程组里还有没有进程。login 是 setuid 的，kill 0 可能返回 EPERM，也算还在。
fn group_alive(pgid: i32) -> bool {
    // SAFETY: 信号 0 只做检查。
    let r = unsafe { libc::killpg(pgid, 0) };
    r == 0 || std::io::Error::last_os_error().raw_os_error() == Some(libc::EPERM)
}

/// 临时的 ZDOTDIR：zsh 读的 rc 在这里，不读用户的；`.zshrc` 清掉 `HISTFILE`，不写历史。HOME 也给了
/// 临时目录，但走 login 时不起作用：【实测】（macOS 27，2026-10-27）login 把它换回用户真实的家目录，
/// ZDOTDIR、HISTFILE 这些照常传下去。所以挡住用户文件的是 ZDOTDIR，不是 HOME。
fn env(root: &Path) -> HashMap<String, String> {
    let home = root.join("home");
    let zdot = root.join("zdot");
    std::fs::create_dir_all(&home).unwrap();
    std::fs::create_dir_all(&zdot).unwrap();
    std::fs::write(zdot.join(".zshrc"), "unset HISTFILE\nPS1='%# '\n").unwrap();
    [
        ("HOME", home.as_path()),
        ("ZDOTDIR", zdot.as_path()),
        ("HISTFILE", &root.join("hist")),
        // /etc/zshrc 会按它 source 终端自己的 rc（Apple Terminal 的会存会话）。
        ("TERM_PROGRAM", Path::new("sotty-test")),
    ]
    .into_iter()
    .map(|(k, v)| (k.to_owned(), v.to_str().unwrap().to_owned()))
    .collect()
}

/// 线程在 `limit` 内结束了没有。没结束的不 join：drop 改坏了（变异核对）可能永远不返回，
/// 测试要报失败而不是卡住；线程随测试进程一起结束。
fn joins_within(thread: &JoinHandle<()>, limit: Duration) -> bool {
    let deadline = Instant::now() + limit;
    while !thread.is_finished() && Instant::now() < deadline {
        std::thread::sleep(Duration::from_millis(10));
    }
    thread.is_finished()
}

fn temp_root() -> PathBuf {
    let root = std::env::temp_dir().join(format!("sotty-test-pty-hangup-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&root);
    root
}

/// spawn 之后 0–40 ms 内 drop（实测 4–24 ms 最容易卡住），每次都要在期限内清空进程组。
/// 卡住的 drop 在另一个线程里 wait，测试按进程组 SIGKILL 把它放出来再报失败。
#[test]
fn a_pty_dropped_right_after_spawn_leaves_no_processes() {
    let shell = pty::default_shell();
    if shell != Path::new("/bin/zsh") {
        eprintln!("skipped: the default shell is {shell:?}, not /bin/zsh");
        return;
    }
    let root = temp_root();
    let options = Options {
        env: env(&root),
        ..Options::default()
    };
    let mut stuck = Vec::new();
    for delay_ms in (0..=40).step_by(2) {
        let pty = pty::new(&options, SIZE).unwrap();
        let pgid = pty.child_pid() as i32;
        std::thread::sleep(Duration::from_millis(delay_ms));
        let dropper = std::thread::spawn(move || drop(pty));
        let started = Instant::now();
        while group_alive(pgid) && started.elapsed() < GONE_WITHIN {
            std::thread::sleep(Duration::from_millis(10));
        }
        if group_alive(pgid) {
            stuck.push(delay_ms);
            // SAFETY: 只杀这个测试自己起的进程组。
            unsafe { libc::killpg(pgid, libc::SIGKILL) };
        }
        assert!(
            joins_within(&dropper, KILLED_DROP_RETURNS_WITHIN),
            "the drop after {delay_ms} ms did not return"
        );
        dropper.join().unwrap();
        assert!(!group_alive(pgid), "process group {pgid} survived SIGKILL");
    }
    let _ = std::fs::remove_dir_all(&root);
    assert!(
        stuck.is_empty(),
        "processes left behind when dropped after {stuck:?} ms"
    );
}

/// 子进程过一阵子才能被 SIGHUP 杀掉（模拟 login 很晚才 fork 出 zsh，前几次挂断都早于它出生）：
/// 先忽略 SIGHUP，过 `after_ms` 恢复默认，再 exec 一个不碰 tty 的 sleep。drop 要一直补发，
/// 宽限期里（0.5 s）和宽限期以后（1.5 s）都能挂断它，不能一直等到 sleep 结束。
#[test]
fn a_child_that_can_only_be_hung_up_late_still_is() {
    for after_ms in [500, 1500] {
        let script = format!(
            "trap '' HUP; sleep {}; trap - HUP; exec sleep 30",
            after_ms as f64 / 1000.0
        );
        let options = Options {
            shell: Some(pty::Shell::new(
                "/bin/sh".to_owned(),
                vec!["-c".to_owned(), script],
            )),
            ..Options::default()
        };
        let pty = pty::new(&options, SIZE).unwrap();
        let pgid = pty.child_pid() as i32;
        // 等 sh 设好 trap：太早 drop 的话，挂断在 trap 之前就到了，测不到补发。
        std::thread::sleep(Duration::from_millis(100));
        let dropper = std::thread::spawn(move || drop(pty));
        let returned = joins_within(&dropper, Duration::from_secs(5));
        if !returned {
            // SAFETY: 只杀这个测试自己起的进程组。
            unsafe { libc::killpg(pgid, libc::SIGKILL) };
            assert!(
                joins_within(&dropper, KILLED_DROP_RETURNS_WITHIN),
                "the drop did not return after {after_ms} ms, nor after SIGKILL"
            );
        }
        dropper.join().unwrap();
        assert!(
            returned,
            "the drop kept waiting for a child that became hangable after {after_ms} ms"
        );
        assert!(!group_alive(pgid));
    }
}

/// 用 perl 当会话首进程起一个 PTY：它接住 SIGHUP、什么也不做（不转发），`script` 再按需要
/// 起前台作业，打印 `FG=<pid>` 和 `READY` 以后等它退出。返回 PTY 和前台那个进程的 pid。
fn perl_leader(script: &str, env: HashMap<String, String>) -> (pty::Pty, i32) {
    let script = format!(
        r#"
        use POSIX ();
        use Time::HiRes ();
        sub note {{
            open(my $f, ">>", $ENV{{SOTTY_HUP_LOG}}) or die "log: $!";
            printf $f "%s %.6f\n", $_[0], Time::HiRes::time();
            close $f;
        }}
        $SIG{{HUP}} = sub {{ note("leader") if $ENV{{SOTTY_HUP_LOG}} }};
        $SIG{{TTOU}} = "IGNORE";
        {script}
        "#
    );
    let options = Options {
        shell: Some(pty::Shell::new(
            "/usr/bin/perl".to_owned(),
            vec!["-e".to_owned(), script],
        )),
        env,
        ..Options::default()
    };
    let pty = pty::new(&options, SIZE).unwrap();
    let mut out = Vec::new();
    let started = Instant::now();
    let fg = loop {
        let text = String::from_utf8_lossy(&out);
        let pid = text.find("FG=").and_then(|i| {
            let digits: String = text[i + 3..]
                .chars()
                .take_while(char::is_ascii_digit)
                .collect();
            digits.parse::<i32>().ok()
        });
        if let Some(pid) = pid
            && text.contains("READY")
        {
            break pid;
        }
        assert!(
            started.elapsed() < Duration::from_secs(10),
            "no FG= and READY: {text:?}"
        );
        let mut buf = [0u8; 256];
        match pty.file().read(&mut buf) {
            Ok(n) if n > 0 => out.extend_from_slice(&buf[..n]),
            _ => std::thread::sleep(Duration::from_millis(10)),
        }
    };
    (pty, fg)
}

/// drop `pty`，等 `fg` 在期限内退出；没退的杀掉再报失败。
fn drop_and_expect_gone(pty: pty::Pty, fg: i32) {
    let pgid = pty.child_pid() as i32;
    // SAFETY: 信号 0 只做检查；fg 是这个测试的 perl 起的。
    let alive = || unsafe { libc::kill(fg, 0) } == 0;
    assert!(alive(), "{fg} did not start");
    let dropper = std::thread::spawn(move || drop(pty));
    let started = Instant::now();
    while alive() && started.elapsed() < GONE_WITHIN {
        std::thread::sleep(Duration::from_millis(10));
    }
    let survived = alive();
    if survived {
        // SAFETY: 只杀这个测试自己起的进程；它没了 perl 跟着退出。
        unsafe { libc::kill(fg, libc::SIGKILL) };
    }
    if !joins_within(&dropper, KILLED_DROP_RETURNS_WITHIN) {
        // SAFETY: 只杀这个测试自己起的进程组。
        unsafe { libc::killpg(pgid, libc::SIGKILL) };
        panic!("the drop did not return");
    }
    dropper.join().unwrap();
    assert!(
        !survived,
        "the foreground job {fg} survived closing the tab"
    );
}

/// 会话首进程不转发 SIGHUP 时，关 tab 也要挂断前台作业，而且第一次挂断（关 master 之前那次）
/// 就要发到，补发时也要发。【实测】（macOS 27）关 master 只挂断会话首进程，前台进程组收不到。
/// 前台作业记下每次收到 SIGHUP 的时间，第二次才退出：只在第一次发的话它留下；只在补发时发的话，
/// 它第一次收到比首进程晚一个补发间隔（100 ms）。
#[test]
fn the_foreground_job_is_hung_up_when_the_leader_does_not_pass_it_on() {
    let log =
        std::env::temp_dir().join(format!("sotty-test-pty-hangup-{}.log", std::process::id()));
    let _ = std::fs::remove_file(&log);
    let env = HashMap::from([("SOTTY_HUP_LOG".to_owned(), log.to_str().unwrap().to_owned())]);
    let (pty, fg) = perl_leader(
        r#"
        my $pid = fork();
        if ($pid == 0) {
            POSIX::setpgid(0, 0);
            my $n = 0;
            $SIG{HUP} = sub { note("fg"); exit 0 if ++$n == 2 };
            print "FG=$$\n";
            sleep 1 while 1;
        }
        POSIX::setpgid($pid, $pid);
        POSIX::tcsetpgrp(0, $pid) or die "tcsetpgrp: $!";
        print "READY\n";
        while (waitpid($pid, 0) != $pid) {}
        "#,
        env,
    );
    drop_and_expect_gone(pty, fg);
    let text = std::fs::read_to_string(&log).unwrap();
    let _ = std::fs::remove_file(&log);
    let first = |who: &str| -> f64 {
        text.lines()
            .find_map(|l| l.strip_prefix(who)?.trim().parse().ok())
            .unwrap_or_else(|| panic!("no {who} line: {text:?}"))
    };
    let late = first("fg ") - first("leader ");
    assert!(
        late < 0.05,
        "the foreground job got its first SIGHUP {late:.3} s after the leader: {text:?}"
    );
}

/// 前台是流水线、组长先退出（`a | b` 里 a 先退）：组里剩下的 b 也要挂断。组长的 getsid 这时已经
/// 查不到，只看组长的话会漏掉。
#[test]
fn the_rest_of_a_foreground_pipeline_is_hung_up_after_its_leader_exits() {
    let (pty, fg) = perl_leader(
        r#"
        my $a = fork();
        if ($a == 0) { POSIX::setpgid(0, 0); sleep 1 while 1; }
        POSIX::setpgid($a, $a);
        my $b = fork();
        if ($b == 0) { POSIX::setpgid(0, $a); exec("sleep", "30"); }
        POSIX::setpgid($b, $a);
        POSIX::tcsetpgrp(0, $a) or die "tcsetpgrp: $!";
        kill "KILL", $a;
        waitpid($a, 0);
        print "FG=$b\n";
        print "READY\n";
        while (waitpid($b, 0) != $b) {}
        "#,
        HashMap::new(),
    );
    // 等 `exec sleep` 换上去。
    std::thread::sleep(Duration::from_millis(100));
    drop_and_expect_gone(pty, fg);
}

/// 测量：drop 一个已经起好的 PTY 要多久（挂断、关 master、等子进程退出并收尸），以及从 drop
/// 开始到进程组清空要多久（1 ms 看一次）。两种子进程：默认的 login 加 zsh（停在提示符，rc 在
/// 临时目录），和直接 exec 的 sleep（只量收尸的延迟）。
/// 只打印，不断言：`cargo test -p sotty-term --test pty_hangup -- --ignored --nocapture drop_timing`
#[test]
#[ignore = "测量，打印 drop 的耗时"]
fn drop_timing() {
    const RUNS: usize = 20;
    let root = temp_root();
    let login = Options {
        env: env(&root),
        ..Options::default()
    };
    let sleep = Options {
        shell: Some(pty::Shell::new(
            "/bin/sh".to_owned(),
            vec!["-c".to_owned(), "exec sleep 30".to_owned()],
        )),
        ..Options::default()
    };
    for (name, options) in [("login + zsh", &login), ("sleep", &sleep)] {
        let mut took = Vec::with_capacity(RUNS);
        let mut gone = Vec::with_capacity(RUNS);
        for _ in 0..RUNS {
            let pty = pty::new(options, SIZE).unwrap();
            let pgid = pty.child_pid() as i32;
            // 等 shell 起好、停在提示符。
            std::thread::sleep(Duration::from_millis(500));
            let started = Instant::now();
            drop(pty);
            took.push(started.elapsed());
            while group_alive(pgid) {
                assert!(
                    started.elapsed() < GONE_WITHIN,
                    "process group {pgid} left behind"
                );
                std::thread::sleep(Duration::from_millis(1));
            }
            gone.push(started.elapsed());
        }
        let ms = |d: Duration| d.as_secs_f64() * 1000.0;
        for (what, mut times) in [("drop", took), ("group gone", gone)] {
            times.sort();
            println!(
                "{name}, {what}: p50 {:.2} ms, p90 {:.2} ms, max {:.2} ms ({RUNS} runs)",
                ms(times[RUNS / 2]),
                ms(times[RUNS * 9 / 10]),
                ms(times[RUNS - 1])
            );
        }
    }
    let _ = std::fs::remove_dir_all(&root);
}
