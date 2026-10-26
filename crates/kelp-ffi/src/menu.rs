//! 菜单交给 Swift 的 JSON（`include/kelp.h` 的 `kelp_app_menu_spec` 和 `kelp_popup_menu_s`）。

use kelp_appcore::context_menu::{self, Facts};
use kelp_appcore::spec::{KeyEquivalent, MenuBarSpec, MenuItemSpec, MenuRole, TextAction};
use serde_json::{Value, json};

/// 菜单栏。
pub fn bar_json(spec: &MenuBarSpec) -> String {
    let (quit_id, quit_key) = &spec.quit;
    json!({
        "app_name": spec.app_name,
        "app_items": spec.app_items.iter().map(|i| item(i, None)).collect::<Vec<_>>(),
        "quit": {"id": quit_id, "shortcut": shortcut(quit_key.as_ref())},
        "menus": spec.menus.iter().map(|m| json!({
            "title": m.title,
            "role": match m.role {
                MenuRole::Normal => "normal",
                MenuRole::Window => "window",
            },
            "items": m.items.iter().map(|i| item(i, None)).collect::<Vec<_>>(),
        })).collect::<Vec<_>>(),
    })
    .to_string()
}

/// 右键菜单。每个命令项带上弹出这一刻能不能用（`context_menu::enabled`）和要不要打勾
/// （现在还没有能打勾的项，都是 false）。
pub fn popup_json(items: &[MenuItemSpec], facts: Facts) -> String {
    Value::Array(
        items
            .iter()
            .map(|i| {
                let enabled = match i {
                    MenuItemSpec::Command { id, .. } => context_menu::item(*id)
                        .is_some_and(|item| context_menu::enabled(item, facts)),
                    _ => false,
                };
                item(i, Some((enabled, false)))
            })
            .collect(),
    )
    .to_string()
}

/// 一项。`popup`（能不能用、要不要打勾）只给右键菜单的命令项。
fn item(i: &MenuItemSpec, popup: Option<(bool, bool)>) -> Value {
    match i {
        MenuItemSpec::Separator => json!({"kind": "separator"}),
        MenuItemSpec::Command {
            id,
            title,
            shortcut: key,
        } => {
            let mut v = json!({
                "kind": "command",
                "id": id,
                "title": title,
                "shortcut": shortcut(key.as_ref()),
            });
            if let Some((enabled, checked)) = popup {
                v["enabled"] = enabled.into();
                v["checked"] = checked.into();
            }
            v
        }
        MenuItemSpec::TextEdit {
            title,
            action,
            shortcut: key,
        } => json!({
            "kind": "text_edit",
            "action": match action {
                TextAction::Undo => "undo",
                TextAction::Redo => "redo",
            },
            "title": title,
            "shortcut": shortcut(key.as_ref()),
        }),
    }
}

/// 只给带 ⌘ 的：别的由 `kelp_window_key` 匹配，装进菜单会把不带修饰的同一个键也吃掉
/// （kelp-platform 的 `macos/menu.rs`，`entry_item`）。
fn shortcut(key: Option<&KeyEquivalent>) -> Value {
    match key {
        Some(k) if k.command => json!({
            "key": k.key,
            "shift": k.shift,
            "option": k.option,
            "control": k.control,
        }),
        _ => Value::Null,
    }
}

#[cfg(test)]
mod tests {
    use kelp_appcore::commands;
    use kelp_appcore::context_menu::Item;

    use super::*;

    fn bar() -> Value {
        serde_json::from_str(&bar_json(&commands::menu_bar())).unwrap()
    }

    /// 菜单栏的每个命令项都能经 kelp_app_command 回到命令表。
    #[test]
    fn every_command_id_maps_back_to_the_table() {
        let bar = bar();
        let mut ids = vec![bar["quit"]["id"].as_u64().unwrap()];
        for menu in bar["menus"].as_array().unwrap() {
            for i in menu["items"].as_array().unwrap() {
                if i["kind"] == "command" {
                    ids.push(i["id"].as_u64().unwrap());
                }
            }
        }
        assert!(ids.len() > 20, "{ids:?}");
        for id in ids {
            assert!(commands::action(id as u32).is_some(), "{id}");
        }
        assert_eq!(
            commands::action(bar["quit"]["id"].as_u64().unwrap() as u32),
            Some(commands::Action::Quit)
        );
        assert_eq!(bar["quit"]["shortcut"]["key"], "q");
        assert_eq!(bar["app_name"], "Kelp");
    }

    /// 只有带 ⌘ 的快捷键进菜单：Shift+PageUp 的项没有快捷键，字母原样（带 Shift 的已经是大写）。
    #[test]
    fn only_command_shortcuts_are_given() {
        let bar = bar();
        let items: Vec<&Value> = bar["menus"]
            .as_array()
            .unwrap()
            .iter()
            .flat_map(|m| m["items"].as_array().unwrap())
            .collect();
        let find = |title: &str| {
            items
                .iter()
                .find(|i| i["title"] == title)
                .unwrap_or_else(|| panic!("no {title}"))
        };
        assert_eq!(find("Scroll Up One Page")["shortcut"], Value::Null);
        assert_eq!(
            find("Show Next Tab")["shortcut"],
            json!({"key": "}", "shift": true, "option": false, "control": false})
        );
        let undo = find("Undo");
        assert_eq!(undo["kind"], "text_edit");
        assert_eq!(undo["action"], "undo");
        let windows: Vec<_> = bar["menus"]
            .as_array()
            .unwrap()
            .iter()
            .filter(|m| m["role"] == "window")
            .collect();
        assert_eq!(windows.len(), 1);
    }

    /// 右键菜单：能不能用按弹出时的情况算好。
    #[test]
    fn popup_items_carry_their_state() {
        let items = context_menu::grid_menu(false);
        let enabled = |facts| {
            let v: Value = serde_json::from_str(&popup_json(&items, facts)).unwrap();
            v.as_array()
                .unwrap()
                .iter()
                .filter(|i| i["kind"] == "command")
                .map(|i| {
                    let id = i["id"].as_u64().unwrap() as u32;
                    (
                        context_menu::item(id).unwrap(),
                        i["enabled"].as_bool().unwrap(),
                    )
                })
                .collect::<Vec<_>>()
        };
        let none = enabled(Facts::default());
        assert!(none.contains(&(Item::Copy, false)), "{none:?}");
        assert!(none.contains(&(Item::Paste, true)), "{none:?}");
        let selected = enabled(Facts {
            has_selection: true,
            ..Facts::default()
        });
        assert!(selected.contains(&(Item::Copy, true)), "{selected:?}");
        // checked 每个命令项都有；现在没有能打勾的项。
        let v: Value = serde_json::from_str(&popup_json(&items, Facts::default())).unwrap();
        for i in v
            .as_array()
            .unwrap()
            .iter()
            .filter(|i| i["kind"] == "command")
        {
            assert_eq!(i["checked"], false, "{i}");
        }
    }
}
