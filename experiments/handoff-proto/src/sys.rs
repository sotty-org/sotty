//! 系统调用的薄包装：开 PTY、在 PTY 上起子进程、SCM_RIGHTS 传 fd、帧、kqueue、时钟。

use std::ffi::CString;
use std::io::{self, Read, Write};
use std::os::fd::{AsRawFd, FromRawFd, OwnedFd, RawFd};
use std::os::unix::net::UnixStream;
use std::os::unix::process::CommandExt;
use std::process::{Child, Command, Stdio};

pub fn cvt(r: libc::c_int) -> io::Result<libc::c_int> {
    if r == -1 {
        Err(io::Error::last_os_error())
    } else {
        Ok(r)
    }
}

pub fn now_ns() -> u64 {
    let mut ts = libc::timespec {
        tv_sec: 0,
        tv_nsec: 0,
    };
    // SAFETY: ts 是有效的输出参数。
    unsafe { libc::clock_gettime(libc::CLOCK_MONOTONIC_RAW, &mut ts) };
    ts.tv_sec as u64 * 1_000_000_000 + ts.tv_nsec as u64
}

pub fn set_cloexec(fd: RawFd) -> io::Result<()> {
    // SAFETY: 只改 fd 标志。
    unsafe {
        let flags = cvt(libc::fcntl(fd, libc::F_GETFD))?;
        cvt(libc::fcntl(fd, libc::F_SETFD, flags | libc::FD_CLOEXEC))?;
    }
    Ok(())
}

pub fn openpty() -> io::Result<(OwnedFd, OwnedFd)> {
    let (mut master, mut slave) = (-1, -1);
    let mut ws = libc::winsize {
        ws_row: 24,
        ws_col: 80,
        ws_xpixel: 0,
        ws_ypixel: 0,
    };
    // SAFETY: 输出参数有效；name 和 termp 可以为空。
    cvt(unsafe {
        libc::openpty(
            &mut master,
            &mut slave,
            std::ptr::null_mut(),
            std::ptr::null_mut(),
            &mut ws,
        )
    })?;
    set_cloexec(master)?;
    set_cloexec(slave)?;
    // SAFETY: openpty 刚给的 fd，归我们所有。
    Ok(unsafe { (OwnedFd::from_raw_fd(master), OwnedFd::from_raw_fd(slave)) })
}

/// 在新 PTY 上起 `argv`：setsid、把从端设成控制终端、0/1/2 接从端，3 以上的 fd 不留给它。
/// 和 Sotty 开 tab 时一样。返回 master 和子进程。
pub fn spawn_on_pty(argv: &[String]) -> io::Result<(OwnedFd, Child)> {
    let (master, slave) = openpty()?;
    let slave_fd = slave.as_raw_fd();
    let mut cmd = Command::new(&argv[0]);
    cmd.args(&argv[1..]);
    cmd.stdin(slave.try_clone()?)
        .stdout(slave.try_clone()?)
        .stderr(slave);
    // SAFETY: pre_exec 里只调 async-signal-safe 的函数。
    unsafe {
        cmd.pre_exec(move || {
            cvt(libc::setsid())?;
            cvt(libc::ioctl(slave_fd, libc::TIOCSCTTY as _, 0))?;
            libc::signal(libc::SIGHUP, libc::SIG_DFL);
            for fd in 3..256 {
                let flags = libc::fcntl(fd, libc::F_GETFD);
                if flags >= 0 && flags & libc::FD_CLOEXEC == 0 {
                    libc::fcntl(fd, libc::F_SETFD, flags | libc::FD_CLOEXEC);
                }
            }
            Ok(())
        });
    }
    let child = cmd.spawn()?;
    Ok((master, child))
}

/// 起一个和自己脱开的进程（新会话，stdin 接 /dev/null），输出写到 `log`。
pub fn spawn_detached(argv: &[String], log: &std::path::Path) -> io::Result<Child> {
    let out = std::fs::File::create(log)?;
    let mut cmd = Command::new(&argv[0]);
    cmd.args(&argv[1..])
        .stdin(Stdio::null())
        .stdout(out.try_clone()?)
        .stderr(out);
    // SAFETY: 同上。
    unsafe {
        cmd.pre_exec(|| {
            cvt(libc::setsid())?;
            Ok(())
        });
    }
    cmd.spawn()
}

// ---- 帧：u32 长度（含类型字节）、u8 类型、内容。fd 跟着帧头一起发。----

pub const HELLO: u8 = 1;
pub const READY: u8 = 2;
pub const COMMIT: u8 = 3;
pub const STARTED: u8 = 4;
pub const NAK: u8 = 5;

pub fn send_frame(sock: &mut UnixStream, kind: u8, body: &[u8], fds: &[RawFd]) -> io::Result<()> {
    let mut frame = Vec::with_capacity(5 + body.len());
    frame.extend_from_slice(&((body.len() + 1) as u32).to_le_bytes());
    frame.push(kind);
    frame.extend_from_slice(body);
    let sent = if fds.is_empty() {
        0
    } else {
        send_fds(sock, &frame, fds)?
    };
    sock.write_all(&frame[sent..])
}

fn send_fds(sock: &UnixStream, data: &[u8], fds: &[RawFd]) -> io::Result<usize> {
    let fd_bytes = std::mem::size_of_val(fds) as u32;
    // SAFETY: CMSG_SPACE 只做算术。
    let space = unsafe { libc::CMSG_SPACE(fd_bytes) } as usize;
    let mut control = vec![0u8; space];
    let mut iov = libc::iovec {
        iov_base: data.as_ptr() as *mut _,
        iov_len: data.len(),
    };
    // SAFETY: msghdr 全零是合法的初值；下面填好的指针在 sendmsg 返回前都有效。
    unsafe {
        let mut msg: libc::msghdr = std::mem::zeroed();
        msg.msg_iov = &mut iov;
        msg.msg_iovlen = 1;
        msg.msg_control = control.as_mut_ptr().cast();
        msg.msg_controllen = space as _;
        let cmsg = libc::CMSG_FIRSTHDR(&msg);
        (*cmsg).cmsg_level = libc::SOL_SOCKET;
        (*cmsg).cmsg_type = libc::SCM_RIGHTS;
        (*cmsg).cmsg_len = libc::CMSG_LEN(fd_bytes) as _;
        std::ptr::copy_nonoverlapping(fds.as_ptr(), libc::CMSG_DATA(cmsg).cast(), fds.len());
        Ok(cvt(libc::sendmsg(sock.as_raw_fd(), &msg, 0) as libc::c_int)? as usize)
    }
}

/// 读一帧。帧头用 recvmsg 读，带过来的 fd 一并返回（设好 CLOEXEC）。对端关了返回 `UnexpectedEof`。
pub fn recv_frame(
    sock: &mut UnixStream,
    max_fds: usize,
) -> io::Result<(u8, Vec<u8>, Vec<OwnedFd>)> {
    let mut head = [0u8; 5];
    let mut fds = Vec::new();
    // SAFETY: 同 send_fds。
    let space = unsafe { libc::CMSG_SPACE((max_fds.max(1) * 4) as u32) } as usize;
    let mut control = vec![0u8; space];
    let n = unsafe {
        let mut iov = libc::iovec {
            iov_base: head.as_mut_ptr().cast(),
            iov_len: head.len(),
        };
        let mut msg: libc::msghdr = std::mem::zeroed();
        msg.msg_iov = &mut iov;
        msg.msg_iovlen = 1;
        msg.msg_control = control.as_mut_ptr().cast();
        msg.msg_controllen = space as _;
        let n = libc::recvmsg(sock.as_raw_fd(), &mut msg, 0);
        if n < 0 {
            return Err(io::Error::last_os_error());
        }
        let mut cmsg = libc::CMSG_FIRSTHDR(&msg);
        while !cmsg.is_null() {
            if (*cmsg).cmsg_level == libc::SOL_SOCKET && (*cmsg).cmsg_type == libc::SCM_RIGHTS {
                let data = libc::CMSG_DATA(cmsg) as *const RawFd;
                let count = ((*cmsg).cmsg_len as usize - libc::CMSG_LEN(0) as usize) / 4;
                for i in 0..count {
                    let fd = data.add(i).read_unaligned();
                    set_cloexec(fd)?;
                    fds.push(OwnedFd::from_raw_fd(fd));
                }
            }
            cmsg = libc::CMSG_NXTHDR(&msg, cmsg);
        }
        if msg.msg_flags & libc::MSG_CTRUNC != 0 {
            return Err(io::Error::other("control data truncated"));
        }
        n as usize
    };
    if n == 0 {
        return Err(io::ErrorKind::UnexpectedEof.into());
    }
    sock.read_exact(&mut head[n..])?;
    let len = u32::from_le_bytes(head[..4].try_into().unwrap()) as usize;
    let mut body = vec![0u8; len - 1];
    sock.read_exact(&mut body)?;
    Ok((head[4], body, fds))
}

// ---- kqueue：监视不是自己子进程的进程什么时候结束 ----

pub struct ProcWatch {
    kq: OwnedFd,
}

impl ProcWatch {
    pub fn new() -> io::Result<ProcWatch> {
        // SAFETY: kqueue 没有参数。
        let kq = cvt(unsafe { libc::kqueue() })?;
        set_cloexec(kq)?;
        // SAFETY: 刚建的 fd。
        Ok(ProcWatch {
            kq: unsafe { OwnedFd::from_raw_fd(kq) },
        })
    }

    /// 注册 NOTE_EXIT | NOTE_EXITSTATUS。返回 0 或 errno。
    pub fn add(&self, pid: i32) -> i32 {
        let ev = kevent(
            pid,
            libc::EV_ADD | libc::EV_ONESHOT,
            libc::NOTE_EXIT | libc::NOTE_EXITSTATUS,
        );
        // SAFETY: 只传一个 changelist 项，不收事件。
        let r = unsafe {
            libc::kevent(
                self.kq.as_raw_fd(),
                &ev,
                1,
                std::ptr::null_mut(),
                0,
                std::ptr::null(),
            )
        };
        if r == -1 {
            io::Error::last_os_error().raw_os_error().unwrap_or(-1)
        } else {
            0
        }
    }

    /// 等一个事件，最多 `timeout_ms`。返回 (pid, fflags, data)。
    pub fn wait(&self, timeout_ms: u64) -> Option<(i32, u32, isize)> {
        let mut out = kevent(0, 0, 0);
        let ts = libc::timespec {
            tv_sec: (timeout_ms / 1000) as _,
            tv_nsec: ((timeout_ms % 1000) * 1_000_000) as _,
        };
        // SAFETY: 输出数组长度 1。
        let r = unsafe { libc::kevent(self.kq.as_raw_fd(), std::ptr::null(), 0, &mut out, 1, &ts) };
        (r == 1).then_some((out.ident as i32, out.fflags, out.data))
    }
}

fn kevent(pid: i32, flags: u16, fflags: u32) -> libc::kevent {
    libc::kevent {
        ident: pid as usize,
        filter: libc::EVFILT_PROC,
        flags,
        fflags,
        data: 0,
        udata: std::ptr::null_mut(),
    }
}

pub fn alive(pid: i32) -> bool {
    // SAFETY: 信号 0 只查存在。
    unsafe { libc::kill(pid, 0) == 0 || *libc::__error() == libc::EPERM }
}

pub fn cstr(s: &str) -> CString {
    CString::new(s).expect("no NUL")
}
