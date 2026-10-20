//! 用别的 app 打开文件。

use std::path::Path;
use std::process::Command;

/// 用默认的文本编辑器打开 `path`（`open -t`）。`.toml` 不一定关联了 app，所以不按扩展名找。
/// 不等它结束：子进程由后台线程回收，失败只记日志。只有启动不了 `open` 时返回错误。
pub fn open_in_text_editor(path: &Path) -> std::io::Result<()> {
    let mut child = Command::new("/usr/bin/open").arg("-t").arg(path).spawn()?;
    let shown = path.display().to_string();
    std::thread::spawn(move || match child.wait() {
        Ok(status) if status.success() => {}
        Ok(status) => log::warn!("open -t {shown} exited with {status}"),
        Err(err) => log::warn!("open -t {shown}: {err}"),
    });
    Ok(())
}
