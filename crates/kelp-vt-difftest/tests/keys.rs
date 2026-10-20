//! 按键编码矩阵：kelp-vt 的 `encode_key` 对照 libghostty 的键盘编码器。
//! 键 × 修饰键 × 按下/重复/松开 × 模式（传统、DECCKM、DECKPAM、kitty 各种 flags、modifyOtherKeys 2）。

#![cfg(feature = "ghostty")]

use std::time::Instant;

use kelp_core::{Key, KeyEvent, KeyLocation, KeyState, Modifiers, NamedKey, TerminalCore};
use kelp_vt_difftest::ghostty::{KeyOptions, encode_key};
use kelp_vt_difftest::kelp::Kelp;

struct Mode {
    name: &'static str,
    setup: &'static str,
    opts: KeyOptions,
}

fn modes() -> Vec<Mode> {
    let k = |f: u8| KeyOptions {
        kitty_flags: f,
        ..Default::default()
    };
    vec![
        Mode {
            name: "legacy",
            setup: "",
            opts: KeyOptions::default(),
        },
        Mode {
            name: "decckm",
            setup: "\x1b[?1h",
            opts: KeyOptions {
                cursor_app: true,
                ..Default::default()
            },
        },
        Mode {
            name: "deckpam",
            setup: "\x1b=",
            opts: KeyOptions {
                keypad_app: true,
                ..Default::default()
            },
        },
        Mode {
            name: "mok2",
            setup: "\x1b[>4;2m",
            opts: KeyOptions {
                modify_other_keys_2: true,
                ..Default::default()
            },
        },
        Mode {
            name: "kitty1",
            setup: "\x1b[>1u",
            opts: k(1),
        },
        Mode {
            name: "kitty3",
            setup: "\x1b[>3u",
            opts: k(3),
        },
        Mode {
            name: "kitty5",
            setup: "\x1b[>5u",
            opts: k(5),
        },
        Mode {
            name: "kitty7",
            setup: "\x1b[>7u",
            opts: k(7),
        },
        Mode {
            name: "kitty15",
            setup: "\x1b[>15u",
            opts: k(15),
        },
        Mode {
            name: "kitty31",
            setup: "\x1b[>31u",
            opts: k(31),
        },
    ]
}

/// (名字, 不按 Shift 时的键, 按 Shift 时的键, 小键盘)
fn keys() -> Vec<(&'static str, Key, Key, KeyLocation)> {
    use NamedKey::*;
    let c =
        |a: char, b: char, n: &'static str| (n, Key::Char(a), Key::Char(b), KeyLocation::Standard);
    let n = |k: NamedKey, name: &'static str| {
        (name, Key::Named(k), Key::Named(k), KeyLocation::Standard)
    };
    vec![
        c('a', 'A', "a"),
        c('z', 'Z', "z"),
        c('1', '!', "1"),
        c(' ', ' ', "space"),
        c('[', '{', "["),
        c('/', '?', "/"),
        c(';', ':', ";"),
        n(Enter, "enter"),
        n(Tab, "tab"),
        n(Backspace, "backspace"),
        n(Escape, "escape"),
        n(ArrowUp, "up"),
        n(ArrowLeft, "left"),
        n(Home, "home"),
        n(End, "end"),
        n(PageUp, "pageup"),
        n(Insert, "insert"),
        n(Delete, "delete"),
        n(F(1), "f1"),
        n(F(3), "f3"),
        n(F(5), "f5"),
        n(F(12), "f12"),
        ("kp5", Key::Char('5'), Key::Char('5'), KeyLocation::Numpad),
        (
            "kpenter",
            Key::Named(Enter),
            Key::Named(Enter),
            KeyLocation::Numpad,
        ),
        (
            "shiftkey",
            Key::Named(Shift),
            Key::Named(Shift),
            KeyLocation::Left,
        ),
    ]
}

fn mod_sets() -> Vec<(&'static str, Modifiers)> {
    use Modifiers as M;
    vec![
        ("", M::empty()),
        ("S", M::SHIFT),
        ("C", M::CTRL),
        ("A", M::ALT),
        ("W", M::SUPER),
        ("CS", M::CTRL | M::SHIFT),
        ("CA", M::CTRL | M::ALT),
        ("AS", M::ALT | M::SHIFT),
    ]
}

fn event(key: &(&str, Key, Key, KeyLocation), mods: Modifiers, state: KeyState) -> KeyEvent {
    let (_, plain, shifted, location) = key;
    let logical = if mods.contains(Modifiers::SHIFT) {
        *shifted
    } else {
        *plain
    };
    let base = match plain {
        Key::Char(c) => Some(*c),
        _ => None,
    };
    // 文本按 Ghostty macOS 版的做法给：去掉 Ctrl / Option 的影响之后的字符（Ctrl+A 给 "a"，
    // Shift 照常生效）。Super 组合键不产生文本。
    let text = match logical {
        Key::Char(c) if !mods.contains(Modifiers::SUPER) => Some(c.to_string()),
        _ => None,
    };
    KeyEvent {
        logical,
        unmodified: *plain,
        base_layout: base,
        location: *location,
        state,
        mods,
        text,
    }
}

#[test]
fn key_matrix_matches_ghostty() {
    let mut mismatches = Vec::new();
    let mut total = 0;
    for mode in modes() {
        let mut k = Kelp::new(20, 5, 1 << 20);
        k.terminal().advance(mode.setup.as_bytes(), Instant::now());
        for key in keys() {
            for (mname, mods) in mod_sets() {
                for state in [KeyState::Press, KeyState::Repeat, KeyState::Release] {
                    let ev = event(&key, mods, state);
                    let Some(expected) = encode_key(&ev, mode.opts) else {
                        continue;
                    };
                    let mut got = Vec::new();
                    k.terminal().encode_key(&ev, &mut got);
                    total += 1;
                    if got != expected {
                        mismatches.push(format!(
                            "{:<8} {:<10} {:<3} {:<7} kelp {:<22} ghostty {:?}",
                            mode.name,
                            key.0,
                            mname,
                            format!("{state:?}"),
                            format!("{:?}", String::from_utf8_lossy(&got)),
                            String::from_utf8_lossy(&expected)
                        ));
                    }
                }
            }
        }
    }
    // 有意和 libghostty 不同的组合，理由见 divergences.toml（legacy-ctrl-xterm、mok2-shift-punct）。
    let allowed = |m: &str| {
        let f: Vec<&str> = m.split_whitespace().collect();
        let legacy = matches!(f[0], "legacy" | "decckm" | "deckpam");
        (legacy && matches!((f[1], f[2]), ("a" | "z", "CS") | ("[", "C" | "CS" | "CA")))
            || (f[0] == "mok2" && matches!((f[1], f[2]), ("space" | "[", "S")))
    };
    let (allowed_list, mismatches): (Vec<_>, Vec<_>) =
        mismatches.into_iter().partition(|m| allowed(m));
    println!(
        "{} / {total} 个组合不一致（另有 {} 个是差异清单里的有意差异）",
        mismatches.len(),
        allowed_list.len()
    );
    for m in mismatches
        .iter()
        .filter(|m| std::env::var("KEYS_FILTER").map_or(true, |f| m.starts_with(&f)))
        .take(400)
    {
        println!("{m}");
    }
    assert!(mismatches.is_empty());
}
