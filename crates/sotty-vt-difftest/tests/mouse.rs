//! 鼠标上报矩阵：sotty-vt 的 `encode_mouse` 对照 libghostty 的鼠标编码器。

#![cfg(feature = "ghostty")]

use std::time::Instant;

use sotty_core::{Modifiers, MouseButton, MouseEvent, MouseEventKind, TerminalCore, ViewPoint};
use sotty_vt_difftest::ghostty::*;
use sotty_vt_difftest::sotty::Sotty;

#[test]
fn mouse_matrix_matches_ghostty() {
    let trackings = [
        ("x10", "\x1b[?9h", GHOSTTY_MOUSE_TRACKING_X10),
        ("normal", "\x1b[?1000h", GHOSTTY_MOUSE_TRACKING_NORMAL),
        ("button", "\x1b[?1002h", GHOSTTY_MOUSE_TRACKING_BUTTON),
        ("any", "\x1b[?1003h", GHOSTTY_MOUSE_TRACKING_ANY),
    ];
    let formats = [
        ("x10", "", GHOSTTY_MOUSE_FORMAT_X10),
        ("utf8", "\x1b[?1005h", GHOSTTY_MOUSE_FORMAT_UTF8),
        ("sgr", "\x1b[?1006h", GHOSTTY_MOUSE_FORMAT_SGR),
        ("urxvt", "\x1b[?1015h", GHOSTTY_MOUSE_FORMAT_URXVT),
        ("pixels", "\x1b[?1016h", GHOSTTY_MOUSE_FORMAT_SGR_PIXELS),
    ];
    use MouseButton::*;
    use MouseEventKind::*;
    let kinds = [
        Press(Left),
        Press(Middle),
        Press(Right),
        Release(Left),
        Release(Right),
        Press(Back),
        Press(Forward),
        Move { button: None },
        Move { button: Some(Left) },
        Wheel { x: 0, y: 1 },
        Wheel { x: 0, y: -2 },
        Wheel { x: 1, y: 0 },
        Wheel { x: -1, y: 0 },
    ];
    let mods = [
        Modifiers::empty(),
        Modifiers::SHIFT,
        Modifiers::ALT,
        Modifiers::CTRL,
        Modifiers::CTRL | Modifiers::SHIFT | Modifiers::ALT,
    ];
    // 普通位置、超过 X10 上限（223）的位置。
    let points = [(3u16, 7u16), (0, 0), (40, 250)];
    let (cols, rows) = (300u16, 50u16);
    let mut mismatches = Vec::new();
    let mut total = 0;
    for (tname, tseq, tracking) in trackings {
        for (fname, fseq, format) in formats {
            let mut k = Sotty::new(cols, rows, 1 << 20);
            k.terminal()
                .advance(format!("{tseq}{fseq}").as_bytes(), Instant::now());
            for kind in kinds {
                for m in mods {
                    for (row, col) in points {
                        let pixel = (col as u32 * CELL_PX.0 + 3, row as u32 * CELL_PX.1 + 5);
                        let ev = MouseEvent {
                            kind,
                            point: ViewPoint { row, col },
                            pixel,
                            mods: m,
                        };
                        let any_pressed = matches!(kind, Move { button: Some(_) } | Release(_));
                        let opts = MouseOptions {
                            tracking,
                            format,
                            any_button_pressed: any_pressed,
                            screen: (cols as u32 * CELL_PX.0, rows as u32 * CELL_PX.1),
                        };
                        let expected = encode_mouse(&ev, opts);
                        let mut got = Vec::new();
                        k.terminal().encode_mouse(&ev, &mut got);
                        total += 1;
                        if got != expected {
                            mismatches.push(format!(
                                "{tname:<6} {fname:<6} {kind:?} {m:?} ({row},{col}) sotty {:?} ghostty {:?}",
                                String::from_utf8_lossy(&got),
                                String::from_utf8_lossy(&expected)
                            ));
                        }
                    }
                }
            }
        }
    }
    println!("{} / {total} 个组合不一致", mismatches.len());
    for m in mismatches.iter().take(120) {
        println!("{m}");
    }
    assert!(mismatches.is_empty());
}
