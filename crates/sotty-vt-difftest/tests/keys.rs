//! 按键编码矩阵：sotty-vt 的 `encode_key` 对照 libghostty 的键盘编码器。
//! 键（含非 US 布局）× 修饰键 × 按下/重复/松开（有无文字）× 模式（传统、DECCKM、DECKPAM、kitty 各种 flags、modifyOtherKeys 2）。

#![cfg(feature = "ghostty")]

use std::time::Instant;

use sotty_core::{Key, KeyEvent, KeyLocation, KeyState, Modifiers, NamedKey, TerminalCore};
use sotty_vt_difftest::ghostty::{KeyOptions, encode_key};
use sotty_vt_difftest::sotty::Sotty;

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
        // DECNKM（?66）和 DECKPAM 是同一个状态：sotty 照终端状态编码，libghostty 照 opts。
        Mode {
            name: "decnkm",
            setup: "\x1b[?66h",
            opts: KeyOptions {
                keypad_app: true,
                ..Default::default()
            },
        },
        // DECSTR 复位小键盘应用模式。
        Mode {
            name: "decstr",
            setup: "\x1b=\x1b[!p",
            opts: KeyOptions::default(),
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

/// 一个物理键。`base` 是 US 布局下的字符（kitty 的 base layout key）；`text` 不为空时代替
/// 按 `logical` 生成的文本（不按 Shift、按 Shift 各一份）。
struct TestKey {
    name: &'static str,
    plain: Key,
    shifted: Key,
    location: KeyLocation,
    base: Option<char>,
    text: Option<(&'static str, &'static str)>,
}

fn keys() -> Vec<TestKey> {
    use NamedKey::*;
    let k = |name, plain, shifted, location, base| TestKey {
        name,
        plain,
        shifted,
        location,
        base,
        text: None,
    };
    let c = |a: char, b: char, n| {
        k(
            n,
            Key::Char(a),
            Key::Char(b),
            KeyLocation::Standard,
            Some(a),
        )
    };
    // 非 US 布局：字符和物理键在 US 布局下的字符不同。
    let intl = |a: char, b: char, us: char, n| {
        k(
            n,
            Key::Char(a),
            Key::Char(b),
            KeyLocation::Standard,
            Some(us),
        )
    };
    let n = |key: NamedKey, name| {
        k(
            name,
            Key::Named(key),
            Key::Named(key),
            KeyLocation::Standard,
            None,
        )
    };
    vec![
        c('a', 'A', "a"),
        c('z', 'Z', "z"),
        c('i', 'I', "i"),
        c('m', 'M', "m"),
        c('1', '!', "1"),
        c(' ', ' ', "space"),
        c('[', '{', "["),
        c('/', '?', "/"),
        c(';', ':', ";"),
        // 俄语 ф/Ф 在 US 的 A 键上；希腊语 α/Α 同理。
        intl('ф', 'Ф', 'a', "ru-a"),
        intl('α', 'Α', 'a', "el-a"),
        // 德语 ü/Ü 在 US 的 [ 键上；ß 在 - 键上，Shift 出 ASCII 的 ?。
        intl('ü', 'Ü', '[', "de-["),
        intl('ß', '?', '-', "de--"),
        // 俄语 ъ 在 US 的 ] 键上；法语 AZERTY 的 2 键不按 Shift 出 é。
        intl('ъ', 'Ъ', ']', "ru-]"),
        intl('é', '2', '2', "fr-2"),
        // Dvorak 的 j 在 US 的 C 键上：产生的是 ASCII，Ctrl+J 不能按物理键变成 ^C。
        intl('j', 'J', 'c', "dv-c"),
        // 德语布局（QWERTZ，z 在 US 的 Y 键上）：死键 ^ 之后按 z，macOS 一次给出两个字符的文本。
        TestKey {
            text: Some(("^z", "^Z")),
            ..intl('z', 'Z', 'y', "de-dead-z")
        },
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
        k(
            "kp5",
            Key::Char('5'),
            Key::Char('5'),
            KeyLocation::Numpad,
            Some('5'),
        ),
        k(
            "kpenter",
            Key::Named(Enter),
            Key::Named(Enter),
            KeyLocation::Numpad,
            None,
        ),
        k(
            "shiftkey",
            Key::Named(Shift),
            Key::Named(Shift),
            KeyLocation::Left,
            None,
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
        ("CW", M::CTRL | M::SUPER),
    ]
}

fn event(key: &TestKey, mods: Modifiers, state: KeyState) -> KeyEvent {
    let shift = mods.contains(Modifiers::SHIFT);
    let logical = if shift { key.shifted } else { key.plain };
    // 文本按 Ghostty macOS 版的做法给：去掉 Ctrl / Option 的影响之后的字符（Ctrl+A 给 "a"，
    // Shift 照常生效）。Super 组合键不产生文本。
    let text = match (logical, key.text) {
        (_, _) if mods.contains(Modifiers::SUPER) => None,
        (_, Some((plain, shifted))) => Some(if shift { shifted } else { plain }.to_string()),
        (Key::Char(c), None) => Some(c.to_string()),
        _ => None,
    };
    KeyEvent {
        logical,
        unmodified: key.plain,
        base_layout: key.base,
        location: key.location,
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
        let mut k = Sotty::new(20, 5, 1 << 20);
        k.terminal().advance(mode.setup.as_bytes(), Instant::now());
        for key in keys() {
            // 文本不止一个字符的键只比 kitty 模式；传统模式下的不同见差异清单 legacy-multi-char-text。
            if key.text.is_some() && mode.opts.kitty_flags == 0 {
                continue;
            }
            for (mname, mods) in mod_sets() {
                // 松开分两轮：带文字（和按下一样），不带文字。真实宿主是后一种：winit 在 macOS 上松开
                // 时 text 总是 None（platform_impl/macos/event.rs），Ghostty app 松开时也不传文字。
                for (state, label) in [
                    (KeyState::Press, "Press"),
                    (KeyState::Repeat, "Repeat"),
                    (KeyState::Release, "Release"),
                    (KeyState::Release, "Release-"),
                ] {
                    let mut ev = event(&key, mods, state);
                    if label == "Release-" {
                        ev.text = None;
                    }
                    let Some(expected) = encode_key(&ev, mode.opts) else {
                        continue;
                    };
                    let mut got = Vec::new();
                    k.terminal().encode_key(&ev, &mut got);
                    total += 1;
                    if got != expected {
                        mismatches.push(format!(
                            "{:<8} {:<10} {:<3} {:<7} sotty {:<22} ghostty {:?}",
                            mode.name,
                            key.name,
                            mname,
                            label,
                            format!("{:?}", String::from_utf8_lossy(&got)),
                            String::from_utf8_lossy(&expected)
                        ));
                    }
                }
            }
        }
    }
    // 有意和 libghostty 不同的组合，理由见 divergences.toml（legacy-ctrl-xterm、mok2-shift-punct、
    // legacy-alt-shift-nonascii、legacy-ctrl-layout-nonletter、legacy-ctrl-super）。
    let allowed = |m: &str| {
        let f: Vec<&str> = m.split_whitespace().collect();
        let legacy = matches!(f[0], "legacy" | "decckm" | "deckpam" | "decnkm" | "decstr");
        (legacy
            && matches!(
                (f[1], f[2]),
                ("a" | "z" | "dv-c", "CS")
                    | ("[" | "i" | "m", "C" | "CS" | "CA")
                    | ("ru-a" | "el-a" | "de-[" | "ru-]", "AS")
                    | ("ru-]" | "fr-2", "C" | "CS" | "CA")
            ))
            || (f[0] == "mok2" && matches!((f[1], f[2]), ("space" | "[", "S")))
            // Ctrl+Super 只放过 libghostty 什么都不发的。
            || ((legacy || f[0] == "mok2") && f[2] == "CW" && m.ends_with("ghostty \"\""))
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
