//! alacritty 后端接在真实 PTY 线程上：子进程输出经过 `Box<dyn TerminalCore>` 进到快照。
#![cfg(all(unix, feature = "alacritty"))]

use std::process::ExitStatus;
use std::sync::Arc;
use std::sync::mpsc::{self, Sender};
use std::time::{Duration, Instant};

use sotty_core::{
    CellFlags, ClipboardPolicy, ColorKind, GridSize, Identity, Palette, RenderSnapshot, TermConfig,
    TermEvent, TerminalCore,
};
use sotty_term::alacritty::AlacrittyTerminal;
use sotty_term::io::{self, PtyListener};
use sotty_term::pty::{self, Options, PtySize, Shell};
use sotty_term::sync::FairMutex;

#[derive(Debug)]
enum Note {
    Wakeup,
    Exit,
}

struct Listener(Sender<Note>);

impl PtyListener for Listener {
    fn wakeup(&self) {
        let _ = self.0.send(Note::Wakeup);
    }
    fn events(&self, _events: Vec<TermEvent>) {}
    fn child_exit(&self, _status: Option<ExitStatus>) {
        let _ = self.0.send(Note::Exit);
    }
}

#[test]
fn shell_output_reaches_snapshot() {
    let size = GridSize {
        cols: 40,
        rows: 6,
        cell_width_px: 8,
        cell_height_px: 16,
    };
    let core: Box<dyn TerminalCore> = Box::new(AlacrittyTerminal::new(&TermConfig {
        size,
        scrollback_bytes: 1 << 20,
        palette: Palette::xterm(),
        identity: Identity {
            name: "Sotty".into(),
            version: "0.1.0".into(),
        },
        clipboard: ClipboardPolicy::default(),
        sync_timeout: Duration::from_millis(150),
    }));
    let handler = Arc::new(FairMutex::new(core));
    let options = Options {
        shell: Some(Shell::new(
            "/bin/sh".into(),
            vec!["-c".into(), r"printf '\033[31mred\033[0m 中文'".into()],
        )),
        drain_on_exit: true,
        ..Default::default()
    };
    let pty = pty::new(
        &options,
        PtySize {
            num_lines: size.rows,
            num_cols: size.cols,
            cell_width: 8,
            cell_height: 16,
        },
    )
    .expect("spawn pty");
    let (tx, notes) = mpsc::channel();
    let (_sender, thread) = io::spawn(pty, handler.clone(), Listener(tx), true).expect("spawn io");

    let deadline = Instant::now() + Duration::from_secs(5);
    let mut woke = false;
    while let Note::Wakeup = notes
        .recv_timeout(deadline.saturating_duration_since(Instant::now()))
        .expect("子进程没有按时退出")
    {
        woke = true;
    }
    thread.join().expect("io thread panicked");
    assert!(woke, "可见内容变化应当唤醒主线程");

    let mut snap = RenderSnapshot::default();
    handler.lock().snapshot(&mut snap);
    let row = &snap.rows[0];
    let text: String = row.cells.iter().map(|c| c.ch).collect();
    assert!(text.starts_with("red 中 文"), "{text:?}");
    assert_eq!(row.cells[0].fg.kind(), ColorKind::Indexed(1));
    assert!(row.cells[4].flags.contains(CellFlags::WIDE));
}
