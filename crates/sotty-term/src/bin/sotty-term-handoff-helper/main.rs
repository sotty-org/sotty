//! 只给 `tests/handoff.rs` 用的辅助程序（升级交接 H2 的测试，docs/design/upgrade-handoff.md §10.1）。
//! 测试只起它，不起 shell。
//!
//! - `writer <行数> <交接点> <标记文件> <退出码>`：当 PTY 的子进程。写 [`common::lines`] 的前
//!   `交接点` 个字节，等一行 `go` 再写剩下的（交接点不小于总长时一口气写完）；然后一行一行读输入：
//!   `exit` 按退出码退出，`more <n>` 接着写 n 行和结束标记，读到 EOF 退出。收到 SIGHUP 往标记文件写
//!   一条记录（[`common::HANGUP_RECORD`]）再以 129 退出。
//! - `stubborn <标记文件>`：当 PTY 的子进程，不理 SIGHUP（每次照样写一条记录）。写 `READY`，等一行
//!   `go` 再写结束标记，读到 EOF 以 0 退出。
//! - `sink <字节数> <退出码>`：当 PTY 的子进程。设好原样输入以后写 `READY`，先睡 300 ms（让输入
//!   堵在写队列里），再按原样读够
//!   字节数，写一行 `GOT <字节数> <fnv>`，按退出码退出。
//! - `quit <退出码>`：当 PTY 的子进程，马上退出。
//! - `reader <socket> <exit|abandon|drop>`：连上测试的 socket，收 pane 数和每个 pane 的 master fd、
//!   子进程 pid，`pty::adopt` 以后给每个写端发 `go`，读到结束标记，把读到的字节报回去；再按模式：
//!   - `exit`：给每个 pane 写 `exit`，等子进程退出，报退出状态；
//!   - `abandon`：停下线程、`into_handoff`、drop，报一个字节；
//!   - `drop`：发 `Shutdown`（线程里照常 drop，挂断），报线程结束用了多少 ms，再报发 `Shutdown`
//!     之前的 [`common::now_ns`]。
//!
//!   每个 pane 另留一份 master（和 appcore 的 `ForegroundProbe` 一样），等测试发一个字节或者关掉
//!   socket 才退出。

#[cfg(unix)]
mod common;

#[cfg(unix)]
fn main() {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let args: Vec<&str> = args.iter().map(String::as_str).collect();
    match args.as_slice() {
        ["writer", n, split, marker, code] => unix::writer(
            n.parse().unwrap(),
            split.parse().unwrap(),
            marker,
            code.parse().unwrap(),
        ),
        ["sink", n, code] => unix::sink(n.parse().unwrap(), code.parse().unwrap()),
        ["stubborn", marker] => unix::stubborn(marker),
        ["quit", code] => std::process::exit(code.parse().unwrap()),
        ["reader", sock, mode] => unix::reader(sock, mode),
        _ => {
            eprintln!("usage: see the source");
            std::process::exit(2);
        }
    }
}

#[cfg(not(unix))]
fn main() {}

#[cfg(unix)]
mod unix {
    use std::borrow::Cow;
    use std::fs::File;
    use std::io::{BufRead, BufReader, Read, Write};
    use std::mem::ManuallyDrop;
    use std::os::fd::{AsRawFd, FromRawFd};
    use std::os::unix::net::UnixStream;
    use std::sync::atomic::{AtomicBool, AtomicI32, Ordering};
    use std::sync::{Arc, mpsc};
    use std::time::{Duration, Instant};

    use sotty_term::io::{self, PtyMsg};
    use sotty_term::pty::{self, Pty};
    use sotty_term::sync::FairMutex;

    use super::common::*;

    static MARKER: AtomicI32 = AtomicI32::new(-1);

    /// 收到 SIGHUP 不退出（`stubborn`）。
    static STUBBORN: AtomicBool = AtomicBool::new(false);

    extern "C" fn on_hangup(_: libc::c_int) {
        let fd = MARKER.load(Ordering::Relaxed);
        let mut record = [b'H'; HANGUP_RECORD];
        record[1..].copy_from_slice(&now_ns().to_le_bytes());
        // SAFETY: clock_gettime、write 和 _exit 都是 async-signal-safe。
        unsafe {
            if fd >= 0 {
                libc::write(fd, record.as_ptr().cast(), record.len());
            }
            if !STUBBORN.load(Ordering::Relaxed) {
                libc::_exit(129);
            }
        }
    }

    /// 打开标记文件，装上 SIGHUP 的处理函数。
    fn record_hangups(marker: &str) {
        let file = std::fs::OpenOptions::new()
            .create(true)
            .append(true)
            .open(marker)
            .unwrap();
        MARKER.store(file.as_raw_fd(), Ordering::Relaxed);
        std::mem::forget(file);
        // SAFETY: 装一个只做 async-signal-safe 调用的处理函数。
        unsafe { libc::signal(libc::SIGHUP, on_hangup as *const () as libc::sighandler_t) };
    }

    /// 标准输入输出是 PTY 的从端。关掉回显和输出处理（`\n` 不换成 `\r\n`）；`raw` 时再关掉行编辑、
    /// 信号键和流控，输入原样读出来。
    fn set_tty(raw: bool) {
        // SAFETY: termios 全零是合法的初值，tcgetattr 填好它。
        let mut t: libc::termios = unsafe { std::mem::zeroed() };
        unsafe { libc::tcgetattr(0, &mut t) };
        t.c_lflag &= !(libc::ECHO | libc::ECHOE | libc::ECHOK | libc::ECHONL);
        t.c_oflag &= !libc::OPOST;
        if raw {
            t.c_lflag &= !(libc::ICANON | libc::ISIG | libc::IEXTEN);
            t.c_iflag &= !(libc::IXON | libc::ICRNL | libc::INLCR | libc::ISTRIP);
            t.c_cc[libc::VMIN] = 1;
            t.c_cc[libc::VTIME] = 0;
        }
        // SAFETY: 同上。
        unsafe { libc::tcsetattr(0, libc::TCSANOW, &t) };
    }

    /// 不经缓冲写到标准输出。
    fn stdout() -> ManuallyDrop<File> {
        // SAFETY: fd 1 一直开着；ManuallyDrop 不关它。
        ManuallyDrop::new(unsafe { File::from_raw_fd(1) })
    }

    pub fn writer(n: u64, split: usize, marker: &str, code: i32) {
        record_hangups(marker);
        set_tty(false);
        let mut out = stdout();
        let mut input = BufReader::new(std::io::stdin()).lines();
        // 写到交接点停下，等接手的一方发 `go`：PTY 的缓冲放得下全部输出，不停下的话交出去之前
        // 旧的一边就全读走了，交接点也随机器忙闲变。
        let all = lines(1, n);
        if split < all.len() {
            out.write_all(&all[..split]).unwrap();
            match input.next() {
                Some(Ok(go)) if go == "go" => {}
                _ => std::process::exit(3),
            }
            out.write_all(&all[split..]).unwrap();
        } else {
            out.write_all(&all).unwrap();
        }
        let mut next = n + 1;
        for cmd in input {
            let Ok(cmd) = cmd else { break };
            if cmd == "exit" {
                std::process::exit(code);
            }
            if let Some(k) = cmd.strip_prefix("more ") {
                let k: u64 = k.parse().unwrap();
                out.write_all(&lines(next, k)).unwrap();
                next += k;
            }
        }
        std::process::exit(0);
    }

    pub fn stubborn(marker: &str) {
        STUBBORN.store(true, Ordering::Relaxed);
        record_hangups(marker);
        set_tty(false);
        let mut out = stdout();
        out.write_all(b"READY\n").unwrap();
        let mut input = BufReader::new(std::io::stdin()).lines();
        match input.next() {
            Some(Ok(go)) if go == "go" => {}
            _ => std::process::exit(3),
        }
        out.write_all(END).unwrap();
        // 收到 SIGHUP 以后接着读（std 的读遇到 EINTR 会重来）。
        for line in input {
            if line.is_err() {
                break;
            }
        }
        std::process::exit(0);
    }

    pub fn sink(n: usize, code: i32) {
        set_tty(true);
        // 测试看到这一行才开始写输入：之前还是行编辑模式，多出来的输入会被回显或者丢掉。
        stdout().write_all(b"READY\n").unwrap();
        std::thread::sleep(Duration::from_millis(300));
        let mut got = vec![0u8; n];
        std::io::stdin().read_exact(&mut got).unwrap();
        writeln!(stdout(), "GOT {} {:016x}", got.len(), fnv(&got)).unwrap();
        std::process::exit(code);
    }

    struct Pane {
        handler: Arc<FairMutex<Recorder>>,
        sender: io::PtySender,
        thread: std::thread::JoinHandle<()>,
        /// 和 appcore 的 `ForegroundProbe` 一样另留一份 master：关 pane 时 master 不是最后一份，
        /// 内核不会挂断，只有 drop 自己发的 SIGHUP 能挂断。
        probe: std::os::fd::OwnedFd,
        exits: mpsc::Receiver<Option<std::process::ExitStatus>>,
    }

    pub fn reader(sock: &str, mode: &str) {
        let mut sock = UnixStream::connect(sock).unwrap();
        let count = read_u64(&mut sock).unwrap();
        let mut panes = Vec::new();
        for _ in 0..count {
            let (master, pid) = recv_fd(&sock, 4).unwrap();
            let pid = u32::from_le_bytes(pid.try_into().unwrap());
            let pty = pty::adopt(master, pid).unwrap();
            let probe = pty.dup_master().unwrap();
            let handler = Arc::new(FairMutex::new(Recorder::default()));
            let (tx, exits) = mpsc::channel();
            let (sender, thread) = io::spawn(pty, handler.clone(), ExitListener(tx), true).unwrap();
            panes.push(Pane {
                handler,
                sender,
                thread,
                probe,
                exits,
            });
        }
        // 都接上了：测试这时才关掉自己那份 master。
        sock.write_all(b"A").unwrap();
        for pane in &panes {
            pane.sender
                .send(PtyMsg::Input(Cow::Borrowed(b"go\n")))
                .unwrap();
        }

        let deadline = Instant::now() + Duration::from_secs(30);
        for pane in &panes {
            while !pane.handler.lock().output.ends_with(END) && Instant::now() < deadline {
                std::thread::sleep(Duration::from_millis(2));
            }
            let output = std::mem::take(&mut pane.handler.lock().output);
            write_u64(&mut sock, output.len() as u64).unwrap();
            sock.write_all(&output).unwrap();
        }

        let mut probes = Vec::new();
        for pane in panes {
            probes.push(pane.probe);
            match mode {
                "exit" => {
                    pane.sender
                        .send(PtyMsg::Input(Cow::Borrowed(b"exit\n")))
                        .unwrap();
                    let status = match pane.exits.recv_timeout(Duration::from_secs(5)) {
                        Ok(status) => encode_status(status),
                        Err(_) => NO_EXIT,
                    };
                    write_u64(&mut sock, status).unwrap();
                }
                "abandon" => {
                    let paused = pane.sender.pause::<Pty>().unwrap().recv().unwrap();
                    assert!(paused.unwritten.is_empty());
                    drop(paused.pty.into_handoff());
                    sock.write_all(b"B").unwrap();
                }
                "drop" => {
                    let sent = now_ns();
                    let started = Instant::now();
                    pane.sender.send(PtyMsg::Shutdown).unwrap();
                    while !pane.thread.is_finished() && started.elapsed() < Duration::from_secs(5) {
                        std::thread::sleep(Duration::from_millis(2));
                    }
                    let ms = if pane.thread.is_finished() {
                        started.elapsed().as_millis() as u64
                    } else {
                        u64::MAX
                    };
                    write_u64(&mut sock, ms).unwrap();
                    write_u64(&mut sock, sent).unwrap();
                }
                _ => panic!("unknown mode {mode}"),
            }
        }
        // 等测试核对完（发一个字节或者关掉 socket）再退出：退出时留着的那几份 master 都关掉，
        // 内核会挂断，测试就分不出挂断是谁做的了。
        let _ = sock.read(&mut [0u8; 1]);
        drop(probes);
    }
}
