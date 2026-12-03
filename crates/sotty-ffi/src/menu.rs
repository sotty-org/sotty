//! 菜单交给 Swift 的 JSON（`include/sotty.h` 的 `sotty_app_menu_spec` 和 `sotty_popup_menu_s`）。

use serde_json::{Value, json};
use sotty_appcore::context_menu::{self, Facts};
use sotty_appcore::spec::{KeyEquivalent, MenuBarSpec, MenuItemSpec, MenuRole, TextAction};

/// 菜单栏。
pub fn bar_json(spec: &MenuBarSpec) -> String {
    let (quit_id, quit_key) = &spec.quit;
    json!({
        "app_name": spec.app_name,
        "native_edit_commands": {
            "copy": native_edit_id(sotty_appcore::commands::Action::Copy),
            "paste": native_edit_id(sotty_appcore::commands::Action::Paste),
            "select_all": native_edit_id(sotty_appcore::commands::Action::SelectAll),
        },
        "app_items": spec.app_items.iter().map(|i| item(i, None)).collect::<Vec<_>>(),
        "quit": {"id": quit_id, "shortcut": shortcut(quit_key.as_ref())},
        "restart": {"id": spec.restart.0, "shortcut": shortcut(spec.restart.1.as_ref())},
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

fn native_edit_id(action: sotty_appcore::commands::Action) -> usize {
    sotty_appcore::commands::COMMANDS
        .iter()
        .position(|c| c.action == action)
        .expect("native editing command exists")
}

/// 右键菜单。每个命令项带上弹出这一刻能不能用（`context_menu::enabled`）和要不要打勾
/// （`context_menu::checked`）；子菜单里至少一项能用时子菜单能用。
pub fn popup_json(items: &[MenuItemSpec], facts: Facts) -> String {
    Value::Array(items.iter().map(|i| item(i, Some(facts))).collect()).to_string()
}

/// 一项。`popup` 是右键菜单弹出时的状态，菜单栏没有（菜单栏的项在 validateMenuItem 里问）。
fn item(i: &MenuItemSpec, popup: Option<Facts>) -> Value {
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
            if let Some(facts) = popup {
                let item = context_menu::item(*id);
                v["enabled"] = item.is_some_and(|i| context_menu::enabled(i, facts)).into();
                v["checked"] = item.is_some_and(|i| context_menu::checked(i, facts)).into();
            }
            v
        }
        MenuItemSpec::Submenu { title, items } => {
            let items: Vec<_> = items.iter().map(|i| item(i, popup)).collect();
            let mut v = json!({"kind": "submenu", "title": title});
            if popup.is_some() {
                v["enabled"] = items.iter().any(|i| i["enabled"] == true).into();
            }
            v["items"] = items.into();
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

/// 只给带 ⌘ 的：别的由 `sotty_window_key` 匹配，装进菜单会把不带修饰的同一个键也吃掉
/// （sotty-platform 的 `macos/menu.rs`，`entry_item`）。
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
    use sotty_appcore::chrome::TabPlacement;
    use sotty_appcore::commands;
    use sotty_appcore::context_menu::Item;
    use sotty_appcore::groups::GroupBy;

    use super::*;

    fn bar() -> Value {
        serde_json::from_str(&bar_json(&commands::menu_bar())).unwrap()
    }

    /// 菜单栏的每个命令项（包括 quit、restart）都能经 sotty_app_command 回到命令表。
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
        assert_eq!(
            commands::action(bar["restart"]["id"].as_u64().unwrap() as u32),
            Some(commands::Action::Restart)
        );
        assert!(bar["restart"]["shortcut"].is_null());
        assert_eq!(bar["app_name"], "Sotty");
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
        let items = context_menu::grid_menu(None);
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
        // checked 每个命令项都有；终端区的菜单里没有能打勾的项。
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

    /// 侧栏右键菜单的 Group Tabs：子菜单带 enabled，子项勾现在的分组方式。
    #[test]
    fn popup_submenus_carry_their_state() {
        let facts = Facts {
            group_by: GroupBy::Status,
            ..Facts::default()
        };
        let menu = context_menu::bar_menu(TabPlacement::Left);
        let v: Value = serde_json::from_str(&popup_json(&menu, facts)).unwrap();
        let sub = &v[0];
        assert_eq!(sub["kind"], "submenu", "{v}");
        assert_eq!(sub["title"], "Group Tabs");
        assert_eq!(sub["enabled"], true);
        let items: Vec<_> = sub["items"]
            .as_array()
            .unwrap()
            .iter()
            .map(|i| {
                (
                    i["title"].as_str().unwrap(),
                    i["enabled"].as_bool().unwrap(),
                    i["checked"].as_bool().unwrap(),
                )
            })
            .collect();
        assert_eq!(
            items,
            [
                ("None", true, false),
                ("By Status", true, true),
                ("By Project", true, false)
            ]
        );
        // 子项都不能用时子菜单也不能用。
        let greyed = [MenuItemSpec::Submenu {
            title: "Edit".to_owned(),
            items: context_menu::grid_menu(None)[..1].to_vec(),
        }];
        let v: Value = serde_json::from_str(&popup_json(&greyed, Facts::default())).unwrap();
        assert_eq!(v[0]["items"][0]["title"], "Copy", "{v}");
        assert_eq!(v[0]["enabled"], false, "{v}");
        // 有一项能用，子菜单就能用。
        let mixed = [MenuItemSpec::Submenu {
            title: "Edit".to_owned(),
            items: context_menu::grid_menu(None)[..2].to_vec(),
        }];
        let v: Value = serde_json::from_str(&popup_json(&mixed, Facts::default())).unwrap();
        let states: Vec<_> = v[0]["items"]
            .as_array()
            .unwrap()
            .iter()
            .map(|i| (i["title"].as_str().unwrap(), i["enabled"] == true))
            .collect();
        assert_eq!(states, [("Copy", false), ("Paste", true)], "{v}");
        assert_eq!(v[0]["enabled"], true, "{v}");
    }

    /// 菜单栏的子菜单不带 enabled，子项也不带：在 validateMenuItem 里问。
    #[test]
    fn menu_bar_submenus_have_no_state() {
        let bar: Value = serde_json::from_str(&bar_json(&commands::menu_bar())).unwrap();
        let view = bar["menus"]
            .as_array()
            .unwrap()
            .iter()
            .find(|m| m["title"] == "View")
            .unwrap();
        let sub = view["items"]
            .as_array()
            .unwrap()
            .iter()
            .find(|i| i["kind"] == "submenu")
            .unwrap();
        assert_eq!(sub["title"], "Group Tabs");
        assert!(sub.get("enabled").is_none(), "{sub}");
        let titles: Vec<_> = sub["items"]
            .as_array()
            .unwrap()
            .iter()
            .map(|i| {
                assert_eq!(i["kind"], "command", "{i}");
                assert!(
                    i.get("enabled").is_none() && i.get("checked").is_none(),
                    "{i}"
                );
                i["title"].as_str().unwrap()
            })
            .collect();
        assert_eq!(titles, ["None", "By Status", "By Project"]);
    }
}
