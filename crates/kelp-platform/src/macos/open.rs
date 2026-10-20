//! 用别的 app 打开文件。

use std::path::Path;
use std::process::{Command, Stdio};

/// 用默认的文本编辑器打开 `path`（`open -t`）。`.toml` 不一定关联了 app，所以不按扩展名找。
/// 不等它结束：子进程由后台线程回收。`open` 失败时在那个线程上调 `on_failure`，参数是给用户
/// 看的原因（`open` 自己的错误输出，没有就是退出码）。启动不了 `open` 时直接返回错误，不调
/// `on_failure`。
pub fn open_in_text_editor(
    path: &Path,
    on_failure: impl FnOnce(String) + Send + 'static,
) -> std::io::Result<()> {
    open_with(Path::new("/usr/bin/open"), path, on_failure)
}

/// [`open_in_text_editor`] 的实现，`program` 是执行的程序。测试换成必然失败的程序，不运行
/// `open`。
fn open_with(
    program: &Path,
    path: &Path,
    on_failure: impl FnOnce(String) + Send + 'static,
) -> std::io::Result<()> {
    let child = Command::new(program)
        .arg("-t")
        .arg(path)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::piped())
        .spawn()?;
    let shown = path.display().to_string();
    std::thread::spawn(move || {
        if let Some(reason) = failure(child.wait_with_output()) {
            log::warn!("open -t {shown}: {reason}");
            on_failure(reason);
        }
    });
    Ok(())
}

/// `open` 的结果里给用户看的失败原因；成功时是 `None`。
fn failure(output: std::io::Result<std::process::Output>) -> Option<String> {
    match output {
        Ok(output) if output.status.success() => None,
        Ok(output) => {
            let stderr = String::from_utf8_lossy(&output.stderr);
            let stderr = stderr.trim();
            Some(if stderr.is_empty() {
                format!("open exited with {}", output.status)
            } else {
                stderr.to_owned()
            })
        }
        Err(err) => Some(err.to_string()),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::mpsc;
    use std::time::Duration;

    /// 程序失败时，原因经 `on_failure` 在后台线程上回来。用 `/usr/bin/false` 代替 `open`，
    /// 测试不运行 `open`。
    #[test]
    fn a_failed_open_reports_why() {
        let (tx, rx) = mpsc::channel();
        let path = Path::new("/nonexistent-kelp-test/missing.toml");
        open_with(Path::new("/usr/bin/false"), path, move |reason| {
            tx.send(reason).unwrap()
        })
        .unwrap();
        let reason = rx.recv_timeout(Duration::from_secs(30)).unwrap();
        assert_eq!(reason, "open exited with exit status: 1");
    }

    /// 程序启动不了：直接返回错误，不调 `on_failure`。
    #[test]
    fn a_missing_program_is_an_error() {
        let program = Path::new("/nonexistent-kelp-test/open");
        let path = Path::new("/nonexistent-kelp-test/missing.toml");
        let err = open_with(program, path, |_| panic!("on_failure called")).unwrap_err();
        assert_eq!(err.kind(), std::io::ErrorKind::NotFound);
    }

    #[test]
    fn failures_prefer_what_open_printed() {
        use std::os::unix::process::ExitStatusExt;
        let output = |code: i32, stderr: &str| {
            Ok(std::process::Output {
                status: std::process::ExitStatus::from_raw(code << 8),
                stdout: Vec::new(),
                stderr: stderr.as_bytes().to_vec(),
            })
        };
        assert_eq!(failure(output(0, "")), None);
        assert_eq!(
            failure(output(1, "The file /x does not exist.\n")).as_deref(),
            Some("The file /x does not exist.")
        );
        assert_eq!(
            failure(output(1, "  ")).as_deref(),
            Some("open exited with exit status: 1")
        );
    }
}
