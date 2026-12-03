//! 经 C ABI 跑 sotty-ffi，和 Swift 外壳一样调（`docs/design/macos-shell.md` §6 第 3 项）。
//!
//! 除 `sotty_abi_version` 外都要在主线程调，所以不用默认的测试 harness（它在子线程上跑），
//! `main` 里按顺序跑各项。不开窗口：绘制目标是不挂在窗口上的 CAMetalLayer 和 NSView。
//!
//! 隔离：
//! - Sotty 自己：进程开始时把 HOME、TMPDIR 换到临时目录（只有这个测试进程受影响），argv_json
//!   再把配置和状态目录指到临时目录。不读用户的配置，不写用户的状态文件和 `$TMPDIR/Sotty`。
//!   最后检查假 HOME 下面没有建出 XDG 的配置和状态目录。
//! - tab 里的 zsh：macOS 上默认 shell 经 `/usr/bin/login -flp` 启动，login 会把 HOME 改回
//!   passwd 里的真实目录（[`a_new_tab_gets_the_paths_from_the_host`] 断言了这一点）。所以不读
//!   用户的 rc、不写用户的历史，靠的不是 HOME，而是 ZDOTDIR：
//!   - Sotty 把 ZDOTDIR 指到 argv_json 给的资源目录，那里放的是假 `.zshrc`；
//!   - 假 `.zshrc` 记下 HISTFILE（/etc/zshrc 设成 `${ZDOTDIR:-$HOME}/.zsh_history`），测试断言它
//!     在临时目录下，然后 unset，这个 zsh 不存历史；
//!   - 进程的 ZDOTDIR 也指到临时目录里的一份兜底 rc：Sotty 的 ZDOTDIR 要是丢了，zsh 读到的是它
//!     而不是 `~/.zshrc`，它写一个标记就退出，测试当场失败。

#[cfg(target_os = "macos")]
fn main() {
    // entry_rejects_a_held_terminal_lock 起的子进程：只做这一件事。
    if std::env::var_os(macos::LOCK_PROBE).is_some() {
        macos::call_while_holding_a_terminal_lock();
    }
    macos::run();
}

#[cfg(not(target_os = "macos"))]
fn main() {}

#[cfg(target_os = "macos")]
mod macos {
    use std::cell::RefCell;
    use std::ffi::{CString, c_void};
    use std::path::{Path, PathBuf};
    use std::ptr::{NonNull, null_mut};
    use std::sync::atomic::{AtomicUsize, Ordering};
    use std::time::{Duration, Instant};

    use objc2::MainThreadMarker;
    use objc2::rc::Retained;
    use objc2_app_kit::NSView;
    use objc2_core_foundation::{CGPoint, CGRect, CGSize};
    use objc2_quartz_core::CAMetalLayer;
    use sotty_ffi::abi::*;
    use sotty_ffi::*;

    /// 收到的一个效果：种类、窗口的 ud、带的数据（背景色和不透明度、sheet、收起的 id、答复）、
    /// 派发的嵌套深度。
    #[derive(Clone, Debug)]
    struct Seen {
        tag: u32,
        win_ud: usize,
        rgb: Option<[u8; 3]>,
        opacity: Option<f32>,
        dialog: Option<(u64, serde_json::Value)>,
        id: Option<u64>,
        ok: Option<bool>,
        popup: Option<serde_json::Value>,
        tabs: Option<serde_json::Value>,
        /// BEGIN_PANE_DRAG：pane、矩形、标题。
        pane_drag: Option<(u64, SottyRect, String)>,
        /// BEGIN_TAB_DRAG：tab、矩形、标题。
        tab_drag: Option<(u64, SottyRect, String)>,
        /// BEGIN_PANE_DRAG、BEGIN_TAB_DRAG 的缩略图（拷了一份）。
        thumb: Option<Thumb>,
        /// DRAG_IMAGE：SOTTY_DROP_*、编号、缩略图。
        drag_image: Option<(u8, u64, Thumb)>,
        /// SET_CURSOR：SOTTY_CURSOR_*。
        cursor: Option<u8>,
        /// SETTINGS_FAILED：原因。
        settings_failed: Option<String>,
        depth: usize,
    }

    #[derive(Clone)]
    struct Thumb {
        w: u32,
        h: u32,
        stride: u32,
        px: Vec<u8>,
    }

    impl std::fmt::Debug for Thumb {
        // 像素太多，只给尺寸。
        fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
            write!(f, "Thumb({}x{}, stride {})", self.w, self.h, self.stride)
        }
    }

    impl Thumb {
        /// NULL 时三个数一定是 0。
        fn read(ptr: *const u8, w: u32, h: u32, stride: u32) -> Option<Thumb> {
            if ptr.is_null() {
                assert_eq!((w, h, stride), (0, 0, 0));
                return None;
            }
            let len = (stride * h) as usize;
            // SAFETY: sotty.h 说 thumb 有 stride × h 字节，回调期间有效。
            let px = unsafe { std::slice::from_raw_parts(ptr, len) }.to_vec();
            Some(Thumb { w, h, stride, px })
        }

        fn at(&self, x: u32, y: u32) -> [u8; 4] {
            let i = (y * self.stride + x * 4) as usize;
            self.px[i..i + 4].try_into().unwrap()
        }

        /// 长边 200 pt（scale 2 时 400 px），宽高比同 `size`（pt），一行 w*4 字节，alpha 都是 255。
        fn check(&self, size: (f64, f64)) {
            assert_eq!(self.w.max(self.h), 400, "{self:?}");
            let want = size.0 / size.1;
            let got = f64::from(self.w) / f64::from(self.h);
            assert!((want - got).abs() < 0.02, "{self:?} for {size:?}");
            assert_eq!(self.stride, self.w * 4);
            assert!((0..self.h).all(|y| (0..self.w).all(|x| self.at(x, y)[3] == 255)));
        }
    }

    type Hook = Box<dyn FnMut(&Seen)>;

    thread_local! {
        static SEEN: RefCell<Vec<Seen>> = const { RefCell::new(Vec::new()) };
        static DEPTH: RefCell<usize> = const { RefCell::new(0) };
        /// 收到效果时额外做的事（调回 sotty_*）。取出来调、调完放回，回调里的回调不会撞上借用。
        static HOOK: RefCell<Option<Hook>> = const { RefCell::new(None) };
        static WRITTEN: RefCell<Vec<String>> = const { RefCell::new(Vec::new()) };
    }

    static WAKES: AtomicUsize = AtomicUsize::new(0);

    unsafe extern "C" fn wakeup(_: *mut c_void) {
        WAKES.fetch_add(1, Ordering::SeqCst);
    }

    unsafe extern "C" fn effect(
        _: *mut c_void,
        win_ud: *mut c_void,
        e: *const SottyEffect,
    ) -> bool {
        let e = unsafe { &*e };
        let depth = DEPTH.with_borrow_mut(|d| {
            *d += 1;
            *d
        });
        let rgb = (e.tag == EFFECT_SET_BACKGROUND).then(|| {
            let b = unsafe { e.data.background };
            [b.r, b.g, b.b]
        });
        // 只在 tag 对得上时读 union（同下面的 id）
        let opacity = if e.tag == EFFECT_SET_BACKGROUND {
            Some(unsafe { e.data.background }.opacity)
        } else {
            None
        };
        let dialog = (e.tag == EFFECT_SHOW_DIALOG).then(|| {
            let d = unsafe { e.data.dialog };
            let json = unsafe { std::slice::from_raw_parts(d.json.ptr, d.json.len) };
            (d.id, serde_json::from_slice(json).unwrap())
        });
        let seen = Seen {
            tag: e.tag,
            win_ud: win_ud as usize,
            rgb,
            opacity,
            dialog,
            // 只在 tag 对得上时读 union：别的效果的字节当 bool 读是 UB。
            id: if [EFFECT_DISMISS_DIALOG, EFFECT_NEW_WINDOW].contains(&e.tag) {
                Some(unsafe { e.data.id })
            } else {
                None
            },
            ok: if e.tag == EFFECT_REPLY_TERMINATE {
                Some(unsafe { e.data.ok })
            } else {
                None
            },
            popup: (e.tag == EFFECT_POPUP_MENU).then(|| {
                let m = unsafe { e.data.popup_menu };
                let json = unsafe { std::slice::from_raw_parts(m.json.ptr, m.json.len) };
                serde_json::from_slice(json).unwrap()
            }),
            tabs: (e.tag == EFFECT_TABS_CHANGED).then(|| {
                let s = unsafe { e.data.string };
                serde_json::from_slice(unsafe { std::slice::from_raw_parts(s.ptr, s.len) }).unwrap()
            }),
            pane_drag: (e.tag == EFFECT_BEGIN_PANE_DRAG).then(|| {
                let d = unsafe { &*e.data.pane_drag };
                let title = unsafe { std::slice::from_raw_parts(d.title.ptr, d.title.len) };
                (d.pane, d.rect, String::from_utf8(title.to_vec()).unwrap())
            }),
            tab_drag: (e.tag == EFFECT_BEGIN_TAB_DRAG).then(|| {
                let d = unsafe { &*e.data.tab_drag };
                let title = unsafe { std::slice::from_raw_parts(d.title.ptr, d.title.len) };
                (d.tab, d.rect, String::from_utf8(title.to_vec()).unwrap())
            }),
            thumb: match e.tag {
                EFFECT_BEGIN_PANE_DRAG => {
                    let d = unsafe { &*e.data.pane_drag };
                    Thumb::read(d.thumb, d.thumb_w, d.thumb_h, d.thumb_stride)
                }
                EFFECT_BEGIN_TAB_DRAG => {
                    let d = unsafe { &*e.data.tab_drag };
                    Thumb::read(d.thumb, d.thumb_w, d.thumb_h, d.thumb_stride)
                }
                _ => None,
            },
            drag_image: (e.tag == EFFECT_DRAG_IMAGE).then(|| {
                let d = unsafe { &*e.data.drag_image };
                let thumb = Thumb::read(d.thumb, d.thumb_w, d.thumb_h, d.thumb_stride);
                (
                    d.kind,
                    d.id,
                    thumb.expect("DRAG_IMAGE always has a thumbnail"),
                )
            }),
            cursor: if e.tag == EFFECT_SET_CURSOR {
                Some(unsafe { e.data.cursor })
            } else {
                None
            },
            settings_failed: (e.tag == EFFECT_SETTINGS_FAILED).then(|| {
                let s = unsafe { e.data.string };
                let bytes = unsafe { std::slice::from_raw_parts(s.ptr, s.len) };
                String::from_utf8(bytes.to_vec()).unwrap()
            }),
            depth,
        };
        SEEN.with_borrow_mut(|s| s.push(seen.clone()));
        if let Some(mut hook) = HOOK.take() {
            hook(&seen);
            HOOK.with_borrow_mut(|h| {
                if h.is_none() {
                    *h = Some(hook);
                }
            });
        }
        DEPTH.with_borrow_mut(|d| *d -= 1);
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

    unsafe extern "C" fn free_string(_: *mut c_void, _: SottyString) {
        panic!("nothing was allocated");
    }

    unsafe extern "C" fn write(_: *mut c_void, text: SottyString) {
        let bytes = unsafe { std::slice::from_raw_parts(text.ptr, text.len) };
        WRITTEN.with_borrow_mut(|w| w.push(String::from_utf8_lossy(bytes).into_owned()));
    }

    fn host() -> SottyHost {
        SottyHost {
            wakeup: Some(wakeup),
            effect: Some(effect),
            clipboard_snapshot: Some(snapshot),
            clipboard_read_text: Some(read_nothing),
            clipboard_read_file_urls: Some(read_nothing),
            clipboard_read_png: Some(read_png),
            free_string: Some(free_string),
            clipboard_write: Some(write),
        }
    }

    fn take_seen() -> Vec<Seen> {
        SEEN.with_borrow_mut(std::mem::take)
    }

    fn set_hook(hook: impl FnMut(&Seen) + 'static) {
        HOOK.with_borrow_mut(|h| *h = Some(Box::new(hook)));
    }

    fn clear_hook() {
        HOOK.with_borrow_mut(|h| *h = None);
    }

    /// 临时目录里的一套环境。
    struct Env {
        root: PathBuf,
        args: CString,
    }

    impl Env {
        fn home(&self) -> PathBuf {
            self.root.join("home")
        }

        fn env_out(&self) -> PathBuf {
            self.root.join("tab-env.txt")
        }

        fn ready(&self) -> PathBuf {
            self.root.join("ready")
        }

        /// 最近一个 tab 的假 `.zshrc` 看到的 HISTFILE，断言它在临时目录下。
        fn assert_history_is_ours(&self) {
            let path = self.root.join("histfile");
            let histfile = std::fs::read_to_string(&path).unwrap();
            let histfile = histfile.trim_end();
            let zsh = self.root.join("res/shell-integration/zsh/.zsh_history");
            assert_eq!(
                Path::new(histfile),
                zsh,
                "HISTFILE is not under the fake ZDOTDIR"
            );
            std::fs::remove_file(path).unwrap();
        }

        /// 下一个 tab 的假 `.zshrc` 做什么：`env` 写出环境后退出，`idle` 停在提示符，`busy`
        /// 在前台跑一个任务。写好 `ready` 时已经是这个状态。
        fn set_mode(&self, mode: &str) {
            let _ = std::fs::remove_file(self.ready());
            std::fs::write(self.root.join("mode"), mode).unwrap();
        }
    }

    /// 进程级的环境变量在这里一次设好（这时只有主线程）。资源目录里放一份假的 `.zshrc`：
    /// 新 tab 的 zsh 读到它，把环境写进文件就退出。
    fn setup(root: &Path) -> Env {
        let home = root.join("home");
        let tmp = root.join("tmp");
        let zsh = root.join("res/shell-integration/zsh");
        let cli = root.join("bin/sotty-cli");
        for dir in [&home, &tmp, &zsh, &cli.parent().unwrap().to_owned()] {
            std::fs::create_dir_all(dir).unwrap();
        }
        let out = root.join("tab-env.txt");
        // 先记下 HISTFILE 再 unset。idle：ready 里是 shell 的工作目录。busy：sh 在自己的进程组里、拿到终端以后才写 ready，然后换成
        // sleep。
        std::fs::write(
            zsh.join(".zshrc"),
            r#"print -r -- "$HISTFILE" > "$SOTTY_FFI_TEST_HISTFILE"
unset HISTFILE
case "$(cat "$SOTTY_FFI_TEST_MODE" 2>/dev/null)" in
idle) pwd > "$SOTTY_FFI_TEST_READY" ;;
busy) set -m; /bin/sh -c ': > "$1"; exec sleep 30' sh "$SOTTY_FFI_TEST_READY" ;;
*) env > "$SOTTY_FFI_TEST_OUT.part" && mv "$SOTTY_FFI_TEST_OUT.part" "$SOTTY_FFI_TEST_OUT"; exit ;;
esac
"#,
        )
        .unwrap();
        // 兜底：Sotty 的 ZDOTDIR 丢了时 zsh 读这里（见文件开头）。
        let fallback = root.join("fallback-zdotdir");
        std::fs::create_dir_all(&fallback).unwrap();
        std::fs::write(
            fallback.join(".zshrc"),
            "unset HISTFILE\n: > \"$SOTTY_FFI_TEST_FELL_THROUGH\"\nexit\n",
        )
        .unwrap();
        std::fs::write(&cli, "#!/bin/sh\n").unwrap();
        // SAFETY: 还没有别的线程。
        unsafe {
            std::env::set_var("HOME", &home);
            std::env::set_var("TMPDIR", &tmp);
            std::env::set_var("SHELL", "/bin/zsh");
            std::env::set_var("SOTTY_FFI_TEST_OUT", &out);
            std::env::set_var("SOTTY_FFI_TEST_MODE", root.join("mode"));
            std::env::set_var("SOTTY_FFI_TEST_READY", root.join("ready"));
            std::env::set_var("SOTTY_FFI_TEST_HISTFILE", root.join("histfile"));
            std::env::set_var("SOTTY_FFI_TEST_FELL_THROUGH", root.join("fell-through"));
            std::env::set_var("ZDOTDIR", &fallback);
            std::env::remove_var("XDG_CONFIG_HOME");
            std::env::remove_var("XDG_STATE_HOME");
        }
        Env {
            root: root.to_owned(),
            args: args(root, &root.join("config")),
        }
    }

    fn args(root: &Path, config_dir: &Path) -> CString {
        let args = serde_json::json!({
            "config_dir": config_dir,
            "state_dir": root.join("state"),
            "paths": {
                "resources_dir": root.join("res"),
                "cli_path": root.join("bin/sotty-cli"),
            },
        });
        CString::new(args.to_string()).unwrap()
    }

    fn new_app(env: &Env) -> *mut App {
        new_app_with(&env.args)
    }

    fn new_app_with(args: &CString) -> *mut App {
        let host = host();
        let app = unsafe { sotty_app_new(&host, null_mut(), args.as_ptr()) };
        assert!(!app.is_null());
        app
    }

    /// tab 里的 zsh 读的是兜底 rc，不是 Sotty 给的假 rc（见文件开头）。
    fn assert_not_fell_through() {
        let marker = std::env::var_os("SOTTY_FFI_TEST_FELL_THROUGH").unwrap();
        assert!(
            !Path::new(&marker).exists(),
            "the tab's zsh lost Sotty's ZDOTDIR and read the fallback rc"
        );
    }

    /// 调 tick 直到 `done`，最多 20 秒。
    fn tick_until(app: *mut App, what: &str, mut done: impl FnMut() -> bool) {
        let deadline = Instant::now() + Duration::from_secs(20);
        while !done() {
            assert_not_fell_through();
            assert!(Instant::now() < deadline, "timed out waiting for {what}");
            unsafe { sotty_app_tick(app, null_mut()) };
            std::thread::sleep(Duration::from_millis(20));
        }
    }

    /// 拖出去的东西（SOTTY_DROP_* 的 `kind`、编号 `id`）的缩略图。拖出时（`seen`）已经画好的跟着
    /// BEGIN_*_DRAG，之后不再补发 DRAG_IMAGE；没画好的 tick 到源窗口 `win_ud` 收到一次
    /// DRAG_IMAGE。结果是后台线程交回的：叫过 wakeup（调用前把 WAKES 清零），发出以后空闲时不再叫。
    fn drag_thumb(app: *mut App, seen: &[Seen], win_ud: usize, kind: u8, id: u64) -> Thumb {
        let idle_after = || {
            unsafe { sotty_app_tick(app, null_mut()) };
            let wakes = WAKES.load(Ordering::SeqCst);
            std::thread::sleep(Duration::from_millis(300));
            assert_eq!(WAKES.load(Ordering::SeqCst), wakes, "woken while idle");
            unsafe { sotty_app_tick(app, null_mut()) };
            let later = take_seen();
            assert!(later.iter().all(|s| s.drag_image.is_none()), "{later:?}");
        };
        if let Some(thumb) = seen.iter().find_map(|s| s.thumb.clone()) {
            idle_after();
            return thumb;
        }
        let seen = wait_for(app, EFFECT_DRAG_IMAGE);
        let images: Vec<_> = seen.iter().filter(|s| s.drag_image.is_some()).collect();
        assert_eq!(images.len(), 1, "{seen:?}");
        assert_eq!(images[0].win_ud, win_ud);
        let (k, i, thumb) = images[0].drag_image.clone().unwrap();
        assert_eq!((k, i), (kind, id));
        assert!(
            WAKES.load(Ordering::SeqCst) > 0,
            "the result never woke the host"
        );
        idle_after();
        thumb
    }

    /// 等到收到 `tag`，交回这期间收到的全部效果。
    fn wait_for(app: *mut App, tag: u32) -> Vec<Seen> {
        let mut seen = Vec::new();
        tick_until(app, &format!("effect {tag}"), || {
            seen.extend(take_seen());
            seen.iter().any(|s| s.tag == tag)
        });
        seen
    }

    /// 等下一个 sheet，交回它的 id 和 JSON。
    fn wait_dialog(app: *mut App) -> (u64, serde_json::Value) {
        let seen = wait_for(app, EFFECT_SHOW_DIALOG);
        let dialogs: Vec<_> = seen.iter().filter_map(|s| s.dialog.clone()).collect();
        assert_eq!(dialogs.len(), 1, "one sheet at a time: {seen:?}");
        dialogs.into_iter().next().unwrap()
    }

    fn layer_window(app: *mut App, layer: &CAMetalLayer, ud: usize) -> *mut Window {
        let cfg = SottyWindowConfig {
            surface_kind: SURFACE_CA_METAL_LAYER,
            surface: layer as *const CAMetalLayer as *mut c_void,
            width: 800.0,
            height: 500.0,
            scale: 2.0,
            seed: 0,
        };
        let win = unsafe { sotty_window_new(app, &cfg, ud as *mut c_void) };
        assert!(!win.is_null());
        win
    }

    fn titlebar(win: *mut Window) {
        let t = SottyTitlebar {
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
        unsafe { sotty_window_set_titlebar(win, &t) };
    }

    pub fn run() {
        assert!(is_main_thread(), "run the ffi test on the main thread");
        let root = tempfile::tempdir().unwrap();
        let env = setup(root.path());

        version_and_bad_hosts(&env);
        wakeups_are_coalesced(&env);
        effects_reenter_without_nesting(&env);
        a_window_can_be_freed_from_its_own_effect(&env);
        an_nsview_is_a_surface(&env);
        a_new_tab_gets_the_paths_from_the_host(&env);
        quitting_asks_only_while_something_runs(&env);
        the_display_link_draws_on_while_the_sidebar_slides(&env);
        ime_text_reaches_the_shell(&env);
        live_resize_holds_the_grid_until_the_drag_ends(&env);
        menus_and_text_queries(&env);
        quit_from_the_menu_asks_once(&env);
        restart_from_the_menu_asks_then_relaunches(&env);
        drops_paste_escaped_paths_and_text(&env);
        tabs_through_the_c_abi(&env);
        panes_move_into_tabs_through_the_c_abi(&env);
        tabs_move_between_windows_through_the_c_abi(&env);
        a_second_window_through_the_c_abi(&env);
        restore_through_the_c_abi(&env);
        settings_through_the_c_abi(&env);
        reduce_transparency_turns_the_background_opaque(&env);
        a_failed_editor_shows_a_notice(&env);
        a_template_failure_goes_to_the_shell(&env);
        handoff_stubs_and_the_restart_corner(&env);
        entry_rejects_a_held_terminal_lock();

        assert_not_fell_through();
        // 配置和状态都在 argv_json 给的目录里，假 HOME 下面没有建出 XDG 的目录。
        let home = env.home();
        assert!(!home.join(".config").exists(), "wrote under ~/.config");
        assert!(!home.join(".local").exists(), "wrote under ~/.local");
        println!("ffi: ok");
    }

    /// 这个测试进程直接起的 login 有几个（每个 tab 的 shell 一个）。
    fn our_logins() -> usize {
        our_login_pids().len()
    }

    /// 同 [`our_logins`]，给出 pid。
    fn our_login_pids() -> Vec<i32> {
        let out = std::process::Command::new("/bin/ps")
            .args(["-axo", "pid=,ppid=,comm="])
            .output()
            .unwrap();
        let me = std::process::id().to_string();
        String::from_utf8(out.stdout)
            .unwrap()
            .lines()
            .filter_map(|l| {
                let mut f = l.split_whitespace();
                let (pid, ppid, comm) = (f.next()?, f.next()?, f.next()?);
                (ppid == me && comm.ends_with("login")).then(|| pid.parse().unwrap())
            })
            .collect()
    }

    /// 第 4b 阶段第 2 步：New Window 发 NEW_WINDOW，带着 seed 建的第二个窗口开一个 tab，工作
    /// 目录是第一个窗口的；关第二个窗口（没有任务在跑，不问）发 CLOSE_WINDOW，在效果回调里释放，
    /// 它的 shell 退出，第一个窗口不受影响。sotty_window_new 返回 NULL 时 seed 丢掉：同一个
    /// seed 再建的窗口开在主目录。
    fn a_second_window_through_the_c_abi(env: &Env) {
        env.set_mode("idle");
        let (app, win, layer) = started(env, &env.args, 0x5C);
        let spec: serde_json::Value =
            serde_json::from_str(&take_string(unsafe { sotty_app_menu_spec(app) }).unwrap())
                .unwrap();
        let bar = commands(&spec);
        let new_window = id_of(&bar, "New Window");
        let close = id_of(&bar, "Close");
        assert_eq!(our_logins(), 1);

        let dir = env.root.join("second window");
        std::fs::create_dir_all(&dir).unwrap();
        let marker = env.root.join("cd-done");
        let line = format!("cd '{}' && : > '{}'\n", dir.display(), marker.display());
        let line = CString::new(line).unwrap();
        unsafe { sotty_window_ime_commit(win, line.as_ptr()) };
        tick_until(app, "the cd", || marker.exists());
        assert!(unsafe { sotty_window_validate_command(win, new_window, null_mut(), null_mut()) });

        // New Window：等 NEW_WINDOW，交回 seed。
        let request = || {
            take_seen();
            assert_eq!(
                unsafe { sotty_window_command(win, new_window, false) },
                COMMAND_DONE
            );
            let seen = wait_for(app, EFFECT_NEW_WINDOW);
            let asked = seen.iter().find(|s| s.tag == EFFECT_NEW_WINDOW).unwrap();
            assert_eq!(asked.win_ud, 0, "an app effect");
            let seed = asked.id.unwrap();
            assert_ne!(seed, 0);
            seed
        };
        let config = |layer: &CAMetalLayer, seed: u64, scale: f64| SottyWindowConfig {
            surface_kind: SURFACE_CA_METAL_LAYER,
            surface: layer as *const CAMetalLayer as *mut c_void,
            width: 800.0,
            height: 500.0,
            scale,
            seed,
        };
        // 按 seed 建窗口，等它的 shell 起来，交回 shell 的工作目录；然后关窗口，在 CLOSE_WINDOW
        // 的效果回调里释放，等 login 退出。
        let open_and_close = |seed: u64| {
            env.set_mode("idle");
            let layer2 = CAMetalLayer::new();
            let cfg = config(&layer2, seed, 2.0);
            let win2 = unsafe { sotty_window_new(app, &cfg, 0x5D as *mut c_void) };
            assert!(!win2.is_null());
            titlebar(win2);
            let ready = env.ready();
            tick_until(app, "the new window's shell", || ready.exists());
            env.assert_history_is_ours();
            let pwd = std::fs::read_to_string(&ready).unwrap();
            assert_eq!(our_logins(), 2);

            take_seen();
            let handle = win2 as usize;
            let freed = std::rc::Rc::new(std::cell::Cell::new(false));
            let flag = freed.clone();
            set_hook(move |seen| {
                if seen.tag == EFFECT_CLOSE_WINDOW && !flag.get() {
                    assert_eq!(seen.win_ud, 0x5D);
                    flag.set(true);
                    unsafe { sotty_window_free(handle as *mut Window) };
                }
            });
            unsafe { sotty_window_close_requested(win2) };
            tick_until(app, "CLOSE_WINDOW", || freed.get());
            clear_hook();
            let seen = take_seen();
            assert!(
                seen.iter()
                    .all(|s| s.tag != EFFECT_QUIT && s.tag != EFFECT_SHOW_DIALOG),
                "{seen:?}"
            );
            drop(layer2);
            tick_until(app, "the new window's login to exit", || our_logins() == 1);
            std::fs::canonicalize(pwd.trim_end()).unwrap()
        };

        let seed = request();
        assert_eq!(open_and_close(seed), std::fs::canonicalize(&dir).unwrap());

        // 建窗口失败（scale 是 0）：seed 丢掉，Swift 再拿它建的窗口开在主目录。
        let seed = request();
        let bad_layer = CAMetalLayer::new();
        let bad = config(&bad_layer, seed, 0.0);
        assert!(unsafe { sotty_window_new(app, &bad, null_mut()) }.is_null());
        assert_eq!(
            open_and_close(seed),
            std::fs::canonicalize(env.home()).unwrap()
        );

        // 第一个窗口照常。
        assert!(unsafe { sotty_window_validate_command(win, close, null_mut(), null_mut()) });
        let logins = our_login_pids();
        assert_eq!(logins.len(), 1);
        unsafe {
            sotty_window_free(win);
            sotty_app_free(app);
        }
        // sotty_app_free 等 PTY 线程收完尸才返回（Session::shutdown）：第一个窗口那个 tab 的 login
        // 已经退出并且收了尸，进程马上退出也不会留下它。紧接着查，不经过 ps（ps 本身要十几 ms，
        // 不等也够 login 退出）。
        for pid in logins {
            // SAFETY: 信号 0 只做检查。
            let r = unsafe { libc::kill(pid, 0) };
            let err = std::io::Error::last_os_error().raw_os_error();
            assert!(
                r == -1 && err == Some(libc::ESRCH),
                "sotty_app_free returned before login {pid} was reaped"
            );
        }
        drop(layer);
    }

    /// 取回 sotty_config_* 返回的 JSON 并释放。{NULL, 0} 是 None。
    fn config_json(s: SottyString) -> Option<serde_json::Value> {
        if s.ptr.is_null() {
            assert_eq!(s.len, 0);
            return None;
        }
        let bytes = unsafe { std::slice::from_raw_parts(s.ptr, s.len) }.to_vec();
        unsafe { sotty_string_free(s) };
        Some(serde_json::from_slice(&bytes).unwrap())
    }

    fn config_event(app: *mut App, event: &[u8]) -> Option<serde_json::Value> {
        let event = CString::new(event).unwrap();
        config_json(unsafe { sotty_config_event(app, event.as_ptr()) })
    }

    /// 设置窗口（sotty_config_*）：改设置写进 argv_json 给的配置目录；"Open Settings File" 在
    /// 调用返回前派发 OPEN_TEXT_EDITOR；open 之前、close 之后、认不出的事件都返回 {NULL, 0}。
    fn settings_through_the_c_abi(env: &Env) {
        let config = env.root.join("config-settings");
        let args = CString::new(
            serde_json::json!({
                "config_dir": config,
                "state_dir": env.root.join("state-settings"),
                "paths": {
                    "resources_dir": env.root.join("res"),
                    "cli_path": env.root.join("bin/sotty-cli"),
                },
            })
            .to_string(),
        )
        .unwrap();
        let app = new_app_with(&args);
        let file = config.join("config.toml");
        let set = br#"{"action":"set","key":"font.size","value":15}"#;
        assert_eq!(config_event(app, set), None, "an event before open");
        assert!(!file.exists());

        let opened = config_json(unsafe { sotty_config_open(app) }).unwrap();
        assert!(opened["pages"].as_array().is_some_and(|p| !p.is_empty()));
        assert_eq!(opened["problem"], serde_json::Value::Null);

        let after = config_event(app, set).unwrap();
        assert_ne!(after, opened);
        assert_eq!(after["notice"], serde_json::Value::Null);
        let text = std::fs::read_to_string(&file).unwrap();
        assert!(text.contains("size = 15"), "{text}");
        assert_eq!(
            config_event(app, br#"{"action":"refresh"}"#),
            Some(after),
            "refresh reads the file back"
        );

        assert_eq!(config_event(app, br#"{"action":"no_such_action"}"#), None);
        assert_eq!(config_event(app, b"not json"), None);
        assert_eq!(config_event(app, b"{\"action\":\"\xff\"}"), None);
        assert_eq!(
            config_json(unsafe { sotty_config_event(app, std::ptr::null()) }),
            None
        );

        // OPEN_TEXT_EDITOR 的效果回调里调回 sotty_config_*：派发时设置的状态已经放开了。只调一次，
        // 不然回调里的 open_settings_file 又派发 OPEN_TEXT_EDITOR，一直递归下去。
        take_seen();
        let nested = std::rc::Rc::new(RefCell::new(None));
        let out = nested.clone();
        let mut once = true;
        set_hook(move |seen| {
            if seen.tag == EFFECT_OPEN_TEXT_EDITOR && std::mem::take(&mut once) {
                let refreshed = config_event(app, br#"{"action":"refresh"}"#);
                let reopened = config_json(unsafe { sotty_config_open(app) });
                *out.borrow_mut() = Some((refreshed, reopened));
            }
        });
        assert_eq!(
            config_event(app, br#"{"action":"open_settings_file"}"#),
            None
        );
        clear_hook();
        let tags: Vec<u32> = take_seen().iter().map(|s| s.tag).collect();
        assert_eq!(tags, [EFFECT_OPEN_TEXT_EDITOR]);
        let (refreshed, reopened) = nested.take().expect("the hook ran");
        assert!(refreshed.is_some(), "refresh from the effect callback");
        assert!(
            reopened.is_some(),
            "sotty_config_open from the effect callback"
        );

        // 开着时再 sotty_config_open 换成新的一次：备份过的标记清零，下一次写又备份。
        let backup = config.join(sotty_appcore::settings::BACKUP_NAME);
        assert!(!backup.exists(), "the first write had no file to back up");
        config_event(app, br#"{"action":"set","key":"font.size","value":16}"#).unwrap();
        config_event(app, br#"{"action":"set","key":"font.size","value":17}"#).unwrap();
        let backed = std::fs::read_to_string(&backup).unwrap();
        assert!(
            backed.contains("size = 15"),
            "only the first write backs up: {backed}"
        );
        config_json(unsafe { sotty_config_open(app) }).unwrap();
        config_event(app, br#"{"action":"set","key":"font.size","value":18}"#).unwrap();
        let backed = std::fs::read_to_string(&backup).unwrap();
        assert!(
            backed.contains("size = 17"),
            "open again backs up again: {backed}"
        );

        unsafe { sotty_config_close(app) };
        assert_eq!(config_event(app, set), None, "an event after close");
        // 再打开是新的一次，读的是文件里的值。
        let reopened = config_json(unsafe { sotty_config_open(app) }).unwrap();
        assert_eq!(
            reopened["pages"],
            config_event(app, br#"{"action":"refresh"}"#).unwrap()["pages"]
        );
        unsafe { sotty_config_close(app) };
        unsafe { sotty_app_free(app) };
        take_seen();
    }

    /// 设了它的子进程只跑 [`call_while_holding_a_terminal_lock`]。
    pub const LOCK_PROBE: &str = "SOTTY_FFI_TEST_LOCK_PROBE";

    /// 子进程：拿着一把终端内核的锁调进 sotty_*。debug 构建里 entry 断言失败，panic 出不了
    /// `extern "C"`，进程 abort；没断言的话调用返回，进程以 0 退出。
    pub fn call_while_holding_a_terminal_lock() -> ! {
        let lock = sotty_term::sync::FairMutex::new(());
        let _held = lock.lock();
        // SAFETY: NULL 窗口是允许的（记 debug、返回 false）。
        unsafe { sotty_window_has_selection(null_mut()) };
        std::process::exit(0);
    }

    /// 拿着内核锁调进来（说明有一处拿着锁调了 Swift，Swift 又调回来）时，debug 构建里 entry
    /// 当场报出来。entry 要在主线程上调，panic 又出不了 `extern "C"`，所以放在子进程里看它怎么死。
    /// 子进程 abort，macOS 每次会在 ~/Library/Logs/DiagnosticReports 留一份 `ffi-*.ips`（实测，
    /// 2026-10-22）。只在 debug 构建跑。
    fn entry_rejects_a_held_terminal_lock() {
        if !cfg!(debug_assertions) {
            return;
        }
        let out = std::process::Command::new(std::env::current_exe().unwrap())
            .env(LOCK_PROBE, "1")
            .output()
            .unwrap();
        let stderr = String::from_utf8_lossy(&out.stderr);
        assert!(!out.status.success(), "the probe returned: {stderr}");
        assert!(
            stderr.contains("sotty_window_has_selection while holding a terminal lock"),
            "{stderr}"
        );
    }

    /// tab 列表和 tab 的拖放：建窗口时先发空列表，之后每次变化在那次调用返回前发 TABS_CHANGED。
    /// tab 拖出 tab 栏发一次 BEGIN_TAB_DRAG（tab、矩形、标题）；拖动中 sotty_window_drop_hover
    /// 在 tab 栏上收并藏起图像（SOTTY_DROP_ACCEPT | SOTTY_DROP_HIDE_IMAGE），在显示着别的 tab 的网格上
    /// 只收（SOTTY_DROP_ACCEPT）；不收（种类对不上、不认识的种类、坐标不是有限数、没在拖）时返回 0。sotty_window_drag_end 可以在 BEGIN_TAB_DRAG 的回调里调（外壳开
    /// 不了拖动会话时）。
    fn tabs_through_the_c_abi(env: &Env) {
        env.set_mode("idle");
        let app = new_app(env);
        unsafe { sotty_app_set_system_appearance(app, true) };
        let layer = CAMetalLayer::new();
        take_seen();
        let win = layer_window(app, &layer, 0x5C);
        let tabs_of = |seen: &[Seen]| -> Vec<serde_json::Value> {
            seen.iter().filter_map(|s| s.tabs.clone()).collect()
        };
        let seen = take_seen();
        assert_eq!(
            tabs_of(&seen),
            [serde_json::json!({"active": null, "tabs": []})]
        );
        assert!(seen.iter().all(|s| s.win_ud == 0x5C));
        let bg = seen
            .iter()
            .find_map(|s| s.rgb)
            .expect("the window's background");

        titlebar(win);
        unsafe { sotty_app_start(app) };
        let ready = env.ready();
        tick_until(app, "the shell", || ready.exists());
        let first = tabs_of(&take_seen()).pop().expect("the first tab was sent");
        let a = first["tabs"][0]["id"].as_u64().unwrap();
        assert_eq!(first["active"], a);

        env.set_mode("idle");
        let spec: serde_json::Value =
            serde_json::from_str(&take_string(unsafe { sotty_app_menu_spec(app) }).unwrap())
                .unwrap();
        let new_tab = id_of(&commands(&spec), "New Tab");
        assert_eq!(
            unsafe { sotty_window_command(win, new_tab, false) },
            COMMAND_DONE
        );
        let now = tabs_of(&wait_for(app, EFFECT_TABS_CHANGED)).pop().unwrap();
        let b = now["tabs"][1]["id"].as_u64().unwrap();
        assert_eq!(now["active"], b);
        tick_until(app, "the second shell", || ready.exists());
        take_seen();

        unsafe { sotty_tab_select(win, a) };
        let now = tabs_of(&take_seen()).pop().expect("sent in the same call");
        assert_eq!(now["active"], a);
        // 不在列表里的 id：什么也不做。
        unsafe { sotty_tab_select(win, 999) };
        assert_eq!(tabs_of(&take_seen()), Vec::<serde_json::Value>::new());

        // 第二个窗口，一个 tab：拖动中坐标不是有限数的话它也不收（它本来收 tab）。
        env.set_mode("idle");
        let layer2 = CAMetalLayer::new();
        let win2 = layer_window(app, &layer2, 0x5E);
        titlebar(win2);
        tick_until(app, "the second window's shell", || ready.exists());
        env.assert_history_is_ours();
        take_seen();

        // 800 pt 宽、tab 栏是标题栏那 28 pt：两个 tab 从红绿灯右边排起，各 240 pt，a 在
        // x=150 处。按下、沿栏拖 10 pt，再往下拖出栏 48 pt 以上。
        let tear = || {
            WAKES.store(0, Ordering::SeqCst);
            unsafe {
                sotty_window_mouse_move(win, 150.0, 14.0, 0);
                sotty_window_mouse_button(win, MOUSE_PRESS, 0, 0, 150.0, 14.0, 1);
                sotty_window_mouse_move(win, 160.0, 14.0, 0);
                sotty_window_mouse_move(win, 160.0, 90.0, 0);
            }
            take_seen()
        };
        let seen = tear();
        let drags: Vec<_> = seen.iter().filter_map(|s| s.tab_drag.clone()).collect();
        assert_eq!(drags.len(), 1, "{seen:?}");
        let (tab, rect, title) = &drags[0];
        assert_eq!(*tab, a);
        // 已经是标题图（缩略图在后台画，还没回来）：高 28，按在 tab 的上下正中，指针还在正中。
        assert_eq!((rect.y, rect.h), (90.0 - 14.0, 28.0), "{rect:?}");
        assert!(!title.is_empty());
        // 缩略图画的是 a 的网格区域（tab 栏下面的整个 800 pt 宽），新开的 shell 只有一行，下边是
        // 背景色。
        let thumb = drag_thumb(app, &seen, 0x5C, DROP_TAB, a);
        thumb.check((800.0, 500.0 - 28.0));
        let [r, g, b_, _] = thumb.at(thumb.w / 2, thumb.h - 20);
        assert_eq!([r, g, b_], bg, "the bottom is the background");
        // a 原位收起，窗口切到 b：列表不变，只是活动 tab 变了。
        let ids = |v: &serde_json::Value| -> Vec<u64> {
            v["tabs"]
                .as_array()
                .unwrap()
                .iter()
                .map(|t| t["id"].as_u64().unwrap())
                .collect()
        };
        let sent = tabs_of(&seen);
        assert_eq!(sent.len(), 1, "{seen:?}");
        assert_eq!((ids(&sent[0]), &sent[0]["active"]), (vec![a, b], &b.into()));
        let hover = |x: f64, y: f64, kind: u8| unsafe { sotty_window_drop_hover(win, x, y, kind) };
        let strip = DROP_ACCEPT | DROP_HIDE_IMAGE;
        assert_eq!(hover(150.0, 14.0, DROP_TAB), strip);
        assert_eq!(hover(780.0, 14.0, DROP_TAB), strip);
        assert_eq!(
            hover(400.0, 300.0, DROP_TAB),
            DROP_ACCEPT,
            "its own grid shows b"
        );
        assert_eq!(hover(150.0, 14.0, DROP_PANE), 0);
        assert_eq!(hover(150.0, 14.0, 9), 0);
        assert_eq!(hover(f64::NAN, 14.0, DROP_TAB), 0);
        assert_eq!(
            unsafe { sotty_window_drop_hover(null_mut(), 150.0, 14.0, DROP_TAB) },
            0
        );
        let hover2 = |x: f64, y: f64| unsafe { sotty_window_drop_hover(win2, x, y, DROP_TAB) };
        assert_eq!(hover2(150.0, 14.0), strip);
        assert_eq!(hover2(400.0, 300.0), DROP_ACCEPT, "another window's grid");
        assert_eq!(hover2(f64::NAN, 300.0), 0);
        assert_eq!(hover2(400.0, f64::INFINITY), 0);
        // 松在不收的地方：什么也不做。
        assert!(!unsafe { sotty_window_drop_perform(win, 400.0, 300.0, DROP_PANE) });
        assert!(!unsafe { sotty_window_drop_perform(win2, f64::NAN, 14.0, DROP_TAB) });
        assert!(!unsafe { sotty_window_drop_perform(null_mut(), 150.0, 14.0, DROP_TAB) });
        assert_eq!(tabs_of(&take_seen()), Vec::<serde_json::Value>::new());
        unsafe { sotty_window_drop_exit(win2) };
        unsafe {
            sotty_window_drop_exit(win);
            sotty_window_mouse_button(win, MOUSE_RELEASE, 0, 0, 160.0, 90.0, 0);
            sotty_window_drag_end(win);
        }
        assert_eq!(hover(150.0, 14.0, DROP_TAB), 0, "the drag ended");
        let sent = tabs_of(&take_seen());
        assert_eq!(sent.len(), 1, "back to a");
        assert_eq!(
            (ids(&sent[0]), &sent[0]["active"]),
            (vec![a, b], &a.into()),
            "the tabs did not move"
        );

        // 外壳开不了拖动会话：在 BEGIN_TAB_DRAG 的回调里收尾。
        let handle = win as usize;
        set_hook(move |seen| {
            if seen.tag == EFFECT_BEGIN_TAB_DRAG {
                unsafe { sotty_window_drag_end(handle as *mut Window) };
            }
        });
        let seen = tear();
        clear_hook();
        assert_eq!(
            seen.iter()
                .filter(|s| s.tag == EFFECT_BEGIN_TAB_DRAG)
                .count(),
            1,
            "{seen:?}"
        );
        assert_eq!(hover(150.0, 14.0, DROP_TAB), 0, "the drag ended");
        unsafe { sotty_window_mouse_button(win, MOUSE_RELEASE, 0, 0, 160.0, 90.0, 0) };
        take_seen();

        unsafe {
            sotty_window_free(win2);
            sotty_window_free(win);
            sotty_app_free(app);
        }
        drop((layer, layer2));
    }

    /// 4a-6：按着 pane 的抓手拖过 4 pt 就发 BEGIN_PANE_DRAG（带 pane 的编号、矩形、标题；ABI 21），
    /// 不到 4 pt 不发；松在别的窗口的 tab 栏上时 sotty_window_drop_perform 把 pane 拆成那里的 tab；没在
    /// 拖时它什么也不做。
    fn panes_move_into_tabs_through_the_c_abi(env: &Env) {
        const A: usize = 0x6A;
        const B: usize = 0x6B;
        env.set_mode("idle");
        let app = new_app(env);
        unsafe { sotty_app_set_system_appearance(app, true) };
        let (layer_a, layer_b) = (CAMetalLayer::new(), CAMetalLayer::new());
        let win_a = layer_window(app, &layer_a, A);
        unsafe { sotty_window_set_titlebar(win_a, &SottyTitlebar::default()) };
        unsafe { sotty_app_start(app) };
        let ready = env.ready();
        tick_until(app, "the shell", || ready.exists());
        env.assert_history_is_ours();
        let spec: serde_json::Value =
            serde_json::from_str(&take_string(unsafe { sotty_app_menu_spec(app) }).unwrap())
                .unwrap();
        let split = id_of(&commands(&spec), "Split Right");
        env.set_mode("idle");
        assert_eq!(
            unsafe { sotty_window_command(win_a, split, false) },
            COMMAND_DONE
        );
        tick_until(app, "the split's shell", || ready.exists());
        env.assert_history_is_ours();
        env.set_mode("idle");
        let win_b = layer_window(app, &layer_b, B);
        unsafe { sotty_window_set_titlebar(win_b, &SottyTitlebar::default()) };
        tick_until(app, "the second window's shell", || ready.exists());
        env.assert_history_is_ours();
        take_seen();

        // 800×500 pt 的 view 左右分开，网格在 32 pt 高的 tab 栏下面（没有标题栏时的高度）：两个
        // 抓手在各自顶边的中间。指针移上去先变成张开的手。
        let grab = |x: f64| -> (u64, SottyRect, String) {
            unsafe { sotty_window_mouse_move(win_a, x, 200.0, 0) };
            take_seen();
            unsafe { sotty_window_mouse_move(win_a, x, 34.0, 0) };
            let seen = take_seen();
            let cursors: Vec<_> = seen.iter().filter_map(|s| s.cursor).collect();
            assert_eq!(cursors, [CURSOR_OPEN_HAND], "{seen:?}");
            WAKES.store(0, Ordering::SeqCst);
            unsafe {
                sotty_window_mouse_button(win_a, MOUSE_PRESS, 0, 0, x, 34.0, 1);
                sotty_window_mouse_move(win_a, x, 37.0, 1);
            }
            let seen = take_seen();
            assert!(seen.iter().all(|s| s.pane_drag.is_none()), "3 pt: {seen:?}");
            unsafe { sotty_window_mouse_move(win_a, x, 38.0, 1) };
            let seen = take_seen();
            let drags: Vec<_> = seen.iter().filter_map(|s| s.pane_drag.clone()).collect();
            assert_eq!(drags.len(), 1, "{seen:?}");
            let (pane, rect, _) = drags[0];
            drag_thumb(app, &seen, A, DROP_PANE, pane).check((rect.w, rect.h));
            drags.into_iter().next().unwrap()
        };
        let end = || unsafe {
            sotty_window_mouse_button(win_a, MOUSE_RELEASE, 0, 0, 200.0, -40.0, 0);
            sotty_window_drag_end(win_a);
        };
        let (left, left_rect, _) = grab(200.0);
        end();
        let (right, right_rect, title) = grab(600.0);
        assert_ne!(left, right);
        assert_eq!((left_rect.x, left_rect.y), (0.0, 32.0));
        assert!(
            right_rect.x > 390.0 && right_rect.w > 390.0,
            "{right_rect:?}"
        );
        assert!(!title.is_empty());

        let tabs_of = |ud: usize, seen: &[Seen]| -> Option<serde_json::Value> {
            seen.iter()
                .rev()
                .filter(|s| s.win_ud == ud)
                .find_map(|s| s.tabs.clone())
        };
        // 松在 B 的第一个 tab 上：拆成 B 的第一个 tab，成为活动 tab。
        assert!(unsafe { sotty_window_drop_perform(win_b, 10.0, 16.0, DROP_PANE) });
        end();
        let seen = take_seen();
        let b_tabs = tabs_of(B, &seen).expect("B's tabs changed in the same call");
        assert_eq!(b_tabs["tabs"].as_array().unwrap().len(), 2);
        assert_eq!(b_tabs["active"], b_tabs["tabs"][0]["id"]);
        // A 留下一个 tab（焦点换到剩下的 pane，标题可能跟着变，所以可能重发列表）。
        if let Some(a_tabs) = tabs_of(A, &seen) {
            assert_eq!(a_tabs["tabs"].as_array().unwrap().len(), 1, "{a_tabs:?}");
        }
        assert!(
            !seen.iter().any(|s| s.tag == EFFECT_CLOSE_WINDOW),
            "{seen:?}"
        );

        // 没在拖：什么也不做。
        assert!(!unsafe { sotty_window_drop_perform(win_b, 10.0, 16.0, DROP_PANE) });
        assert_eq!(tabs_of(B, &take_seen()), None);

        unsafe { sotty_window_free(win_a) };
        unsafe {
            sotty_window_free(win_b);
            sotty_app_free(app);
        }
        drop((layer_a, layer_b));
    }

    /// 4a-6 续：tab 拖出 tab 栏、sotty_window_drop_perform 松在别的窗口的 tab 栏上，把 tab 挪进那个
    /// 窗口；sotty_tab_move_to_new_window
    /// 在这次调用里发 NEW_WINDOW，按 seed 建出来的窗口第一次定下网格时把 tab 挪过去，不另开
    /// shell；窗口里唯一的 tab 拖不出去。源窗口挪空时收到 CLOSE_WINDOW，在回调里释放。
    fn tabs_move_between_windows_through_the_c_abi(env: &Env) {
        const A: usize = 0x7A;
        const B: usize = 0x7B;
        const C: usize = 0x7C;
        let tabs_of = |ud: usize, seen: &[Seen]| -> Option<Vec<u64>> {
            seen.iter()
                .rev()
                .filter(|s| s.win_ud == ud)
                .find_map(|s| s.tabs.clone())
                .map(|t| {
                    t["tabs"]
                        .as_array()
                        .unwrap()
                        .iter()
                        .map(|tab| tab["id"].as_u64().unwrap())
                        .collect()
                })
        };
        let ready = env.ready();

        env.set_mode("idle");
        let app = new_app(env);
        unsafe { sotty_app_set_system_appearance(app, true) };
        let new_window = |layer: &CAMetalLayer, seed: u64, ud: usize| {
            let cfg = SottyWindowConfig {
                surface_kind: SURFACE_CA_METAL_LAYER,
                surface: layer as *const CAMetalLayer as *mut c_void,
                width: 800.0,
                height: 500.0,
                scale: 2.0,
                seed,
            };
            let win = unsafe { sotty_window_new(app, &cfg, ud as *mut c_void) };
            assert!(!win.is_null());
            unsafe { sotty_window_set_titlebar(win, &SottyTitlebar::default()) };
            win
        };
        let (layer_a, layer_b, layer_c) = (
            CAMetalLayer::new(),
            CAMetalLayer::new(),
            CAMetalLayer::new(),
        );
        let win_a = new_window(&layer_a, 0, A);
        unsafe { sotty_app_start(app) };
        tick_until(app, "A's first shell", || ready.exists());
        env.assert_history_is_ours();
        env.set_mode("idle");
        let spec: serde_json::Value =
            serde_json::from_str(&take_string(unsafe { sotty_app_menu_spec(app) }).unwrap())
                .unwrap();
        let new_tab = id_of(&commands(&spec), "New Tab");
        assert_eq!(
            unsafe { sotty_window_command(win_a, new_tab, false) },
            COMMAND_DONE
        );
        tick_until(app, "A's second shell", || ready.exists());
        env.assert_history_is_ours();
        env.set_mode("idle");
        let win_b = new_window(&layer_b, 0, B);
        tick_until(app, "B's shell", || ready.exists());
        env.assert_history_is_ours();
        unsafe { sotty_app_tick(app, std::ptr::null_mut()) };
        let seen = take_seen();
        let [a1, a2] = <[u64; 2]>::try_from(tabs_of(A, &seen).unwrap()).unwrap();
        let [b1] = <[u64; 1]>::try_from(tabs_of(B, &seen).unwrap()).unwrap();
        assert_eq!(our_logins(), 3);

        // 在 A 的 tab 栏（32 pt 高，没有红绿灯）上按下 x 处的 tab，拖出栏。
        let tear = |x: f64| unsafe {
            sotty_window_mouse_move(win_a, x, 16.0, 0);
            sotty_window_mouse_button(win_a, MOUSE_PRESS, 0, 0, x, 16.0, 1);
            sotty_window_mouse_move(win_a, x + 10.0, 16.0, 1);
            sotty_window_mouse_move(win_a, x + 10.0, 100.0, 1);
            sotty_window_mouse_button(win_a, MOUSE_RELEASE, 0, 0, x + 10.0, 100.0, 0);
        };

        // 挪进 B 的最前面：B 里成为活动 tab，A 还剩一个，不关。
        tear(300.0);
        let seen = take_seen();
        let torn: Vec<_> = seen.iter().filter_map(|s| s.tab_drag.clone()).collect();
        assert_eq!(torn.len(), 1, "{seen:?}");
        assert_eq!(torn[0].0, a2);
        assert!(unsafe { sotty_window_drop_perform(win_b, 10.0, 16.0, DROP_TAB) });
        unsafe { sotty_window_drag_end(win_a) };
        let seen = take_seen();
        assert_eq!(tabs_of(B, &seen), Some(vec![a2, b1]));
        assert_eq!(tabs_of(A, &seen), Some(vec![a1]));
        let active = seen
            .iter()
            .rev()
            .filter(|s| s.win_ud == B)
            .find_map(|s| s.tabs.clone())
            .unwrap()["active"]
            .as_u64();
        assert_eq!(active, Some(a2));
        assert!(
            !seen.iter().any(|s| s.tag == EFFECT_CLOSE_WINDOW),
            "{seen:?}"
        );

        // 拖出 B：这次调用里发 NEW_WINDOW；新窗口第一次定下网格时 tab 挪过去，不开新 shell。
        unsafe { sotty_tab_move_to_new_window(win_b, a2) };
        let seen = take_seen();
        let asked: Vec<_> = seen.iter().filter(|s| s.tag == EFFECT_NEW_WINDOW).collect();
        assert_eq!(asked.len(), 1, "{seen:?}");
        let seed = asked[0].id.unwrap();
        // 同一个 tab 再拖一次：已经有窗口在等，不再发。
        unsafe { sotty_tab_move_to_new_window(win_b, a2) };
        assert!(!take_seen().iter().any(|s| s.tag == EFFECT_NEW_WINDOW));
        let win_c = new_window(&layer_c, seed, C);
        unsafe { sotty_app_tick(app, std::ptr::null_mut()) };
        let seen = take_seen();
        assert_eq!(tabs_of(C, &seen), Some(vec![a2]));
        assert_eq!(tabs_of(B, &seen), Some(vec![b1]));
        assert_eq!(our_logins(), 3, "no new shell");

        // B 只剩一个 tab：拖不出去。
        unsafe { sotty_tab_move_to_new_window(win_b, b1) };
        assert!(!take_seen().iter().any(|s| s.tag == EFFECT_NEW_WINDOW));

        // A 唯一的 tab 挪进 C：A 收到 CLOSE_WINDOW，在回调里释放，之后没有带 A 的 ud 的效果。
        let freed = std::rc::Rc::new(std::cell::Cell::new(false));
        let flag = freed.clone();
        let handle = win_a as usize;
        set_hook(move |seen| {
            if seen.tag == EFFECT_CLOSE_WINDOW && seen.win_ud == A && !flag.get() {
                flag.set(true);
                unsafe { sotty_window_free(handle as *mut Window) };
            }
        });
        tear(100.0);
        assert!(unsafe { sotty_window_drop_perform(win_c, 700.0, 16.0, DROP_TAB) });
        clear_hook();
        assert!(freed.get(), "A got CLOSE_WINDOW");
        let seen = take_seen();
        let closed = seen
            .iter()
            .position(|s| s.tag == EFFECT_CLOSE_WINDOW && s.win_ud == A)
            .unwrap();
        assert!(seen[closed + 1..].iter().all(|s| s.win_ud != A), "{seen:?}");
        assert!(!seen.iter().any(|s| s.tag == EFFECT_QUIT), "{seen:?}");
        assert_eq!(tabs_of(C, &seen), Some(vec![a2, a1]));

        // 没在拖：什么也不做。
        assert!(!unsafe { sotty_window_drop_perform(win_c, 10.0, 16.0, DROP_TAB) });
        assert_eq!(tabs_of(C, &take_seen()), None);

        unsafe {
            sotty_window_free(win_b);
            sotty_window_free(win_c);
            sotty_app_free(app);
        }
        drop((layer_a, layer_b, layer_c));
    }

    /// 系统开了"减少透明度"：配置透明的背景退回不透明，关掉后恢复；没变时不再发背景。退回
    /// 不透明晚一帧发（sotty-render.md §7.6），所以每步画两帧再看。
    fn reduce_transparency_turns_the_background_opaque(env: &Env) {
        let config = env.root.join("config-translucent");
        std::fs::create_dir_all(&config).unwrap();
        std::fs::write(
            config.join("config.toml"),
            "[window]\nbackground_opacity = 0.8\n",
        )
        .unwrap();
        let app = new_app_with(&args(&env.root, &config));
        unsafe { sotty_app_set_system_appearance(app, true) };
        let layer = CAMetalLayer::new();
        take_seen();
        let win = layer_window(app, &layer, 0x5a);
        let opacities = || {
            for _ in 0..2 {
                unsafe { sotty_window_frame(win, 0.0) };
            }
            let seen = take_seen();
            seen.iter().filter_map(|s| s.opacity).collect::<Vec<_>>()
        };
        let q = |a: f32| (a * 255.0).round() / 255.0;
        assert_eq!(opacities(), [q(0.8)]);
        unsafe { sotty_app_set_reduce_transparency(app, true) };
        assert_eq!(opacities(), [1.0]);
        unsafe { sotty_app_set_reduce_transparency(app, true) };
        assert_eq!(opacities(), [0.0; 0], "unchanged");
        unsafe { sotty_app_set_reduce_transparency(app, false) };
        assert_eq!(opacities(), [q(0.8)]);
        unsafe {
            sotty_window_free(win);
            sotty_app_free(app);
        }
        drop(layer);
    }

    /// sotty_app_settings_failed：外壳没能用文本编辑器打开配置文件。下一次 tick 处理，在窗口上弹
    /// 提示，正文是外壳给的原因；不是 UTF-8 的字节换成 U+FFFD，NULL 换成通用的话；NULL app 什么
    /// 也不做。
    fn a_failed_editor_shows_a_notice(env: &Env) {
        unsafe { sotty_app_settings_failed(null_mut(), c"ignored".as_ptr()) };
        let app = new_app(env);
        unsafe { sotty_app_set_system_appearance(app, true) };
        let layer = CAMetalLayer::new();
        let win = layer_window(app, &layer, 0x5b);
        take_seen();
        for (reason, body) in [
            (
                c"/tmp/x/config.toml: No application.".as_ptr(),
                "/tmp/x/config.toml: No application.",
            ),
            (std::ptr::null(), "The text editor couldn't open it."),
            (c"a\xffb".as_ptr(), "a\u{FFFD}b"),
        ] {
            unsafe { sotty_app_settings_failed(app, reason) };
            assert!(take_seen().is_empty(), "only a message until the next tick");
            unsafe { sotty_app_tick(app, null_mut()) };
            let dialogs: Vec<_> = take_seen().into_iter().filter_map(|s| s.dialog).collect();
            assert_eq!(dialogs.len(), 1, "one tick shows the notice: {dialogs:?}");
            let (id, json) = dialogs.into_iter().next().unwrap();
            assert_eq!(json["kind"], "notice", "{json}");
            assert_eq!(
                json["title"], "Sotty couldn't open the settings file.",
                "{json}"
            );
            assert_eq!(json["body"], body, "{json}");
            unsafe { sotty_sheet_ended(app, id) };
        }
        unsafe {
            sotty_window_free(win);
            sotty_app_free(app);
        }
        drop(layer);
        take_seen();
    }

    /// 会话恢复：RESTORABLE_CHANGED 每次派发最多一个（收到它时在效果回调里调回 sotty_* 又换了
    /// 活动 tab，这一次派发里不再发，下一次派发发）；存出来的数据交给新窗口，定下网格时按它开 tab；NULL 和定下
    /// 网格以后交的不收。
    fn restore_through_the_c_abi(env: &Env) {
        env.set_mode("idle");
        let (app, win, layer) = started(env, &env.args, 0x5C);
        assert_eq!(unsafe { sotty_app_restore_mode(app) }, RESTORE_SYSTEM);
        let changed = |seen: &[Seen], ud: usize| {
            seen.iter()
                .filter(|s| s.tag == EFFECT_RESTORABLE_CHANGED && s.win_ud == ud)
                .count()
        };
        unsafe { sotty_app_tick(app, null_mut()) };
        take_seen();

        let spec: serde_json::Value =
            serde_json::from_str(&take_string(unsafe { sotty_app_menu_spec(app) }).unwrap())
                .unwrap();
        let new_tab = id_of(&commands(&spec), "New Tab");
        env.set_mode("idle");
        assert_eq!(
            unsafe { sotty_window_command(win, new_tab, false) },
            COMMAND_DONE
        );
        let tabs = wait_for(app, EFFECT_TABS_CHANGED)
            .into_iter()
            .filter_map(|s| s.tabs)
            .next_back()
            .unwrap();
        let ids: Vec<u64> = tabs["tabs"]
            .as_array()
            .unwrap()
            .iter()
            .map(|t| t["id"].as_u64().unwrap())
            .collect();
        let (a, b) = (ids[0], ids[1]);
        assert_eq!(tabs["active"], b);
        unsafe { sotty_app_tick(app, null_mut()) };
        take_seen();

        // 切到 a（当场派发）：收到 RESTORABLE_CHANGED 时在回调里又切回 b。
        let reentered = std::rc::Rc::new(std::cell::Cell::new(false));
        let flag = reentered.clone();
        let target = win as usize;
        set_hook(move |seen| {
            if seen.tag == EFFECT_RESTORABLE_CHANGED && !flag.replace(true) {
                unsafe { sotty_tab_select(target as *mut Window, b) };
            }
        });
        unsafe { sotty_tab_select(win, a) };
        clear_hook();
        assert!(reentered.get(), "the switch to a was sent in the same call");
        let seen = take_seen();
        assert_eq!(changed(&seen, 0x5C), 1, "one per dispatch: {seen:?}");
        let active: Vec<_> = seen
            .iter()
            .filter_map(|s| s.tabs.as_ref())
            .map(|t| t["active"].clone())
            .collect();
        assert_eq!(active.last(), Some(&serde_json::json!(b)), "{active:?}");
        unsafe { sotty_app_tick(app, null_mut()) };
        assert_eq!(
            changed(&take_seen(), 0x5C),
            1,
            "the next dispatch sends the switch back"
        );
        unsafe { sotty_app_tick(app, null_mut()) };
        assert_eq!(changed(&take_seen(), 0x5C), 0);

        let state = take_string(unsafe { sotty_window_restorable_state(win) }).unwrap();
        let json: serde_json::Value = serde_json::from_str(&state).unwrap();
        assert_eq!(json["sotty_session"], 1);
        assert_eq!(json["tabs"].as_array().unwrap().len(), 2);
        assert_eq!(json["active"], 1);

        let layer2 = CAMetalLayer::new();
        let win2 = layer_window(app, &layer2, 0x5E);
        assert!(!unsafe { sotty_window_restore(win2, std::ptr::null(), 0) });
        assert!(!unsafe { sotty_window_restore(win2, c"{}".as_ptr().cast(), 2) });
        assert!(unsafe { sotty_window_restore(win2, state.as_ptr(), state.len()) });
        env.set_mode("idle");
        take_seen();
        titlebar(win2);
        let restored = wait_for(app, EFFECT_TABS_CHANGED)
            .into_iter()
            .filter(|s| s.win_ud == 0x5E)
            .filter_map(|s| s.tabs)
            .next_back()
            .expect("the restored window sent its tabs");
        assert_eq!(restored["tabs"].as_array().unwrap().len(), 2, "{restored}");
        assert!(!unsafe { sotty_window_restore(win2, state.as_ptr(), state.len()) });
        unsafe {
            sotty_window_free(win2);
            sotty_window_free(win);
            sotty_app_free(app);
        }
        drop((layer, layer2));
        take_seen();
    }

    /// "Open Settings File" 写不了模板（config.toml 是个目录）：在 sotty_config_event 返回前派发
    /// SETTINGS_FAILED，带上原因，Rust 自己不弹；外壳弹不了时调回 sotty_app_settings_failed，下一次
    /// tick 在终端窗口上弹一次。
    fn a_template_failure_goes_to_the_shell(env: &Env) {
        let config = env.root.join("config-unwritable");
        let file = config.join("config.toml");
        std::fs::create_dir_all(&file).unwrap();
        let app = new_app_with(&args(&env.root, &config));
        unsafe { sotty_app_set_system_appearance(app, true) };
        let layer = CAMetalLayer::new();
        let win = layer_window(app, &layer, 0x5c);
        config_json(unsafe { sotty_config_open(app) }).unwrap();
        take_seen();
        assert_eq!(
            config_event(app, br#"{"action":"open_settings_file"}"#),
            None
        );
        let reason = format!("{}: it is not a regular file", file.display());
        let failed: Vec<_> = take_seen()
            .into_iter()
            .map(|s| (s.tag, s.settings_failed))
            .collect();
        assert_eq!(failed, [(EFFECT_SETTINGS_FAILED, Some(reason.clone()))]);
        unsafe { sotty_app_tick(app, null_mut()) };
        let dialogs: Vec<_> = take_seen().into_iter().filter_map(|s| s.dialog).collect();
        assert!(dialogs.is_empty(), "Rust showed it too: {dialogs:?}");

        let reason = CString::new(reason).unwrap();
        unsafe { sotty_app_settings_failed(app, reason.as_ptr()) };
        unsafe { sotty_app_tick(app, null_mut()) };
        let dialogs: Vec<_> = take_seen().into_iter().filter_map(|s| s.dialog).collect();
        assert_eq!(dialogs.len(), 1, "{dialogs:?}");
        let (id, json) = dialogs.into_iter().next().unwrap();
        assert_eq!(json["body"], reason.to_str().unwrap(), "{json}");
        unsafe {
            sotty_sheet_ended(app, id);
            sotty_config_close(app);
            sotty_window_free(win);
            sotty_app_free(app);
        }
        drop(layer);
        take_seen();
    }

    fn version_and_bad_hosts(env: &Env) {
        assert_eq!(sotty_abi_version(), ABI_VERSION);
        assert!(
            unsafe { sotty_app_new(std::ptr::null(), null_mut(), env.args.as_ptr()) }.is_null()
        );
        let mut host = host();
        host.clipboard_write = None;
        assert!(unsafe { sotty_app_new(&host, null_mut(), env.args.as_ptr()) }.is_null());
        // argv_json 可以是 NULL，也可以是坏的（当作没给）。这两个不建窗口，不读写文件。
        for args in [None, Some(c"not json")] {
            let host = self::host();
            let ptr = args.map_or(std::ptr::null(), |a| a.as_ptr());
            let app = unsafe { sotty_app_new(&host, null_mut(), ptr) };
            assert!(!app.is_null());
            unsafe { sotty_app_free(app) };
        }
        unsafe { sotty_app_free(null_mut()) };
    }

    /// 上一次 wakeup 还没被 tick 消费时不再调；tick 之后再有事才再调。
    fn wakeups_are_coalesced(env: &Env) {
        let app = new_app(env);
        WAKES.store(0, Ordering::SeqCst);
        for _ in 0..3 {
            unsafe { sotty_app_set_active(app, false) };
        }
        assert_eq!(WAKES.load(Ordering::SeqCst), 1);
        let mut delay = -1.0;
        unsafe { sotty_app_tick(app, &mut delay) };
        unsafe { sotty_app_set_reduce_motion(app, true) };
        assert_eq!(WAKES.load(Ordering::SeqCst), 2);
        unsafe { sotty_app_free(app) };
        // 释放之后后台线程再叫也不会调到宿主（这里没有后台线程，只确认不再增加）。
        assert_eq!(WAKES.load(Ordering::SeqCst), 2);
    }

    /// §3.3 (a)：效果回调里同步调回 sotty_*，新产生的效果排在队尾，由同一次派发接着取完，
    /// 回调不会嵌套。主题跟随系统（默认配置），换系统明暗会换窗口背景色。
    fn effects_reenter_without_nesting(env: &Env) {
        let app = new_app(env);
        unsafe { sotty_app_set_system_appearance(app, true) };
        let layer = CAMetalLayer::new();
        take_seen();
        let win = layer_window(app, &layer, 0x51);
        let first = take_seen();
        // 建窗口时派发的外观和背景色带着这个窗口的 ud。
        let bg: Vec<_> = first
            .iter()
            .filter(|s| s.tag == EFFECT_SET_BACKGROUND)
            .collect();
        assert_eq!(bg.len(), 1, "{first:?}");
        assert_eq!(bg[0].win_ud, 0x51);
        let dark = bg[0].rgb.unwrap();

        // 换到浅色：收到浅色的背景色时，在回调里换回深色。深色的背景色要在这次回调返回之后、
        // 同一次派发里收到，而不是在回调里面嵌套派发。
        let mut switched = false;
        set_hook(move |seen| {
            if seen.tag == EFFECT_SET_BACKGROUND && !switched {
                switched = true;
                unsafe { sotty_app_set_system_appearance(app, true) };
                let now = SEEN
                    .with_borrow(|s| s.iter().filter(|s| s.tag == EFFECT_SET_BACKGROUND).count());
                assert_eq!(now, 1, "nested dispatch");
            }
        });
        unsafe { sotty_app_set_system_appearance(app, false) };
        clear_hook();
        let seen = take_seen();
        assert!(seen.iter().all(|s| s.depth == 1), "nested: {seen:?}");
        let colors: Vec<_> = seen.iter().filter_map(|s| s.rgb).collect();
        assert_eq!(colors.len(), 2, "{seen:?}");
        assert_ne!(colors[0], dark, "{colors:?}");
        assert_eq!(colors[1], dark, "{colors:?}");

        unsafe { sotty_window_free(win) };
        unsafe { sotty_app_free(app) };
        drop(layer);
    }

    /// 效果回调里释放窗口（Swift 收到关窗时就这样做）：派发接着走，给这个窗口的效果丢掉。
    fn a_window_can_be_freed_from_its_own_effect(env: &Env) {
        let app = new_app(env);
        unsafe { sotty_app_set_system_appearance(app, true) };
        let layer = CAMetalLayer::new();
        let win = layer_window(app, &layer, 0x52);
        titlebar(win);
        take_seen();
        let handle = win as usize;
        let freed = std::rc::Rc::new(std::cell::Cell::new(false));
        let flag = freed.clone();
        set_hook(move |seen| {
            if seen.win_ud == 0x52 && !flag.get() {
                flag.set(true);
                unsafe { sotty_window_free(handle as *mut Window) };
            }
        });
        unsafe { sotty_app_set_system_appearance(app, false) };
        clear_hook();
        let seen = take_seen();
        assert!(freed.get(), "no window effect arrived: {seen:?}");
        // 外观之后还有背景色要发给这个窗口：窗口在第一个效果里就释放了，它们都要丢掉。
        assert!(
            seen.iter().all(|s| s.tag != EFFECT_SET_BACKGROUND),
            "{seen:?}"
        );
        // 释放之后没有再收到带这个 ud 的效果。
        let after: Vec<_> = seen
            .iter()
            .skip_while(|s| s.win_ud != 0x52)
            .skip(1)
            .filter(|s| s.win_ud == 0x52)
            .collect();
        assert!(after.is_empty(), "{after:?}");
        unsafe { sotty_app_free(app) };
    }

    /// Swift 第 1 阶段传 NSView（wgpu 在它上面插一个 CAMetalLayer）。要带 display handle，否则
    /// attach_window 报错、sotty_window_new 返回 NULL。
    fn an_nsview_is_a_surface(env: &Env) {
        let mtm = MainThreadMarker::new().unwrap();
        let rect = CGRect::new(CGPoint::new(0.0, 0.0), CGSize::new(320.0, 200.0));
        let view = NSView::initWithFrame(mtm.alloc(), rect);
        let app = new_app(env);
        unsafe { sotty_app_set_system_appearance(app, true) };
        let cfg = SottyWindowConfig {
            surface_kind: SURFACE_NSVIEW,
            surface: NonNull::from(&*view).cast().as_ptr(),
            width: 320.0,
            height: 200.0,
            scale: 2.0,
            seed: 0,
        };
        let win = unsafe { sotty_window_new(app, &cfg, 0x53 as *mut c_void) };
        assert!(!win.is_null());
        assert_eq!(unsafe { sotty_window_userdata(win) } as usize, 0x53);
        // 同一个 view 上再建一个窗口也行（第 4b 阶段起不限一个），释放掉不影响第一个。
        let second = unsafe { sotty_window_new(app, &cfg, null_mut()) };
        assert!(!second.is_null());
        unsafe { sotty_window_free(second) };
        titlebar(win);
        view.setFrameSize(CGSize::new(400.0, 250.0));
        unsafe { sotty_window_resize(win, 400.0, 250.0, 2.0) };
        assert!(!unsafe { sotty_window_frame(win, 0.0) });
        unsafe { sotty_window_free(win) };
        unsafe { sotty_app_free(app) };
        drop(view);
    }

    /// §3.9：argv_json 给的资源目录和命令行工具进了新 tab 的环境（ZDOTDIR、SOTTY_BIN_DIR）。
    /// 只开 PTY：zsh 读假的 .zshrc，写完环境就退出。顺带把输入的入口都走一遍。
    fn a_new_tab_gets_the_paths_from_the_host(env: &Env) {
        env.set_mode("env");
        let app = new_app(env);
        unsafe {
            sotty_app_set_system_appearance(app, true);
            sotty_app_set_double_click_interval(app, 0.4);
        }
        let layer = CAMetalLayer::new();
        let win = layer_window(app, &layer, 0x54);
        titlebar(win);
        // 已经退出的实例留下的粘贴图片：start 要清掉（`Session::sweep_pastes`）。
        let mut child = std::process::Command::new("/usr/bin/true").spawn().unwrap();
        let dead = child.id();
        child.wait().unwrap();
        let left = env.root.join("tmp/Sotty/paste").join(dead.to_string());
        std::fs::create_dir_all(&left).unwrap();
        std::fs::write(left.join("sotty-paste-20261024-101500.png"), b"png").unwrap();
        unsafe { sotty_app_start(app) };

        let out = env.env_out();
        tick_until(app, "the tab's environment", || out.exists());
        let text = std::fs::read_to_string(&out).unwrap();
        let var = |name: &str| {
            text.lines()
                .find_map(|l| l.strip_prefix(&format!("{name}=")))
                .map(str::to_owned)
        };
        let zsh = env.root.join("res/shell-integration/zsh");
        assert_eq!(var("ZDOTDIR").as_deref(), zsh.to_str(), "{text}");
        // login 把 HOME 改回了真实目录：tab 的隔离只能靠 ZDOTDIR（见文件开头）。这里变了的话
        // 要一起改文件开头的说明。
        assert_eq!(var("HOME"), passwd_home(), "{text}");
        env.assert_history_is_ours();
        let bin = var("SOTTY_BIN_DIR").unwrap_or_else(|| panic!("no SOTTY_BIN_DIR: {text}"));
        let tmp = std::fs::canonicalize(env.root.join("tmp")).unwrap();
        let bin = std::fs::canonicalize(&bin).unwrap();
        assert!(
            bin.starts_with(&tmp),
            "{} is not under {}",
            bin.display(),
            tmp.display()
        );
        assert!(!left.exists(), "the dead instance's pastes were not swept");

        // 输入的入口：按键、鼠标、滚动、焦点、遮挡。只确认走得通（不 panic）。
        let a = c"a";
        let key = SottyKey {
            action: ACTION_PRESS,
            mods: 0,
            consumed_mods: 0,
            keycode: 0,
            text: a.as_ptr(),
            unshifted_codepoint: 'a'.into(),
            composing: false,
        };
        unsafe {
            assert!(sotty_window_key(win, &key));
            sotty_window_key(
                win,
                &SottyKey {
                    action: ACTION_RELEASE,
                    ..key
                },
            );
            sotty_window_mouse_move(win, 100.0, 120.0, 0);
            sotty_window_mouse_button(win, MOUSE_PRESS, 0, 0, 100.0, 120.0, 1);
            sotty_window_mouse_button(win, MOUSE_RELEASE, 0, 0, 100.0, 120.0, 0);
            sotty_window_scroll(win, 100.0, 120.0, 0.0, -12.5, SCROLL_PRECISE, 0, 0, 0);
            sotty_window_scroll(win, 100.0, 120.0, 0.0, 1.0, 0, 0, 0, 0);
            sotty_window_mouse_exit(win);
            sotty_window_set_focus(win, false);
            sotty_window_set_occluded(win, true);
            sotty_window_set_occluded(win, false);
            sotty_app_tick(app, std::ptr::null_mut());
            sotty_window_free(win);
            sotty_app_free(app);
        }
        drop(layer);
    }

    /// passwd 里当前用户的 home（login 给 shell 的 HOME）。
    fn passwd_home() -> Option<String> {
        // SAFETY: 单线程调用；返回的指针在下一次 getpw* 之前有效，这里当场拷走。
        let pw = unsafe { libc::getpwuid(libc::getuid()) };
        if pw.is_null() {
            return None;
        }
        let dir = unsafe { std::ffi::CStr::from_ptr((*pw).pw_dir) };
        Some(dir.to_string_lossy().into_owned())
    }

    /// 一个开着 tab 的窗口，等 tab 的 shell 写好 `ready`。
    fn started(
        env: &Env,
        args: &CString,
        ud: usize,
    ) -> (*mut App, *mut Window, Retained<CAMetalLayer>) {
        let app = new_app_with(args);
        unsafe { sotty_app_set_system_appearance(app, true) };
        let layer = CAMetalLayer::new();
        let win = layer_window(app, &layer, ud);
        titlebar(win);
        unsafe { sotty_app_start(app) };
        let ready = env.ready();
        tick_until(app, "the shell", || ready.exists());
        env.assert_history_is_ours();
        (app, win, layer)
    }

    fn quit_dialog() -> serde_json::Value {
        serde_json::json!({
            "kind": "confirm",
            "title": "Quit Sotty?",
            "body": "1 tab has a running process.",
            "confirm": "Quit",
            "cancel": "Cancel",
        })
    }

    /// display link 那条路（§3.5）：侧栏滑动时 sotty_window_frame 返回 true，下一个 vsync 接着画，
    /// 不另发 REQUEST_FRAME；滑完返回 false，display link 停下。
    fn the_display_link_draws_on_while_the_sidebar_slides(env: &Env) {
        env.set_mode("idle");
        let config = env.root.join("config-left-tabs");
        std::fs::create_dir_all(&config).unwrap();
        std::fs::write(
            config.join("config.toml"),
            "[window]\ntab_position = \"left\"\n",
        )
        .unwrap();
        let (app, win, layer) = started(env, &args(&env.root, &config), 0x59);
        // 先画到不再要帧：字形还在 worker 里时也会返回 true，和动画要的分不开。
        let deadline = Instant::now() + Duration::from_secs(10);
        while unsafe { sotty_window_frame(win, 0.0) } {
            assert!(Instant::now() < deadline, "frames never settled");
            std::thread::sleep(Duration::from_millis(10));
        }
        assert!(!unsafe { sotty_window_frame(win, 0.0) }, "idle");
        take_seen();

        // ⌃⌘S 收起侧栏：要一帧（REQUEST_FRAME），画了这一帧以后动画自己要下一帧。
        let s = c"s";
        let toggle = SottyKey {
            action: ACTION_PRESS,
            mods: MOD_CTRL | MOD_SUPER,
            consumed_mods: 0,
            keycode: 1,
            text: s.as_ptr(),
            unshifted_codepoint: 's'.into(),
            composing: false,
        };
        assert!(unsafe { sotty_window_key(win, &toggle) });
        let frames = |seen: &[Seen]| {
            seen.iter()
                .filter(|s| s.tag == EFFECT_REQUEST_FRAME && s.win_ud == 0x59)
                .count()
        };
        assert_eq!(frames(&take_seen()), 1);
        let t0 = Instant::now();
        let mut vsyncs = 0;
        while unsafe { sotty_window_frame(win, 0.0) } {
            vsyncs += 1;
            let seen = take_seen();
            assert_eq!(frames(&seen), 0, "returned true and asked again: {seen:?}");
            assert!(t0.elapsed() < Duration::from_secs(5), "never stopped");
            std::thread::sleep(Duration::from_millis(8));
        }
        // 滑一次 200 ms，按 8 ms 一帧至少十几帧；只要求不止一帧，免得机器慢时不稳。
        assert!(vsyncs > 1, "{vsyncs}");
        unsafe {
            sotty_window_free(win);
            sotty_app_free(app);
        }
        drop(layer);
    }

    /// 关窗、⌘Q、Dock 的 Quit（`docs/design/macos-shell.md` §3.3）：没有任务在跑时当场退；有
    /// 任务在跑时先问。sheet 一次一个，Swift 收起一个回报一次，Rust 再发下一个。
    fn quitting_asks_only_while_something_runs(env: &Env) {
        // 空闲：shell 停在提示符。should_terminate 当场放行，关窗直接 QUIT。
        env.set_mode("idle");
        let (app, win, layer) = started(env, &env.args, 0x55);
        assert_eq!(unsafe { sotty_app_should_terminate(app) }, TERMINATE_NOW);
        take_seen();
        unsafe { sotty_window_close_requested(win) };
        let seen = take_seen();
        assert!(seen.iter().any(|s| s.tag == EFFECT_QUIT), "{seen:?}");
        assert!(seen.iter().all(|s| s.tag != EFFECT_SHOW_DIALOG), "{seen:?}");
        unsafe {
            sotty_window_free(win);
            sotty_app_free(app);
        }
        drop(layer);

        // 有任务在跑，配置里还有一个不认识的键：启动时先弹提示。
        env.set_mode("busy");
        let config = env.root.join("config-unknown-key");
        std::fs::create_dir_all(&config).unwrap();
        std::fs::write(config.join("config.toml"), "no_such_key = 1\n").unwrap();
        let (app, win, layer) = started(env, &args(&env.root, &config), 0x56);
        let (notice, json) = wait_dialog(app);
        assert_eq!(json["kind"], "notice", "{json}");

        // Dock 的 Quit：LATER，这次调用里什么也不发。下一次 tick 把 app 带到前面，确认框排在
        // 提示后面，还不显示。
        assert_eq!(unsafe { sotty_app_should_terminate(app) }, TERMINATE_LATER);
        let seen = take_seen();
        assert!(seen.is_empty(), "{seen:?}");
        let seen = wait_for(app, EFFECT_ACTIVATE);
        assert!(seen.iter().all(|s| s.tag != EFFECT_SHOW_DIALOG), "{seen:?}");

        // 收起提示（缺字体时可能还有一条），接着就是退出的确认框。
        let mut titles = vec![json["title"].clone()];
        let mut shown = notice;
        let (quit, json) = loop {
            unsafe { sotty_sheet_ended(app, shown) };
            let (id, json) = wait_dialog(app);
            if json["kind"] != "notice" {
                break (id, json);
            }
            titles.push(json["title"].clone());
            shown = id;
        };
        assert!(
            titles.contains(&"Sotty couldn't apply some settings.".into()),
            "{titles:?}"
        );
        assert_eq!(json, quit_dialog());

        // ⌘W 要关 tab：换掉退出确认。Rust 发 DISMISS_DIALOG、按取消答复系统，自己回报收起，
        // 下一次 tick 弹关 tab 的确认（不用等 Swift 的完成回调）。
        let w = c"w";
        let cmd_w = SottyKey {
            action: ACTION_PRESS,
            mods: MOD_SUPER,
            consumed_mods: 0,
            keycode: 13,
            text: w.as_ptr(),
            unshifted_codepoint: 'w'.into(),
            composing: false,
        };
        unsafe { sotty_window_key(win, &cmd_w) };
        let seen = take_seen();
        let dismissed: Vec<_> = seen.iter().filter_map(|s| s.id).collect();
        assert_eq!(dismissed, [quit], "{seen:?}");
        let replies: Vec<_> = seen.iter().filter_map(|s| s.ok).collect();
        assert_eq!(replies, [false], "{seen:?}");
        let (close, json) = wait_dialog(app);
        assert_ne!(close, quit);
        assert_eq!(json["kind"], "confirm", "{json}");
        assert_ne!(json["title"], "Quit Sotty?", "{json}");

        // 取消关 tab：什么也不发生。之后 Swift 的完成回调晚到的那次（过期的 id）也没有副作用。
        unsafe {
            sotty_dialog_result(app, close, ANSWER_CANCEL);
            sotty_dialog_result(app, quit, ANSWER_CANCEL);
            sotty_app_tick(app, null_mut());
        }
        let seen = take_seen();
        assert!(
            seen.iter()
                .all(|s| s.tag != EFFECT_QUIT && s.tag != EFFECT_SHOW_DIALOG),
            "{seen:?}"
        );

        // 关窗：问的是关窗口。在 SHOW_DIALOG 的效果回调里当场确认（挂不上时就这样回报），下一次
        // tick 收到 QUIT（最后一个窗口，不再问一次退出）。之后的 applicationShouldTerminate: 不再问。
        let handle = app as usize;
        set_hook(move |seen| {
            if let Some((id, _)) = &seen.dialog {
                unsafe { sotty_dialog_result(handle as *mut App, *id, ANSWER_CONFIRM) };
            }
        });
        unsafe { sotty_window_close_requested(win) };
        clear_hook();
        let seen = take_seen();
        let dialogs: Vec<_> = seen.iter().filter_map(|s| s.dialog.clone()).collect();
        assert_eq!(dialogs.len(), 1, "{seen:?}");
        let mut close_window = quit_dialog();
        close_window["title"] = "Close window?".into();
        close_window["confirm"] = "Close".into();
        assert_eq!(dialogs[0].1, close_window);
        assert!(seen.iter().all(|s| s.tag != EFFECT_QUIT), "{seen:?}");
        let seen = wait_for(app, EFFECT_QUIT);
        assert!(
            seen.iter()
                .all(|s| s.tag != EFFECT_SHOW_DIALOG && s.tag != EFFECT_CLOSE_WINDOW),
            "{seen:?}"
        );
        assert_eq!(unsafe { sotty_app_should_terminate(app) }, TERMINATE_NOW);
        unsafe {
            sotty_window_free(win);
            sotty_app_free(app);
        }
        drop(layer);

        // Dock 的 Quit 在等确认时窗口被释放：sotty_window_free 里当场答复不退。之后 sheet 的
        // 完成回调晚到（传 app，窗口已经没了）：Rust 丢掉，不 panic，也不退出。
        env.set_mode("busy");
        let (app, win, layer) = started(env, &env.args, 0x57);
        assert_eq!(unsafe { sotty_app_should_terminate(app) }, TERMINATE_LATER);
        let (quit, json) = wait_dialog(app);
        assert_eq!(json, quit_dialog());
        take_seen();
        unsafe { sotty_window_free(win) };
        let seen = take_seen();
        let replies: Vec<_> = seen.iter().filter_map(|s| s.ok).collect();
        assert_eq!(replies, [false], "{seen:?}");
        unsafe {
            sotty_dialog_result(app, quit, ANSWER_CONFIRM);
            sotty_sheet_ended(app, quit + 1);
            sotty_app_tick(app, null_mut());
        }
        let seen = take_seen();
        assert!(seen.iter().all(|s| s.ok.is_none()), "{seen:?}");
        assert!(seen.iter().all(|s| s.tag != EFFECT_QUIT), "{seen:?}");
        unsafe { sotty_app_free(app) };
        drop(layer);

        // 用户刚点了确认，回报还在队列里，窗口就被释放：按用户的回答退出，不当成取消。
        env.set_mode("busy");
        let (app, win, layer) = started(env, &env.args, 0x57);
        assert_eq!(unsafe { sotty_app_should_terminate(app) }, TERMINATE_LATER);
        let (quit, _) = wait_dialog(app);
        take_seen();
        unsafe {
            sotty_dialog_result(app, quit, ANSWER_CONFIRM);
            sotty_window_free(win);
        }
        let seen = take_seen();
        let replies: Vec<_> = seen.iter().filter_map(|s| s.ok).collect();
        assert_eq!(replies, [true], "{seen:?}");
        unsafe { sotty_app_free(app) };
        drop(layer);
    }

    /// 拖窗口边缘：开始时不要帧（下一次 sotty_window_resize 当场画），结束时要一帧，网格回到居中的
    /// 位置。状态没变时什么也不发；NULL 窗口什么也不做。
    fn live_resize_holds_the_grid_until_the_drag_ends(env: &Env) {
        let app = new_app_with(&env.args);
        unsafe { sotty_app_set_system_appearance(app, true) };
        let layer = CAMetalLayer::new();
        let win = layer_window(app, &layer, 0x5a);
        titlebar(win);
        let frames = || {
            take_seen()
                .iter()
                .filter(|s| s.tag == EFFECT_REQUEST_FRAME && s.win_ud == 0x5a)
                .count()
        };
        unsafe {
            sotty_window_resize(win, 400.0, 250.0, 2.0);
            frames();
            sotty_window_live_resize(win, true);
            assert_eq!(frames(), 0, "the next resize draws");
            sotty_window_resize(win, 411.0, 263.0, 2.0);
            frames();
            sotty_window_live_resize(win, true);
            assert_eq!(frames(), 0, "unchanged");
            sotty_window_live_resize(win, false);
            assert_eq!(frames(), 1, "redraws centered");
            sotty_window_live_resize(win, false);
            assert_eq!(frames(), 0, "unchanged");
            sotty_window_live_resize(null_mut(), true);
            sotty_window_free(win);
            sotty_app_free(app);
        }
        drop(layer);
    }

    /// 输入法：预编辑只画在渲染端，不进 PTY；提交的文字原样写给 shell，里面的换行就是回车
    /// （`include/sotty.h` 的 `sotty_window_ime_commit`）。效果回调里调 preedit 不嵌套派发。
    fn ime_text_reaches_the_shell(env: &Env) {
        env.set_mode("idle");
        let (app, win, layer) = started(env, &env.args, 0x57);
        let ni = c"ni";
        let emoji = c"a😀b";
        // 预编辑到了 Session：它请求重画，这次调用的派发里就有这个窗口的 REQUEST_FRAME。
        take_seen();
        unsafe { sotty_window_ime_preedit(win, ni.as_ptr(), 2, 0) };
        let seen = take_seen();
        assert!(
            seen.iter()
                .any(|s| s.tag == EFFECT_REQUEST_FRAME && s.win_ud == 0x57),
            "{seen:?}"
        );
        unsafe {
            sotty_window_ime_preedit(win, emoji.as_ptr(), 1, 2);
            // NSNotFound
            sotty_window_ime_preedit(win, ni.as_ptr(), i64::MAX as u64, 0);
            sotty_window_ime_preedit(win, std::ptr::null(), 0, 0);
            sotty_window_ime_commit(win, std::ptr::null());
            sotty_window_ime_commit(win, c"".as_ptr());
        }

        // 效果回调里调 preedit：效果排在队尾，回调不嵌套。
        take_seen();
        let handle = win as usize;
        let mut called = false;
        set_hook(move |_| {
            if !called {
                called = true;
                unsafe { sotty_window_ime_preedit(handle as *mut Window, ni.as_ptr(), 2, 0) };
            }
        });
        unsafe { sotty_app_set_system_appearance(app, false) };
        clear_hook();
        let seen = take_seen();
        assert!(!seen.is_empty());
        assert!(seen.iter().all(|s| s.depth == 1), "nested: {seen:?}");

        // 提交一行命令，末尾的换行让 shell 执行它。
        let marker = env.root.join("committed");
        let line = format!(": > '{}'\n", marker.display());
        let line = std::ffi::CString::new(line).unwrap();
        unsafe { sotty_window_ime_commit(win, line.as_ptr()) };
        tick_until(app, "the committed line to run", || marker.exists());

        // 组字到一半切 tab：IME_CANCEL 之后输入法的预编辑和提交都丢掉，到恢复点再收。预编辑收下
        // 时 Session 请求重画，这次调用就有 REQUEST_FRAME；丢掉时什么也不发。
        let press = |keycode: u16, text: &std::ffi::CStr, mods: u32| {
            for action in [ACTION_PRESS, ACTION_RELEASE] {
                let key = SottyKey {
                    action,
                    mods,
                    consumed_mods: 0,
                    keycode,
                    text: text.as_ptr(),
                    unshifted_codepoint: 0,
                    composing: false,
                };
                unsafe { sotty_window_key(win, &key) };
            }
        };
        let preedit_drawn = || {
            take_seen();
            unsafe { sotty_window_ime_preedit(win, ni.as_ptr(), 2, 0) };
            take_seen()
                .iter()
                .any(|s| s.tag == EFFECT_REQUEST_FRAME && s.win_ud == 0x57)
        };
        let cancel_by = |switch: &dyn Fn()| {
            assert!(preedit_drawn(), "composing before the switch");
            take_seen();
            switch();
            let seen = take_seen();
            assert!(seen.iter().any(|s| s.tag == EFFECT_IME_CANCEL), "{seen:?}");
            assert!(!preedit_drawn(), "a preedit after the cancel is dropped");
        };

        // ⌘T 开新 tab。之后的提交也丢掉：恢复后提交的一行跑完时，丢掉的那行没有跑。
        cancel_by(&|| press(17, c"t", MOD_SUPER));
        let dropped = env.root.join("dropped");
        let line = std::ffi::CString::new(format!(": > '{}'\n", dropped.display())).unwrap();
        unsafe { sotty_window_ime_commit(win, line.as_ptr()) };
        unsafe { sotty_window_key_began(win) };
        assert!(preedit_drawn(), "key_began reopens");
        let kept = env.root.join("kept");
        let line = std::ffi::CString::new(format!(": > '{}'\n", kept.display())).unwrap();
        unsafe { sotty_window_ime_commit(win, line.as_ptr()) };
        tick_until(app, "the line after key_began to run", || kept.exists());
        assert!(!dropped.exists(), "the commit after the cancel was dropped");

        // ⌘{ 切回去，鼠标按下恢复；⌘} 再切，窗口拿到焦点恢复。
        cancel_by(&|| press(33, c"{", MOD_SUPER | MOD_SHIFT));
        unsafe {
            sotty_window_mouse_button(win, MOUSE_PRESS, 0, 0, 200.0, 300.0, 1);
            sotty_window_mouse_button(win, MOUSE_RELEASE, 0, 0, 200.0, 300.0, 1);
        }
        assert!(preedit_drawn(), "a mouse press reopens");
        cancel_by(&|| press(30, c"}", MOD_SUPER | MOD_SHIFT));
        unsafe { sotty_window_set_focus(win, false) };
        assert!(!preedit_drawn(), "losing focus does not reopen");
        unsafe { sotty_window_set_focus(win, true) };
        assert!(preedit_drawn(), "gaining focus reopens");

        unsafe {
            sotty_window_free(win);
            sotty_app_free(app);
        }
        drop(layer);
    }

    /// 菜单的 Quit（⌘Q）走 sotty_window_command 或 sotty_app_command：按住时的自动重复不执行
    /// （从哪条路来都一样）；按下时有任务在跑先问，确认以后发 QUIT，不发 REPLY_TERMINATE（不是系统问的）；
    /// 之后 applicationShouldTerminate: 不再问。
    fn quit_from_the_menu_asks_once(env: &Env) {
        env.set_mode("busy");
        let (app, win, layer) = started(env, &env.args, 0x5A);
        let spec: serde_json::Value =
            serde_json::from_str(&take_string(unsafe { sotty_app_menu_spec(app) }).unwrap())
                .unwrap();
        let quit = spec["quit"]["id"].as_u64().unwrap() as u32;
        let asked = |seen: &[Seen]| {
            seen.iter().any(|s| {
                matches!(
                    s.tag,
                    EFFECT_SHOW_DIALOG | EFFECT_QUIT | EFFECT_REPLY_TERMINATE
                )
            })
        };

        take_seen();
        unsafe {
            assert_eq!(sotty_window_command(win, quit, true), COMMAND_DONE);
            assert_eq!(sotty_app_command(app, quit, true, false), COMMAND_DONE);
        }
        for _ in 0..5 {
            unsafe { sotty_app_tick(app, null_mut()) };
            std::thread::sleep(Duration::from_millis(20));
        }
        let seen = take_seen();
        assert!(!asked(&seen), "an auto-repeated Quit ran: {seen:?}");

        unsafe { sotty_window_command(win, quit, false) };
        let (id, json) = wait_dialog(app);
        assert_eq!(json, quit_dialog());
        unsafe { sotty_dialog_result(app, id, ANSWER_CONFIRM) };
        let seen = wait_for(app, EFFECT_QUIT);
        assert!(seen.iter().all(|s| s.ok.is_none()), "{seen:?}");
        assert_eq!(unsafe { sotty_app_should_terminate(app) }, TERMINATE_NOW);
        unsafe {
            sotty_window_free(win);
            sotty_app_free(app);
        }
        drop(layer);
    }

    /// 菜单的 Restart Sotty（菜单 JSON 的 restart 键，没有快捷键）：和 Quit 一样有任务在跑先问，
    /// 取消什么也不发；确认以后发 QUIT_RELAUNCH，不发 QUIT。之后 applicationShouldTerminate: 不再问。
    fn restart_from_the_menu_asks_then_relaunches(env: &Env) {
        env.set_mode("busy");
        let (app, win, layer) = started(env, &env.args, 0x5C);
        let spec: serde_json::Value =
            serde_json::from_str(&take_string(unsafe { sotty_app_menu_spec(app) }).unwrap())
                .unwrap();
        assert!(spec["restart"]["shortcut"].is_null(), "{spec}");
        let restart = spec["restart"]["id"].as_u64().unwrap() as u32;
        assert_ne!(restart, spec["quit"]["id"].as_u64().unwrap() as u32);
        let mut restart_dialog = quit_dialog();
        restart_dialog["title"] = "Restart Sotty?".into();
        restart_dialog["confirm"] = "Restart".into();

        take_seen();
        assert_eq!(
            unsafe { sotty_app_command(app, restart, false, false) },
            COMMAND_DONE
        );
        let (id, json) = wait_dialog(app);
        assert_eq!(json, restart_dialog);
        unsafe {
            sotty_dialog_result(app, id, ANSWER_CANCEL);
            sotty_app_tick(app, null_mut());
        }
        let seen = take_seen();
        assert!(
            seen.iter()
                .all(|s| s.tag != EFFECT_QUIT && s.tag != EFFECT_QUIT_RELAUNCH),
            "{seen:?}"
        );

        unsafe { sotty_window_command(win, restart, false) };
        let (id, json) = wait_dialog(app);
        assert_eq!(json, restart_dialog);
        unsafe { sotty_dialog_result(app, id, ANSWER_CONFIRM) };
        let seen = wait_for(app, EFFECT_QUIT_RELAUNCH);
        assert!(seen.iter().all(|s| s.tag != EFFECT_QUIT), "{seen:?}");
        assert_eq!(unsafe { sotty_app_should_terminate(app) }, TERMINATE_NOW);
        unsafe {
            sotty_window_free(win);
            sotty_app_free(app);
        }
        drop(layer);
    }

    /// 拖放（`include/sotty.h` 的 `sotty_window_drop_files`、`drop_text`）：拖进来的路径转义后
    /// 粘贴，shell 按它建出来的文件就是原来那个路径；拖进来的文字照粘贴处理。分屏时落点按 scale
    /// 换算后落进右边的 pane；坏的一批整批不粘，返回 false。
    fn drops_paste_escaped_paths_and_text(env: &Env) {
        env.set_mode("idle");
        let (app, win, layer) = started(env, &env.args, 0x5B);
        // 左右分屏，焦点在右边的新 pane。窗口宽 800 pt、scale 2：落点 (600, 300) 在右边；
        // 不乘 scale 的话当成 600 px = 300 pt，会落进左边。
        let menu: serde_json::Value =
            serde_json::from_str(&take_string(unsafe { sotty_app_menu_spec(app) }).unwrap())
                .unwrap();
        let split = id_of(&commands(&menu), "Split Right");
        env.set_mode("idle");
        unsafe { sotty_window_command(win, split, false) };
        let ready = env.ready();
        tick_until(app, "the second pane's shell", || ready.exists());
        let (x, y) = (600.0, 300.0);

        let dir = env.root.join("drop dir");
        std::fs::create_dir_all(&dir).unwrap();
        let file = dir.join("it's a file");
        let path = std::ffi::CString::new(file.as_os_str().as_encoded_bytes()).unwrap();
        let other =
            std::ffi::CString::new(dir.join("other").as_os_str().as_encoded_bytes()).unwrap();
        unsafe {
            // 坏的输入：一个都不粘，返回 false。
            assert!(!sotty_window_drop_files(win, x, y, std::ptr::null(), 3));
            assert!(!sotty_window_drop_files(
                win,
                x,
                y,
                [path.as_ptr()].as_ptr(),
                0
            ));
            assert!(!sotty_window_drop_files(
                win,
                f64::NAN,
                y,
                [path.as_ptr()].as_ptr(),
                1
            ));
            assert!(!sotty_window_drop_files(
                win,
                x,
                y,
                [other.as_ptr(), std::ptr::null()].as_ptr(),
                2
            ));
            assert!(!sotty_window_drop_files(
                win,
                x,
                y,
                [other.as_ptr(), c"relative".as_ptr()].as_ptr(),
                2
            ));
            assert!(!sotty_window_drop_text(win, x, y, std::ptr::null()));
            assert!(!sotty_window_drop_text(win, x, y, c"\xff".as_ptr()));

            // 打字进的是焦点 pane（右边），路径也要落进右边，touch 才会建出文件。
            sotty_window_ime_commit(win, c"touch ".as_ptr());
            assert!(sotty_window_drop_files(
                win,
                x,
                y,
                [path.as_ptr()].as_ptr(),
                1
            ));
            sotty_window_ime_commit(win, c"\n".as_ptr());
        }
        tick_until(app, "the dropped path to be touched", || file.exists());
        assert!(
            !dir.join("other").exists(),
            "the rejected batch was not pasted"
        );

        let marker = env.root.join("dropped-text");
        let line = std::ffi::CString::new(format!(": > '{}'", marker.display())).unwrap();
        unsafe {
            assert!(sotty_window_drop_text(win, x, y, line.as_ptr()));
            sotty_window_ime_commit(win, c"\n".as_ptr());
        }
        tick_until(app, "the dropped text to run", || marker.exists());
        unsafe {
            sotty_window_free(win);
            sotty_app_free(app);
        }
        drop(layer);
    }

    /// ABI 28：交接的函数在做完以前是存根（sotty.h）。accept 在这次调用里发 HANDOFF_ABANDONED，adopt
    /// 返回 false，其余什么也不做、不发 41–47；NULL 句柄什么也不做。sotty_app_set_installed_version 是
    /// 真的：下一次 tick 以后角落出现重启按钮（无障碍的 kind 5，help 跟着版本），SAME 和不认识的值让
    /// 它消失。菜单 JSON 的 restart 键不看这个，一直都有（普通重启，见
    /// `restart_from_the_menu_asks_then_relaunches`）。
    fn handoff_stubs_and_the_restart_corner(env: &Env) {
        unsafe {
            sotty_app_set_installed_version(null_mut(), c"1.2".as_ptr(), INSTALLED_NEW_VERSION);
            sotty_app_handoff_accept(null_mut());
            sotty_app_handoff_exit(null_mut());
            assert!(!sotty_window_adopt(null_mut(), 0));
        }
        env.set_mode("idle");
        let (app, win, layer) = started(env, &env.args, 0x5d);
        let handoff =
            |s: &Seen| (EFFECT_HANDOFF_LAUNCH..=EFFECT_HANDOFF_ABANDONED).contains(&s.tag);
        take_seen();
        unsafe {
            sotty_app_handoff_launched(app, 1);
            sotty_app_handoff_launch_failed(app, HANDOFF_LAUNCH_FAILED);
            sotty_app_handoff_send(app, std::ptr::null(), 0);
            sotty_app_handoff_windows_ready(app);
            sotty_app_handoff_exit(app);
            assert!(!sotty_window_adopt(win, 0));
            sotty_app_tick(app, null_mut());
        }
        let seen = take_seen();
        assert!(!seen.iter().any(handoff), "{seen:?}");
        unsafe { sotty_app_handoff_accept(app) };
        let seen = take_seen();
        let tags: Vec<u32> = seen.iter().filter(|s| handoff(s)).map(|s| s.tag).collect();
        assert_eq!(tags, [EFFECT_HANDOFF_ABANDONED], "{seen:?}");

        let menu = take_string(unsafe { sotty_app_menu_spec(app) }).unwrap();
        let menu: serde_json::Value = serde_json::from_str(&menu).unwrap();
        assert!(menu["restart"]["id"].is_u64(), "{menu}");

        let restart = || {
            let mut out = SottyString::NULL;
            assert!(unsafe { sotty_window_a11y_chrome(win, &mut out) });
            let chrome: serde_json::Value =
                serde_json::from_str(&take_string(out).unwrap()).unwrap();
            let items = chrome["items"].as_array().unwrap().clone();
            let found = items
                .iter()
                .position(|i| i["kind"] == u64::from(A11Y_ITEM_RESTART));
            if let Some(at) = found {
                assert_eq!(
                    at,
                    items.len() - 1,
                    "the restart button comes last: {chrome}"
                );
            }
            found.map(|at| items[at].clone())
        };
        assert!(restart().is_none());
        let installed = |version: Option<&std::ffi::CStr>, change| unsafe {
            let ptr = version.map_or(std::ptr::null(), |v| v.as_ptr());
            sotty_app_set_installed_version(app, ptr, change);
        };
        installed(Some(c"1.2"), INSTALLED_NEW_VERSION);
        assert!(restart().is_none(), "only a message until the next tick");
        unsafe { sotty_app_tick(app, null_mut()) };
        let item = restart().expect("the restart button");
        assert_eq!(item["label"], "Restart Sotty", "{item}");
        assert_eq!(
            item["help"], "Sotty 1.2 is installed. Restart to use it.",
            "{item}"
        );
        let new_build = "A new build of Sotty is installed. Restart to use it.";
        for (version, change) in [(None, INSTALLED_NEW_BUILD), (None, INSTALLED_NEW_VERSION)] {
            installed(version, change);
            unsafe { sotty_app_tick(app, null_mut()) };
            assert_eq!(restart().expect("the restart button")["help"], new_build);
        }
        for change in [INSTALLED_SAME, 9] {
            installed(Some(c"1.2"), INSTALLED_NEW_VERSION);
            unsafe { sotty_app_tick(app, null_mut()) };
            assert!(restart().is_some());
            installed(Some(c"1.2"), change);
            unsafe { sotty_app_tick(app, null_mut()) };
            assert!(restart().is_none(), "change {change}");
        }
        unsafe {
            sotty_window_free(win);
            sotty_app_free(app);
        }
        drop(layer);
        take_seen();
    }

    /// Rust 分配的字符串 → String，然后交还（sotty_string_free）。{NULL, 0} 是 None。
    fn take_string(s: SottyString) -> Option<String> {
        if s.ptr.is_null() {
            return None;
        }
        let text = unsafe { std::slice::from_raw_parts(s.ptr, s.len) };
        let text = String::from_utf8(text.to_vec()).unwrap();
        unsafe { sotty_string_free(s) };
        Some(text)
    }

    /// 菜单 JSON 里所有命令项（菜单栏的 menus 和 app_items，右键菜单的数组），包括子菜单里的。
    fn commands(items: &serde_json::Value) -> Vec<(u32, String)> {
        fn walk(items: &serde_json::Value, out: &mut Vec<(u32, String)>) {
            for i in items.as_array().unwrap() {
                if i["kind"] == "command" {
                    let id = i["id"].as_u64().unwrap() as u32;
                    out.push((id, i["title"].as_str().unwrap().to_owned()));
                } else if i["kind"] == "submenu" {
                    walk(&i["items"], out);
                }
            }
        }
        let mut out = Vec::new();
        if items.is_array() {
            walk(items, &mut out);
        } else {
            walk(&items["app_items"], &mut out);
            for m in items["menus"].as_array().unwrap() {
                walk(&m["items"], &mut out);
            }
        }
        out
    }

    fn id_of(items: &[(u32, String)], title: &str) -> u32 {
        items
            .iter()
            .find(|(_, t)| t == title)
            .unwrap_or_else(|| panic!("no {title}: {items:?}"))
            .0
    }

    /// 第四组：菜单栏的 JSON 和命令、右键菜单、Services 和无障碍的文本查询，以及窗口释放之后
    /// 才到的右键菜单选择和就地编辑结果（`include/sotty.h` 的"菜单和命令""文本查询"）。
    fn menus_and_text_queries(env: &Env) {
        env.set_mode("idle");
        let (app, win, layer) = started(env, &env.args, 0x58);

        let spec: serde_json::Value =
            serde_json::from_str(&take_string(unsafe { sotty_app_menu_spec(app) }).unwrap())
                .unwrap();
        assert_eq!(spec["app_name"], "Sotty", "{spec}");
        assert!(spec["quit"]["id"].is_u64(), "{spec}");
        let bar = commands(&spec);
        let select_all = id_of(&bar, "Select All");
        let close = id_of(&bar, "Close");
        let new_window = id_of(&bar, "New Window");
        unsafe { sotty_string_free(SottyString::NULL) };

        // validate：随状态变的标题是借用的，当场拷走；不认识的 id 是 false 和 {NULL, 0}。
        // checked 总是写入：只有 Group Tabs 里现在的分组方式（默认 None）打勾，别的都写 false。
        let mut changing = Vec::new();
        for (id, title_in_json) in &bar {
            let mut title = SottyString::NULL;
            let mut checked = true;
            unsafe { sotty_window_validate_command(win, *id, &mut title, &mut checked) };
            assert_eq!(checked, title_in_json == "None", "{title_in_json}");
            if !title.ptr.is_null() {
                let t = unsafe { std::slice::from_raw_parts(title.ptr, title.len) };
                changing.push(String::from_utf8(t.to_vec()).unwrap());
            }
        }
        assert!(
            changing.iter().any(|t| t.ends_with(" Sidebar")),
            "{changing:?}"
        );
        let mut title = SottyString {
            ptr: c"x".as_ptr().cast(),
            len: 1,
        };
        let mut checked = true;
        assert!(!unsafe { sotty_window_validate_command(win, 0xFFFF, &mut title, &mut checked) });
        assert!(title.ptr.is_null() && title.len == 0);
        assert!(!checked);
        // tab 默认在上方，也能分组：Group Tabs 三项都能用，勾现在的分组方式。
        let none = id_of(&bar, "None");
        let by_status = id_of(&bar, "By Status");
        for (id, want) in [(none, true), (by_status, false)] {
            let mut checked = !want;
            assert!(unsafe { sotty_window_validate_command(win, id, null_mut(), &mut checked) });
            assert_eq!(checked, want);
            checked = !want;
            assert!(unsafe {
                sotty_app_validate_command(app, id, false, null_mut(), &mut checked)
            });
            assert_eq!(checked, want);
        }
        // title、checked 都可以是 NULL。
        assert!(unsafe {
            sotty_window_validate_command(
                win,
                select_all,
                std::ptr::null_mut(),
                std::ptr::null_mut(),
            )
        });
        assert!(unsafe {
            sotty_window_validate_command(
                win,
                new_window,
                std::ptr::null_mut(),
                std::ptr::null_mut(),
            )
        });

        // 不带窗口（key window 是设置窗口、Dock 菜单）：Close 交给 Swift 关 key window，
        // Select All 不执行，New Window 照常。key_window_elsewhere 传什么都一样（ABI 11）。
        for elsewhere in [false, true] {
            unsafe {
                assert_eq!(
                    sotty_app_command(app, close, false, elsewhere),
                    COMMAND_CLOSE_KEY_WINDOW
                );
                assert!(!sotty_app_validate_command(
                    app,
                    select_all,
                    elsewhere,
                    std::ptr::null_mut(),
                    std::ptr::null_mut()
                ));
                let mut checked = true;
                assert!(sotty_app_validate_command(
                    app,
                    new_window,
                    elsewhere,
                    std::ptr::null_mut(),
                    &mut checked
                ));
                assert!(!checked);
                checked = true;
                assert!(!sotty_app_validate_command(
                    app,
                    0xFFFF,
                    elsewhere,
                    std::ptr::null_mut(),
                    &mut checked
                ));
                assert!(!checked);
            }
        }

        // 屏幕上的文字是上一帧画的，所以每轮 tick 之后画一帧。
        let line = c"echo sotty-$((40+2))\n";
        unsafe { sotty_window_ime_commit(win, line.as_ptr()) };
        let mut visible = String::new();
        tick_until(app, "the output on screen", || {
            unsafe { sotty_window_frame(win, 0.0) };
            visible = take_string(unsafe { sotty_window_visible_text(win) }).unwrap_or_default();
            visible.lines().any(|l| l == "sotty-42")
        });
        assert!(!visible.lines().any(|l| l.ends_with(' ')), "{visible:?}");

        // 无障碍：文本、光标和选区出自同一份快照，按范围、按点的查询带着它的编号。
        let a11y = || {
            let mut out = SottyA11yView {
                text: SottyString::NULL,
                stamp: 0,
                cursor: 0,
                sel_location: 0,
                sel_length: 0,
            };
            assert!(unsafe { sotty_window_a11y_view(win, PANE_ACTIVE, &mut out) });
            (take_string(out.text).unwrap(), out)
        };
        let (text, view) = a11y();
        assert!(text.lines().any(|l| l == "sotty-42"), "{text:?}");
        let len = text.encode_utf16().count() as u64;
        assert!(
            view.cursor <= len,
            "the shell shows its cursor: {}",
            view.cursor
        );
        assert_eq!((view.sel_location, view.sel_length), (u64::MAX, 0));
        let mut caret = SottyRect::default();
        let mut index = u64::MAX;
        unsafe {
            assert!(sotty_window_a11y_range_rect(
                win,
                PANE_ACTIVE,
                view.stamp,
                view.cursor,
                0,
                &mut caret
            ));
            assert!(
                caret.w > 0.0 && caret.h > 0.0 && caret.x >= 0.0 && caret.y >= 0.0,
                "{caret:?}"
            );
            let (x, y) = (caret.x + caret.w / 2.0, caret.y + caret.h / 2.0);
            assert!(sotty_window_a11y_index_at(
                win,
                PANE_ACTIVE,
                view.stamp,
                x,
                y,
                &mut index
            ));
            assert_eq!(index, view.cursor, "the caret's own cell");
            // 末尾本身不算超出；超出、别的 pane、NULL、不是有限数都是 false。
            assert!(sotty_window_a11y_range_rect(
                win,
                PANE_ACTIVE,
                view.stamp,
                len,
                0,
                &mut caret
            ));
            assert!(!sotty_window_a11y_range_rect(
                win,
                PANE_ACTIVE,
                view.stamp,
                len,
                1,
                &mut caret
            ));
            assert!(!sotty_window_a11y_range_rect(
                win, 0, view.stamp, 0, 0, &mut caret
            ));
            assert!(!sotty_window_a11y_view(win, PANE_ACTIVE, null_mut()));
            assert!(!sotty_window_a11y_index_at(
                win,
                PANE_ACTIVE,
                view.stamp,
                f64::NAN,
                0.0,
                &mut index
            ));
        }
        unsafe {
            assert!(!sotty_window_has_selection(win));
            assert!(take_string(sotty_window_selection_text(win)).is_none());
            assert_eq!(sotty_window_command(win, select_all, false), COMMAND_DONE);
        }
        // has_selection 也读上一帧画的快照：画了这一帧才看得到选区。
        tick_until(app, "Select All", || unsafe {
            sotty_window_frame(win, 0.0);
            sotty_window_has_selection(win)
        });
        let selected = take_string(unsafe { sotty_window_selection_text(win) }).unwrap();
        assert!(selected.lines().any(|l| l == "sotty-42"), "{selected:?}");
        // 选区截在视口里；画过新的一帧，旧编号的查询返回 false。
        let (text, selected) = a11y();
        assert_eq!(selected.sel_location, 0);
        assert!(
            selected.sel_length > 0 && selected.sel_length <= text.encode_utf16().count() as u64
        );
        assert_ne!(selected.stamp, view.stamp);
        unsafe {
            assert!(!sotty_window_a11y_range_rect(
                win,
                PANE_ACTIVE,
                view.stamp,
                0,
                0,
                &mut caret
            ));
            assert!(!sotty_window_a11y_index_at(
                win,
                PANE_ACTIVE,
                view.stamp,
                1.0,
                1.0,
                &mut index
            ));
            assert!(sotty_window_a11y_index_at(
                win,
                PANE_ACTIVE,
                selected.stamp,
                -5.0,
                -5.0,
                &mut index
            ));
            assert_eq!(index, 0, "outside the grid clamps to the nearest cell");
        }

        // 无障碍：tab 条上的元素；动作和点了一样派发效果，找不到项时是 false。
        let mut out = SottyString::NULL;
        assert!(unsafe { sotty_window_a11y_chrome(win, &mut out) });
        let chrome: serde_json::Value = serde_json::from_str(&take_string(out).unwrap()).unwrap();
        assert_eq!(chrome["orientation"], "horizontal", "{chrome}");
        assert!(
            chrome["bar"].is_array() && chrome["grid"].is_array(),
            "{chrome}"
        );
        let items = chrome["items"].as_array().unwrap();
        let tab = items
            .iter()
            .find(|i| i["kind"] == u64::from(A11Y_ITEM_TAB))
            .unwrap_or_else(|| panic!("{chrome}"));
        assert_eq!(tab["visible"], true, "{chrome}");
        assert_eq!(items.last().unwrap()["kind"], u64::from(A11Y_ITEM_NEW_TAB));
        let tab = tab["id"].as_u64().unwrap();
        take_seen();
        assert!(unsafe { sotty_window_a11y_perform(win, A11Y_ITEM_TAB, tab, A11Y_SHOW_MENU) });
        let seen = wait_for(app, EFFECT_POPUP_MENU);
        let menu = seen.iter().find_map(|s| s.popup.clone()).unwrap();
        id_of(&commands(&menu), "Close Tab");
        unsafe {
            assert!(!sotty_window_a11y_perform(
                win,
                A11Y_ITEM_TAB,
                tab + 1000,
                A11Y_PRESS
            ));
            assert!(!sotty_window_a11y_perform(win, A11Y_ITEM_TAB, tab, 9));
            assert!(!sotty_window_a11y_perform(win, 9, 0, A11Y_PRESS));
            assert!(!sotty_window_a11y_chrome(win, null_mut()));
        }

        // 在网格上右键：弹菜单，选 Copy，下一次 tick 写剪贴板。
        let right_click = || {
            take_seen();
            unsafe {
                sotty_window_mouse_button(win, MOUSE_PRESS, 1, 0, 600.0, 300.0, 1);
                sotty_window_mouse_button(win, MOUSE_RELEASE, 1, 0, 600.0, 300.0, 0);
            }
            let seen = wait_for(app, EFFECT_POPUP_MENU);
            let menu = seen.iter().find_map(|s| s.popup.clone()).unwrap();
            id_of(&commands(&menu), "Copy")
        };
        let copy = right_click();
        WRITTEN.with_borrow_mut(Vec::clear);
        unsafe { sotty_app_context_command(app, copy) };
        tick_until(app, "Copy from the context menu", || {
            WRITTEN.with_borrow(|w| !w.is_empty())
        });
        assert!(
            WRITTEN.with_borrow(|w| w[0].lines().any(|l| l == "sotty-42")),
            "{:?}",
            WRITTEN.with_borrow(Clone::clone)
        );

        // 菜单开着时窗口被关：之后才到的选择和就地编辑结果都丢掉，不碰剪贴板。
        let copy = right_click();
        WRITTEN.with_borrow_mut(Vec::clear);
        unsafe {
            sotty_window_free(win);
            sotty_app_context_command(app, copy);
            sotty_inline_edit_ended(app, 1, c"work".as_ptr());
            sotty_inline_edit_ended(app, 2, std::ptr::null());
            sotty_inline_edit_ended(app, 3, c"\xff".as_ptr());
            sotty_app_tick(app, null_mut());
        }
        assert!(WRITTEN.with_borrow(Vec::is_empty));
        unsafe { sotty_app_free(app) };
        drop(layer);
    }
}
