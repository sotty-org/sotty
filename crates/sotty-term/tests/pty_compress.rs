//! PTY 线程空闲时压 scrollback 的调度：等活动计数停住、压完就停、不等锁、主线程的消息重新计时。
//! 内核是一个只记时间的假内核（[`Shared`]），装进 `Box<dyn TerminalCore>`，和 app 里一样经过转发。
#![cfg(unix)]

use std::process::ExitStatus;
use std::sync::Arc;
use std::time::{Duration, Instant};

use sotty_core::{
    ClearOutcome, ClipboardKind, CompressStep, CursorShape, HitInfo, KeyEvent, Modes, MouseEvent,
    Palette, ProgramStatus, RenderSnapshot, SelectOp, TermEvent, TerminalCore, TextCluster,
    ViewPoint, ViewportScroll,
};
use sotty_term::io::{self, COMPRESS_IDLE, PtyListener, PtyMsg, PtySender};
use sotty_term::pty::{self, Options, PtySize, Shell};
use sotty_term::sync::FairMutex;

const SIZE: PtySize = PtySize {
    num_lines: 24,
    num_cols: 80,
    cell_width: 8,
    cell_height: 16,
};
const TIMEOUT: Duration = Duration::from_secs(5);

/// 记下每次解析和每次压的时间。
#[derive(Default)]
struct Packer {
    /// 每次解析都让活动计数加一（像不停换页的输出）。
    bump: bool,
    activity: u64,
    /// 还有几页能压。
    left: usize,
    reads: Vec<Instant>,
    steps: Vec<Instant>,
}

impl Packer {
    fn advance(&mut self, now: Instant) {
        self.reads.push(now);
        if self.bump {
            self.activity += 1;
        }
    }

    fn compress_step(&mut self) -> CompressStep {
        self.steps.push(Instant::now());
        if self.left == 0 {
            return CompressStep::Complete;
        }
        self.left -= 1;
        CompressStep::Pending
    }
}

struct Quiet;

impl PtyListener for Quiet {
    fn wakeup(&self) {}
    fn events(&self, _events: Vec<TermEvent>) {}
    fn child_exit(&self, _status: Option<ExitStatus>) {}
}

type Core = Arc<FairMutex<Box<dyn TerminalCore>>>;

/// 在 `/bin/sh -c script` 上起 PTY 线程。`packer` 是假内核的初始状态。
fn spawn(script: &str, packer: Packer) -> (Core, Arc<FairMutex<Packer>>, PtySender) {
    let options = Options {
        shell: Some(Shell::new(
            "/bin/sh".into(),
            vec!["-c".into(), script.into()],
        )),
        ..Default::default()
    };
    let pty = pty::new(&options, SIZE).expect("spawn pty");
    let shared = Arc::new(FairMutex::new(packer));
    let core: Core = Arc::new(FairMutex::new(Box::new(Shared(shared.clone()))));
    let (sender, _thread) = io::spawn(pty, core.clone(), Quiet, false).expect("spawn io");
    (core, shared, sender)
}

/// 假内核。记录放在共享的 [`Packer`] 里，装进 `Box` 以后测试还能读到。
struct Shared(Arc<FairMutex<Packer>>);

impl TerminalCore for Shared {
    fn advance(&mut self, _bytes: &[u8], now: Instant) {
        self.0.lock().advance(now)
    }
    fn take_replies(&mut self, _out: &mut Vec<u8>) {}
    fn drain_events(&mut self, _out: &mut Vec<TermEvent>) {}
    fn tick(&mut self, _now: Instant) -> Option<Instant> {
        None
    }
    fn on_child_exit(&mut self) {}
    fn compression_activity(&self) -> u64 {
        self.0.lock().activity
    }
    fn compress_step(&mut self) -> CompressStep {
        self.0.lock().compress_step()
    }

    fn resize(&mut self, _size: sotty_core::GridSize) {
        unreachable!()
    }
    fn snapshot(&mut self, _snap: &mut RenderSnapshot) {
        unreachable!()
    }
    fn encode_key(&self, _event: &KeyEvent, _out: &mut Vec<u8>) -> bool {
        unreachable!()
    }
    fn encode_text(&self, _text: &str, _out: &mut Vec<u8>) -> bool {
        unreachable!()
    }
    fn encode_mouse(&self, _event: &MouseEvent, _out: &mut Vec<u8>) -> bool {
        unreachable!()
    }
    fn encode_focus(&self, _focused: bool, _out: &mut Vec<u8>) -> bool {
        unreachable!()
    }
    fn measure_text(&self, _text: &str, _out: &mut Vec<TextCluster>) {
        unreachable!()
    }
    fn encode_paste(&self, _text: &str, _out: &mut Vec<u8>) {
        unreachable!()
    }
    fn scroll_viewport(&mut self, _scroll: ViewportScroll) {
        unreachable!()
    }
    fn select(&mut self, _op: SelectOp) {
        unreachable!()
    }
    fn selection_text(&self) -> Option<String> {
        unreachable!()
    }
    fn hit_test(&self, _point: ViewPoint) -> HitInfo {
        unreachable!()
    }
    fn reply_clipboard(&mut self, _kind: ClipboardKind, _data: &[u8]) {
        unreachable!()
    }
    fn set_palette(&mut self, _palette: &Palette) {
        unreachable!()
    }
    fn set_default_cursor_shape(&mut self, _shape: CursorShape) {
        unreachable!()
    }
    fn clear_to_start(&mut self) -> ClearOutcome {
        unreachable!()
    }
    fn modes(&self) -> Modes {
        unreachable!()
    }
    fn program_status(&self) -> &[ProgramStatus] {
        unreachable!()
    }
    fn cwd(&self) -> Option<&str> {
        unreachable!()
    }
    fn title(&self) -> &str {
        unreachable!()
    }
}

/// 等到 `done` 成立，最多 [`TIMEOUT`]。
fn wait_for(packer: &FairMutex<Packer>, what: &str, done: impl Fn(&Packer) -> bool) {
    let deadline = Instant::now() + TIMEOUT;
    while !done(&packer.lock()) {
        assert!(Instant::now() < deadline, "timed out waiting for {what}");
        std::thread::sleep(Duration::from_millis(10));
    }
}

/// 每次压的时候，离上一次解析（活动计数变的时候）至少 [`COMPRESS_IDLE`]。
fn assert_steps_wait_for_quiet(p: &Packer) {
    for &step in &p.steps {
        if let Some(&read) = p.reads.iter().rev().find(|&&r| r <= step) {
            assert!(
                step >= read + COMPRESS_IDLE,
                "compressed {:?} after a read",
                step - read
            );
        }
    }
}

/// 输出一阵一阵地来（每 50 ms 一行，活动计数一直在变）时不压；停下来以后压，压到内核说压完，之后
/// 不再醒。
#[test]
fn compression_starts_once_output_settles_and_stops_when_done() {
    let (_core, packer, sender) = spawn(
        "i=0; while [ $i -lt 10 ]; do echo x; sleep 0.05; i=$((i+1)); done; sleep 5",
        Packer {
            bump: true,
            left: 5,
            ..Default::default()
        },
    );
    wait_for(&packer, "all steps", |p| p.steps.len() == 6);
    std::thread::sleep(COMPRESS_IDLE * 2);
    let p = packer.lock();
    assert_eq!(p.steps.len(), 6, "woke up after the core was done");
    assert!(p.reads.len() >= 5, "{} reads", p.reads.len());
    assert!(p.steps[0] > *p.reads.last().unwrap());
    assert_steps_wait_for_quiet(&p);
    drop(p);
    sender.send(PtyMsg::Shutdown).unwrap();
}

/// 到期时主线程拿着锁：不等锁，PTY 线程照样写输入；放锁以后过一阵再压。
#[test]
fn a_held_lock_does_not_stall_the_pty_thread() {
    let file = std::env::temp_dir().join(format!("sotty-test-compress-{}", std::process::id()));
    let _ = std::fs::remove_file(&file);
    let (core, packer, sender) = spawn(
        &format!(
            "stty -echo; echo go; read l; echo \"$l\" > '{}'; sleep 5",
            file.display()
        ),
        Packer {
            bump: true,
            left: 2,
            ..Default::default()
        },
    );
    wait_for(&packer, "the first read", |p| !p.reads.is_empty());
    let held = core.lock();
    std::thread::sleep(COMPRESS_IDLE + Duration::from_millis(100));
    sender
        .send(PtyMsg::Input(b"hello\n".to_vec().into()))
        .unwrap();
    let deadline = Instant::now() + TIMEOUT;
    while std::fs::read_to_string(&file).map_or(true, |s| s != "hello\n") {
        assert!(
            Instant::now() < deadline,
            "the PTY thread stopped writing while the lock was held"
        );
        std::thread::sleep(Duration::from_millis(10));
    }
    let released = Instant::now();
    drop(held);
    wait_for(&packer, "all steps", |p| p.steps.len() == 3);
    let p = packer.lock();
    assert!(p.steps[0] > released);
    assert_steps_wait_for_quiet(&p);
    drop(p);
    let _ = std::fs::remove_file(&file);
    sender.send(PtyMsg::Shutdown).unwrap();
}

/// 计数没变时不压；`Activity` 和 `Resize` 把计时重新开始，过 [`COMPRESS_IDLE`] 再压。
#[test]
fn activity_and_resize_messages_restart_compression() {
    let (_core, packer, sender) = spawn("echo go; sleep 5", Packer::default());
    wait_for(&packer, "the first read", |p| !p.reads.is_empty());
    std::thread::sleep(COMPRESS_IDLE * 2);
    assert!(packer.lock().steps.is_empty());

    packer.lock().left = 2;
    let sent = Instant::now();
    sender.send(PtyMsg::Activity).unwrap();
    wait_for(&packer, "steps after Activity", |p| p.steps.len() == 3);
    assert!(packer.lock().steps[0] >= sent + COMPRESS_IDLE);

    let sent = Instant::now();
    sender.send(PtyMsg::Resize(SIZE)).unwrap();
    wait_for(&packer, "a step after Resize", |p| p.steps.len() == 4);
    assert!(packer.lock().steps[3] >= sent + COMPRESS_IDLE);

    std::thread::sleep(COMPRESS_IDLE * 2);
    assert_eq!(packer.lock().steps.len(), 4);
    sender.send(PtyMsg::Shutdown).unwrap();
}
