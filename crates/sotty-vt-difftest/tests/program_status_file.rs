//! 回放本地录制（不进 git），检查 OSC 7501 报文逐条进入 sotty-vt 的 program_status()：
//!   SOTTY_REC_FILE=/path/to/x.sottyrec cargo test -p sotty-vt-difftest --test program_status_file -- --ignored --nocapture
//!
//! 期望值从录制的原始字节里独立解析（不经过 sotty-vt 的解析器），再和 sotty-vt 产生的事件对比。

use std::time::Instant;

use sotty_core::{StatusChange, TermEvent, TerminalCore};
use sotty_rec::{Event, Recording};
use sotty_vt_difftest::sotty::Sotty;

/// 从字节流里找出所有 `ESC ] 7501 ; body ST`（ST 是 BEL 或 ESC \）的 body。
fn reports(data: &[u8]) -> Vec<String> {
    let mut out = Vec::new();
    let mut i = 0;
    while let Some(p) = data[i..].windows(7).position(|w| w == b"\x1b]7501;") {
        let start = i + p + 7;
        let Some(end) = data[start..].iter().position(|&b| b == 0x07 || b == 0x1b) else {
            break;
        };
        out.push(String::from_utf8_lossy(&data[start..start + end]).into_owned());
        i = start + end;
    }
    out
}

fn state_of(body: &str) -> Option<&str> {
    body.split(':').find_map(|f| f.strip_prefix("state="))
}

#[test]
#[ignore = "需要 SOTTY_REC_FILE 指向本地录制文件"]
fn program_status_from_recording() {
    let Some(path) = std::env::var_os("SOTTY_REC_FILE") else {
        eprintln!("跳过：没有设置 SOTTY_REC_FILE");
        return;
    };
    let rec = Recording::load(&path).unwrap();
    let expected: Vec<String> = reports(&rec.output_bytes())
        .into_iter()
        .filter(|b| b != "?")
        .collect();

    let mut k = Sotty::new(rec.header.cols, rec.header.rows, 64 << 20);
    let mut changes = Vec::new();
    let mut max_records = 0;
    let mut replies = Vec::new();
    for e in &rec.events {
        match e {
            Event::Output { data, .. } => k.terminal().advance(data, Instant::now()),
            Event::Resize { cols, rows, .. } => {
                sotty_vt_difftest::Reference::resize(&mut k, *cols, *rows)
            }
            _ => continue,
        }
        let mut ev = Vec::new();
        k.terminal().drain_events(&mut ev);
        changes.extend(ev.into_iter().filter_map(|e| match e {
            TermEvent::ProgramStatus(c) => Some(c),
            _ => None,
        }));
        k.terminal().take_replies(&mut replies);
        max_records = max_records.max(k.terminal().program_status().len());
    }

    let sets: Vec<String> = changes
        .iter()
        .filter_map(|c| match c {
            StatusChange::Set(r) => Some(format!("{:?}", r.state).to_lowercase()),
            _ => None,
        })
        .collect();
    let expected_sets: Vec<&str> = expected
        .iter()
        .filter_map(|b| state_of(b))
        .filter(|s| *s != "clear")
        .collect();
    let clears = expected
        .iter()
        .filter(|b| state_of(b) == Some("clear"))
        .count();
    println!(
        "{} 条报文（{} 条 state=clear），sotty 产生 {} 个变化事件，最多同时 {} 条记录",
        expected.len(),
        clears,
        changes.len(),
        max_records
    );
    println!("状态序列：{sets:?}");
    for c in &changes {
        if let StatusChange::Set(r) = c {
            println!(
                "  {:?} app={:?} kind={:?} msg={}",
                r.state,
                r.app,
                r.kind,
                r.msg
                    .as_ref()
                    .map_or("-".into(), |m| format!("{} 字符", m.chars().count()))
            );
        }
    }
    assert_eq!(
        sets, expected_sets,
        "每条非 clear 的报文都要进入 program_status，顺序一致"
    );
    if clears > 0 {
        assert!(
            changes
                .iter()
                .any(|c| matches!(c, StatusChange::Removed { .. } | StatusChange::Cleared)),
            "state=clear 要删掉记录（带 id 发 Removed，不带 id 发 Cleared）"
        );
    }
    assert!(
        k.terminal().program_status().is_empty(),
        "退出时的 state=clear 之后记录应清空"
    );
    // 带 msg 的报文都解码成功了（没有被安全过滤整条丢掉）。
    let with_msg = expected.iter().filter(|b| b.contains("msg=")).count();
    let decoded = changes
        .iter()
        .filter(|c| matches!(c, StatusChange::Set(r) if r.msg.is_some()))
        .count();
    assert_eq!(decoded, with_msg);
}
