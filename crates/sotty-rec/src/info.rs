//! `sotty-rec info`：打印录制摘要。重点是 OSC 7501 报文和程序发出的探测序列。

use std::collections::{BTreeMap, BTreeSet};
use std::error::Error;
use std::path::Path;

use base64::Engine;
use base64::engine::general_purpose::STANDARD;
use sotty_rec::scan::{Scanner, Seq, SeqKind, escape_bytes, parse_osc7501};
use sotty_rec::{Event, Reader};

/// 每个 OSC 编号列出的原文条数。
const OSC_SAMPLES: usize = 3;
/// 最多列出的 7501 报文条数。
const MAX_7501: usize = 200;
/// 最多列出的探测序列和宿主应答条数。
const MAX_PROBES: usize = 40;
/// 单条原文显示的最大字符数。
const RAW_CHARS: usize = 160;

struct OscGroup {
    count: usize,
    samples: Vec<String>,
}

pub fn print_info(path: &Path) -> Result<(), Box<dyn Error>> {
    let mut reader = Reader::open(path)?;
    let h = reader.header().clone();

    let mut out_scan = Scanner::new();
    let mut in_scan = Scanner::new();
    let (mut n_out, mut n_in, mut n_resize, mut n_query) = (0usize, 0usize, 0usize, 0usize);
    let (mut bytes_out, mut bytes_in) = (0usize, 0usize);
    let mut last_t = 0u64;
    let mut exit: Option<(Option<i32>, Option<i32>)> = None;
    let mut resizes = Vec::new();
    let mut osc: BTreeMap<String, OscGroup> = BTreeMap::new();
    let mut reports_7501: Vec<(u64, Vec<(String, String)>)> = Vec::new();
    let mut keys_7501: BTreeMap<String, BTreeSet<String>> = BTreeMap::new();
    let mut probes: Vec<(u64, &'static str, String)> = Vec::new();
    let mut n_probes = 0usize;
    let mut replies: Vec<(u64, String)> = Vec::new();
    let mut n_replies = 0usize;
    let mut modes: BTreeMap<String, usize> = BTreeMap::new();

    for event in &mut reader {
        let event = event?;
        last_t = event.t();
        match event {
            Event::Output { t, data } => {
                n_out += 1;
                bytes_out += data.len();
                for seq in out_scan.feed(&data) {
                    if let Some(name) = probe_name(&seq) {
                        n_probes += 1;
                        if probes.len() < MAX_PROBES {
                            probes.push((t, name, escape_bytes(&seq.raw, RAW_CHARS)));
                        }
                    }
                    if let Some(m) = mode_change(&seq) {
                        *modes.entry(m).or_default() += 1;
                    }
                    if seq.kind != SeqKind::Osc {
                        continue;
                    }
                    let key = match seq.osc_number() {
                        Some(n) => n.to_string(),
                        None => format!("?{}", escape_bytes(&seq.body, 12)),
                    };
                    let g = osc.entry(key).or_insert(OscGroup {
                        count: 0,
                        samples: Vec::new(),
                    });
                    g.count += 1;
                    if g.samples.len() < OSC_SAMPLES {
                        g.samples.push(escape_bytes(&seq.raw, RAW_CHARS));
                    }
                    if seq.osc_number() == Some(7501) && !seq.osc_payload().starts_with(b"?") {
                        let kv = parse_osc7501(seq.osc_payload());
                        for (k, v) in &kv {
                            keys_7501
                                .entry(k.clone())
                                .or_default()
                                .insert(display_value(k, v));
                        }
                        reports_7501.push((t, kv));
                    }
                }
            }
            Event::Input { t, data } => {
                n_in += 1;
                bytes_in += data.len();
                for seq in in_scan.feed(&data) {
                    n_replies += 1;
                    if replies.len() < MAX_PROBES {
                        replies.push((t, escape_bytes(&seq.raw, RAW_CHARS)));
                    }
                }
            }
            Event::Resize { t, cols, rows } => {
                n_resize += 1;
                if resizes.len() < 10 {
                    resizes.push(format!("{} {cols}x{rows}", secs(t)));
                }
            }
            Event::Exit { code, signal, .. } => exit = Some((code, signal)),
            Event::Query { .. } => n_query += 1,
        }
    }

    println!("File:          {}", path.display());
    println!("Command:       {}", h.cmd.join(" "));
    println!("Started:       {}", h.start);
    println!("Recorder:      {} (format v{})", h.recorder, h.version);
    println!("Initial size:  {}x{}", h.cols, h.rows);
    println!(
        "Child env:     TERM={} TERM_PROGRAM={} TERM_PROGRAM_VERSION={}",
        opt(&h.term),
        opt(&h.term_program),
        opt(&h.term_program_version)
    );
    println!(
        "Host terminal: {} (TERM={} TERM_PROGRAM={} {})",
        opt(&h.host.name),
        opt(&h.host.term),
        opt(&h.host.term_program),
        opt(&h.host.term_program_version)
    );
    if !h.stripped_env.is_empty() {
        println!("Stripped env:  {}", h.stripped_env.join(" "));
    }
    println!("Duration:      {}", secs(last_t));
    println!("Output:        {bytes_out} bytes in {n_out} events");
    if h.record_input {
        println!("Input:         {bytes_in} bytes in {n_in} events");
    } else {
        println!("Input:         not recorded");
    }
    println!("Resizes:       {n_resize}{}", list_suffix(&resizes));
    println!("7501 answered: {n_query}");
    match exit {
        Some((Some(c), _)) => println!("Exit:          code {c}"),
        Some((None, Some(s))) => println!("Exit:          signal {s}"),
        Some((None, None)) => println!("Exit:          unknown"),
        None => println!("Exit:          not recorded (recording cut short?)"),
    }

    println!();
    println!("OSC 7501 reports: {}", reports_7501.len());
    for (t, kv) in reports_7501.iter().take(MAX_7501) {
        let fields: Vec<String> = kv
            .iter()
            .map(|(k, v)| format!("{k}={}", display_value(k, v)))
            .collect();
        println!("  {:>10}  {}", secs(*t), fields.join("  "));
    }
    if reports_7501.len() > MAX_7501 {
        println!("  ... {} more", reports_7501.len() - MAX_7501);
    }
    if !keys_7501.is_empty() {
        println!("  Keys seen:");
        for (k, vs) in &keys_7501 {
            let vs: Vec<&str> = vs.iter().map(String::as_str).take(12).collect();
            println!("    {k}: {}", vs.join(" | "));
        }
    }

    println!();
    println!("Probes sent by the program: {n_probes}");
    for (t, name, raw) in &probes {
        println!("  {:>10}  {name:<22} {raw}", secs(*t));
    }
    if n_probes > probes.len() {
        println!("  ... {} more", n_probes - probes.len());
    }

    if h.record_input {
        println!();
        println!("Sequences in input (host replies, keys): {n_replies}");
        for (t, raw) in &replies {
            println!("  {:>10}  {raw}", secs(*t));
        }
        if n_replies > replies.len() {
            println!("  ... {} more", n_replies - replies.len());
        }
    }

    if !modes.is_empty() {
        println!();
        println!("Mode changes:");
        let items: Vec<String> = modes.iter().map(|(m, n)| format!("{m} x{n}")).collect();
        for line in items.chunks(6) {
            println!("  {}", line.join("  "));
        }
    }

    println!();
    println!("OSC sequences by number:");
    let mut groups: Vec<(&String, &OscGroup)> = osc.iter().collect();
    groups.sort_by_key(|(k, _)| k.parse::<u32>().unwrap_or(u32::MAX));
    for (num, g) in groups {
        println!("  OSC {num}  x{}", g.count);
        for s in &g.samples {
            println!("      {s}");
        }
    }
    Ok(())
}

/// 识别程序发给终端的查询（需要终端应答的序列）。
fn probe_name(seq: &Seq) -> Option<&'static str> {
    let body = seq.body.as_slice();
    match seq.kind {
        SeqKind::Osc => {
            let num = seq.osc_number()?;
            let payload = seq.osc_payload();
            match num {
                7501 if payload.starts_with(b"?") => Some("OSC 7501 query"),
                10 if payload == b"?" => Some("OSC 10 fg color query"),
                11 if payload == b"?" => Some("OSC 11 bg color query"),
                12 if payload == b"?" => Some("OSC 12 cursor color query"),
                4 if payload.ends_with(b";?") => Some("OSC 4 palette query"),
                52 if payload.ends_with(b";?") => Some("OSC 52 clipboard read"),
                _ => None,
            }
        }
        SeqKind::Dcs => {
            if body.starts_with(b"+q") {
                Some("XTGETTCAP")
            } else if body.starts_with(b"$q") {
                Some("DECRQSS")
            } else {
                None
            }
        }
        SeqKind::Csi => {
            let fin = seq.csi_final()?;
            let params = &body[..body.len() - 1];
            match fin {
                b'c' if params.starts_with(b">") => Some("DA2"),
                b'c' if params.starts_with(b"=") => Some("DA3"),
                b'c' if params.is_empty() || params == b"0" => Some("DA1"),
                b'p' if params.ends_with(b"$") && params.starts_with(b"?") => {
                    Some("DECRQM (private)")
                }
                b'p' if params.ends_with(b"$") => Some("DECRQM (ANSI)"),
                b'q' if params.starts_with(b">") => Some("XTVERSION"),
                b'u' if params == b"?" => Some("kitty keyboard query"),
                b'n' if params == b"6" => Some("DSR cursor position"),
                b'n' if params == b"5" => Some("DSR status"),
                b'n' if params == b"?6" => Some("DECXCPR"),
                b'n' if params == b"?996" => Some("color scheme query"),
                b'm' if params.starts_with(b"?") => Some("XTQMODKEYS"),
                b't' if matches!(params, b"14" | b"16" | b"18" | b"19") => Some("XTWINOPS report"),
                _ => None,
            }
        }
        SeqKind::Apc => {
            // kitty graphics 的查询：`ESC _ G a=q ...`
            if body.starts_with(b"G") && body.windows(3).any(|w| w == b"a=q") {
                Some("kitty graphics query")
            } else {
                None
            }
        }
    }
}

/// DECSET/DECRST 以及 kitty keyboard push/pop，汇总成 `?2026h` 这样的短名。
fn mode_change(seq: &Seq) -> Option<String> {
    let fin = seq.csi_final()?;
    let params = &seq.body[..seq.body.len() - 1];
    let ok = match fin {
        b'h' | b'l' => params.starts_with(b"?"),
        b'u' => params.starts_with(b">") || params.starts_with(b"<") || params.starts_with(b"="),
        _ => false,
    };
    ok.then(|| escape_bytes(&seq.body, 40))
}

/// `msg` 和 `title` 在规范里是 base64，解码成 UTF-8 后附在原值后面显示。
fn display_value(key: &str, value: &str) -> String {
    if matches!(key, "msg" | "title")
        && let Ok(bytes) = STANDARD.decode(value)
        && let Ok(text) = String::from_utf8(bytes)
    {
        return format!("{value} ({})", escape_bytes(text.as_bytes(), 80));
    }
    value.to_string()
}

fn secs(us: u64) -> String {
    format!("{:.3}s", us as f64 / 1e6)
}

fn opt(v: &Option<String>) -> &str {
    v.as_deref().unwrap_or("-")
}

fn list_suffix(items: &[String]) -> String {
    if items.is_empty() {
        String::new()
    } else {
        format!("  [{}]", items.join(", "))
    }
}
