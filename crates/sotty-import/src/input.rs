//! 读输入文件：只读普通文件，最多读 [`MAX_BYTES`]。
//!
//! 不能先 `metadata` 看大小再读：FIFO 和字符设备的长度是 0，过了大小检查之后 `read_to_string`
//! 会一直读下去，打开 FIFO 时还会卡在 open 上等写端。所以用 O_NONBLOCK 打开（打开 FIFO 不等
//! 写端；对普通文件的读没有影响），fstat 确认是普通文件，再最多读 `MAX_BYTES + 1` 个字节。
//! 再加 O_NOCTTY：路径指向一个终端设备时，open 不会让它成为进程的控制终端（没有控制终端的
//! 进程，比如从 app 里调起的 `sotty import`，打开 tty 时默认会占用它）。

use std::fs::{File, OpenOptions};
use std::io::{self, Read};
use std::path::Path;

/// 读的文件最多这么大：配置和主题都只有几 KB，再大多半是读错了文件。
pub const MAX_BYTES: u64 = 1 << 20;

#[derive(Debug)]
pub enum ReadError {
    /// 目录、FIFO、设备之类。
    NotRegular,
    TooLarge,
    Io(io::Error),
}

/// 打开一个普通文件来读。打开 FIFO 不会等写端，打开之后发现不是普通文件就报错。
pub fn open_regular(path: &Path) -> Result<File, ReadError> {
    let mut options = OpenOptions::new();
    options.read(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        options.custom_flags(libc::O_NONBLOCK | libc::O_NOCTTY);
    }
    let file = options.open(path).map_err(ReadError::Io)?;
    if !file.metadata().map_err(ReadError::Io)?.is_file() {
        return Err(ReadError::NotRegular);
    }
    Ok(file)
}

/// 读整个文件，超过 [`MAX_BYTES`] 时报 `TooLarge`。
pub fn read_limited(path: &Path) -> Result<Vec<u8>, ReadError> {
    let file = open_regular(path)?;
    let mut bytes = Vec::new();
    file.take(MAX_BYTES + 1)
        .read_to_end(&mut bytes)
        .map_err(ReadError::Io)?;
    if bytes.len() as u64 > MAX_BYTES {
        return Err(ReadError::TooLarge);
    }
    Ok(bytes)
}

#[cfg(test)]
mod tests {
    use std::sync::mpsc;
    use std::time::Duration;

    use super::*;

    /// 在另一个线程里读，5 秒没返回就算卡住（不让回归把整个测试挂死）。
    fn read_soon(path: &Path) -> Result<Vec<u8>, ReadError> {
        let path = path.to_owned();
        let (tx, rx) = mpsc::channel();
        std::thread::spawn(move || {
            let _ = tx.send(read_limited(&path));
        });
        rx.recv_timeout(Duration::from_secs(5))
            .expect("reading must not block")
    }

    #[test]
    fn regular_files_up_to_the_limit() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("f");
        std::fs::write(&path, vec![b'a'; MAX_BYTES as usize]).unwrap();
        assert_eq!(read_soon(&path).unwrap().len() as u64, MAX_BYTES);
        std::fs::write(&path, vec![b'a'; MAX_BYTES as usize + 1]).unwrap();
        assert!(matches!(read_soon(&path), Err(ReadError::TooLarge)));
        assert!(matches!(read_soon(dir.path()), Err(ReadError::NotRegular)));
        assert!(matches!(
            read_soon(&dir.path().join("missing")),
            Err(ReadError::Io(e)) if e.kind() == io::ErrorKind::NotFound
        ));
    }

    #[cfg(unix)]
    #[test]
    fn fifos_and_devices_are_refused_without_blocking() {
        let dir = tempfile::tempdir().unwrap();
        let fifo = dir.path().join("fifo");
        let c = std::ffi::CString::new(fifo.as_os_str().as_encoded_bytes()).unwrap();
        assert_eq!(unsafe { libc::mkfifo(c.as_ptr(), 0o600) }, 0);
        assert!(matches!(read_soon(&fifo), Err(ReadError::NotRegular)));
        // 长度是 0、读不完的字符设备。
        assert!(matches!(
            read_soon(Path::new("/dev/zero")),
            Err(ReadError::NotRegular)
        ));
    }
}
