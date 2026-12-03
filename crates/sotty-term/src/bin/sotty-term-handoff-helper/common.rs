//! 辅助程序和 `tests/handoff.rs` 共用：写端的输出格式、经 unix socket 传 fd、记录输出的内核。
#![allow(dead_code)]

use std::io::{self, Read, Write};
use std::mem::MaybeUninit;
use std::os::fd::{AsRawFd, FromRawFd, OwnedFd, RawFd};
use std::os::unix::net::UnixStream;
use std::process::ExitStatus;
use std::ptr;
use std::sync::mpsc::Sender;
use std::time::Instant;

use sotty_core::TermEvent;
use sotty_term::io::{PtyHandler, PtyListener};

/// 写端每行的字节数，含换行。
pub const LINE: usize = 64;

/// 写端写完以后的结束标记。
pub const END: &[u8] = b"END\n";

/// 第 `i` 行（从 1 起）：8 位行号、空格、填充，换行结尾，共 [`LINE`] 字节。
pub fn line(i: u64) -> Vec<u8> {
    let mut out = format!("{i:08} ").into_bytes();
    out.resize(LINE - 1, b'a' + (i % 26) as u8);
    out.push(b'\n');
    out
}

/// 第 `from` 行起的 `n` 行，再加 [`END`]。
pub fn lines(from: u64, n: u64) -> Vec<u8> {
    let mut out = Vec::with_capacity(n as usize * LINE + END.len());
    for i in from..from + n {
        out.extend_from_slice(&line(i));
    }
    out.extend_from_slice(END);
    out
}

/// 写进 sink 的字节：只有小写字母，终端的输入处理不会改它。
pub fn sink_bytes(n: usize) -> Vec<u8> {
    (0..n).map(|i| b'a' + (i * 7 % 26) as u8).collect()
}

/// FNV-1a，sink 报回收到的字节用。
pub fn fnv(bytes: &[u8]) -> u64 {
    bytes.iter().fold(0xcbf2_9ce4_8422_2325, |h, &b| {
        (h ^ u64::from(b)).wrapping_mul(0x100_0000_01b3)
    })
}

/// 经 `sock` 发一个 fd，附带 `payload`（不能为空）。
pub fn send_fd(sock: &UnixStream, fd: RawFd, payload: &[u8]) -> io::Result<()> {
    assert!(!payload.is_empty());
    let mut iov = libc::iovec {
        iov_base: payload.as_ptr() as *mut _,
        iov_len: payload.len(),
    };
    // SAFETY: CMSG_SPACE 只做算术。
    let space = unsafe { libc::CMSG_SPACE(size_of::<RawFd>() as u32) } as usize;
    let mut control = vec![0u8; space];
    // SAFETY: msghdr 全零是合法的初值，下面逐个填。
    let mut msg: libc::msghdr = unsafe { MaybeUninit::zeroed().assume_init() };
    msg.msg_iov = &mut iov;
    msg.msg_iovlen = 1;
    msg.msg_control = control.as_mut_ptr().cast();
    msg.msg_controllen = space as libc::socklen_t;
    // SAFETY: control 的长度是 CMSG_SPACE(一个 fd)，放得下一个 cmsghdr 和一个 fd。
    unsafe {
        let cmsg = libc::CMSG_FIRSTHDR(&msg);
        (*cmsg).cmsg_level = libc::SOL_SOCKET;
        (*cmsg).cmsg_type = libc::SCM_RIGHTS;
        (*cmsg).cmsg_len = libc::CMSG_LEN(size_of::<RawFd>() as u32) as libc::socklen_t;
        ptr::write_unaligned(libc::CMSG_DATA(cmsg).cast::<RawFd>(), fd);
    }
    // SAFETY: msg 指向的缓冲在调用期间都有效。
    let n = unsafe { libc::sendmsg(sock.as_raw_fd(), &msg, 0) };
    if n < 0 {
        return Err(io::Error::last_os_error());
    }
    if n as usize != payload.len() {
        return Err(io::Error::other("short sendmsg"));
    }
    Ok(())
}

/// 收 [`send_fd`] 发来的 fd 和 `len` 字节的附带数据。
pub fn recv_fd(sock: &UnixStream, len: usize) -> io::Result<(OwnedFd, Vec<u8>)> {
    let mut payload = vec![0u8; len];
    let mut iov = libc::iovec {
        iov_base: payload.as_mut_ptr().cast(),
        iov_len: len,
    };
    // SAFETY: CMSG_SPACE 只做算术。
    let space = unsafe { libc::CMSG_SPACE(size_of::<RawFd>() as u32) } as usize;
    let mut control = vec![0u8; space];
    // SAFETY: 同 send_fd。
    let mut msg: libc::msghdr = unsafe { MaybeUninit::zeroed().assume_init() };
    msg.msg_iov = &mut iov;
    msg.msg_iovlen = 1;
    msg.msg_control = control.as_mut_ptr().cast();
    msg.msg_controllen = space as libc::socklen_t;
    // SAFETY: msg 指向的缓冲在调用期间都有效。
    let n = unsafe { libc::recvmsg(sock.as_raw_fd(), &mut msg, libc::MSG_WAITALL) };
    if n < 0 {
        return Err(io::Error::last_os_error());
    }
    if n as usize != len {
        return Err(io::Error::other("short recvmsg"));
    }
    // SAFETY: recvmsg 填好了 control；只认一个 SCM_RIGHTS。
    let fd = unsafe {
        let cmsg = libc::CMSG_FIRSTHDR(&msg);
        if cmsg.is_null()
            || (*cmsg).cmsg_level != libc::SOL_SOCKET
            || (*cmsg).cmsg_type != libc::SCM_RIGHTS
        {
            return Err(io::Error::other("no fd in the message"));
        }
        OwnedFd::from_raw_fd(ptr::read_unaligned(libc::CMSG_DATA(cmsg).cast::<RawFd>()))
    };
    // 收到的 fd 不带 FD_CLOEXEC。
    // SAFETY: fcntl 只改这个 fd 的标记。
    if unsafe { libc::fcntl(fd.as_raw_fd(), libc::F_SETFD, libc::FD_CLOEXEC) } < 0 {
        return Err(io::Error::last_os_error());
    }
    Ok((fd, payload))
}

pub fn write_u64(w: &mut impl Write, v: u64) -> io::Result<()> {
    w.write_all(&v.to_le_bytes())
}

pub fn read_u64(r: &mut impl Read) -> io::Result<u64> {
    let mut b = [0u8; 8];
    r.read_exact(&mut b)?;
    Ok(u64::from_le_bytes(b))
}

/// 单调时钟的纳秒数，各个进程用的是同一个钟，可以互相比。只调 clock_gettime，信号处理函数里也能用。
pub fn now_ns() -> u64 {
    let mut ts = libc::timespec {
        tv_sec: 0,
        tv_nsec: 0,
    };
    // SAFETY: 只写 ts。
    unsafe { libc::clock_gettime(libc::CLOCK_MONOTONIC, &mut ts) };
    ts.tv_sec as u64 * 1_000_000_000 + ts.tv_nsec as u64
}

/// 写端每收到一次 SIGHUP 往标记文件写的一条记录：`H` 加收到时的 [`now_ns`]（8 字节小端）。
pub const HANGUP_RECORD: usize = 9;

/// 退出状态编成一个数：退出码是 0–255，被信号杀掉是 1000 + 信号，拿不到是 [`NO_STATUS`]，等不到是
/// [`NO_EXIT`]。
pub const NO_STATUS: u64 = 2000;
pub const NO_EXIT: u64 = 3000;

pub fn encode_status(status: Option<ExitStatus>) -> u64 {
    use std::os::unix::process::ExitStatusExt;
    match status {
        None => NO_STATUS,
        Some(s) => match (s.code(), s.signal()) {
            (Some(code), _) => code as u64,
            (None, Some(sig)) => 1000 + sig as u64,
            (None, None) => NO_STATUS,
        },
    }
}

/// 只记输出的内核。应答由测试直接放进 `replies`。
#[derive(Default)]
pub struct Recorder {
    pub output: Vec<u8>,
    pub replies: Vec<u8>,
    damaged: bool,
}

impl PtyHandler for Recorder {
    fn advance(&mut self, bytes: &[u8], _now: Instant) {
        self.output.extend_from_slice(bytes);
        self.damaged = true;
    }

    fn take_replies(&mut self, out: &mut Vec<u8>) {
        out.append(&mut self.replies);
    }

    fn drain_events(&mut self, out: &mut Vec<TermEvent>) {
        if std::mem::take(&mut self.damaged) {
            out.push(TermEvent::Damage);
        }
    }

    fn tick(&mut self, _now: Instant) -> Option<Instant> {
        None
    }

    fn on_child_exit(&mut self) {}
}

/// 只转发子进程退出。
pub struct ExitListener(pub Sender<Option<ExitStatus>>);

impl PtyListener for ExitListener {
    fn wakeup(&self) {}

    fn events(&self, _events: Vec<TermEvent>) {}

    fn child_exit(&self, status: Option<ExitStatus>) {
        let _ = self.0.send(status);
    }
}
