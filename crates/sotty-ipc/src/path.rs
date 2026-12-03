//! socket 放在哪里（设计草案 §6.1）。

use std::ffi::OsString;
use std::io;
use std::path::{Path, PathBuf};

/// `sockaddr_un.sun_path` 的大小，含结尾的 NUL。
#[cfg(target_os = "macos")]
const SUN_PATH_LEN: usize = 104;
#[cfg(not(target_os = "macos"))]
const SUN_PATH_LEN: usize = 108;

/// 运行目录：macOS 是 `~/Library/Application Support/Sotty/run`，Linux 是 `$XDG_RUNTIME_DIR/sotty`。
pub fn runtime_dir() -> io::Result<PathBuf> {
    #[cfg(target_os = "macos")]
    {
        let home = env_dir("HOME")?;
        Ok(home.join("Library/Application Support/Sotty/run"))
    }
    #[cfg(not(target_os = "macos"))]
    {
        Ok(env_dir("XDG_RUNTIME_DIR")?.join("sotty"))
    }
}

fn env_dir(var: &str) -> io::Result<PathBuf> {
    match std::env::var_os(var) {
        Some(dir) if !dir.is_empty() => Ok(PathBuf::from(dir)),
        _ => Err(io::Error::new(
            io::ErrorKind::NotFound,
            format!("{var} is not set"),
        )),
    }
}

/// 这个实例自己的 socket：`<dir>/sotty-<pid>.sock`。路径超过 `sun_path` 时报错，不截断。
pub fn instance_socket(dir: &Path, pid: u32) -> io::Result<PathBuf> {
    checked(dir.join(format!("sotty-{pid}.sock")))
}

/// 指向最近启动的实例的符号链接，给在 Sotty 外面运行的 `sotty` 命令用。
pub fn latest_link(dir: &Path) -> io::Result<PathBuf> {
    checked(dir.join("sotty.sock"))
}

/// 检查路径能放进 `sun_path`。截断会连到别的路径上，所以只能报错。
pub(crate) fn checked(path: PathBuf) -> io::Result<PathBuf> {
    let len = OsString::from(path.as_os_str()).len();
    if len >= SUN_PATH_LEN {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            format!(
                "socket path is {len} bytes, the limit is {} bytes: {}",
                SUN_PATH_LEN - 1,
                path.display()
            ),
        ));
    }
    Ok(path)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn long_paths_are_rejected_not_truncated() {
        let short = Path::new("/tmp/k");
        assert!(instance_socket(short, 123).is_ok());
        let long = PathBuf::from(format!("/tmp/{}", "x".repeat(SUN_PATH_LEN)));
        let err = instance_socket(&long, 123).unwrap_err();
        assert_eq!(err.kind(), io::ErrorKind::InvalidInput);
    }

    #[test]
    fn limit_is_exclusive_of_the_nul() {
        // 刚好 SUN_PATH_LEN - 1 字节可以，再多一个字节就不行。
        let fits = PathBuf::from(format!("/{}", "x".repeat(SUN_PATH_LEN - 2)));
        assert!(checked(fits).is_ok());
        let too_long = PathBuf::from(format!("/{}", "x".repeat(SUN_PATH_LEN - 1)));
        assert!(checked(too_long).is_err());
    }
}
