//! 实验：量几种标题栏配置下的标题栏高度、红绿灯位置，以及标题栏区域的点击落在哪个视图上。
//! 结论见 `docs/design/kelp-shell.md` §2。
//!
//! ```sh
//! cargo run -p kelp-platform --example titlebar_probe                      # 不显示窗口
//! cargo run -p kelp-platform --example titlebar_probe -- --show --seconds 30  # 只能人手动跑
//! ```
//!
//! 不带参数时窗口只创建、不 orderFront，屏幕上什么也不出现，也不抢焦点，可以随时运行。
//! `--show` 弹出现状、方案 A、方案 B 三种窗口，浅色和深色各一列，背景涂成对应主题的
//! tab 栏颜色，方便人眼对比；到时间后再量一遍（窗口真正显示后的布局可能和显示前不同）。
//! 这个模式会抢焦点，只能由人手动运行，不能放进自动测试（AGENTS.md「协作」一节）。

#[cfg(not(target_os = "macos"))]
fn main() {}

#[cfg(target_os = "macos")]
fn main() {
    macos::main();
}

#[cfg(target_os = "macos")]
mod macos {
    use objc2::rc::Retained;
    use objc2::{MainThreadMarker, MainThreadOnly};
    use objc2_app_kit::{
        NSAppearance, NSAppearanceCustomization, NSAppearanceNameAqua, NSAppearanceNameDarkAqua,
        NSApplication, NSApplicationActivationPolicy, NSBackingStoreType, NSColor, NSScreen,
        NSToolbar, NSView, NSWindow, NSWindowButton, NSWindowStyleMask, NSWindowTitleVisibility,
        NSWindowToolbarStyle,
    };
    use objc2_foundation::{NSDate, NSPoint, NSRect, NSRunLoop, NSSize, NSString};

    #[derive(Clone, Copy)]
    enum Titlebar {
        /// 标准标题栏（Kelp 现在的样子）
        Standard,
        /// 透明标题栏 + 内容铺满 + 隐藏标题（winit 的创建参数就能做到）
        Transparent,
        /// 在 Transparent 基础上挂一个空 NSToolbar，并指定 toolbarStyle
        Toolbar(NSWindowToolbarStyle),
    }

    fn name(t: Titlebar) -> String {
        match t {
            Titlebar::Standard => "standard".into(),
            Titlebar::Transparent => "transparent+fullsize".into(),
            Titlebar::Toolbar(s) => {
                let s = match s {
                    NSWindowToolbarStyle::Unified => "unified",
                    NSWindowToolbarStyle::UnifiedCompact => "unifiedCompact",
                    NSWindowToolbarStyle::Expanded => "expanded",
                    _ => "other",
                };
                format!("transparent+fullsize+toolbar({s})")
            }
        }
    }

    fn make(mtm: MainThreadMarker, t: Titlebar, size: NSSize) -> Retained<NSWindow> {
        let mut mask = NSWindowStyleMask::Titled
            | NSWindowStyleMask::Closable
            | NSWindowStyleMask::Miniaturizable
            | NSWindowStyleMask::Resizable;
        if !matches!(t, Titlebar::Standard) {
            mask |= NSWindowStyleMask::FullSizeContentView;
        }
        let rect = NSRect::new(NSPoint::new(0.0, 0.0), size);
        // SAFETY: 标准的指定初始化方法，参数都合法。
        let window = unsafe {
            NSWindow::initWithContentRect_styleMask_backing_defer(
                NSWindow::alloc(mtm),
                rect,
                mask,
                NSBackingStoreType::Buffered,
                false,
            )
        };
        // SAFETY: 窗口由 Retained 持有，关闭时不能让 AppKit 再释放一次。
        unsafe { window.setReleasedWhenClosed(false) };
        window.setTitle(&NSString::from_str("Kelp"));
        if !matches!(t, Titlebar::Standard) {
            window.setTitlebarAppearsTransparent(true);
            window.setTitleVisibility(NSWindowTitleVisibility::Hidden);
        }
        if let Titlebar::Toolbar(style) = t {
            let toolbar =
                NSToolbar::initWithIdentifier(NSToolbar::alloc(mtm), &NSString::from_str("kelp"));
            window.setToolbar(Some(&toolbar));
            window.setToolbarStyle(style);
        }
        if let Some(frame) = window.contentView().and_then(|v| theme_frame(&v)) {
            frame.layoutSubtreeIfNeeded();
        }
        window
    }

    /// content view 的父视图，也就是窗口的 theme frame（标题栏和红绿灯都在它下面）。
    fn theme_frame(content: &NSView) -> Option<Retained<NSView>> {
        // SAFETY: 只在主线程上读视图层级，读到的视图由 Retained 持有。
        unsafe { content.superview() }
    }

    /// 视图在 content view 里的位置，换成左上角为原点（y 向下），和 kelp-render 的逻辑像素一致。
    fn rect_in_content(view: &NSView, content: &NSView) -> NSRect {
        let r = view.convertRect_toView(view.bounds(), Some(content));
        let h = content.bounds().size.height;
        let y = if content.isFlipped() {
            r.origin.y
        } else {
            h - r.origin.y - r.size.height
        };
        NSRect::new(NSPoint::new(r.origin.x, y), r.size)
    }

    fn fmt(r: NSRect) -> String {
        format!(
            "x={:.1} y={:.1} w={:.1} h={:.1}",
            r.origin.x, r.origin.y, r.size.width, r.size.height
        )
    }

    /// 窗口坐标（左下角原点）里某一点落在哪个视图上；`top` 是距窗口顶边的距离。
    fn hit(window: &NSWindow, x: f64, top: f64) -> String {
        let Some(frame_view) = window.contentView().and_then(|v| theme_frame(&v)) else {
            return "no theme frame".into();
        };
        let h = window.frame().size.height;
        let p = NSPoint::new(x, h - top);
        match frame_view.hitTest(p) {
            Some(v) => {
                let class = v.class().name().to_string_lossy().into_owned();
                let is_content = window.contentView().is_some_and(|c| std::ptr::eq(&*c, &*v));
                if is_content {
                    format!("{class} (content view)")
                } else {
                    class
                }
            }
            None => "nil".into(),
        }
    }

    fn report(t: Titlebar, window: &NSWindow) {
        let content = window.contentView().expect("content view");
        let frame = window.frame();
        let layout = window.contentLayoutRect();
        // contentLayoutRect 是不被标题栏和工具栏挡住的部分（窗口坐标，左下角原点）。
        let titlebar_h = frame.size.height - (layout.origin.y + layout.size.height);
        println!("== {}", name(t));
        println!(
            "window {} | content view {} | layout rect {} | titlebar height {:.1}",
            fmt(frame),
            fmt(content.frame()),
            fmt(layout),
            titlebar_h
        );
        let mut buttons = Vec::new();
        // 关闭按钮中心距窗口顶边的距离。不能用 content 里的坐标：标准标题栏时 content 在
        // 标题栏下面，按钮的 y 是负的，还要加上标题栏高度。
        let mut close_top = None;
        for (label, b) in [
            ("close", NSWindowButton::CloseButton),
            ("mini", NSWindowButton::MiniaturizeButton),
            ("zoom", NSWindowButton::ZoomButton),
        ] {
            if let Some(button) = window.standardWindowButton(b) {
                let r = rect_in_content(&button, &content);
                println!("  {label:5} {}", fmt(r));
                buttons.push(r);
                if close_top.is_none() {
                    let w = button.convertRect_toView(button.bounds(), None);
                    close_top = Some((
                        w.origin.x + w.size.width / 2.0,
                        frame.size.height - (w.origin.y + w.size.height / 2.0),
                    ));
                }
            }
        }
        if let (Some(first), Some(last)) = (buttons.first(), buttons.last()) {
            let right = last.origin.x + last.size.width;
            let mid = first.origin.y + first.size.height / 2.0;
            println!("  buttons span x 0..{right:.1}, vertical center y={mid:.1}");
        }
        for (label, x, top) in [
            ("titlebar empty (x=400, 10 from top)", 400.0, 10.0),
            ("titlebar empty (x=400, 26 from top)", 400.0, 26.0),
            ("close button center", 0.0, -1.0),
            ("content (x=400, 200 from top)", 400.0, 200.0),
        ] {
            let (x, top) = if top < 0.0 {
                close_top.unwrap_or((0.0, 0.0))
            } else {
                (x, top)
            };
            println!("  hit {label}: {}", hit(window, x, top));
        }
    }

    /// `--show` 用的一组颜色：窗口背景模拟 tab 栏，外观决定红绿灯的明暗。
    struct Look {
        label: &'static str,
        /// 和 `kelp_render::theme` 里 `tab_bar_bg` 相同
        bg: (u8, u8, u8),
        appearance: &'static NSString,
    }

    pub fn main() {
        let mtm = MainThreadMarker::new().expect("must run on the main thread");
        let app = NSApplication::sharedApplication(mtm);
        // 先禁止激活：不出 Dock 图标，也不会被激活（设计文档 §7 的约束）。--show 再改回来。
        app.setActivationPolicy(NSApplicationActivationPolicy::Prohibited);
        let args: Vec<String> = std::env::args().collect();
        let show = args.iter().any(|a| a == "--show");
        let seconds: f64 = args
            .iter()
            .position(|a| a == "--seconds")
            .and_then(|i| args.get(i + 1))
            .and_then(|s| s.parse().ok())
            .unwrap_or(30.0);

        let configs = [
            Titlebar::Standard,
            Titlebar::Transparent,
            Titlebar::Toolbar(NSWindowToolbarStyle::UnifiedCompact),
            Titlebar::Toolbar(NSWindowToolbarStyle::Unified),
            Titlebar::Toolbar(NSWindowToolbarStyle::Expanded),
        ];
        let size = NSSize::new(1000.0, 640.0);
        println!("# before display");
        for t in configs {
            let w = make(mtm, t, size);
            report(t, &w);
            assert!(!w.isVisible(), "probe window must stay hidden");
            w.close();
        }
        if show {
            show_windows(mtm, &app, seconds);
        }
    }

    /// 只给人手动看：弹出真实窗口，会抢焦点。不要放进自动测试（AGENTS.md「协作」）。
    /// 现状、方案 A、方案 B 各一个，浅色一列、深色一列。
    fn show_windows(mtm: MainThreadMarker, app: &NSApplication, seconds: f64) {
        app.setActivationPolicy(NSApplicationActivationPolicy::Regular);
        let looks = [
            Look {
                label: "light",
                bg: (236, 236, 240),
                appearance: unsafe { NSAppearanceNameAqua },
            },
            Look {
                label: "dark",
                bg: (28, 28, 32),
                appearance: unsafe { NSAppearanceNameDarkAqua },
            },
        ];
        let configs = [
            Titlebar::Standard,
            Titlebar::Transparent,
            Titlebar::Toolbar(NSWindowToolbarStyle::UnifiedCompact),
        ];
        let size = NSSize::new(560.0, 200.0);
        let screen = NSScreen::mainScreen(mtm).map_or(
            NSRect::new(NSPoint::new(0.0, 0.0), NSSize::new(1440.0, 900.0)),
            |s| s.visibleFrame(),
        );
        let top = screen.origin.y + screen.size.height - 20.0;
        let mut windows = Vec::new();
        for (col, look) in looks.iter().enumerate() {
            let (r, g, b) = look.bg;
            let bg = NSColor::colorWithSRGBRed_green_blue_alpha(
                r as f64 / 255.0,
                g as f64 / 255.0,
                b as f64 / 255.0,
                1.0,
            );
            let appearance = NSAppearance::appearanceNamed(look.appearance);
            for (row, &t) in configs.iter().enumerate() {
                let w = make(mtm, t, size);
                w.setTitle(&NSString::from_str(&format!(
                    "{} · {}",
                    look.label,
                    name(t)
                )));
                w.setBackgroundColor(Some(&bg));
                w.setAppearance(appearance.as_deref());
                w.setFrameTopLeftPoint(NSPoint::new(
                    screen.origin.x + 20.0 + col as f64 * (size.width + 40.0),
                    top - row as f64 * (size.height + 80.0),
                ));
                w.makeKeyAndOrderFront(None);
                windows.push((t, w));
            }
        }
        // `activate` 是协作式的：别的 app 正在用时不抢焦点（macOS 14 起，和 dialog.rs 一样）。
        app.activate();
        NSRunLoop::currentRunLoop().runUntilDate(&NSDate::dateWithTimeIntervalSinceNow(seconds));
        println!("# after display");
        for (t, w) in &windows {
            report(*t, w);
            w.close();
        }
    }
}
