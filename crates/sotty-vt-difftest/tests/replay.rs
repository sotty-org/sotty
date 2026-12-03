//! 用 sotty_rec::Writer 现场生成录制文件，验证回放和按块比对。真实语料到位后另加用例。

use sotty_rec::{Event, Header, HostInfo, Recording, Writer};
use sotty_vt_difftest::alacritty::Alacritty;
use sotty_vt_difftest::replay::replay;
use sotty_vt_difftest::{Compare, Reference};

fn recording(cols: u16, rows: u16, events: &[Event]) -> Recording {
    let header = Header {
        version: sotty_rec::FORMAT_VERSION,
        start: "2026-10-20T00:00:00Z".into(),
        cmd: vec!["synthetic".into()],
        cols,
        rows,
        term: None,
        term_program: None,
        term_program_version: None,
        host: HostInfo::default(),
        recorder: "sotty-vt-difftest".into(),
        record_input: false,
        stripped_env: vec![],
    };
    let mut w = Writer::new(Vec::new(), &header).unwrap();
    for e in events {
        w.write_event(e).unwrap();
    }
    Recording::from_reader(std::io::Cursor::new(w.into_inner())).unwrap()
}

fn out(t: u64, s: &str) -> Event {
    Event::Output {
        t,
        data: s.as_bytes().to_vec(),
    }
}

/// Ink 风格的重绘加一次缩窄和放大，覆盖软换行和宽字符。
fn session() -> Recording {
    recording(
        20,
        5,
        &[
            out(0, "$ claude\r\n"),
            out(
                10,
                "\x1b[?2026h\x1b[2K\x1b[1A\x1b[2K\r⠋ Thinking…\r\n> 中文输入框\x1b[?2026l",
            ),
            Event::Resize {
                t: 20,
                cols: 12,
                rows: 5,
            },
            out(
                30,
                "\x1b[?2026h\x1b[2K\x1b[1A\x1b[2K\r✳ Done 0123456789\x1b[?2026l",
            ),
            Event::Resize {
                t: 40,
                cols: 20,
                rows: 6,
            },
            out(50, "\r\nbye"),
            Event::Exit {
                t: 60,
                code: Some(0),
                signal: None,
            },
        ],
    )
}

#[test]
fn replay_against_itself_is_clean() {
    let rec = session();
    let (c, r) = (rec.header.cols, rec.header.rows);
    let report = replay(
        &rec,
        &mut Alacritty::new(c, r, 1000),
        &mut Alacritty::new(c, r, 1000),
        Compare::default(),
        10,
    );
    assert!(report.is_clean(), "{report:#?}");
    // 4 个输出事件 + 2 次 resize。
    assert_eq!((report.checkpoints, report.resizes), (6, 2));
}

#[test]
fn replay_reports_divergence() {
    // 一边多喂一个字符，回放必须在第一个检查点就报出来。
    let rec = session();
    let mut a = Alacritty::new(20, 5, 1000);
    let mut b = Alacritty::new(20, 5, 1000);
    b.feed(b"x");
    let report = replay(&rec, &mut a, &mut b, Compare::default(), 1);
    assert_eq!(report.mismatches.len(), 1);
    assert_eq!(report.mismatches[0].event, 0);
    assert!(report.mismatch_count >= 1);
}

#[cfg(feature = "ghostty")]
#[test]
fn replay_alacritty_vs_ghostty() {
    use sotty_vt_difftest::ghostty::{Ghostty, Scrollback};
    let rec = session();
    let (c, r) = (rec.header.cols, rec.header.rows);
    let report = replay(
        &rec,
        &mut Alacritty::new(c, r, 1000),
        &mut Ghostty::new(c, r, Scrollback::Lines(1000)),
        Compare::default(),
        10,
    );
    // 参照之间的分歧只打印，不判失败（见 references.rs 的说明）。
    println!(
        "{} 个检查点，{} 个对不上",
        report.checkpoints, report.mismatch_count
    );
    for m in &report.mismatches {
        println!("== 事件 {} (t={}µs)", m.event, m.t);
        for d in &m.diffs {
            println!("  {d}");
        }
    }
}
