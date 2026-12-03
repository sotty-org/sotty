//! 开窗口测量之前的无窗口自检（`experiments/frame-bench/run.sh run` 先跑它，不过就不开窗口）。
//!
//! 和 Swift 外壳一样经 C ABI 跑 sotty-appcore 的 frame bench，只是时间表换成几秒的
//! （`SOTTY_FRAME_BENCH_QUICK`），绘制目标是不挂在窗口上的 CAMetalLayer：tab 里是真的 zsh，
//! cat 的是真的文件。跑完检查记下的数据能用：
//! - mark 齐全、按顺序；
//! - shell 起来了：上限之内出了提示符（没有 `unsettled`）；
//! - 打字：合成的键真到了 shell（打的字回显到了屏幕上，没有 `unechoed`）；
//! - cat：PTY 线程真解析了大量输出（sotty-term `lock-stats` 记的字节数，只在测试里打开）；
//! - 退出时没有东西还在跑（Ctrl-C 停住了 cat，Quit 不用确认）。
//!
//! 第一次开窗口测量时合成的字母没有 text，一个都没到 shell，cat 的命令也没打出去，打字和 cat
//! 两段什么都没量到；这个自检就是为了在用掉用户的授权之前发现这类问题。
//!
//! 隔离和 `tests/ffi.rs` 一样：
//! - Sotty 自己：HOME、TMPDIR 换到临时目录，配置和状态目录由 argv_json 指过去。
//! - tab 里的 zsh：macOS 上默认 shell 经 `/usr/bin/login -flp` 启动，login 会把 HOME 改回
//!   passwd 里的真实目录。所以不读用户的 rc、不写用户的历史，靠的不是 HOME，而是 ZDOTDIR：
//!   - Sotty 把 ZDOTDIR 指到 argv_json 给的资源目录，那里放的是假 `.zshrc`；
//!   - 假 `.zshrc` 记下 HISTFILE（/etc/zshrc 设成 `${ZDOTDIR:-$HOME}/.zsh_history`），测试断言它
//!     在临时目录下，然后 unset，这个 zsh 不存历史；
//!   - 进程的 ZDOTDIR 也指到临时目录里的一份兜底 rc：Sotty 的 ZDOTDIR 要是丢了，zsh 读到的是它
//!     而不是 `~/.zshrc`，它写一个标记就退出，测试当场失败。
//!
//! 只在主线程上调 sotty_*，所以不用默认的测试 harness。中途 panic 时先释放 app（关掉 tab 里的
//! shell）再接着 panic，不在进程退出时才丢下 PTY。

#[cfg(target_os = "macos")]
fn main() {
    macos::run();
}

#[cfg(not(target_os = "macos"))]
fn main() {}

#[cfg(target_os = "macos")]
mod macos {
    use std::cell::RefCell;
    use std::ffi::{CString, c_void};
    use std::io::Write;
    use std::panic::AssertUnwindSafe;
    use std::path::Path;
    use std::ptr::null_mut;
    use std::time::{Duration, Instant};

    use objc2_quartz_core::CAMetalLayer;
    use sotty_ffi::abi::*;
    use sotty_ffi::*;

    // 不按回显的比例和延迟判断键到没到 shell：键没到时，提示符之类别的输出也会把键标成"有输出"
    // （实测字符键不带 text 时 20 个里有 17 个）；延迟的 p90 倒是分得开（真的回显十几毫秒，没到
    // 的散到 1 秒），但机器负载高时真的回显也会变慢，放进全量检查会误报。改由脚本看屏幕：打的
    // 字到上限还没回显就记 `unechoed`。延迟只打印出来。
    /// cat 段 PTY 线程至少要解析这么多字节（只有回显和提示符时是几 KB）。
    const CAT_BYTES: usize = 1 << 20;
    /// 脚本里等 shell 的几步各有上限（加起来约 1 分钟），负载高时也走得完。
    const DEADLINE: Duration = Duration::from_secs(90);

    thread_local! {
        static EFFECTS: RefCell<Vec<u32>> = const { RefCell::new(Vec::new()) };
    }

    unsafe extern "C" fn wakeup(_: *mut c_void) {}

    unsafe extern "C" fn effect(_: *mut c_void, _: *mut c_void, e: *const SottyEffect) -> bool {
        let tag = unsafe { (*e).tag };
        EFFECTS.with_borrow_mut(|v| v.push(tag));
        true
    }

    unsafe extern "C" fn snapshot(_: *mut c_void) -> SottyClipboardSnapshot {
        SottyClipboardSnapshot::default()
    }

    unsafe extern "C" fn read_nothing(_: *mut c_void) -> SottyString {
        SottyString::NULL
    }

    unsafe extern "C" fn read_png(_: *mut c_void, _: *mut SottyPngRefused) -> SottyString {
        SottyString::NULL
    }

    unsafe extern "C" fn free_string(_: *mut c_void, _: SottyString) {}

    unsafe extern "C" fn write(_: *mut c_void, _: SottyString) {}

    fn take_effects() -> Vec<u32> {
        EFFECTS.with_borrow_mut(std::mem::take)
    }

    pub fn run() {
        let root = tempfile::tempdir().unwrap();
        let root = root.path();
        let state = root.join("state");
        let args = setup(root);
        let host = SottyHost {
            wakeup: Some(wakeup),
            effect: Some(effect),
            clipboard_snapshot: Some(snapshot),
            clipboard_read_text: Some(read_nothing),
            clipboard_read_file_urls: Some(read_nothing),
            clipboard_read_png: Some(read_png),
            free_string: Some(free_string),
            clipboard_write: Some(write),
        };
        let app = unsafe { sotty_app_new(&host, null_mut(), args.as_ptr()) };
        assert!(!app.is_null());
        unsafe { sotty_app_set_system_appearance(app, true) };
        let layer = CAMetalLayer::new();
        let cfg = SottyWindowConfig {
            surface_kind: SURFACE_CA_METAL_LAYER,
            surface: &*layer as *const CAMetalLayer as *mut c_void,
            width: 800.0,
            height: 500.0,
            scale: 2.0,
            seed: 0,
        };
        let win = unsafe { sotty_window_new(app, &cfg, null_mut()) };
        assert!(!win.is_null());
        let titlebar = SottyTitlebar {
            height: 28.0,
            has_buttons: true,
            fullscreen: false,
            buttons: SottyRect {
                x: 8.0,
                y: 6.0,
                w: 52.0,
                h: 16.0,
            },
        };
        unsafe { sotty_window_set_titlebar(win, &titlebar) };
        sotty_term::lock_stats::take();
        unsafe { sotty_app_start(app) };

        let drove = std::panic::catch_unwind(AssertUnwindSafe(|| drive(app, win, root)));
        let (holds, _) = sotty_term::lock_stats::take();
        unsafe {
            sotty_window_free(win);
            sotty_app_free(app);
        }
        drop(layer);
        match drove {
            Err(panic) => std::panic::resume_unwind(panic),
            // 释放 app 时记录落了盘，报错带上脚本已经走到哪一段。
            Ok(Err(failed)) => {
                let marks = records(&state).map(|lines| mark_names(&lines).join(", "));
                panic!("{failed}; marks so far: {}", marks.unwrap_or_else(|e| e));
            }
            Ok(Ok(())) => {}
        }
        assert_not_fell_through(root);
        assert_history_is_ours(root);
        check(&state, holds.iter().map(|h| h.bytes).sum());
    }

    /// 像 Swift 外壳那样跑：每轮 tick，要帧时画一帧（按 120 Hz 的间隔），直到 Quit。脚本没走完
    /// 时返回原因，由调用方在释放 app 以后带上记下的 mark 报错。
    fn drive(app: *mut App, win: *mut Window, root: &Path) -> Result<(), String> {
        let deadline = Instant::now() + DEADLINE;
        let mut want_frame = false;
        loop {
            if Instant::now() >= deadline {
                return Err(format!("the script did not quit in {DEADLINE:?}"));
            }
            assert_not_fell_through(root);
            unsafe { sotty_app_tick(app, null_mut()) };
            let effects = take_effects();
            if effects.contains(&EFFECT_SHOW_DIALOG) {
                return Err(
                    "Quit asked for confirmation: something still runs (did Ctrl-C stop cat?)"
                        .into(),
                );
            }
            if effects.contains(&EFFECT_QUIT) {
                return Ok(());
            }
            want_frame |= effects.contains(&EFFECT_REQUEST_FRAME);
            if want_frame {
                want_frame = unsafe { sotty_window_frame(win, 0.0) };
            }
            std::thread::sleep(Duration::from_millis(8));
        }
    }

    /// 假 HOME、TMPDIR、ZDOTDIR 兜底、假 `.zshrc`、要 cat 的文件；返回 argv_json。进程级的环境
    /// 变量在这里一次设好（这时只有主线程）。
    fn setup(root: &Path) -> CString {
        let home = root.join("home");
        let tmp = root.join("tmp");
        let zsh = root.join("res/shell-integration/zsh");
        let cli = root.join("bin/sotty-cli");
        for dir in [&home, &tmp, &zsh, &cli.parent().unwrap().to_owned()] {
            std::fs::create_dir_all(dir).unwrap();
        }
        // 先记下 HISTFILE 再 unset（见文件开头）。
        std::fs::write(
            zsh.join(".zshrc"),
            format!(
                "print -r -- \"$HISTFILE\" > '{}'\nunset HISTFILE\nPS1='%# '\n",
                root.join("histfile").display()
            ),
        )
        .unwrap();
        let fallback = root.join("fallback-zdotdir");
        std::fs::create_dir_all(&fallback).unwrap();
        std::fs::write(
            fallback.join(".zshrc"),
            format!(
                "unset HISTFILE\n: > '{}'\nexit\n",
                root.join("fell-through").display()
            ),
        )
        .unwrap();
        std::fs::write(&cli, "#!/bin/sh\n").unwrap();
        // 1 MB 的文本，cat 一遍不到 1 秒，cat 段里循环好几遍。
        let file = root.join("cat.txt");
        let mut out = std::io::BufWriter::new(std::fs::File::create(&file).unwrap());
        for i in 0..16_000 {
            writeln!(out, "{i:>6} the frame bench check cats this file in a loop").unwrap();
        }
        drop(out);
        // SAFETY: 还没有别的线程。
        unsafe {
            std::env::set_var("HOME", &home);
            std::env::set_var("TMPDIR", &tmp);
            std::env::set_var("SHELL", "/bin/zsh");
            std::env::set_var("ZDOTDIR", &fallback);
            std::env::set_var("SOTTY_FRAME_BENCH", &file);
            std::env::set_var("SOTTY_FRAME_BENCH_QUICK", "1");
            std::env::remove_var("XDG_CONFIG_HOME");
            std::env::remove_var("XDG_STATE_HOME");
        }
        let args = serde_json::json!({
            "config_dir": root.join("config"),
            "state_dir": root.join("state"),
            "paths": {
                "resources_dir": root.join("res"),
                "cli_path": cli,
            },
        });
        CString::new(args.to_string()).unwrap()
    }

    /// tab 里的 zsh 读的是兜底 rc，不是 Sotty 给的假 rc。
    fn assert_not_fell_through(root: &Path) {
        assert!(
            !root.join("fell-through").exists(),
            "the tab's zsh lost Sotty's ZDOTDIR and read the fallback rc"
        );
    }

    /// tab 里的 zsh 本来要写的历史文件在临时目录下（login 把 HOME 改回了真实目录，见文件开头）。
    fn assert_history_is_ours(root: &Path) {
        let histfile = std::fs::read_to_string(root.join("histfile"))
            .expect("the fake .zshrc wrote down HISTFILE");
        assert_eq!(
            Path::new(histfile.trim_end()),
            root.join("res/shell-integration/zsh/.zsh_history"),
            "HISTFILE is not under the fake ZDOTDIR"
        );
    }

    /// frame stats 记下的每一行。
    fn records(state: &Path) -> Result<Vec<serde_json::Value>, String> {
        let dir = state.join("frame-stats");
        let file = std::fs::read_dir(&dir)
            .and_then(|mut d| d.next().transpose())
            .map_err(|e| format!("no frame stats in {}: {e}", dir.display()))?
            .ok_or_else(|| format!("no frame stats file in {}", dir.display()))?
            .path();
        let text = std::fs::read_to_string(file).map_err(|e| e.to_string())?;
        text.lines()
            .map(|l| serde_json::from_str(l).map_err(|e| e.to_string()))
            .collect()
    }

    fn mark_names(lines: &[serde_json::Value]) -> Vec<&str> {
        lines
            .iter()
            .filter(|l| l["ev"] == "mark")
            .filter_map(|l| l["name"].as_str())
            .collect()
    }

    fn check(state: &Path, cat_bytes: usize) {
        let lines = records(state).unwrap_or_else(|e| panic!("{e}"));
        let marks: Vec<(&str, u64)> = lines
            .iter()
            .filter(|l| l["ev"] == "mark")
            .map(|l| (l["name"].as_str().unwrap(), l["t"].as_u64().unwrap()))
            .collect();
        let names = mark_names(&lines);
        assert!(
            !names.contains(&"unsettled"),
            "no prompt with nothing else running showed up in the tab: the shell didn't start"
        );
        assert!(
            !names.contains(&"unechoed"),
            "the typed letters never showed up after the prompt: the keys don't reach the shell"
        );
        assert_eq!(
            names,
            [
                "idle",
                "idle_steady",
                "typing",
                "cat",
                "cat_end",
                "quit",
                "exit"
            ],
            "marks"
        );
        let at = |name| marks.iter().find(|(n, _)| *n == name).unwrap().1;
        let keys = |from, to| -> Vec<u64> {
            lines
                .iter()
                .filter(|l| l["ev"] == "key")
                .filter(|l| (from..to).contains(&l["t"].as_u64().unwrap()))
                .map(|l| l["lat"].as_u64().unwrap())
                .collect()
        };
        // 打字段：Ctrl-U、命令和回车是 cat 那一步按的，算在 cat 段。QUICK 打 20 个字母。
        let mut typed = keys(at("typing"), at("cat"));
        typed.sort_unstable();
        let ms = |p: f64| {
            typed
                .get(((typed.len().max(1) - 1) as f64 * p).round() as usize)
                .map_or(f64::NAN, |&us| us as f64 / 1000.0)
        };
        assert!(
            cat_bytes >= CAT_BYTES,
            "the PTY thread parsed only {cat_bytes} bytes: the cat loop didn't run"
        );
        let cat_keys = keys(at("cat"), at("cat_end")).len();
        assert!(cat_keys > 0, "no key during cat was echoed");
        let frames = |from, to| {
            lines
                .iter()
                .filter(|l| l["ev"] == "frame")
                .filter(|l| (from..to).contains(&l["t"].as_u64().unwrap()))
                .count()
        };
        let cpu = |name| {
            lines
                .iter()
                .find(|l| l["ev"] == "mark" && l["name"] == name)
                .unwrap()["cpu"]
                .as_i64()
                .unwrap()
        };
        let idle_secs = (at("typing") - at("idle")) as f64 / 1e6;
        let idle_cpu = (cpu("typing") - cpu("idle")) as f64 / 1e4 / idle_secs;
        println!(
            "frame-bench check: ok (typing: {} of 20 keys echoed, p50 {:.1} ms, p90 {:.1} ms; \
             cat: {:.1} MB parsed, {} frames, {cat_keys} keys echoed; idle {idle_secs:.1} s: {} \
             frames, CPU {idle_cpu:.2}%)",
            typed.len(),
            ms(0.5),
            ms(0.9),
            cat_bytes as f64 / 1e6,
            frames(at("cat"), at("cat_end")),
            frames(at("idle"), at("typing")),
        );
    }
}
