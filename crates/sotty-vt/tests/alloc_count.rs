//! 分配次数：PTY 线程持续收输出时内核每 MB 分配几次。只数喂数据的那个线程（线程局部开关），
//! 别的测试线程不干扰。

use std::alloc::{GlobalAlloc, Layout, System};
use std::cell::Cell;
use std::time::{Duration, Instant};

use sotty_core::{
    GridSize, Identity, Key, KeyEvent, KeyLocation, KeyState, Modifiers, MouseButton, MouseEvent,
    MouseEventKind, NamedKey, Palette, TermConfig, TerminalCore, ViewPoint,
};
use sotty_vt::Terminal;

struct Counting;

thread_local! {
    static COUNTING: Cell<bool> = const { Cell::new(false) };
    static ALLOCS: Cell<u64> = const { Cell::new(0) };
}

fn bump() {
    // try_with：线程退出时 TLS 已经销毁，分配器仍可能被调用。
    let _ = COUNTING.try_with(|on| {
        if on.get() {
            let _ = ALLOCS.try_with(|n| n.set(n.get() + 1));
        }
    });
}

// SAFETY: 只在 System 的分配前后记数，不改分配本身。
unsafe impl GlobalAlloc for Counting {
    unsafe fn alloc(&self, layout: Layout) -> *mut u8 {
        bump();
        // SAFETY: 原样转给 System。
        unsafe { System.alloc(layout) }
    }

    unsafe fn alloc_zeroed(&self, layout: Layout) -> *mut u8 {
        bump();
        // SAFETY: 原样转给 System。
        unsafe { System.alloc_zeroed(layout) }
    }

    unsafe fn dealloc(&self, ptr: *mut u8, layout: Layout) {
        // SAFETY: 原样转给 System。
        unsafe { System.dealloc(ptr, layout) }
    }

    unsafe fn realloc(&self, ptr: *mut u8, layout: Layout, new_size: usize) -> *mut u8 {
        bump();
        // SAFETY: 原样转给 System。
        unsafe { System.realloc(ptr, layout, new_size) }
    }
}

#[global_allocator]
static ALLOC: Counting = Counting;

/// 数 `f` 期间本线程的分配次数（alloc、alloc_zeroed、realloc）。
fn count(f: impl FnOnce()) -> u64 {
    ALLOCS.with(|n| n.set(0));
    COUNTING.with(|on| on.set(true));
    f();
    COUNTING.with(|on| on.set(false));
    ALLOCS.with(|n| n.get())
}

fn terminal(cols: u16, rows: u16, scrollback_bytes: usize) -> Terminal {
    Terminal::new(TermConfig {
        size: GridSize {
            cols,
            rows,
            cell_width_px: 8,
            cell_height_px: 16,
        },
        scrollback_bytes,
        palette: Palette::xterm(),
        identity: Identity {
            name: "Sotty".into(),
            version: "0.1.0".into(),
        },
        clipboard: Default::default(),
        sync_timeout: Duration::from_secs(3600),
    })
}

/// 喂的输出，每行 80 格（PTY 把 \n 换成 \r\n）。
#[derive(Clone, Copy, Debug)]
enum Load {
    /// `yes` 那样的纯文本。
    Plain,
    /// 每行换一种前景色（8 种）。
    Colored,
    /// 每格一种样式，`n` 种轮着用（前景 256 种 × 背景 16 种）。
    Styles(usize),
    /// 每 4 格一个带组合字符的 é。
    Marks,
}

/// 1 MB 左右的一块输出。块在颜色、样式正好轮完一遍的行结束，一块接一块喂时轮换接得上：从头再轮的话，
/// 跨块那几行的样式种数比别处少（小页 80 列一页 4480 格，4096 种样式时跨块那页只有 2640 种），这页的
/// 样式表按项数缩小，复用时写满一页又要长回去。
fn block(load: Load) -> Vec<u8> {
    let mut block = Vec::with_capacity(1 << 21);
    let mut i = 0;
    let turned = |i: usize| match load {
        Load::Colored => i.is_multiple_of(8),
        Load::Styles(n) => (i * 80).is_multiple_of(n),
        Load::Plain | Load::Marks => true,
    };
    while block.len() < 1 << 20 || !turned(i) {
        match load {
            Load::Plain => block.extend_from_slice(&[b'y'; 78]),
            Load::Colored => {
                block.extend_from_slice(format!("\x1b[3{}m", i % 8).as_bytes());
                block.extend_from_slice(&[b'y'; 73]);
            }
            Load::Styles(n) => {
                for x in 0..80 {
                    let k = (i * 80 + x) % n;
                    block.extend_from_slice(
                        format!("\x1b[38;5;{};48;5;{}my", k % 256, k / 256 % 16).as_bytes(),
                    );
                }
                block.extend_from_slice(b"\x1b[m");
            }
            Load::Marks => {
                for _ in 0..20 {
                    block.extend_from_slice("e\u{301}yyy".as_bytes());
                }
            }
        }
        block.extend_from_slice(b"\r\n");
        i += 1;
    }
    block
}

/// 按 PTY 线程每次持锁的 64 KiB 一块喂，每块之后像宿主那样取走事件。每块约 1 MB，返回每块的分配次数、
/// 喂完时的 scrollback 行数和用时。
fn per_mb(t: &mut Terminal, mb: usize, load: Load) -> Vec<(u64, usize, Duration)> {
    let block = block(load);
    let mut events = Vec::with_capacity(16);
    (0..mb)
        .map(|_| {
            let start = Instant::now();
            let n = count(|| {
                for chunk in block.chunks(u16::MAX as usize) {
                    t.advance(chunk, Instant::now());
                    t.drain_events(&mut events);
                    events.clear();
                }
            });
            let took = start.elapsed() * (1 << 20) / block.len() as u32;
            (n, t.history(), took)
        })
        .collect()
}

const SIZES: [(u16, u16); 4] = [(80, 24), (120, 40), (200, 50), (400, 120)];
const LOADS: [Load; 5] = [
    Load::Plain,
    Load::Colored,
    Load::Styles(64),
    Load::Styles(4096),
    Load::Marks,
];

#[test]
#[ignore = "量数用：cargo test --release -p sotty-vt --test alloc_count -- --ignored --nocapture"]
fn report_scrollback_allocs() {
    for load in LOADS {
        for (cols, rows) in SIZES {
            let mut t = terminal(cols, rows, 10 << 20);
            let r = per_mb(&mut t, 40, load);
            let line: Vec<String> = r.iter().map(|(n, _, _)| n.to_string()).collect();
            let h: Vec<String> = r
                .iter()
                .step_by(10)
                .map(|(_, h, _)| h.to_string())
                .collect();
            // 后一半 scrollback 已经满了，按它算吞吐。
            let full = &r[20..];
            let secs: f64 = full.iter().map(|(_, _, d)| d.as_secs_f64()).sum();
            println!(
                "{load:?} {cols}x{rows}：满了以后 {:.0} MB/s；每 MB 分配 {}；scrollback 行数（每 10 MB）{}",
                full.len() as f64 / secs,
                line.join(" "),
                h.join(" ")
            );
        }
    }
}

/// scrollback 满了以后换页不分配：修剪下来的页留着行数组、样式 id 查数组重用。原来每换一页分配 10 次
/// （行数组从空长回去 9 次，查数组 1 次），80×24 每 MB 180 次，400×120 每 MB 816 次。样式表和旁表的
/// 容量也留着（页进 scrollback 时按整页留，见 `storage::Room`），样式表压缩时原地挪。
#[test]
fn full_scrollback_does_not_allocate() {
    // 全压模式（开 invariants、设 SOTTY_VT_COMPRESS_ALL）每次 advance 以后都把历史页压掉，压缩本来就要
    // 分配编码缓冲，修剪掉的压着的页也不回 pool，"满了以后不分配"在这个模式下不成立。
    if cfg!(feature = "invariants") && std::env::var_os("SOTTY_VT_COMPRESS_ALL").is_some() {
        eprintln!("全压模式下跳过");
        return;
    }
    for load in LOADS {
        // 250×110 换页时旧页留下 131 行当历史，最后一页写满是它的 1.8 倍；400×120 换页时拷历史行。
        for (cols, rows) in [(80, 24), (250, 110), (400, 120)] {
            // 1 MiB 的上限：纯文本喂 2 MB 就满了，每格换样式的输出一行的字节多，要喂 5 MB，pool 里也有页。
            let mut t = terminal(cols, rows, 1 << 20);
            per_mb(&mut t, 5, load);
            let n = per_mb(&mut t, 1, load)[0].0;
            assert_eq!(n, 0, "{cols}x{rows}，{load:?}：满了以后每 MB 分配 {n} 次");
        }
    }
}

fn key(logical: Key, mods: Modifiers, location: KeyLocation, text: Option<&str>) -> KeyEvent {
    KeyEvent {
        logical,
        unmodified: logical,
        base_layout: match logical {
            Key::Char(c) => Some(c),
            _ => None,
        },
        location,
        state: KeyState::Press,
        mods,
        text: text.map(str::to_owned),
    }
}

/// 按键编码只往调用方给的缓冲里写，不另外分配：传统编码的 tilde 键、带修饰键的方向键、
/// modifyOtherKeys 和 kitty CSI u 原来都先 `format!` 成字符串再拷进去。
#[test]
fn key_encoding_does_not_allocate() {
    use KeyLocation::{Numpad, Standard};
    use NamedKey::*;
    let (none, shift, ctrl) = (Modifiers::empty(), Modifiers::SHIFT, Modifiers::CTRL);
    let named = |k, m| key(Key::Named(k), m, Standard, None);
    // （模式，按键）：模式是先喂给终端的序列。
    let cases = [
        ("", named(ArrowUp, ctrl)),
        ("", named(PageUp, none)),
        ("", named(Delete, shift)),
        ("", named(F(5), none)),
        ("", named(Enter, shift)),
        ("", key(Key::Char(';'), ctrl, Standard, Some(";"))),
        ("", key(Key::Char('5'), none, Numpad, Some("5"))),
        ("\x1b=", key(Key::Char('5'), shift, Numpad, Some("5"))),
        ("\x1b[>4;2m", key(Key::Char('a'), ctrl, Standard, Some("a"))),
        ("\x1b[>1u", key(Key::Char('a'), ctrl, Standard, Some("a"))),
        ("\x1b[>1u", named(F(5), shift)),
        ("\x1b[>31u", key(Key::Char('a'), none, Standard, Some("a"))),
        ("\x1b[>31u", named(ArrowUp, shift)),
    ];
    let mut out = Vec::with_capacity(64);
    let mut bad = Vec::new();
    for (mode, ev) in &cases {
        let mut t = terminal(80, 24, 0);
        t.advance(mode.as_bytes(), Instant::now());
        out.clear();
        let n = count(|| {
            t.encode_key(ev, &mut out);
        });
        assert!(!out.is_empty(), "{mode:?} {ev:?} 没有编码");
        if n != 0 {
            bad.push(format!("{mode:?} {:?} {:?}：{n} 次", ev.logical, ev.mods));
        }
    }
    assert!(bad.is_empty(), "编码时分配了：\n{}", bad.join("\n"));
}

/// 鼠标上报只往调用方给的缓冲里写，不另外分配。指针移动时每个事件都要编码一次（1003 下没按键
/// 也报），原来每次先建一个事件列表、SGR 和 URXVT 还先 `format!` 成字符串。
#[test]
fn mouse_encoding_does_not_allocate() {
    use MouseEventKind::*;
    let ev = |kind, mods| MouseEvent {
        kind,
        point: ViewPoint { row: 5, col: 7 },
        pixel: (63, 90),
        mods,
    };
    let (none, ctrl) = (Modifiers::empty(), Modifiers::CTRL);
    let left = MouseButton::Left;
    // （模式，事件）：模式是先喂给终端的序列。
    let cases = [
        ("\x1b[?1003h\x1b[?1006h", ev(Move { button: None }, none)),
        (
            "\x1b[?1002h\x1b[?1006h",
            ev(Move { button: Some(left) }, ctrl),
        ),
        ("\x1b[?1000h\x1b[?1006h", ev(Press(left), none)),
        ("\x1b[?1000h\x1b[?1006h", ev(Release(left), none)),
        ("\x1b[?1000h\x1b[?1006h", ev(Wheel { x: 0, y: 3 }, none)),
        ("\x1b[?1003h\x1b[?1016h", ev(Move { button: None }, none)),
        ("\x1b[?1003h\x1b[?1015h", ev(Move { button: None }, none)),
        ("\x1b[?1003h\x1b[?1005h", ev(Move { button: None }, none)),
        ("\x1b[?1003h", ev(Move { button: None }, none)),
        ("\x1b[?9h", ev(Press(left), none)),
        ("\x1b[?1000h\x1b[?1006h", ev(Wheel { x: -2, y: 0 }, none)),
        // X10 跟踪不报松开：在编码之前返回，也不分配。
        ("\x1b[?9h", ev(Release(left), none)),
    ];
    let mut out = Vec::with_capacity(64);
    let mut bad = Vec::new();
    for (mode, ev) in &cases {
        let mut t = terminal(80, 24, 0);
        t.advance(mode.as_bytes(), Instant::now());
        out.clear();
        let n = count(|| {
            t.encode_mouse(ev, &mut out);
        });
        let x10_release = *mode == "\x1b[?9h" && matches!(ev.kind, Release(_));
        assert_eq!(out.is_empty(), x10_release, "{mode:?} {ev:?}：{out:?}");
        if n != 0 {
            bad.push(format!("{mode:?} {:?} {:?}：{n} 次", ev.kind, ev.mods));
        }
    }
    assert!(bad.is_empty(), "编码时分配了：\n{}", bad.join("\n"));
}
