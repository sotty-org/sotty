//! 在 PTY 里跑一个程序，把它的输出录成 `.sottyrec`，由 sotty-vt 应答它的查询（和 Sotty 里一样）。
//! 按给定的时刻改尺寸、送按键，到时间就挂断。
//!
//! record OUT COLSxROWS STEP... -- CMD ARGS...
//! STEP：`<秒>:size:<列>x<行>`、`<秒>:keys:<文字，\r \x03 这类转义照写>`、`<秒>:stop`

use std::io::{self, Read, Write};
use std::os::fd::{AsRawFd, FromRawFd, OwnedFd};
use std::os::unix::process::CommandExt;
use std::process::{Command, Stdio};
use std::time::{Duration, Instant};

use sotty_core::{GridSize, TerminalCore};
use sotty_rec::{Event, Header, Writer};

enum Step {
    Size(u16, u16),
    Keys(Vec<u8>),
    Stop,
}

fn size(s: &str) -> (u16, u16) {
    let (c, r) = s.split_once('x').expect("COLSxROWS");
    (c.parse().unwrap(), r.parse().unwrap())
}

fn unescape(s: &str) -> Vec<u8> {
    let mut out = Vec::new();
    let b = s.as_bytes();
    let mut i = 0;
    while i < b.len() {
        match (b[i], b.get(i + 1)) {
            (b'\\', Some(b'r')) => (out.push(b'\r'), i += 2).1,
            (b'\\', Some(b'x')) => {
                out.push(u8::from_str_radix(&s[i + 2..i + 4], 16).unwrap());
                i += 4;
            }
            (c, _) => (out.push(c), i += 1).1,
        }
    }
    out
}

fn winsize(fd: i32, cols: u16, rows: u16) {
    let ws = libc::winsize {
        ws_row: rows,
        ws_col: cols,
        ws_xpixel: cols * 16,
        ws_ypixel: rows * 34,
    };
    // SAFETY: fd 是 PTY，ws 是有效的输入。
    unsafe { libc::ioctl(fd, libc::TIOCSWINSZ, &ws) };
}

fn main() -> io::Result<()> {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let split = args.iter().position(|a| a == "--").expect("-- CMD");
    let (out, (cols, rows)) = (&args[0], size(&args[1]));
    let mut steps: Vec<(Duration, Step)> = args[2..split]
        .iter()
        .map(|s| {
            let mut p = s.splitn(3, ':');
            let at = Duration::from_secs_f64(p.next().unwrap().parse().unwrap());
            let step = match p.next().unwrap() {
                "size" => {
                    let (c, r) = size(p.next().unwrap());
                    Step::Size(c, r)
                }
                "keys" => Step::Keys(unescape(p.next().unwrap())),
                _ => Step::Stop,
            };
            (at, step)
        })
        .collect();
    steps.sort_by_key(|s| s.0);
    let cmd = &args[split + 1..];

    let (mut master, mut slave) = (-1, -1);
    // SAFETY: 输出参数有效。
    assert_eq!(
        unsafe {
            libc::openpty(
                &mut master,
                &mut slave,
                std::ptr::null_mut(),
                std::ptr::null_mut(),
                std::ptr::null_mut(),
            )
        },
        0
    );
    winsize(master, cols, rows);
    // SAFETY: openpty 刚给的 fd。
    let (master, slave) = unsafe { (OwnedFd::from_raw_fd(master), OwnedFd::from_raw_fd(slave)) };
    let mut child = unsafe {
        Command::new(&cmd[0])
            .args(&cmd[1..])
            .env("TERM", "xterm-256color")
            .env("COLORTERM", "truecolor")
            .env("TERM_PROGRAM", "Sotty")
            .stdin(Stdio::from(slave.try_clone()?))
            .stdout(Stdio::from(slave.try_clone()?))
            .stderr(Stdio::from(slave))
            .pre_exec(|| {
                libc::setsid();
                libc::ioctl(0, libc::TIOCSCTTY as _, 0);
                Ok(())
            })
            .spawn()?
    };
    let fd = master.as_raw_fd();
    let mut pty = std::fs::File::from(master);

    let header = Header {
        version: sotty_rec::FORMAT_VERSION,
        start: sotty_rec::format::format_rfc3339_utc(0),
        cmd: vec![cmd[0].clone()],
        cols,
        rows,
        term: Some("xterm-256color".into()),
        term_program: Some("Sotty".into()),
        term_program_version: None,
        host: Default::default(),
        recorder: "remote-replica record".into(),
        record_input: true,
        stripped_env: vec![],
    };
    let mut rec = Writer::new(io::BufWriter::new(std::fs::File::create(out)?), &header).unwrap();
    let mut vt = sotty_vt::Terminal::new(remote_replica::config(cols, rows));
    let start = Instant::now();
    let us = |at: Instant| at.duration_since(start).as_micros() as u64;
    let (mut buf, mut replies, mut next) = (vec![0u8; 64 * 1024], Vec::new(), 0);
    loop {
        let now = Instant::now();
        while next < steps.len() && now.duration_since(start) >= steps[next].0 {
            match &steps[next].1 {
                Step::Size(c, r) => {
                    winsize(fd, *c, *r);
                    vt.resize(GridSize {
                        cols: *c,
                        rows: *r,
                        cell_width_px: 16,
                        cell_height_px: 34,
                    });
                    rec.write_event(&Event::Resize {
                        t: us(now),
                        cols: *c,
                        rows: *r,
                    })
                    .unwrap();
                    rec.flush().unwrap();
                }
                Step::Keys(k) => {
                    pty.write_all(k)?;
                    rec.write_event(&Event::Input {
                        t: us(now),
                        data: k.clone(),
                    })
                    .unwrap();
                    rec.flush().unwrap();
                }
                Step::Stop => {
                    // 挂断以后有的程序还不退出（Claude Code 会等），直接结束它。
                    child.kill()?;
                    child.wait()?;
                    rec.flush().unwrap();
                    eprintln!("stopped at {:?}", now.duration_since(start));
                    return Ok(());
                }
            }
            next += 1;
        }
        let mut pfd = libc::pollfd {
            fd,
            events: libc::POLLIN,
            revents: 0,
        };
        // SAFETY: pfd 有效。
        if unsafe { libc::poll(&mut pfd, 1, 10) } <= 0 {
            continue;
        }
        let n = match pty.read(&mut buf) {
            Ok(0) | Err(_) => break,
            Ok(n) => n,
        };
        let now = Instant::now();
        vt.advance(&buf[..n], now);
        rec.write_event(&Event::Output {
            t: us(now),
            data: buf[..n].to_vec(),
        })
        .unwrap();
        rec.flush().unwrap();
        vt.take_replies(&mut replies);
        if !replies.is_empty() {
            pty.write_all(&replies)?;
            replies.clear();
        }
    }
    child.wait()?;
    rec.flush().unwrap();
    eprintln!("child exited at {:?}", start.elapsed());
    Ok(())
}
