//! 离线实验：按键从 NSView keyDown 到 Rust 处理函数要多久（docs/research/app-shell-architecture.md §1.1）。
//! 不显示窗口（不 orderFront）、激活策略 Prohibited、不 activateIgnoringOtherApps；合成的 NSEvent
//! 直接调自己进程里 view 的 keyDown:，不经过系统事件队列，不会发到别的应用。
//! - A：winit 0.30.13 的 view → ApplicationHandler::window_event(KeyboardInput)，ime 开/关
//! - B2：自己的 NSView，实现 NSTextInputClient，keyDown → interpretKeyEvents → insertText: → Rust
//!   （B 方案为了输入法要走的路）
//! - B1：自己的 NSView，interpretKeyEvents 但不实现 NSTextInputClient（没有 inputContext）
//! - B0：自己的 NSView，keyDown 直接调 Rust（下限）
//!
//! 运行：`cargo run --release --offline`（ROUNDS、N 调轮数和每轮按键数）。
//! `CHECK_INSERT=1` 改为检查 winit 的 view 收到不经组字的 `insertText:` 时发不发事件；
//! `CHECK_INSERT=fix` 先把 view 换成覆盖了 `insertText:` 的运行时子类（§1.4 的修法）再检查。
use std::cell::{Cell, RefCell};
use std::ffi::c_void;
use std::ptr::NonNull;
use std::time::Instant;

use objc2::rc::Retained;
use objc2::runtime::{AnyClass, AnyObject, Bool, ClassBuilder, NSObject, Sel};
use objc2::{
    ClassType, DefinedClass, MainThreadMarker, MainThreadOnly, define_class, msg_send, sel,
};
use objc2_app_kit::{
    NSBackingStoreType, NSEvent, NSEventModifierFlags, NSEventType, NSTextInputClient, NSView,
    NSWindow, NSWindowStyleMask,
};
use objc2_foundation::{
    NSArray, NSAttributedString, NSAttributedStringKey, NSNotFound, NSObjectNSDelayedPerforming,
    NSPoint, NSRange, NSRect, NSSize, NSString, NSUInteger,
};
use winit::application::ApplicationHandler;
use winit::event::{ElementState, WindowEvent};
use winit::event_loop::{ActiveEventLoop, EventLoop};
use winit::platform::macos::{ActivationPolicy, EventLoopBuilderExtMacOS};
use winit::raw_window_handle::{HasWindowHandle, RawWindowHandle};
use winit::window::{Window, WindowId};

thread_local! {
    static T0: Cell<Option<Instant>> = const { Cell::new(None) };
    static HIT: Cell<u32> = const { Cell::new(0) };
    static SINK: Cell<f64> = const { Cell::new(0.0) };
    static WINDOW: RefCell<Option<Window>> = const { RefCell::new(None) };
    static KEEP: RefCell<Vec<Retained<NSObject>>> = const { RefCell::new(Vec::new()) };
}

/// 处理函数收到按键：记下从 keyDown 调用开始到这里的时间
fn record() {
    if let Some(t0) = T0.with(|t| t.take()) {
        SINK.with(|s| s.set(t0.elapsed().as_secs_f64() * 1e6));
        HIT.with(|h| h.set(h.get() + 1));
    }
}

define_class!(
    #[unsafe(super(NSView))]
    #[thread_kind = MainThreadOnly]
    #[name = "KeylatInterpretView"]
    struct InterpretView;

    impl InterpretView {
        #[unsafe(method(acceptsFirstResponder))]
        fn accepts(&self) -> bool {
            true
        }
        #[unsafe(method(keyDown:))]
        fn key_down(&self, event: &NSEvent) {
            let arr = NSArray::from_slice(&[event]);
            self.interpretKeyEvents(&arr);
        }
        #[unsafe(method(insertText:))]
        fn insert_text(&self, _s: &AnyObject) {
            record();
        }
        #[unsafe(method(doCommandBySelector:))]
        fn do_command(&self, _s: objc2::runtime::Sel) {
            record();
        }
    }
);

define_class!(
    /// B2：实现 NSTextInputClient（B 方案为了输入法必须这样做），keyDown 交给 inputContext
    #[unsafe(super(NSView))]
    #[thread_kind = MainThreadOnly]
    #[name = "KeylatImeView"]
    struct ImeView;

    impl ImeView {
        #[unsafe(method(acceptsFirstResponder))]
        fn accepts(&self) -> bool {
            true
        }
        #[unsafe(method(keyDown:))]
        fn key_down(&self, event: &NSEvent) {
            let arr = NSArray::from_slice(&[event]);
            self.interpretKeyEvents(&arr);
        }
    }

    unsafe impl NSTextInputClient for ImeView {
        #[unsafe(method(hasMarkedText))]
        fn has_marked_text(&self) -> bool {
            false
        }
        #[unsafe(method(markedRange))]
        fn marked_range(&self) -> NSRange {
            NSRange::new(NSNotFound as NSUInteger, 0)
        }
        #[unsafe(method(selectedRange))]
        fn selected_range(&self) -> NSRange {
            NSRange::new(NSNotFound as NSUInteger, 0)
        }
        #[unsafe(method(setMarkedText:selectedRange:replacementRange:))]
        fn set_marked_text(&self, _s: &AnyObject, _a: NSRange, _b: NSRange) {}
        #[unsafe(method(unmarkText))]
        fn unmark_text(&self) {}
        #[unsafe(method_id(validAttributesForMarkedText))]
        fn valid_attributes(&self) -> Retained<NSArray<NSAttributedStringKey>> {
            NSArray::new()
        }
        #[unsafe(method_id(attributedSubstringForProposedRange:actualRange:))]
        fn attributed_substring(
            &self,
            _r: NSRange,
            _a: *mut NSRange,
        ) -> Option<Retained<NSAttributedString>> {
            None
        }
        #[unsafe(method(insertText:replacementRange:))]
        fn insert_text(&self, _s: &AnyObject, _r: NSRange) {
            record();
        }
        #[unsafe(method(characterIndexForPoint:))]
        fn character_index(&self, _p: NSPoint) -> NSUInteger {
            0
        }
        #[unsafe(method(firstRectForCharacterRange:actualRange:))]
        fn first_rect(&self, _r: NSRange, _a: *mut NSRange) -> NSRect {
            NSRect::ZERO
        }
        #[unsafe(method(doCommandBySelector:))]
        fn do_command(&self, _s: objc2::runtime::Sel) {
            record();
        }
    }
);

define_class!(
    #[unsafe(super(NSView))]
    #[thread_kind = MainThreadOnly]
    #[name = "KeylatDirectView"]
    struct DirectView;

    impl DirectView {
        #[unsafe(method(acceptsFirstResponder))]
        fn accepts(&self) -> bool {
            true
        }
        #[unsafe(method(keyDown:))]
        fn key_down(&self, event: &NSEvent) {
            // 和 B 方案一样要读出字符交给 Rust
            let s = event.characters().map(|s| s.to_string()).unwrap_or_default();
            std::hint::black_box(s);
            record();
        }
    }
);

struct DriverIvars {
    run: RefCell<Option<Box<dyn FnOnce()>>>,
}

define_class!(
    #[unsafe(super(NSObject))]
    #[thread_kind = MainThreadOnly]
    #[name = "KeylatDriver"]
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

/// 下一次 run loop 迭代时调用（这时不在 winit 的 handler 里，winit 会同步分发）
fn later(mtm: MainThreadMarker, f: impl FnOnce() + 'static) {
    let this = Driver::alloc(mtm).set_ivars(DriverIvars {
        run: RefCell::new(Some(Box::new(f))),
    });
    let this: Retained<Driver> = unsafe { msg_send![super(this), init] };
    unsafe { this.performSelector_withObject_afterDelay(sel!(runKeylat), None, 0.0) };
}

fn hidden_window(mtm: MainThreadMarker, view: &NSView) -> Retained<NSWindow> {
    let rect = NSRect::new(NSPoint::new(0.0, 0.0), NSSize::new(400.0, 300.0));
    let w = unsafe {
        NSWindow::initWithContentRect_styleMask_backing_defer(
            mtm.alloc(),
            rect,
            NSWindowStyleMask::Titled,
            NSBackingStoreType::Buffered,
            false,
        )
    };
    unsafe { w.setReleasedWhenClosed(false) };
    w.setContentView(Some(view));
    w.makeFirstResponder(Some(view));
    assert!(!w.isVisible());
    w
}

fn key_event(window: &NSWindow, c: &str, code: u16) -> Retained<NSEvent> {
    let s = NSString::from_str(c);
    NSEvent::keyEventWithType_location_modifierFlags_timestamp_windowNumber_context_characters_charactersIgnoringModifiers_isARepeat_keyCode(
        NSEventType::KeyDown,
        NSPoint::new(0.0, 0.0),
        NSEventModifierFlags::empty(),
        0.0,
        window.windowNumber(),
        None,
        &s,
        &s,
        false,
        code,
    )
    .unwrap()
}

/// 对一个 view 连发 n 次 keyDown，返回每次的 µs（处理函数没收到的不计）
fn measure(view: &NSView, window: &NSWindow, n: usize) -> (Vec<f64>, Vec<f64>) {
    let keys = [("a", 0u16), ("s", 1), ("d", 2), ("f", 3)];
    let events: Vec<_> = keys.iter().map(|(c, k)| key_event(window, c, *k)).collect();
    let mut to_handler = Vec::with_capacity(n);
    let mut whole = Vec::with_capacity(n);
    for i in 0..n {
        let ev = &events[i % events.len()];
        let before = HIT.with(|h| h.get());
        let t = Instant::now();
        T0.with(|c| c.set(Some(t)));
        unsafe {
            let _: () = msg_send![view, keyDown: &**ev];
        }
        let total = t.elapsed().as_secs_f64() * 1e6;
        T0.with(|c| c.set(None));
        if HIT.with(|h| h.get()) > before {
            to_handler.push(SINK.with(|s| s.get()));
            whole.push(total);
        }
    }
    (to_handler, whole)
}

fn pct(v: &mut [f64], p: f64) -> f64 {
    if v.is_empty() {
        return f64::NAN;
    }
    v.sort_by(|a, b| a.partial_cmp(b).unwrap());
    v[((v.len() - 1) as f64 * p) as usize]
}

struct App;

impl ApplicationHandler for App {
    fn resumed(&mut self, el: &ActiveEventLoop) {
        if WINDOW.with(|w| w.borrow().is_some()) {
            return;
        }
        let window = el
            .create_window(Window::default_attributes().with_visible(false))
            .unwrap();
        window.set_ime_allowed(true);
        let RawWindowHandle::AppKit(h) = window.window_handle().unwrap().as_raw() else {
            panic!()
        };
        let ns_view: NonNull<c_void> = h.ns_view;
        WINDOW.with(|w| *w.borrow_mut() = Some(window));
        let mtm = MainThreadMarker::new().unwrap();
        later(mtm, move || drive(mtm, ns_view));
    }

    fn window_event(&mut self, _el: &ActiveEventLoop, _id: WindowId, event: WindowEvent) {
        if std::env::var_os("CHECK_INSERT").is_some() {
            match &event {
                WindowEvent::Ime(ime) => println!("  Ime({ime:?})"),
                WindowEvent::KeyboardInput { event, .. } => println!(
                    "  KeyboardInput({:?} {:?} text={:?})",
                    event.state, event.logical_key, event.text
                ),
                _ => {}
            }
        }
        if let WindowEvent::KeyboardInput { event, .. } = event
            && event.state == ElementState::Pressed
        {
            std::hint::black_box(&event.text);
            record();
        }
    }
}

static WINIT_VIEW_CLASS: std::sync::OnceLock<&'static AnyClass> = std::sync::OnceLock::new();

thread_local! {
    /// 正在 keyDown 里时，这个按键事件本身的字符。
    static IN_KEY_DOWN: RefCell<Option<String>> = const { RefCell::new(None) };
}

extern "C-unwind" fn fixed_key_down(this: &AnyObject, _cmd: Sel, ev: &NSEvent) {
    let sup = *WINIT_VIEW_CLASS.get().unwrap();
    let chars = ev.characters().map(|s| s.to_string()).unwrap_or_default();
    IN_KEY_DOWN.with(|k| *k.borrow_mut() = Some(chars));
    unsafe {
        let _: () = msg_send![super(this, sup), keyDown: ev];
    }
    IN_KEY_DOWN.with(|k| *k.borrow_mut() = None);
}

/// 修法：没有组字、并且不是"按键本身的字符"（在 keyDown 外，或者文字和按键字符不同）时，
/// 先 setMarkedText 把文字当成组字，再交给 winit 的 insertText。winit 于是照常发
/// Preedit("") + Commit，并把状态记成 Committed（不再另发 KeyboardInput）。普通按键的
/// insertText（ABC 布局下每个字符键都走这里）原样交给 winit，仍然发 KeyboardInput。
/// 在 keyDown 外提交时（字符检视器、听写、鼠标点候选词），winit 把状态留在 Committed、
/// 也不清 marked text，要等下一个 keyDown 才复位，结果下一个键被吞掉；所以提交后再
/// setMarkedText("") 把它拉回 Ground（不用 unmarkText：它会让输入法丢弃组字）。
extern "C-unwind" fn fixed_insert_text(this: &AnyObject, _cmd: Sel, s: &AnyObject, r: NSRange) {
    let sup = *WINIT_VIEW_CLASS.get().unwrap();
    unsafe {
        let marked: Bool = msg_send![this, hasMarkedText];
        let len: NSUInteger = msg_send![s, length];
        let text: Retained<NSString> = if msg_send![s, isKindOfClass: NSAttributedString::class()] {
            msg_send![s, string]
        } else {
            Retained::retain(s as *const AnyObject as *mut NSString).unwrap()
        };
        let key = IN_KEY_DOWN.with(|k| k.borrow().clone());
        let own_key = key.as_deref() == Some(&*text.to_string());
        let none = NSRange::new(NSNotFound as NSUInteger, 0);
        if !marked.as_bool() && len > 0 && !own_key {
            let _: () = msg_send![this, setMarkedText: s, selectedRange: NSRange::new(len, 0), replacementRange: none];
        }
        let _: () = msg_send![super(this, sup), insertText: s, replacementRange: r];
        if key.is_none() {
            let empty = NSString::new();
            let _: () = msg_send![this, setMarkedText: &*empty, selectedRange: NSRange::new(0, 0), replacementRange: none];
        }
    }
}

fn install_insert_fix(view: &NSView) {
    let cls = view.class();
    WINIT_VIEW_CLASS.set(cls).unwrap();
    let mut b = ClassBuilder::new(c"KeylatFixedWinitView", cls).unwrap();
    unsafe {
        b.add_method(
            sel!(insertText:replacementRange:),
            fixed_insert_text as extern "C-unwind" fn(_, _, _, _),
        );
        b.add_method(
            sel!(keyDown:),
            fixed_key_down as extern "C-unwind" fn(_, _, _),
        );
    }
    let sub = b.register();
    unsafe { objc2::ffi::object_setClass((view as *const NSView).cast_mut().cast(), sub) };
}

fn drive(mtm: MainThreadMarker, ns_view: NonNull<c_void>) {
    let winit_view: Retained<NSView> =
        unsafe { Retained::retain(ns_view.cast::<NSView>().as_ptr()) }.unwrap();
    let winit_window = winit_view.window().unwrap();
    assert!(!winit_window.isVisible(), "winit 的窗口不应显示");
    winit_window.makeFirstResponder(Some(&winit_view));

    if let Some(mode) = std::env::var_os("CHECK_INSERT") {
        if mode == "fix" {
            install_insert_fix(&winit_view);
            println!("(with insertText fix)");
        }
        // 顺序：普通键 → 不经组字直接提交（中文标点"。"、字符检视器、听写）→ 普通键 →
        // 组字后提交 → 普通键。提交都在 keyDown 外面调（合成按键走不到真的输入法）。
        let none = NSRange::new(NSNotFound as NSUInteger, 0);
        let plain = |label: &str| {
            println!("{label}: keyDown 'a'");
            let ev = key_event(&winit_window, "a", 0);
            unsafe {
                let _: () = msg_send![&*winit_view, keyDown: &*ev];
            }
        };
        let insert = |s: &str| {
            println!("insertText {s:?} without marked text:");
            let text = NSString::from_str(s);
            unsafe {
                let _: () = msg_send![&*winit_view, insertText: &*text, replacementRange: none];
            }
        };
        plain("1");
        insert("。");
        plain("2");
        println!("setMarkedText \"zhong\" then insertText \"中\":");
        let marked = NSString::from_str("zhong");
        let commit = NSString::from_str("中");
        unsafe {
            let _: () = msg_send![&*winit_view, setMarkedText: &*marked, selectedRange: NSRange::new(5, 0), replacementRange: none];
            let _: () = msg_send![&*winit_view, insertText: &*commit, replacementRange: none];
        }
        plain("3");
        insert("😀");
        plain("4");
        std::process::exit(0);
    }
    let iv: Retained<InterpretView> = unsafe { msg_send![InterpretView::alloc(mtm), init] };
    let iw = hidden_window(mtm, &iv);
    let dv: Retained<DirectView> = unsafe { msg_send![DirectView::alloc(mtm), init] };
    let dw = hidden_window(mtm, &dv);
    let mv: Retained<ImeView> = unsafe { msg_send![ImeView::alloc(mtm), init] };
    let mw = hidden_window(mtm, &mv);
    println!(
        "inputContext: winit {} ime-view {} interpret-view {}",
        winit_view.inputContext().is_some(),
        mv.inputContext().is_some(),
        iv.inputContext().is_some()
    );

    let rounds: usize = std::env::var("ROUNDS")
        .ok()
        .and_then(|v| v.parse().ok())
        .unwrap_or(5);
    let n: usize = std::env::var("N")
        .ok()
        .and_then(|v| v.parse().ok())
        .unwrap_or(2000);
    let names = [
        "A winit ime=on",
        "A winit ime=off",
        "B1 interpret (no client)",
        "B0 direct",
        "B2 NSTextInputClient",
    ];
    let mut to: Vec<Vec<f64>> = vec![Vec::new(); 5];
    let mut wh: Vec<Vec<f64>> = vec![Vec::new(); 5];
    let mut got = [0usize; 5];
    for r in 0..rounds {
        let mut order = [0usize, 4, 1, 2, 3];
        if r % 2 == 1 {
            order.reverse();
        }
        for &k in &order {
            let (a, b) = match k {
                0 | 1 => {
                    WINDOW.with(|w| w.borrow().as_ref().unwrap().set_ime_allowed(k == 0));
                    measure(&winit_view, &winit_window, n)
                }
                2 => measure(&iv, &iw, n),
                3 => measure(&dv, &dw, n),
                _ => measure(&mv, &mw, n),
            };
            got[k] += a.len();
            to[k].extend(a);
            wh[k].extend(b);
        }
    }
    println!("rounds {rounds} x {n} keys per variant; µs (p50 / p90 / p99)");
    for k in 0..5 {
        println!(
            "{:24} delivered {:6}/{:6}  keyDown→handler {:7.2} {:7.2} {:7.2}   whole keyDown {:7.2} {:7.2} {:7.2}",
            names[k],
            got[k],
            rounds * n,
            pct(&mut to[k], 0.5),
            pct(&mut to[k], 0.9),
            pct(&mut to[k], 0.99),
            pct(&mut wh[k], 0.5),
            pct(&mut wh[k], 0.9),
            pct(&mut wh[k], 0.99),
        );
    }
    KEEP.with(|k| k.borrow_mut().clear());
    drop((iw, dw, mw));
    std::process::exit(0);
}

fn main() {
    let mut b = EventLoop::builder();
    b.with_activation_policy(ActivationPolicy::Prohibited);
    b.with_activate_ignoring_other_apps(false);
    let el = b.build().unwrap();
    el.run_app(&mut App).unwrap();
}
