//! `in_live_resize` 读的是 view 的 `inLiveResize`（kelp-render.md §5：拖窗口边缘期间网格不居中）。
//! 真的拖动要用户在真实窗口里做，这里用覆盖了 `inLiveResize` 的 view 代替；不在主线程时是 false。
//! 不建窗口；AppKit 要在主线程上用，所以自己写 main（harness = false）。

#[cfg(target_os = "macos")]
fn main() {
    macos::run();
}

#[cfg(not(target_os = "macos"))]
fn main() {}

#[cfg(target_os = "macos")]
mod macos {
    use std::cell::Cell;
    use std::ffi::c_void;
    use std::ptr::NonNull;

    use objc2::rc::Retained;
    use objc2::{DefinedClass, MainThreadMarker, MainThreadOnly, define_class, msg_send};
    use objc2_app_kit::{NSApplication, NSApplicationActivationPolicy, NSResponder, NSView};
    use objc2_foundation::NSObject;

    define_class!(
        // SAFETY: NSView 没有子类化要求；ResizingView 不实现 Drop。
        #[unsafe(super(NSView, NSResponder, NSObject))]
        #[thread_kind = MainThreadOnly]
        #[name = "KelpTestResizingView"]
        #[ivars = Cell<bool>]
        /// inLiveResize 返回 ivar 里的值，代替用户拖窗口边缘。
        struct ResizingView;

        impl ResizingView {
            #[unsafe(method(inLiveResize))]
            fn in_live_resize(&self) -> bool {
                self.ivars().get()
            }
        }
    );

    pub fn run() {
        let mtm = MainThreadMarker::new().expect("test must run on the main thread");
        // 不出 Dock 图标，也不会被激活。
        NSApplication::sharedApplication(mtm)
            .setActivationPolicy(NSApplicationActivationPolicy::Prohibited);
        let view: Retained<ResizingView> = unsafe {
            msg_send![
                super(ResizingView::alloc(mtm).set_ivars(Cell::new(false))),
                init
            ]
        };
        let ptr = NonNull::from(&*view).cast::<c_void>();
        // SAFETY: view 活到函数结束，都在主线程上调。
        let live = || unsafe { kelp_platform::in_live_resize(ptr) };
        assert!(!live());
        view.ivars().set(true);
        assert!(live(), "follows inLiveResize");
        // 不在主线程时不碰 AppKit。
        let addr = ptr.as_ptr() as usize;
        let off_main = std::thread::spawn(move || {
            let ptr = NonNull::new(addr as *mut c_void).unwrap();
            // SAFETY: 不在主线程时函数不碰 view。
            unsafe { kelp_platform::in_live_resize(ptr) }
        })
        .join()
        .unwrap();
        assert!(!off_main, "false off the main thread");
        println!("macos_live_resize: ok");
    }
}
