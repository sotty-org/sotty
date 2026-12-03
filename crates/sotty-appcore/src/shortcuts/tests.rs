use super::*;
use crate::commands::{ChordKey, Platform};
use sotty_core::{Modifiers as M, NamedKey as N};

fn parsed(text: &str) -> Overrides {
    let table: toml::Table = toml::from_str(text).unwrap();
    Overrides::parse(table.get("shortcuts")).unwrap()
}
fn snapshot(text: &str) -> Snapshot {
    Snapshot::compile(parsed(text), true).unwrap()
}
fn stroke(text: &str) -> Stroke {
    Stroke::parse(text).unwrap()
}
fn set<'a>(command: &'a str, keys: &[&str]) -> Edit<'a> {
    Edit::Set {
        command,
        shortcuts: keys.iter().map(|s| stroke(s)).collect(),
    }
}

#[test]
fn defaults_preserve_every_existing_binding_and_alias() {
    let snapshot = snapshot("");
    for c in COMMANDS {
        for chord in c.mac {
            let key = match chord.key {
                ChordKey::Char(s) => Key::Char(s.chars().next().unwrap()),
                ChordKey::Named(k) => Key::Named(k),
            };
            assert_eq!(
                snapshot.lookup(key, chord.mods),
                commands::lookup(Platform::Mac, &key, chord.mods),
                "{}",
                c.id
            );
        }
    }
    // 旧 spec 的非 Command 组合在 FFI 才过滤，新快照提前过滤；比较实际安装的投影。
    fn installed(items: &mut [MenuItemSpec]) {
        for item in items {
            match item {
                MenuItemSpec::Command { shortcut, .. }
                    if shortcut.as_ref().is_some_and(|s| !s.command) =>
                {
                    *shortcut = None
                }
                MenuItemSpec::Submenu { items, .. } => installed(items),
                _ => {}
            }
        }
    }
    let mut old = commands::menu_bar();
    installed(&mut old.app_items);
    for menu in &mut old.menus {
        installed(&mut menu.items);
    }
    assert_eq!(snapshot.menu_bar(), old);
}

#[test]
fn missing_empty_and_custom_are_distinct_and_round_trip() {
    let s = snapshot("[shortcuts]\nnew_tab = []\nsplit_left = ['ctrl+shift+l', 'cmd+shift+l']");
    assert_eq!(s.overrides().get("new_window"), None);
    assert_eq!(s.bindings("new_tab"), Some([].as_slice()));
    assert_eq!(s.lookup(Key::Char('t'), M::SUPER), None);
    assert_eq!(
        s.mac_shortcut(Action::Split(crate::pane_tree::SplitDir::Left))
            .unwrap()
            .key,
        "L"
    );
    assert!(s.customized("new_tab"));
    assert!(!s.customized("new_window"));
    assert_eq!(
        Overrides::parse(Some(&toml::Value::Table(s.overrides().to_table()))).unwrap(),
        *s.overrides()
    );
}

#[test]
fn aliases_are_normalized_without_allocating_static_strings() {
    let s = snapshot("[shortcuts]\nnew_tab = ['COMMAND+Shift+T', 'shift+cmd+t']");
    assert_eq!(s.bindings("new_tab").unwrap().len(), 1);
    assert_eq!(stroke("cmd+shift+{"), stroke("cmd+shift+["));
    assert_eq!(stroke("cmd+shift+plus"), stroke("cmd+shift+="));
    assert_eq!(stroke("cmd+plus").text(), "cmd+plus");
    assert_eq!(stroke("cmd+shift+[").key_equivalent().unwrap().key, "{");
    assert_eq!(stroke("cmd+shift+d").key_equivalent().unwrap().key, "D");
    assert!(stroke("ctrl+d").key_equivalent().is_none());
}

#[test]
fn malformed_and_dangerous_input_is_rejected() {
    for text in [
        "",
        "a",
        "shift+a",
        "space",
        "tab",
        "shift+tab",
        "esc",
        "shift+esc",
        "cmd+",
        "cmd++",
        "cmd+cmd+t",
        "hyper+t",
        "cmd+f36",
        "cmd+no_such_key",
        "cmd+\n",
    ] {
        assert!(Stroke::parse(text).is_err(), "{text:?}");
    }
    for text in [
        "shortcuts = 42",
        "[shortcuts]\nno_such_command = []",
        "[shortcuts]\nnew_tab = 'cmd+t'",
        "[shortcuts]\nnew_tab = [42]",
        "[shortcuts]\nmove_word_forward = []",
    ] {
        let table: toml::Table = toml::from_str(text).unwrap();
        assert!(Overrides::parse(table.get("shortcuts")).is_err(), "{text}");
    }
    for text in [
        "f1",
        "cmd+f35",
        "ctrl+c",
        "option+left",
        "cmd+space",
        "cmd+tab",
    ] {
        assert!(Stroke::parse(text).is_ok(), "{text}");
    }
}

#[test]
fn conflict_is_not_resolved_by_table_order_or_command_availability() {
    let result = Snapshot::compile(parsed("[shortcuts]\nnew_tab=['cmd+d']"), true).unwrap_err();
    assert!(result.iter().any(
        |e| matches!(&e.kind, ProblemKind::Conflict { stroke: s, .. } if *s == stroke("cmd+d"))
    ));
    // 显式解绑旧命令才可将其组合用于另一条命令。
    let s = snapshot("[shortcuts]\nnew_tab=['cmd+d']\nsplit_right=[]");
    assert_eq!(s.lookup(Key::Char('d'), M::SUPER), Some(Action::NewTab));
}

#[test]
fn replace_is_atomic_and_preserves_other_bindings() {
    let before = snapshot("[shortcuts]\nsplit_right=['cmd+d','ctrl+shift+d']");
    let copy = before.clone();
    assert!(before.edit(set("new_tab", &["cmd+d"]), false).is_err());
    assert_eq!(before, copy);
    let after = before.edit(set("new_tab", &["cmd+d"]), true).unwrap();
    assert_eq!(
        after.bindings("split_right").unwrap(),
        &[stroke("ctrl+shift+d")]
    );
    assert_eq!(after.lookup(Key::Char('d'), M::SUPER), Some(Action::NewTab));
    assert_eq!(
        before, copy,
        "caller publishes only after persistence succeeds"
    );
}

#[test]
fn replacing_the_only_binding_persists_an_explicit_unbind() {
    let after = snapshot("").edit(set("new_tab", &["cmd+d"]), true).unwrap();
    assert_eq!(after.overrides().get("split_right"), Some([].as_slice()));
    let reloaded = Snapshot::compile(
        Overrides::parse(Some(&toml::Value::Table(after.overrides().to_table()))).unwrap(),
        true,
    )
    .unwrap();
    assert_eq!(after, reloaded);
}

#[test]
fn restore_detects_conflict_and_all_restore_removes_overrides() {
    let s = snapshot("[shortcuts]\nnew_tab=['cmd+d']\nsplit_right=[]");
    assert!(
        s.edit(
            Edit::Restore {
                command: "split_right"
            },
            false
        )
        .is_err()
    );
    let restored = s
        .edit(
            Edit::Restore {
                command: "split_right",
            },
            true,
        )
        .unwrap();
    assert_eq!(restored.overrides().get("split_right"), None);
    assert_eq!(restored.overrides().get("new_tab"), Some([].as_slice()));
    assert_eq!(s.edit(Edit::RestoreAll, false).unwrap(), snapshot(""));
}

#[test]
fn native_and_text_editing_bindings_cannot_be_stolen() {
    let s = snapshot("");
    for text in [
        "cmd+h",
        "cmd+alt+h",
        "cmd+m",
        "cmd+z",
        "cmd+shift+z",
        "cmd+left",
        "alt+right",
    ] {
        assert!(s.edit(set("new_tab", &[text]), true).is_err(), "{text}");
    }
    let off = Snapshot::compile(Overrides::default(), false).unwrap();
    assert_eq!(off.lookup(Key::Named(N::ArrowLeft), M::SUPER), None);
    assert!(off.edit(set("new_tab", &["cmd+left"]), false).is_ok());
}

#[test]
fn lock_modifiers_are_ignored_but_extra_modifiers_are_not() {
    let s = snapshot("");
    assert_eq!(
        s.lookup(Key::Char('T'), M::SUPER | M::CAPS_LOCK | M::NUM_LOCK),
        Some(Action::NewTab)
    );
    for extra in [M::ALT, M::CTRL, M::HYPER, M::META] {
        assert_eq!(s.lookup(Key::Char('t'), M::SUPER | extra), None);
    }
}

#[test]
fn function_keys_have_native_menu_representations() {
    for n in 1..=35 {
        assert_eq!(
            stroke(&format!("cmd+f{n}"))
                .key_equivalent()
                .unwrap()
                .key
                .chars()
                .next()
                .unwrap() as u32,
            0xf704 + n - 1
        );
    }
}

struct State {
    tabs: usize,
    selected: bool,
}
impl CommandState for State {
    fn tab_count(&self) -> usize {
        self.tabs
    }
    fn has_selection(&self) -> bool {
        self.selected
    }
    fn tabs_on_side(&self) -> bool {
        true
    }
    fn sidebar_shown(&self) -> bool {
        true
    }
    fn is_full_screen(&self) -> bool {
        false
    }
    fn can_open_windows(&self) -> bool {
        true
    }
    fn has_window(&self) -> bool {
        true
    }
    fn can_open_tab(&self) -> bool {
        true
    }
    fn pane_count(&self) -> usize {
        self.tabs
    }
}

#[test]
fn effective_dispatch_preserves_repeat_and_unavailable_policy() {
    let s = snapshot("[shortcuts]\nnew_tab=['ctrl+t']");
    let state = State {
        tabs: 1,
        selected: false,
    };
    assert_eq!(
        s.dispatch(Key::Char('t'), M::CTRL, false, &state),
        Dispatch::Run(Action::NewTab)
    );
    assert_eq!(
        s.dispatch(Key::Char('t'), M::CTRL, true, &state),
        Dispatch::Swallow
    );
    assert_eq!(
        s.dispatch(Key::Char('t'), M::SUPER, false, &state),
        Dispatch::Unbound
    );
    assert_eq!(
        s.dispatch(Key::Char('c'), M::SUPER, false, &state),
        Dispatch::Swallow
    );
    assert_eq!(
        s.dispatch(
            Key::Char('c'),
            M::SUPER,
            false,
            &State {
                tabs: 1,
                selected: true
            }
        ),
        Dispatch::Run(Action::Copy)
    );
    assert_eq!(
        s.dispatch(
            Key::Char('w'),
            M::SUPER,
            false,
            &State {
                tabs: 0,
                selected: false
            }
        ),
        Dispatch::Swallow
    );
}

#[test]
fn shifted_symbols_match_events_menus_and_conflicts() {
    for (base, symbol) in [('1', '!'), ('2', '@'), ('-', '_'), ('/', '?'), (';', ':')] {
        let a = stroke(&format!("cmd+shift+{base}"));
        let b = stroke(&format!("cmd+shift+{symbol}"));
        assert_eq!(a, b);
        assert_eq!(a.key_equivalent().unwrap().key, symbol.to_string());
        let s = snapshot("")
            .edit(
                Edit::Set {
                    command: "new_tab",
                    shortcuts: vec![a],
                },
                true,
            )
            .unwrap();
        assert_eq!(
            s.lookup(Key::Char(symbol), M::SUPER | M::SHIFT),
            Some(Action::NewTab)
        );
        assert!(
            s.edit(
                Edit::Set {
                    command: "new_window",
                    shortcuts: vec![b]
                },
                false
            )
            .is_err()
        );
    }
}

#[test]
fn appkit_private_characters_cannot_alias_named_keys() {
    for code in [0xf700, 0xf704, 0xf728, 0xf8ff] {
        assert!(Stroke::parse(&format!("cmd+{}", char::from_u32(code).unwrap())).is_err());
    }
}

#[test]
fn restart_menu_carries_its_effective_shortcut() {
    let snapshot = snapshot("")
        .edit(set("restart", &["cmd+ctrl+r"]), false)
        .unwrap();
    assert_eq!(snapshot.menu_bar().restart.1.unwrap().key, "r");
}

#[test]
fn shortcuts_context_menu_uses_its_own_ids() {
    let snapshot = snapshot("")
        .edit(set("new_tab", &["cmd+ctrl+t"]), false)
        .unwrap();
    let mut items = crate::context_menu::tab_menu(crate::chrome::TabPlacement::Top);
    crate::context_menu::apply_shortcuts(&mut items, &snapshot);
    let MenuItemSpec::Command { shortcut, .. } = &items[0] else {
        panic!("New Tab first")
    };
    let shortcut = shortcut.as_ref().unwrap();
    assert_eq!(shortcut.key, "t");
    assert!(shortcut.control);
}
