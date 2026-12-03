//! 端到端测试：用假的子进程跑 `sotty-rec record`，检查 7501 应答、转发和录制内容。
//! 测试进程没有 tty，所以 sotty-rec 走的是"stdin 不是 tty、跳过 raw 模式"的路径。
#![cfg(unix)]

use std::fs;
use std::io::Write;
use std::os::unix::fs::PermissionsExt;
use std::path::PathBuf;
use std::process::{Child, Command, Output, Stdio};
use std::time::{Duration, Instant};

use sotty_rec::probe::{QUERY_PREFIX, reply_7501};
use sotty_rec::{Event, Recording, Terminator};

const BIN: &str = env!("CARGO_BIN_EXE_sotty-rec");
const TIMEOUT: Duration = Duration::from_secs(20);

fn tmp(name: &str) -> PathBuf {
    let dir = PathBuf::from(env!("CARGO_TARGET_TMPDIR")).join("sotty-rec-tests");
    fs::create_dir_all(&dir).unwrap();
    let p = dir.join(format!("{}-{name}", std::process::id()));
    let _ = fs::remove_file(&p);
    p
}

fn spawn_record(rec: &PathBuf, extra: &[&str], cmd: &[&str]) -> Child {
    Command::new(BIN)
        .arg("record")
        .arg("-o")
        .arg(rec)
        .args(extra)
        .arg("--")
        .args(cmd)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap()
}

/// 等子进程结束，超时就杀掉并让测试失败。
fn wait(mut child: Child) -> Output {
    let deadline = Instant::now() + TIMEOUT;
    while child.try_wait().unwrap().is_none() {
        if Instant::now() > deadline {
            child.kill().unwrap();
            panic!("sotty-rec 超时未退出");
        }
        std::thread::sleep(Duration::from_millis(20));
    }
    child.wait_with_output().unwrap()
}

/// 轮询录制文件，直到出现 `"k":"q"` 事件（录制器每条事件都 flush）。
fn wait_for_query_event(rec: &PathBuf) {
    let deadline = Instant::now() + TIMEOUT;
    loop {
        if fs::read_to_string(rec).is_ok_and(|s| s.contains(r#""k":"q""#)) {
            return;
        }
        assert!(Instant::now() < deadline, "等不到 7501 应答事件");
        std::thread::sleep(Duration::from_millis(20));
    }
}

fn contains(hay: &[u8], needle: &[u8]) -> bool {
    hay.windows(needle.len()).any(|w| w == needle)
}

#[test]
fn answers_bel_query_into_child_stdin() {
    let rec = tmp("bel.sottyrec");
    let outfile = tmp("bel.out");
    let script = format!(
        r#"printf "\033]7501;?\007"; read -r line; printf "%s" "$line" > '{}'"#,
        outfile.display()
    );
    let mut child = spawn_record(&rec, &["--record-input"], &["sh", "-c", &script]);

    // 子进程的 `read -r` 在规范模式下要等换行；等应答写进去以后再补一个换行。
    wait_for_query_event(&rec);
    let mut stdin = child.stdin.take().unwrap();
    stdin.write_all(b"\n").unwrap();
    drop(stdin);
    let out = wait(child);
    assert!(
        out.status.success(),
        "退出状态 {:?}，stderr: {}",
        out.status,
        String::from_utf8_lossy(&out.stderr)
    );

    // 应答被写进了子进程的 stdin，结尾是 BEL。
    assert_eq!(fs::read(&outfile).unwrap(), reply_7501(Terminator::Bel));

    // 查询没有转发给宿主。
    let query: Vec<u8> = [QUERY_PREFIX, b"\x07"].concat();
    assert!(
        !contains(&out.stdout, &query),
        "stdout 里不该有查询：{:?}",
        String::from_utf8_lossy(&out.stdout)
    );

    // --record-input 的警告。
    assert!(String::from_utf8_lossy(&out.stderr).contains("--record-input"));

    // 录制文件：0600、保留原始查询字节、有 q 事件、有输入、退出码 0。
    assert_eq!(
        fs::metadata(&rec).unwrap().permissions().mode() & 0o777,
        0o600
    );
    let r = Recording::load(&rec).unwrap();
    assert!(r.header.record_input);
    assert_eq!(r.header.term_program.as_deref(), Some("Sotty"));
    assert!(contains(&r.output_bytes(), &query));
    let q: Vec<_> = r
        .events
        .iter()
        .filter(|e| matches!(e, Event::Query { .. }))
        .collect();
    assert_eq!(q.len(), 1);
    assert!(
        matches!(q[0], Event::Query { terminator: Terminator::Bel, reply, .. } if *reply == reply_7501(Terminator::Bel))
    );
    assert!(
        r.events
            .iter()
            .any(|e| matches!(e, Event::Input { data, .. } if data == b"\n"))
    );
    assert!(matches!(
        r.events.last(),
        Some(Event::Exit { code: Some(0), .. })
    ));
    // 时间戳单调不减。
    assert!(r.events.windows(2).all(|w| w[0].t() <= w[1].t()));
}

#[test]
fn answers_st_query_with_st() {
    let rec = tmp("st.sottyrec");
    let outfile = tmp("st.out");
    let want = reply_7501(Terminator::St);
    // 子进程先关掉回显和规范模式，再按字节数读应答，不依赖换行。
    let script = format!(
        r#"stty raw -echo; printf '\033]7501;?\033\\'; head -c {} > '{}'"#,
        want.len(),
        outfile.display()
    );
    let child = spawn_record(&rec, &[], &["sh", "-c", &script]);
    let out = wait(child);
    assert!(
        out.status.success(),
        "stderr: {}",
        String::from_utf8_lossy(&out.stderr)
    );
    assert_eq!(fs::read(&outfile).unwrap(), want);
    assert!(!contains(&out.stdout, b"\x1b]7501;?\x1b\\"));
    // 没开 --record-input：既没有警告，也没有 i 事件。
    assert!(!String::from_utf8_lossy(&out.stderr).contains("warning"));
    let r = Recording::load(&rec).unwrap();
    assert!(!r.events.iter().any(|e| matches!(e, Event::Input { .. })));
    assert!(r.events.iter().any(|e| matches!(
        e,
        Event::Query {
            terminator: Terminator::St,
            ..
        }
    )));
}

#[test]
fn query_split_across_writes_is_still_answered() {
    let rec = tmp("split.sottyrec");
    // 两次 write 之间 sleep，PTY 输出几乎必然分两次 read 到达。
    let script = r#"stty -echo; printf 'a\033]75'; sleep 0.3; printf '01;?\007b'; sleep 0.3"#;
    let out = wait(spawn_record(&rec, &[], &["sh", "-c", script]));
    assert!(out.status.success());
    assert!(contains(&out.stdout, b"a"));
    assert!(!contains(&out.stdout, QUERY_PREFIX));
    let r = Recording::load(&rec).unwrap();
    let outputs = r
        .events
        .iter()
        .filter(|e| matches!(e, Event::Output { .. }))
        .count();
    assert!(
        outputs >= 2,
        "期望查询被切成至少两条输出事件，实际 {outputs}"
    );
    assert_eq!(
        r.events
            .iter()
            .filter(|e| matches!(e, Event::Query { .. }))
            .count(),
        1
    );
    assert!(contains(&r.output_bytes(), b"\x1b]7501;?\x07"));
}

#[test]
fn exit_code_and_env_are_propagated() {
    let rec = tmp("exit.sottyrec");
    let script = r#"printf '%s|%s|%s' "$TERM_PROGRAM" "$TERM_PROGRAM_VERSION" "$TERM"; exit 7"#;
    let out = wait(spawn_record(
        &rec,
        &["--term-program", "Probe", "--term-program-version", "9.9"],
        &["sh", "-c", script],
    ));
    assert_eq!(out.status.code(), Some(7));
    assert!(contains(&out.stdout, b"Probe|9.9|xterm-256color"));
    let r = Recording::load(&rec).unwrap();
    assert_eq!(r.header.cols, 80, "没有 tty 时用 80x24");
    assert_eq!(r.header.rows, 24);
    assert_eq!(r.header.term_program.as_deref(), Some("Probe"));
    assert!(matches!(
        r.events.last(),
        Some(Event::Exit { code: Some(7), .. })
    ));
}

#[test]
fn play_raw_and_info() {
    let rec = tmp("play.sottyrec");
    let script = r#"printf 'hello\033]0;title\007\033]7501;state=working:app=test\033\\'"#;
    let out = wait(spawn_record(&rec, &[], &["sh", "-c", script]));
    assert!(out.status.success());

    let play = Command::new(BIN)
        .args(["play", "--raw"])
        .arg(&rec)
        .output()
        .unwrap();
    assert!(play.status.success());
    assert_eq!(play.stdout, Recording::load(&rec).unwrap().output_bytes());
    assert!(contains(&play.stdout, b"hello"));

    let timed = Command::new(BIN)
        .args(["play", "--speed", "50"])
        .arg(&rec)
        .output()
        .unwrap();
    assert_eq!(timed.stdout, play.stdout);

    let info = Command::new(BIN).arg("info").arg(&rec).output().unwrap();
    assert!(info.status.success());
    let text = String::from_utf8_lossy(&info.stdout);
    assert!(text.contains("OSC 7501 reports: 1"), "{text}");
    assert!(text.contains("state=working  app=test"), "{text}");
    assert!(text.contains("OSC 0  x1"), "{text}");
}

#[test]
fn refuses_to_overwrite_without_force() {
    let rec = tmp("no-overwrite.sottyrec");
    fs::write(&rec, "earlier recording").unwrap();

    let out = wait(spawn_record(&rec, &[], &["true"]));
    assert_eq!(out.status.code(), Some(2));
    assert!(String::from_utf8_lossy(&out.stderr).contains("already exists"));
    assert_eq!(fs::read_to_string(&rec).unwrap(), "earlier recording");

    let out = wait(spawn_record(&rec, &["--force"], &["true"]));
    assert!(
        out.status.success(),
        "{}",
        String::from_utf8_lossy(&out.stderr)
    );
    assert!(Recording::load(&rec).is_ok());
}
