//! 开窗口测量之前的无窗口自检（`experiments/frame-bench/run.sh run` 先跑它，不过就不开窗口）。
//!
//! 和 Swift 外壳一样经 C ABI 跑 kelp-appcore 的 frame bench，只是时间表换成几秒的
//! （`KELP_FRAME_BENCH_QUICK`），绘制目标是不挂在窗口上的 CAMetalLayer：tab 里是真的 zsh，
//! cat 的是真的文件。跑完检查记下的数据能用：
//! - mark 齐全、按顺序；
//! - 打字：合成的键真到了 shell（回显回来，有延迟记录）；
//! - cat：PTY 线程真解析了大量输出（kelp-term `lock-stats` 记的字节数，只在测试里打开）；
//! - 退出时没有东西还在跑（Ctrl-C 停住了 cat，Quit 不用确认）。
//!
//! 第一次开窗口测量时合成的字母没有 text，一个都没到 shell，cat 的命令也没打出去，打字和 cat
//! 两段什么都没量到；这个自检就是为了在用掉用户的授权之前发现这类问题。
//!
//! 隔离和 `tests/ffi.rs` 一样：
//! - Kelp 自己：HOME、TMPDIR 换到临时目录，配置和状态目录由 argv_json 指过去。
//! - tab 里的 zsh：macOS 上默认 shell 经 `/usr/bin/login -flp` 启动，login 会把 HOME 改回
//!   passwd 里的真实目录。所以不读用户的 rc、不写用户的历史，靠的不是 HOME，而是 ZDOTDIR：
//!   - Kelp 把 ZDOTDIR 指到 argv_json 给的资源目录，那里放的是假 `.zshrc`；
//!   - 假 `.zshrc` 记下 HISTFILE（/etc/zshrc 设成 `${ZDOTDIR:-$HOME}/.zsh_history`），测试断言它
//!     在临时目录下，然后 unset，这个 zsh 不存历史；
//!   - 进程的 ZDOTDIR 也指到临时目录里的一份兜底 rc：Kelp 的 ZDOTDIR 要是丢了，zsh 读到的是它
//!     而不是 `~/.zshrc`，它写一个标记就退出，测试当场失败。
//!
//! 只在主线程上调 kelp_*，所以不用默认的测试 harness。中途 panic 时先释放 app（关掉 tab 里的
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

    use kelp_ffi::abi::*;
    use kelp_ffi::*;
    use objc2_quartz_core::CAMetalLayer;

    /// 打字段至少这么多比例的键要等到回显。这一条几乎拦不住什么：键没到 shell 时，提示符之类
    /// 别的输出也会把键标成"有输出"（实测字符键不带 text 时 20 个里有 17 个），照样过 90%。
    const ECHOED: f64 = 0.9;
    /// 回显的 p90 不能超过这个（毫秒）。真正抓住"键没到 shell"的是这一条，不要放宽：那时被标成
    /// "有输出"的键时间是散的，最长到 1 秒；真的回显在十几毫秒。
    const ECHO_P90_MS: f64 = 100.0;
    /// cat 段 PTY 线程至少要解析这么多字节（只有回显和提示符时是几 KB）。
    const CAT_BYTES: usize = 1 << 20;

    thread_local! {
        static EFFECTS: RefCell<Vec<u32>> = const { RefCell::new(Vec::new()) };
    }

    unsafe extern "C" fn wakeup(_: *mut c_void) {}

    unsafe extern "C" fn effect(_: *mut c_void, _: *mut c_void, e: *const KelpEffect) -> bool {
        let tag = unsafe { (*e).tag };
        EFFECTS.with_borrow_mut(|v| v.push(tag));
        true
    }

    unsafe extern "C" fn snapshot(_: *mut c_void) -> KelpClipboardSnapshot {
        KelpClipboardSnapshot::default()
    }

    unsafe extern "C" fn read_nothing(_: *mut c_void) -> KelpString {
        KelpString::NULL
    }

    unsafe extern "C" fn read_png(_: *mut c_void, _: *mut KelpPngRefused) -> KelpString {
        KelpString::NULL
    }

    unsafe extern "C" fn free_string(_: *mut c_void, _: KelpString) {}

    unsafe extern "C" fn write(_: *mut c_void, _: KelpString) {}

    fn take_effects() -> Vec<u32> {
        EFFECTS.with_borrow_mut(std::mem::take)
    }

    pub fn run() {
        let root = tempfile::tempdir().unwrap();
        let root = root.path();
        let state = root.join("state");
        let args = setup(root);
        let host = KelpHost {
            wakeup: Some(wakeup),
            effect: Some(effect),
            clipboard_snapshot: Some(snapshot),
            clipboard_read_text: Some(read_nothing),
            clipboard_read_file_urls: Some(read_nothing),
            clipboard_read_png: Some(read_png),
            free_string: Some(free_string),
            clipboard_write: Some(write),
        };
        let app = unsafe { kelp_app_new(&host, null_mut(), args.as_ptr()) };
        assert!(!app.is_null());
        unsafe { kelp_app_set_system_appearance(app, true) };
        let layer = CAMetalLayer::new();
        let cfg = KelpWindowConfig {
            surface_kind: SURFACE_CA_METAL_LAYER,
            surface: &*layer as *const CAMetalLayer as *mut c_void,
            width: 800.0,
            height: 500.0,
            scale: 2.0,
            chrome: CHROME_DRAWN,
        };
        let win = unsafe { kelp_window_new(app, &cfg, null_mut()) };
        assert!(!win.is_null());
        let titlebar = KelpTitlebar {
            height: 28.0,
            has_buttons: true,
            fullscreen: false,
            buttons: KelpRect {
                x: 8.0,
                y: 6.0,
                w: 52.0,
                h: 16.0,
            },
        };
        unsafe { kelp_window_set_titlebar(win, &titlebar) };
        kelp_term::lock_stats::take();
        unsafe { kelp_app_start(app) };

        let drove = std::panic::catch_unwind(AssertUnwindSafe(|| drive(app, win, root)));
        let (holds, _) = kelp_term::lock_stats::take();
        unsafe {
            kelp_window_free(win);
            kelp_app_free(app);
        }
        drop(layer);
        if let Err(panic) = drove {
            std::panic::resume_unwind(panic);
        }
        assert_not_fell_through(root);
        assert_history_is_ours(root);
        check(&state, holds.iter().map(|h| h.bytes).sum());
    }

    /// 像 Swift 外壳那样跑：每轮 tick，要帧时画一帧（按 120 Hz 的间隔），直到 Quit。
    fn drive(app: *mut App, win: *mut Window, root: &Path) {
        let deadline = Instant::now() + Duration::from_secs(30);
        let mut want_frame = false;
        loop {
            assert!(Instant::now() < deadline, "the script did not quit in 30 s");
            assert_not_fell_through(root);
            unsafe { kelp_app_tick(app, null_mut()) };
            let effects = take_effects();
            assert!(
                !effects.contains(&EFFECT_SHOW_DIALOG),
                "Quit asked for confirmation: something still runs (did Ctrl-C stop cat?)"
            );
            if effects.contains(&EFFECT_QUIT) {
                break;
            }
            want_frame |= effects.contains(&EFFECT_REQUEST_FRAME);
            if want_frame {
                want_frame = unsafe { kelp_window_frame(win, 0.0) };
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
        let cli = root.join("bin/kelp-cli");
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
            std::env::set_var("KELP_FRAME_BENCH", &file);
            std::env::set_var("KELP_FRAME_BENCH_QUICK", "1");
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

    /// tab 里的 zsh 读的是兜底 rc，不是 Kelp 给的假 rc。
    fn assert_not_fell_through(root: &Path) {
        assert!(
            !root.join("fell-through").exists(),
            "the tab's zsh lost Kelp's ZDOTDIR and read the fallback rc"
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

    fn check(state: &Path, cat_bytes: usize) {
        let dir = state.join("frame-stats");
        let file = std::fs::read_dir(&dir)
            .unwrap_or_else(|e| panic!("no frame stats in {}: {e}", dir.display()))
            .next()
            .expect("a frame stats file")
            .unwrap()
            .path();
        let lines: Vec<serde_json::Value> = std::fs::read_to_string(file)
            .unwrap()
            .lines()
            .map(|l| serde_json::from_str(l).unwrap())
            .collect();
        let marks: Vec<(&str, u64)> = lines
            .iter()
            .filter(|l| l["ev"] == "mark")
            .map(|l| (l["name"].as_str().unwrap(), l["t"].as_u64().unwrap()))
            .collect();
        let names: Vec<&str> = marks.iter().map(|(n, _)| *n).collect();
        assert_eq!(
            names,
            ["idle", "typing", "cat", "cat_end", "quit", "exit"],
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
        let ms = |p: f64| typed[((typed.len() - 1) as f64 * p).round() as usize] as f64 / 1000.0;
        assert!(
            typed.len() as f64 >= 20.0 * ECHOED && ms(0.9) <= ECHO_P90_MS,
            "{} of 20 typed keys got output, p90 {:.0} ms: the keys don't reach the shell",
            typed.len(),
            if typed.is_empty() { f64::NAN } else { ms(0.9) },
        );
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
