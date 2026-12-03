//! sotty-rec 命令行入口：`record`、`play`、`info` 三个子命令。
//!
//! CLI 输出文案沿用 Sotty 的 UI 约定，用英文；注释和文档用中文。

use std::error::Error;
use std::io::Write;
use std::path::PathBuf;
use std::process::ExitCode;
use std::time::{Duration, Instant};

use sotty_rec::{Event, Reader};

mod info;
#[cfg(unix)]
mod record;

const USAGE: &str = "\
Usage:
  sotty-rec record [-o FILE] [--record-input] [--term-program NAME]
                  [--term-program-version VER] [--keep-host-env] [--force] -- <cmd> [args...]
  sotty-rec play FILE [--speed X] [--raw]
  sotty-rec info FILE

Record options:
  -o, --output FILE           Output file (default: sotty-rec-<timestamp>.sottyrec)
  --record-input              Also record bytes sent to the program (may contain passwords)
  --term-program NAME         TERM_PROGRAM for the child (default: Sotty)
  --term-program-version VER  TERM_PROGRAM_VERSION for the child (default: sotty-rec version)
  --keep-host-env             Keep TERM and host terminal variables (GHOSTTY_*, ITERM_*, TMUX, ...)
  --force                     Overwrite FILE if it already exists
";

fn main() -> ExitCode {
    let args: Vec<String> = std::env::args().skip(1).collect();
    match run(args) {
        Ok(code) => ExitCode::from(code),
        Err(e) => {
            eprintln!("sotty-rec: {e}");
            ExitCode::from(2)
        }
    }
}

fn run(args: Vec<String>) -> Result<u8, Box<dyn Error>> {
    let Some((sub, rest)) = args.split_first() else {
        eprint!("{USAGE}");
        return Ok(2);
    };
    match sub.as_str() {
        "record" => cmd_record(rest),
        "play" => cmd_play(rest),
        "info" => {
            let [file] = rest else {
                return Err(format!("info takes exactly one file\n{USAGE}").into());
            };
            info::print_info(&PathBuf::from(file))?;
            Ok(0)
        }
        "-h" | "--help" | "help" => {
            print!("{USAGE}");
            Ok(0)
        }
        other => Err(format!("unknown subcommand {other:?}\n{USAGE}").into()),
    }
}

#[cfg(unix)]
fn cmd_record(args: &[String]) -> Result<u8, Box<dyn Error>> {
    let mut opts = record::Options {
        output: None,
        record_input: false,
        term_program: "Sotty".to_string(),
        term_program_version: env!("CARGO_PKG_VERSION").to_string(),
        keep_host_env: false,
        force: false,
        cmd: Vec::new(),
    };
    let mut it = args.iter();
    while let Some(a) = it.next() {
        match a.as_str() {
            "-o" | "--output" => opts.output = Some(PathBuf::from(value(&mut it, a)?)),
            "--record-input" => opts.record_input = true,
            "--term-program" => opts.term_program = value(&mut it, a)?,
            "--term-program-version" => opts.term_program_version = value(&mut it, a)?,
            "--keep-host-env" => opts.keep_host_env = true,
            "--force" => opts.force = true,
            "--" => {
                opts.cmd = it.by_ref().cloned().collect();
                break;
            }
            other => {
                return Err(
                    format!("unexpected argument {other:?} (put the command after --)").into(),
                );
            }
        }
    }
    if opts.cmd.is_empty() {
        return Err(format!("missing command after --\n{USAGE}").into());
    }
    record::run(opts)
}

#[cfg(not(unix))]
fn cmd_record(_args: &[String]) -> Result<u8, Box<dyn Error>> {
    Err("record is only supported on macOS and Linux for now".into())
}

fn cmd_play(args: &[String]) -> Result<u8, Box<dyn Error>> {
    let mut file = None;
    let mut speed = 1.0f64;
    let mut raw = false;
    let mut it = args.iter();
    while let Some(a) = it.next() {
        match a.as_str() {
            "--speed" => {
                speed = value(&mut it, a)?
                    .parse()
                    .map_err(|_| "--speed needs a number")?;
                if !(speed.is_finite() && speed > 0.0) {
                    return Err("--speed must be a positive number".into());
                }
            }
            "--raw" => raw = true,
            f if file.is_none() && !f.starts_with("--") => file = Some(PathBuf::from(f)),
            other => return Err(format!("unexpected argument {other:?}").into()),
        }
    }
    let file = file.ok_or("play needs a file")?;
    let reader = Reader::open(&file)?;
    let stdout = std::io::stdout();
    let mut out = stdout.lock();
    let started = Instant::now();
    for event in reader {
        let Event::Output { t, data } = event? else {
            continue;
        };
        if !raw {
            // 按录制时间轴对齐，而不是累加间隔，避免 sleep 误差累积。
            let due = Duration::from_secs_f64(t as f64 / 1e6 / speed);
            if let Some(wait) = due.checked_sub(started.elapsed()) {
                std::thread::sleep(wait);
            }
        }
        out.write_all(&data)?;
        if !raw {
            out.flush()?;
        }
    }
    out.flush()?;
    Ok(0)
}

fn value<'a>(
    it: &mut impl Iterator<Item = &'a String>,
    flag: &str,
) -> Result<String, Box<dyn Error>> {
    it.next()
        .cloned()
        .ok_or_else(|| format!("{flag} needs a value").into())
}
