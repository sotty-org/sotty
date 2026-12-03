//! `SOTTY_BIN_DIR`：每个 app 实例在 `$TMPDIR/sotty-<pid>/bin/` 下放一个软链接 `sotty`，指向
//! 命令行工具，子进程的环境里带上这个目录。
//!
//! - 打包后命令行工具是 `Contents/MacOS/sotty-cli`：主程序叫 `Sotty`，APFS 默认不分大小写，
//!   两个文件名不能只差大小写。开发构建下是 target 目录里的 `sotty`（cargo 的 bin 名）。
//! - 把目录加进 PATH 是 zsh 集成的事，app 不改子进程的 PATH：`/etc/zprofile` 的 path_helper
//!   和用户的 rc 都会重设 PATH。
//! - 退出时删掉目录；启动时顺便删掉已经不在的进程留下的。只删长得像我们建的：属于当前
//!   用户，名字是 `sotty-<pid>`，里面只有 `bin/sotty` 一个软链接。被清掉一半的也删：
//!   `sotty-<已经不在的 pid>` 是空目录，或者里面只有一个空的 `bin`。
//! - 系统可能替我们删：【事实】launchd 的 `com.apple.bsd.dirhelper` 每天 03:35 跑一次，
//!   环境变量 `CLEAN_FILES_OLDER_THAN_DAYS=3`，二进制里有 "Cleaning %s older than %ld days"
//!   和 "/var/folders/"（macOS 27.0.1 上看的 plist 和 strings）。`$TMPDIR` 就在
//!   `/var/folders/…/T/` 下。【推断，没验证】实例跑了三天以上，软链接可能被它删掉，之后
//!   `$SOTTY_BIN_DIR/sotty` 找不到；它比的是哪个时间戳、碰不碰软链接都没查到。所以每开一个
//!   tab 先检查一次，不在就补建（[`BinDir::ensure`]）；被删了一半的目录（空的 root、空的
//!   bin）也算我们的，退出和下次启动照样删。`com.apple.tmp_cleaner` 只清 `/tmp`，不管这里。

use std::fs;
use std::io;
use std::os::unix::fs::{DirBuilderExt, MetadataExt};
use std::path::{Path, PathBuf};

use log::{info, warn};

/// 子进程环境里的变量名，和 zsh 集成对好的（sotty-e2）。
pub const ENV: &str = "SOTTY_BIN_DIR";

const PREFIX: &str = "sotty-";
const BIN: &str = "bin";
const LINK: &str = "sotty";

/// 本实例的 `sotty-<pid>` 目录。drop 时删掉。
pub struct BinDir {
    root: PathBuf,
    bin: PathBuf,
    /// 软链接指向的命令行工具，补建时用。
    cli: PathBuf,
}

impl BinDir {
    /// 在 `tmp` 下建 `sotty-<pid>/bin/sotty`，指向 `cli`。同一个 pid 的旧目录（之前的进程崩溃了，
    /// pid 又被这次用上）长得像我们建的就先删掉；不像的不碰，返回错误。
    pub fn create(tmp: &Path, pid: u32, cli: &Path) -> io::Result<BinDir> {
        Self::create_with(tmp, pid, cli, symlink)
    }

    /// 同上，建软链接的函数由调用方给（测试用它造出建到一半失败的情况）。
    fn create_with(
        tmp: &Path,
        pid: u32,
        cli: &Path,
        symlink: impl FnOnce(&Path, &Path) -> io::Result<()>,
    ) -> io::Result<BinDir> {
        let root = tmp.join(format!("{PREFIX}{pid}"));
        build(&root, cli, symlink)?;
        Ok(BinDir {
            bin: root.join(BIN),
            root,
            cli: cli.to_owned(),
        })
    }

    /// 开新 tab 之前：软链接还在就什么也不做；被系统清掉了（整个目录或者一半，见模块文档）
    /// 就在原来的位置按原样补建。目录被换成了不像我们建的东西时不碰，返回错误。
    pub fn ensure(&self) -> io::Result<()> {
        if fs::symlink_metadata(self.bin.join(LINK)).is_ok_and(|m| m.file_type().is_symlink()) {
            return Ok(());
        }
        build(&self.root, &self.cli, symlink)
    }

    /// `SOTTY_BIN_DIR` 的值。
    pub fn path(&self) -> &Path {
        &self.bin
    }
}

impl Drop for BinDir {
    fn drop(&mut self) {
        // 运行期间被别人改过（多了文件、软链接换成了文件），就不删了。
        if is_ours(&self.root)
            && let Err(err) = remove(&self.root)
        {
            warn!("could not remove {}: {err}", self.root.display());
        }
    }
}

fn symlink(target: &Path, link: &Path) -> io::Result<()> {
    std::os::unix::fs::symlink(target, link)
}

/// 建 `root/bin/sotty`，指向 `cli`。`root` 已经在、并且像我们建的（包括被清掉一半的），先删掉
/// 重建；不像的不碰（建 `root` 时报已存在）。建到一半失败时把已经建的空目录删掉。
fn build(
    root: &Path,
    cli: &Path,
    symlink: impl FnOnce(&Path, &Path) -> io::Result<()>,
) -> io::Result<()> {
    if is_ours(root) {
        remove(root)?;
    }
    fs::DirBuilder::new().mode(0o700).create(root)?;
    let bin = root.join(BIN);
    let made = fs::create_dir(&bin).and_then(|()| symlink(cli, &bin.join(LINK)));
    if let Err(err) = made {
        let _ = fs::remove_dir(&bin);
        let _ = fs::remove_dir(root);
        return Err(err);
    }
    Ok(())
}

/// 新 tab 的子进程环境里的 `SOTTY_BIN_DIR`。软链接可能被系统清掉了，先补上
/// （[`BinDir::ensure`]）；补不上这个 tab 就不设，记一条日志。
pub fn env_for(dir: Option<&BinDir>) -> Option<(String, String)> {
    let dir = dir?;
    if let Err(err) = dir.ensure() {
        warn!("could not restore the command line tool link: {err}; {ENV} is not set");
        return None;
    }
    Some((ENV.to_owned(), dir.path().display().to_string()))
}

/// 启动时：先清掉已经不在的进程留下的目录，再建自己的，指向 `cli`（[`crate::paths::Paths`]）。
/// 没有命令行工具、或者建不了，返回 None，子进程不设 `SOTTY_BIN_DIR`。没有工具的 warn 由
/// `Paths` 写过了。
pub fn setup(cli: Option<&Path>) -> Option<BinDir> {
    setup_in(&real_tmp(), cli)
}

/// 用户的 $TMPDIR。单元测试不能在这里建、清 `sotty-<pid>`：一律用 Session 自己的临时目录
/// （session/mod.rs 的 TestRoot），新写的测试一碰这里就挂。
fn real_tmp() -> PathBuf {
    if cfg!(test) {
        panic!("unit tests must not use the real temporary directory; use the session's test root");
    }
    std::env::temp_dir()
}

/// 同 [`setup`]，在 `tmp` 下建、清（测试用临时目录）。
pub fn setup_in(tmp: &Path, cli: Option<&Path>) -> Option<BinDir> {
    let tmp = tmp.to_owned();
    let pid = std::process::id();
    let swept = sweep(&tmp, pid, alive);
    if swept > 0 {
        info!("removed {swept} stale command line directories");
    }
    match BinDir::create(&tmp, pid, cli?) {
        Ok(dir) => {
            info!("command line tool linked in {}", dir.path().display());
            Some(dir)
        }
        Err(err) => {
            warn!("could not link the command line tool: {err}; {ENV} is not set");
            None
        }
    }
}

/// 命令行工具：`exe` 同目录下的 `sotty-cli`（打包后），没有就找 `sotty`（`cargo run`）。是
/// `exe` 自己的不算：目录不分大小写时，打包后的 `sotty` 就是主程序 `Sotty`。
pub(crate) fn find_cli(exe: &Path) -> Option<PathBuf> {
    let dir = exe.parent()?;
    let me = fs::metadata(exe).ok();
    ["sotty-cli", "sotty"]
        .into_iter()
        .map(|name| dir.join(name))
        .find(|path| is_other_file(path, me.as_ref()))
}

/// `path` 是普通文件（跟着软链接看），并且和 `me`（本进程的可执行文件）不是同一个文件。
pub(crate) fn is_other_file(path: &Path, me: Option<&fs::Metadata>) -> bool {
    fs::metadata(path).is_ok_and(|meta| {
        meta.is_file() && !me.is_some_and(|me| (me.dev(), me.ino()) == (meta.dev(), meta.ino()))
    })
}

/// 删掉 `tmp` 下已经不在的进程留下的 `sotty-<pid>`（自己的 pid 不算）。返回删了几个。
fn sweep(tmp: &Path, own: u32, alive: impl Fn(u32) -> bool) -> usize {
    let Ok(entries) = fs::read_dir(tmp) else {
        return 0;
    };
    entries
        .flatten()
        .filter(|entry| {
            entry
                .file_name()
                .to_str()
                .and_then(pid_of)
                .is_some_and(|pid| pid != own && !alive(pid))
        })
        .filter(|entry| {
            let root = entry.path();
            is_ours(&root) && remove(&root).is_ok()
        })
        .count()
}

/// `sotty-<pid>` 里的 pid。写法要和我们生成的一模一样（没有前导零、没有正负号）。
fn pid_of(name: &str) -> Option<u32> {
    let pid: u32 = name.strip_prefix(PREFIX)?.parse().ok()?;
    (name[PREFIX.len()..] == pid.to_string()).then_some(pid)
}

/// 进程还在不在。不确定的（pid 超出范围、没权限发信号）都算在。
pub(crate) fn alive(pid: u32) -> bool {
    let Ok(pid) = i32::try_from(pid) else {
        return true;
    };
    if pid <= 0 {
        return true;
    }
    // SAFETY: 信号 0 只检查进程存不存在，不发任何东西。
    let found = unsafe { libc::kill(pid, 0) } == 0;
    found || io::Error::last_os_error().raw_os_error() != Some(libc::ESRCH)
}

/// `root` 是不是我们建的样子：属于当前用户的目录（不是软链接），里面只有 `bin`，`bin` 是目录，
/// 里面只有软链接 `sotty`。被清掉一半的也算：`root` 是空的，或者 `bin` 是空的。
fn is_ours(root: &Path) -> bool {
    let names = |dir: &Path| -> Option<Vec<String>> {
        let entries = fs::read_dir(dir).ok()?;
        entries
            .map(|e| e.ok()?.file_name().into_string().ok())
            .collect()
    };
    // SAFETY: geteuid 没有前置条件。
    let uid = unsafe { libc::geteuid() };
    if !fs::symlink_metadata(root).is_ok_and(|m| m.is_dir() && m.uid() == uid) {
        return false;
    }
    match names(root).as_deref() {
        Some([]) => true,
        Some([name]) if name == BIN => {
            let bin = root.join(BIN);
            fs::symlink_metadata(&bin).is_ok_and(|m| m.is_dir())
                && match names(&bin).as_deref() {
                    Some([]) => true,
                    Some([name]) if name == LINK => fs::symlink_metadata(bin.join(LINK))
                        .is_ok_and(|m| m.file_type().is_symlink()),
                    _ => false,
                }
        }
        _ => false,
    }
}

/// 删掉我们建的目录（包括被清掉一半的）。不递归：中途多出来的东西会让 remove_dir 失败，
/// 留着不动。
fn remove(root: &Path) -> io::Result<()> {
    let missing_ok = |result: io::Result<()>| match result {
        Err(err) if err.kind() == io::ErrorKind::NotFound => Ok(()),
        result => result,
    };
    let bin = root.join(BIN);
    missing_ok(fs::remove_file(bin.join(LINK)))?;
    missing_ok(fs::remove_dir(&bin))?;
    fs::remove_dir(root)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    #[should_panic(expected = "must not use the real temporary directory")]
    fn unit_tests_cannot_use_the_real_tmpdir() {
        real_tmp();
    }

    /// 假的命令行工具：一个普通文件。
    fn fake_tool(dir: &Path, name: &str) -> PathBuf {
        let path = dir.join(name);
        fs::write(&path, "#!/bin/sh\n").unwrap();
        path
    }

    /// 照我们的样子手工建一个 `sotty-<name>/bin/sotty`。
    fn ours(tmp: &Path, name: &str, target: &Path) -> PathBuf {
        let root = tmp.join(name);
        fs::create_dir_all(root.join(BIN)).unwrap();
        std::os::unix::fs::symlink(target, root.join(BIN).join(LINK)).unwrap();
        root
    }

    #[test]
    fn the_link_points_at_the_tool_and_goes_away_on_drop() {
        let tmp = tempfile::tempdir().unwrap();
        let tool = fake_tool(tmp.path(), "sotty-cli");
        let dir = BinDir::create(tmp.path(), 4242, &tool).unwrap();
        let root = tmp.path().join("sotty-4242");
        assert_eq!(dir.path(), root.join("bin"));
        assert_eq!(fs::read_link(dir.path().join("sotty")).unwrap(), tool);
        assert!(is_ours(&root));
        // 只有本人能进。
        let mode = fs::metadata(&root).unwrap().mode() & 0o777;
        assert_eq!(mode, 0o700);
        drop(dir);
        assert!(!root.exists());
        assert!(tool.exists(), "the tool itself stays");
    }

    /// 同一个 pid 的旧目录：像我们建的就换成新的；不像的不碰，建不出来。
    #[test]
    fn a_leftover_with_the_same_pid_is_replaced_only_if_it_is_ours() {
        let tmp = tempfile::tempdir().unwrap();
        let old = fake_tool(tmp.path(), "old");
        let new = fake_tool(tmp.path(), "new");
        ours(tmp.path(), "sotty-7", &old);
        let dir = BinDir::create(tmp.path(), 7, &new).unwrap();
        assert_eq!(fs::read_link(dir.path().join("sotty")).unwrap(), new);

        let stranger = tmp.path().join("sotty-8");
        fs::create_dir(&stranger).unwrap();
        fs::write(stranger.join("notes"), "keep").unwrap();
        assert!(BinDir::create(tmp.path(), 8, &new).is_err());
        assert_eq!(fs::read_to_string(stranger.join("notes")).unwrap(), "keep");
    }

    /// 建到一半失败（软链接建不了）：已经建的目录都删掉，不留残骸。
    #[test]
    fn a_failed_link_leaves_nothing_behind() {
        let tmp = tempfile::tempdir().unwrap();
        let tool = fake_tool(tmp.path(), "sotty-cli");
        let failed = BinDir::create_with(tmp.path(), 11, &tool, |target, link| {
            assert_eq!(target, tool);
            assert_eq!(link, tmp.path().join("sotty-11/bin/sotty"));
            // 失败时 bin 已经建好了。
            assert!(link.parent().unwrap().is_dir());
            Err(io::Error::other("no links here"))
        });
        assert_eq!(failed.err().unwrap().to_string(), "no links here");
        assert!(!tmp.path().join("sotty-11").exists());
        assert!(tool.exists());
    }

    /// 系统清掉了软链接（或者连 bin、整个目录一起）：开新 tab 时按原样补建。没被动过的不碰；
    /// 被换成别的东西的不碰，返回错误。
    #[test]
    fn a_link_cleaned_away_is_put_back_before_a_new_tab() {
        let tmp = tempfile::tempdir().unwrap();
        let tool = fake_tool(tmp.path(), "sotty-cli");
        let dir = BinDir::create(tmp.path(), 12, &tool).unwrap();
        let root = tmp.path().join("sotty-12");
        let link = dir.path().join("sotty");
        let check = || {
            assert_eq!(fs::read_link(&link).unwrap(), tool);
            assert!(is_ours(&root));
            assert_eq!(fs::metadata(&root).unwrap().mode() & 0o777, 0o700);
        };

        let before = fs::symlink_metadata(&link).unwrap().ino();
        dir.ensure().unwrap();
        assert_eq!(
            fs::symlink_metadata(&link).unwrap().ino(),
            before,
            "left alone"
        );

        fs::remove_file(&link).unwrap();
        dir.ensure().unwrap();
        check();
        fs::remove_file(&link).unwrap();
        fs::remove_dir(dir.path()).unwrap();
        dir.ensure().unwrap();
        check();
        remove(&root).unwrap();
        dir.ensure().unwrap();
        check();

        // 软链接的位置上是个普通文件：不像我们建的，不碰。
        fs::remove_file(&link).unwrap();
        fs::write(&link, "someone else's").unwrap();
        assert!(dir.ensure().is_err());
        assert_eq!(fs::read_to_string(&link).unwrap(), "someone else's");
        fs::remove_file(&link).unwrap();
        // 目录里多了别的东西、软链接没了：也不碰。
        fs::write(root.join("notes"), "").unwrap();
        assert!(dir.ensure().is_err());
        assert!(root.join("notes").exists());
        fs::remove_file(root.join("notes")).unwrap();
        dir.ensure().unwrap();
        check();
    }

    /// 新 tab 的环境：软链接在（或者补上了）才设 `SOTTY_BIN_DIR`；补不上、没有目录都不设。
    #[test]
    fn a_tab_gets_the_variable_only_when_the_link_is_there() {
        let tmp = tempfile::tempdir().unwrap();
        let tool = fake_tool(tmp.path(), "sotty-cli");
        let dir = BinDir::create(tmp.path(), 14, &tool).unwrap();
        let expected = Some((ENV.to_owned(), dir.path().display().to_string()));
        assert_eq!(env_for(None), None);
        assert_eq!(env_for(Some(&dir)), expected);
        let link = dir.path().join("sotty");
        fs::remove_file(&link).unwrap();
        assert_eq!(env_for(Some(&dir)), expected);
        assert_eq!(fs::read_link(&link).unwrap(), tool);
        // 补不上：软链接的位置被别的东西占了。
        fs::remove_file(&link).unwrap();
        fs::write(&link, "someone else's").unwrap();
        assert_eq!(env_for(Some(&dir)), None);
    }

    /// 被清掉一半的目录也算我们的：退出时删，下次启动扫的时候也删。
    #[test]
    fn half_cleaned_directories_are_still_ours() {
        let tmp = tempfile::tempdir().unwrap();
        let t = tmp.path();
        let tool = fake_tool(t, "tool");
        // root 是空的。
        let empty = t.join("sotty-200");
        fs::create_dir(&empty).unwrap();
        // bin 是空的。
        let no_link = t.join("sotty-201");
        fs::create_dir_all(no_link.join(BIN)).unwrap();
        assert!(is_ours(&empty) && is_ours(&no_link));
        // 只有 bin 以外的东西、或者 bin 里是别的：不算。
        let other = t.join("sotty-202");
        fs::create_dir(&other).unwrap();
        fs::write(other.join("bin"), "a file named bin").unwrap();
        let stray = t.join("sotty-203");
        fs::create_dir_all(stray.join(BIN)).unwrap();
        fs::write(stray.join("bin/other"), "").unwrap();
        assert!(!is_ours(&other) && !is_ours(&stray));

        assert_eq!(sweep(t, 1, |_| false), 2);
        assert!(!empty.exists() && !no_link.exists());
        assert!(other.join("bin").is_file() && stray.join("bin/other").exists());

        // 退出时：软链接（连同 bin）被清掉了，照样删。
        for strip in [&["bin/sotty"][..], &["bin/sotty", "bin"][..]] {
            let dir = BinDir::create(t, 13, &tool).unwrap();
            let root = t.join("sotty-13");
            for path in strip {
                let path = root.join(path);
                if path.is_dir() {
                    fs::remove_dir(&path).unwrap();
                } else {
                    fs::remove_file(&path).unwrap();
                }
            }
            drop(dir);
            assert!(!root.exists(), "{strip:?}");
        }
    }

    /// 运行期间目录被改过：drop 时不删。
    #[test]
    fn a_changed_directory_is_left_alone_on_drop() {
        let tmp = tempfile::tempdir().unwrap();
        let tool = fake_tool(tmp.path(), "sotty-cli");
        let dir = BinDir::create(tmp.path(), 9, &tool).unwrap();
        fs::write(dir.path().join("extra"), "").unwrap();
        let root = tmp.path().join("sotty-9");
        drop(dir);
        assert!(root.join("bin/extra").exists());
        assert!(root.join("bin/sotty").symlink_metadata().is_ok());
    }

    #[test]
    fn sweeping_removes_only_our_directories_of_dead_processes() {
        let tmp = tempfile::tempdir().unwrap();
        let t = tmp.path();
        let tool = fake_tool(t, "tool");
        let dead = ours(t, "sotty-100", &tool);
        let living = ours(t, "sotty-101", &tool);
        let own = ours(t, "sotty-102", &tool);
        // 名字不对：不是 pid、带前导零、别的前缀。
        let named = [
            ours(t, "sotty-abc", &tool),
            ours(t, "sotty-0100", &tool),
            ours(t, "sotty-", &tool),
            ours(t, "keel-100", &tool),
        ];
        // 进程不在了，但内容不像我们建的。
        let extra = ours(t, "sotty-103", &tool);
        fs::write(extra.join("bin/other"), "").unwrap();
        let file = t.join("sotty-104");
        fs::create_dir_all(file.join(BIN)).unwrap();
        fs::write(file.join("bin/sotty"), "a real file").unwrap();
        let sibling = ours(t, "sotty-105", &tool);
        fs::write(sibling.join("notes"), "").unwrap();
        // 一个叫 sotty-<pid> 的普通文件。
        fs::write(t.join("sotty-106"), "").unwrap();
        // 指向别处的软链接（即使那边长得像我们的）。
        let elsewhere = tempfile::tempdir().unwrap();
        let target = ours(elsewhere.path(), "sotty-1", &tool);
        std::os::unix::fs::symlink(&target, t.join("sotty-107")).unwrap();

        let swept = sweep(t, 102, |pid| pid == 101);
        assert_eq!(swept, 1);
        assert!(!dead.exists());
        // 留下的连里面的 bin/sotty 也没动过（删到一半也不行）。
        for kept in [&living, &own, &extra, &file, &sibling]
            .into_iter()
            .chain(&named)
        {
            assert!(
                kept.join("bin/sotty").symlink_metadata().is_ok(),
                "{} was touched",
                kept.display()
            );
        }
        assert!(t.join("sotty-106").exists());
        assert!(target.join("bin/sotty").symlink_metadata().is_ok());
        assert!(tool.exists());
    }

    #[test]
    fn pids_are_written_the_way_we_write_them() {
        assert_eq!(pid_of("sotty-42"), Some(42));
        for name in [
            "sotty-",
            "sotty-042",
            "sotty-+42",
            "sotty-4x",
            "sotty-99999999999",
            "Sotty-42",
        ] {
            assert_eq!(pid_of(name), None, "{name}");
        }
    }

    #[test]
    fn this_process_is_alive_and_a_reaped_child_is_not() {
        assert!(alive(std::process::id()));
        // launchd（init）：别的用户的进程，kill 返回 EPERM，也算在。
        assert!(alive(1));
        let mut child = std::process::Command::new("/usr/bin/true").spawn().unwrap();
        let pid = child.id();
        child.wait().unwrap();
        assert!(!alive(pid));
        // 不确定的都算在，不去删。
        assert!(alive(0));
        assert!(alive(u32::MAX));
    }

    #[test]
    fn the_tool_is_sotty_cli_then_sotty_but_never_the_app_itself() {
        let tmp = tempfile::tempdir().unwrap();
        let exe = fake_tool(tmp.path(), "sotty-app");
        assert_eq!(find_cli(&exe), None);
        let sotty = fake_tool(tmp.path(), "sotty");
        assert_eq!(find_cli(&exe), Some(sotty.clone()));
        let cli = fake_tool(tmp.path(), "sotty-cli");
        assert_eq!(find_cli(&exe), Some(cli));
        // 目录不是文件。
        fs::remove_file(tmp.path().join("sotty-cli")).unwrap();
        fs::create_dir(tmp.path().join("sotty-cli")).unwrap();
        assert_eq!(find_cli(&exe), Some(sotty.clone()));

        // 打包后没有 sotty-cli：`sotty` 就是主程序自己（目录不分大小写时的 `Sotty`），不要。
        let bundle = tempfile::tempdir().unwrap();
        let app = fake_tool(bundle.path(), "sotty");
        assert_eq!(find_cli(&app), None);
        // 硬链接也是同一个文件。
        let other = tempfile::tempdir().unwrap();
        let main = fake_tool(other.path(), "Main");
        fs::hard_link(&main, other.path().join("sotty")).unwrap();
        assert_eq!(find_cli(&main), None);
    }
}
