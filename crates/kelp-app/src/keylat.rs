//! 量按键延迟：从 view 的 keyDown 到 `Session::key` 返回要多久。除了编码按键、交给 PTY 线程，
//! 还包括之后的滚回底部、闪烁复位、请求重画；没进 pane 的键（比如被快捷键用掉的）也记。
//! 第 7.4 步以前量到 `Pane::key` 返回（输出标的是 "keyDown → PTY send"），和现在的数字不能
//! 直接比。
//! 只在 `keylat` feature 下编译，不进产品构建。做法照 `experiments/app-shell-keylat`：
//!
//! - 窗口不显示（不 `set_visible(true)`、不 orderFront），激活策略 Prohibited，不抢焦点；
//! - 合成的 NSEvent 直接调本进程里 winit view 的 `keyDown:`，不经过系统事件队列，不会发到别的
//!   应用；
//! - 在 run loop 的下一轮调（这时不在 winit 的回调里，winit 同步分发，测得到整条路）。
//!
//! 运行（不读用户的配置和 shell rc：子进程是 `cat`，配置目录指到空目录）：
//!
//! ```sh
//! SHELL=/bin/cat XDG_CONFIG_HOME=$(mktemp -d) ROUNDS=10 N=2000 \
//!   cargo run -p kelp-app --release --features keylat
//! ```
//!
//! 打开这个 feature 编出来的 app（包括 `--all-features`）只能用来量，不能当日常的 app 用：
//! SHELL 不是 `cat` 就直接 `exit 2`，窗口也不显示，提示和确认的 sheet 不挂、只记日志。

use std::cell::{Cell, RefCell};
use std::ffi::c_void;
use std::ptr::NonNull;
use std::time::Instant;

use objc2::rc::Retained;
use objc2::runtime::NSObject;
use objc2::{DefinedClass, MainThreadMarker, MainThreadOnly, define_class, msg_send, sel};
use objc2_app_kit::{NSEvent, NSEventModifierFlags, NSEventType, NSView};
use objc2_foundation::{NSObjectNSDelayedPerforming, NSPoint, NSString};

thread_local! {
    static T0: Cell<Option<Instant>> = const { Cell::new(None) };
    static HIT: Cell<u32> = const { Cell::new(0) };
    static SINK: Cell<f64> = const { Cell::new(0.0) };
}

/// 前端调完 `Session::key` 之后调：记下从 keyDown 开始到这里的时间。
pub fn record() {
    if let Some(t0) = T0.with(Cell::take) {
        SINK.with(|s| s.set(t0.elapsed().as_secs_f64() * 1e6));
        HIT.with(|h| h.set(h.get() + 1));
    }
}

/// 子进程必须是 `cat`：不读用户的 rc、不写 shell 历史（AGENTS.md）。
pub fn check_env() {
    let shell = std::env::var("SHELL").unwrap_or_default();
    if !shell.ends_with("/cat") {
        eprintln!("keylat: run with SHELL=/bin/cat (see crates/kelp-app/src/keylat.rs)");
        std::process::exit(2);
    }
}

struct DriverIvars {
    run: RefCell<Option<Box<dyn FnOnce()>>>,
}

define_class!(
    #[unsafe(super(NSObject))]
    #[thread_kind = MainThreadOnly]
    #[name = "KelpKeylatDriver"]
    #[ivars = DriverIvars]
    struct Driver;

    impl Driver {
        #[unsafe(method(runKeylat))]
        fn run_keylat(&self) {
            if let Some(f) = self.ivars().run.borrow_mut().take() {
                f();
            }
        }
    }
);

/// 窗口建好、第一个 tab 开好以后调。等一会儿让子进程起来，再开始量。
pub fn start(ns_view: NonNull<c_void>) {
    let mtm = MainThreadMarker::new().expect("main thread");
    let this = Driver::alloc(mtm).set_ivars(DriverIvars {
        run: RefCell::new(Some(Box::new(move || drive(ns_view)))),
    });
    let this: Retained<Driver> = unsafe { msg_send![super(this), init] };
    unsafe { this.performSelector_withObject_afterDelay(sel!(runKeylat), None, 0.5) };
}

fn key_event(window_number: isize, c: &str, code: u16) -> Retained<NSEvent> {
    let s = NSString::from_str(c);
    NSEvent::keyEventWithType_location_modifierFlags_timestamp_windowNumber_context_characters_charactersIgnoringModifiers_isARepeat_keyCode(
        NSEventType::KeyDown,
        NSPoint::new(0.0, 0.0),
        NSEventModifierFlags::empty(),
        0.0,
        window_number,
        None,
        &s,
        &s,
        false,
        code,
    )
    .expect("key event")
}

fn pct(v: &mut [f64], p: f64) -> f64 {
    if v.is_empty() {
        return f64::NAN;
    }
    v.sort_by(f64::total_cmp);
    v[((v.len() - 1) as f64 * p) as usize]
}

fn env_usize(name: &str, default: usize) -> usize {
    std::env::var(name)
        .ok()
        .and_then(|v| v.parse().ok())
        .unwrap_or(default)
}

fn drive(ns_view: NonNull<c_void>) {
    // SAFETY: ns_view 来自活着的 winit 窗口，在主线程上用。
    let view: &NSView = unsafe { ns_view.cast().as_ref() };
    let window = view.window().expect("view in a window");
    assert!(!window.isVisible(), "keylat must not show the window");
    let rounds = env_usize("ROUNDS", 5);
    let n = env_usize("N", 2000);
    let keys = [("a", 0u16), ("s", 1), ("d", 2), ("f", 3)];
    let events: Vec<_> = keys
        .iter()
        .map(|(c, k)| key_event(window.windowNumber(), c, *k))
        .collect();
    let mut to_pty = Vec::with_capacity(rounds * n);
    let mut whole = Vec::with_capacity(rounds * n);
    for _ in 0..rounds {
        for i in 0..n {
            let ev = &events[i % events.len()];
            let before = HIT.with(Cell::get);
            let t = Instant::now();
            T0.with(|c| c.set(Some(t)));
            let _: () = unsafe { msg_send![view, keyDown: &**ev] };
            let total = t.elapsed().as_secs_f64() * 1e6;
            T0.with(|c| c.set(None));
            if HIT.with(Cell::get) > before {
                to_pty.push(SINK.with(Cell::get));
                whole.push(total);
            }
        }
    }
    println!(
        "keylat: {rounds} x {n} keys, delivered {}; µs p50 / p90 / p99",
        to_pty.len()
    );
    println!(
        "  keyDown → Session::key return {:7.2} {:7.2} {:7.2}",
        pct(&mut to_pty, 0.5),
        pct(&mut to_pty, 0.9),
        pct(&mut to_pty, 0.99)
    );
    println!(
        "  whole keyDown                 {:7.2} {:7.2} {:7.2}",
        pct(&mut whole, 0.5),
        pct(&mut whole, 0.9),
        pct(&mut whole, 0.99)
    );
    println!(
        "  (not comparable with the older \"keyDown → PTY send\" numbers, which stopped at Pane::key)"
    );
    assert!(!window.isVisible(), "keylat must not show the window");
    std::process::exit(0);
}
