//! 回放本地的录制文件（不进 git），比较 alacritty 和 libghostty：
//!   SOTTY_REC_FILE=/path/to/x.sottyrec cargo test -p sotty-vt-difftest --features ghostty \
//!       --test replay_file -- --ignored --nocapture
//! SOTTY_REC_PAIR=sotty 时比较 sotty-vt 和 libghostty。

#![cfg(feature = "ghostty")]

use sotty_rec::{Event, Recording};
use sotty_vt_difftest::alacritty::Alacritty;
use sotty_vt_difftest::ghostty::{Ghostty, Scrollback};
use sotty_vt_difftest::replay::replay;
use sotty_vt_difftest::{Compare, Reference};

#[test]
#[ignore = "需要 SOTTY_REC_FILE 指向本地录制文件"]
fn replay_local_recording() {
    let Some(path) = std::env::var_os("SOTTY_REC_FILE") else {
        eprintln!("跳过：没有设置 SOTTY_REC_FILE");
        return;
    };
    let rec = Recording::load(&path).unwrap();
    let (c, r) = (rec.header.cols, rec.header.rows);
    let resizes: Vec<_> = rec
        .events
        .iter()
        .enumerate()
        .filter_map(|(i, e)| match e {
            Event::Resize { t, cols, rows } => Some((i, *t, *cols, *rows)),
            _ => None,
        })
        .collect();
    println!(
        "{} 个事件，初始 {c}x{r}，resize：{resizes:?}",
        rec.events.len()
    );

    let which = std::env::var("SOTTY_REC_PAIR").unwrap_or_else(|_| "alacritty".into());
    let mut a: Box<dyn Reference> = match which.as_str() {
        "sotty" => Box::new(sotty_vt_difftest::sotty::Sotty::new(c, r, 64 << 20)),
        _ => Box::new(Alacritty::new(c, r, 100_000)),
    };
    let mut g = Ghostty::new(c, r, Scrollback::Lines(100_000));
    let report = replay(&rec, a.as_mut(), &mut g, Compare::default(), 20);
    println!("{} vs ghostty", a.name());
    println!(
        "{} 个检查点，{} 个对不上；结束时 scrollback {} 处差异；输出 {} 字节，{} 次 resize",
        report.checkpoints,
        report.mismatch_count,
        report.scrollback_count,
        report.output_bytes,
        report.resizes
    );
    for m in &report.mismatches {
        println!(
            "== 事件 {} (t={:.3}s)，{} 处差异",
            m.event,
            m.t as f64 / 1e6,
            m.diffs.len()
        );
        for d in m.diffs.iter().take(6) {
            println!("  {d}");
        }
    }
    for d in &report.scrollback {
        println!("  结束时 {d}");
    }
}
