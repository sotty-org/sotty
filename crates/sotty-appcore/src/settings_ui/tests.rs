use super::*;
use crate::settings::SettingsWindow;
use sotty_import::Env;
fn page() -> SettingsPage {
    let temp = tempfile::tempdir().unwrap();
    let settings = SettingsWindow::new(
        Env {
            home: Some(temp.path().into()),
            xdg_config_home: Some(temp.path().into()),
            ghostty_resources: None,
        },
        Some(temp.path().join("config.toml")),
    );
    let mut page = SettingsPage::default();
    page.update(settings.view());
    page.layout(960.0, 640.0);
    page
}
fn activate(p: &mut SettingsPage, id: &str) -> Option<Value> {
    p.input(&json!({"type":"activate","id":id}))
}
#[test]
fn all_categories_have_content_and_navigation() {
    let mut p = page();
    for id in ["general", "appearance", "controls", "shortcuts", "import"] {
        activate(&mut p, &format!("nav/{id}"));
        assert_eq!(p.page, id);
        assert!(
            p.controls.iter().any(|c| c.region == Region::Content),
            "{id}"
        );
        assert!(p.controls.iter().all(|c| c.rect.w > 0.0 && c.rect.h > 0.0));
    }
}
#[test]
fn search_reveals_cross_page_item_and_keeps_editor_node() {
    let mut p = page();
    assert_eq!(activate(&mut p, "search").unwrap()["id"], "search");
    p.input(&json!({"type":"edit_changed","id":"search","text":"Font Size","selection":[9,0],"marked":[0,0]}));
    assert!(
        p.accessibility()
            .as_array()
            .unwrap()
            .iter()
            .any(|n| n["id"] == "search")
    );
    activate(&mut p, "result/0");
    assert_eq!(p.page, "appearance");
    assert_eq!(p.highlight.as_deref(), Some("font.size"));
    let r = p
        .controls
        .iter()
        .find(|c| c.id == "font.size")
        .unwrap()
        .rect;
    assert!(r.y >= BODY_TOP && r.y < 640.0);
}
#[test]
fn numeric_commit_validates_and_cancel_does_not_write() {
    let mut p = page();
    activate(&mut p, "nav/appearance");
    activate(&mut p, "font.size");
    assert!(
        p.input(&json!({"type":"edit_commit","id":"font.size","text":"NaN"}))
            .is_none()
    );
    assert!(p.notice.is_some());
    activate(&mut p, "font.size");
    let e = p
        .input(&json!({"type":"edit_commit","id":"font.size","text":"17"}))
        .unwrap();
    assert_eq!(e, config("font.size", json!(17.0)));
    activate(&mut p, "font.size");
    assert!(
        p.input(&json!({"type":"edit_cancel","id":"font.size"}))
            .is_none()
    );
    assert!(p.draft.is_none());
}
#[test]
fn filtered_picker_keeps_selection_and_clips_pointer_hit() {
    let mut p = page();
    activate(&mut p, "nav/appearance");
    activate(&mut p, "theme/dark");
    assert!(p.picker.is_some());
    activate(&mut p, "picker_filter");
    p.input(
        &json!({"type":"edit_changed","id":"picker_filter","text":"Dracula","selection":[7,0]}),
    );
    let c = p
        .controls
        .iter()
        .find(|c| c.role == "option")
        .unwrap()
        .clone();
    assert!(c.label.to_lowercase().contains("dracula"));
    let e = activate(&mut p, &c.id).unwrap();
    assert_eq!(e["key"], "theme");
    assert!(
        e["value"]["dark"]
            .as_str()
            .unwrap()
            .to_lowercase()
            .contains("dracula")
    );
    assert!(p.picker.is_none());
}
#[test]
fn scroll_retains_ax_nodes_and_layout_is_cached() {
    let mut p = page();
    activate(&mut p, "nav/shortcuts");
    let count = p.accessibility().as_array().unwrap().len();
    let revision = p.revision();
    p.layout(960.0, 640.0);
    assert_eq!(revision, p.revision());
    p.input(&json!({"type":"scroll","delta":600}));
    assert_eq!(p.accessibility().as_array().unwrap().len(), count);
    assert!(
        p.controls
            .iter()
            .any(|c| c.region == Region::Content && c.rect.y < BODY_TOP)
    );
    let before = p.revision();
    p.input(&json!({"type":"move","x":0,"y":0}));
    assert_eq!(before, p.revision());
}
#[test]
fn shortcut_actions_use_host_and_config_errors_disable_edits() {
    let mut p = page();
    activate(&mut p, "nav/shortcuts");
    let c = p
        .controls
        .iter()
        .find(|c| c.id.ends_with("/change/0"))
        .unwrap()
        .clone();
    let e = activate(&mut p, &c.id).unwrap();
    assert_eq!(e["host"], "shortcut_edit");
    assert_eq!(e["index"], 0);
    let mut state = (*p.state).clone();
    state["problem"] = json!("Invalid settings file.");
    p.update(state);
    activate(&mut p, "nav/general");
    assert!(activate(&mut p, "shell.integration").is_none());
    assert!(activate(&mut p, "open_settings_file").is_some());
}
#[test]
fn ime_utf16_selection_preserves_surrogates() {
    assert_eq!(super::paint::utf16_prefix("a😀b", 2), "a");
    assert_eq!(super::paint::utf16_prefix("a😀b", 3), "a😀");
}
#[test]
fn clipped_rows_do_not_receive_header_clicks() {
    let mut p = page();
    activate(&mut p, "nav/appearance");
    p.input(&json!({"type":"scroll","delta":50}));
    assert!(p.hit(920.0, 95.0).is_none());
    activate(&mut p, "theme/dark");
    p.input(&json!({"type":"scroll","delta":15}));
    let r = p.popup_rect();
    assert!(
        !p.hit(r.x + 30.0, r.y + 79.0)
            .is_some_and(|id| id.starts_with("picker/option/"))
    );
}
#[test]
fn reveal_navigates_and_system_theme_uses_current_appearance() {
    let mut p = page();
    p.input(&json!({"type":"reveal","label":"Minimum Contrast"}));
    assert_eq!(p.page, "appearance");
    assert_eq!(p.highlight.as_deref(), Some("text.minimum_contrast"));
    p.dark = false;
    let light = p.item("theme").unwrap()["value"]["light"].clone();
    assert_eq!(activate(&mut p, "theme/follow").unwrap()["value"], light);
}
#[test]
fn font_fallback_deduplicates_and_disabled_blur_cannot_write() {
    let mut p = page();
    activate(&mut p, "nav/appearance");
    assert!(activate(&mut p, "window.background_blur").is_none());
    activate(&mut p, "font.fallback/add");
    let e = p
        .input(&json!({"type":"edit_commit","id":"font.fallback/add","text":"Menlo"}))
        .unwrap();
    assert!(e["value"].as_array().unwrap().contains(&json!("Menlo")));
    let mut state = (*p.state).clone();
    for page in state["pages"].as_array_mut().unwrap() {
        for section in page["sections"].as_array_mut().unwrap() {
            for item in section["items"].as_array_mut().unwrap() {
                if item["key"] == "font.fallback" {
                    item["value"] = e["value"].clone();
                }
            }
        }
    }
    p.update(state);
    activate(&mut p, "font.fallback/add");
    let duplicate = p
        .input(&json!({"type":"edit_commit","id":"font.fallback/add","text":"Menlo"}))
        .unwrap();
    assert_eq!(e, duplicate);
}
#[test]
fn import_hides_empty_report_sections() {
    let mut p = page();
    let mut state = (*p.state).clone();
    state["import"]["preview"] = json!({"sections":[{"title":"Approximate","rows":[]},{"title":"Will Be Imported","rows":[{"label":"font.size","value":"15"}]}]});
    p.update(state);
    activate(&mut p, "nav/import");
    assert!(!p.labels.iter().any(|l| l.text == "Approximate"));
    assert!(p.labels.iter().any(|l| l.text == "font.size: 15"));
}
#[test]
fn stale_search_and_picker_commits_preserve_new_editor() {
    let mut p = page();
    activate(&mut p, "search");
    activate(&mut p, "nav/appearance");
    activate(&mut p, "font.size");
    let draft = p.draft.clone();
    let revision = p.revision();
    p.input(&json!({"type":"edit_commit","id":"search","text":"old search"}));
    assert_eq!(p.draft, draft);
    assert_eq!(p.revision(), revision);
    activate(&mut p, "theme/dark");
    activate(&mut p, "picker_filter");
    p.input(&json!({"type":"key","key":"escape"}));
    activate(&mut p, "font.size");
    let draft = p.draft.clone();
    p.input(&json!({"type":"edit_commit","id":"picker_filter","text":"old filter"}));
    assert_eq!(p.draft, draft);
    assert_eq!(
        p.input(&json!({"type":"edit_commit","id":"font.size","text":"17"})),
        Some(config("font.size", json!(17.0)))
    );
}
#[test]
fn closing_picker_restores_trigger_for_keyboard_reopening() {
    for method in ["escape", "anchor", "select", "outside", "blur", "update"] {
        let mut p = page();
        activate(&mut p, "nav/appearance");
        activate(&mut p, "theme/dark");
        activate(&mut p, "picker_filter");
        match method {
            "escape" => {
                p.input(&json!({"type":"key","key":"escape"}));
            }
            "anchor" => {
                let r = p
                    .controls
                    .iter()
                    .find(|c| c.id == "theme/dark")
                    .unwrap()
                    .rect;
                p.input(&json!({"type":"down","x":r.x + 4.0,"y":r.y + 4.0}));
            }
            "select" => {
                p.input(&json!({"type":"key","key":"down"}));
                p.input(&json!({"type":"key","key":"enter"}));
            }
            "outside" => {
                p.input(&json!({"type":"down","x":20,"y":300}));
            }
            "blur" => {
                p.input(&json!({"type":"focus","active":false}));
            }
            "update" => {
                let mut state = (*p.state).clone();
                state["pages"][0]["title"] = json!("General Updated");
                p.update(state);
            }
            _ => unreachable!(),
        }
        assert!(p.picker.is_none(), "{method}");
        assert_eq!(p.focus.as_deref(), Some("theme/dark"), "{method}");
        assert!(p.draft.is_none());
        p.input(&json!({"type":"key","key":"enter"}));
        assert_eq!(
            p.picker.as_ref().map(|p| p.id.as_str()),
            Some("theme/dark"),
            "{method}"
        );
    }
}
#[test]
fn popup_accessibility_matches_the_painted_list_viewport() {
    let mut p = page();
    activate(&mut p, "nav/appearance");
    activate(&mut p, "theme/dark");
    p.input(&json!({"type":"scroll","delta":45}));
    let popup = p.popup_rect();
    let list = p.popup_list_rect();
    for node in p.accessibility().as_array().unwrap() {
        let r = if node["role"] == "option" {
            list
        } else {
            popup
        };
        assert_eq!(node["clip"], json!([r.x, r.y, r.w, r.h]));
    }
}
#[test]
fn pointer_indices_follow_text_scroll_and_utf16_boundaries() {
    let mut p = page();
    activate(&mut p, "search");
    let value = "Long search text with 😀 and a suffix that scrolls horizontally";
    let length = value.encode_utf16().count();
    p.input(&json!({"type":"edit_changed","id":"search","text":value,"selection":[length,0],"marked":[0,0]}));
    let width = p.controls.iter().find(|c| c.id == "search").unwrap().rect.w;
    let geometry = p.edit_geometry(width - 22.0, p.draft.as_ref());
    assert!(geometry.offset > 0.0);
    // 用绘制中的实际前缀宽度定位最后一个字符前的插入点；若忽略水平滚动会命中开头。
    let prefix = &value[..value.len() - 1];
    let expected = prefix.encode_utf16().count();
    let x = EDIT_PAD + 22.0 + p.edit_width(prefix) - geometry.offset;
    let event = p
        .input(&json!({"type":"edit_pointer","id":"search","x":x,"extend":true}))
        .unwrap();
    assert_eq!(
        event,
        json!({"host":"text_index","id":"search","index":expected,"extend":true})
    );
    assert_eq!(p.draft.as_ref().unwrap().selection, [length, 0]);
    let end = p
        .input(&json!({"type":"edit_pointer","id":"search","x":width,"extend":false}))
        .unwrap();
    assert_eq!(end["index"], length);
    assert!(
        p.input(&json!({"type":"edit_pointer","id":"font.size","x":10}))
            .is_none()
    );
    p.input(&json!({"type":"edit_changed","id":"search","text":"a😀b","selection":[0,0],"marked":[0,0]}));
    let x = EDIT_PAD + 22.0 + p.edit_width("a😀");
    let emoji = p
        .input(&json!({"type":"edit_pointer","id":"search","x":x}))
        .unwrap();
    assert_eq!(emoji["index"], 3);
}

#[test]
fn dropdown_anchors_under_the_trigger_and_stays_in_the_window() {
    let mut p = page();
    activate(&mut p, "nav/appearance");
    let trigger = p
        .controls
        .iter()
        .find(|c| c.id == "theme/dark")
        .unwrap()
        .rect;
    activate(&mut p, "theme/dark");
    let menu = p.popup_rect();
    assert!((menu.x + menu.w - (trigger.x + trigger.w)).abs() < 1.0);
    assert!((menu.y - (trigger.y + trigger.h + 6.0)).abs() < 1.0);
    assert!(menu.y + menu.h <= 640.0);
    assert!(p.controls.iter().any(|c| c.id == "picker_filter"));
}

#[test]
fn short_dropdown_skips_the_filter_and_flips_up_when_needed() {
    let mut p = page();
    activate(&mut p, "nav/appearance");
    activate(&mut p, "cursor.style");
    assert!(!p.controls.iter().any(|c| c.id == "picker_filter"));
    p.input(&json!({"type":"key","key":"escape"}));
    p.layout(960.0, 320.0);
    let trigger = p
        .controls
        .iter()
        .find(|c| c.id == "theme/dark")
        .unwrap()
        .rect;
    activate(&mut p, "theme/dark");
    let menu = p.popup_rect();
    assert!(p.picker.is_some());
    assert!(menu.y + menu.h <= trigger.y + 1.0);
}

#[test]
fn picker_builds_only_visible_rows_and_keys_still_reach_every_option() {
    let mut p = page();
    activate(&mut p, "nav/appearance");
    activate(&mut p, "theme/dark");
    let total = p.picker.as_ref().unwrap().choices.len();
    let rows = p.controls.iter().filter(|c| c.role == "option").count();
    assert!(rows < total, "{rows} rows for {total} options");
    let start = p.focus.clone();
    assert!(start.is_some());
    for _ in 0..total {
        p.input(&json!({"type":"key","key":"down"}));
        assert!(p.controls.iter().any(|c| Some(&c.id) == p.focus.as_ref()));
    }
    assert_eq!(p.focus, start);
}

#[test]
fn keyboard_picker_moves_scroll_and_tab_position_cards_emit_config() {
    let mut p = page();
    activate(&mut p, "nav/appearance");
    activate(&mut p, "theme/dark");
    for _ in 0..5 {
        p.input(&json!({"type":"key","key":"down"}));
    }
    assert_eq!(p.focus.as_deref(), Some("picker/option/12"));
    assert!(p.picker_scroll > 0.0);
    p.input(&json!({"type":"key","key":"escape"}));
    activate(&mut p, "nav/general");
    let card = p
        .controls
        .iter()
        .find(|c| c.id == "window.tab_position/left")
        .unwrap()
        .clone();
    assert_eq!(card.role, "layout");
    assert_eq!(
        activate(&mut p, &card.id),
        Some(config("window.tab_position", json!("left")))
    );
    assert_eq!(p.controls.iter().filter(|c| c.role == "layout").count(), 3);
}

#[test]
fn fixed_dark_theme_paints_dark_even_when_the_host_is_light() {
    let mut p = page();
    let mut state = (*p.state).clone();
    state["chrome"] = json!({
        "mode": "fixed",
        "appearance": "dark",
        "light": state["chrome"]["dark"],
        "dark": state["chrome"]["dark"],
    });
    p.update(state);
    assert!(p.chrome.palette(false).text.r > 128);
    assert_eq!(
        p.chrome.palette(false).background,
        p.chrome.palette(true).background
    );
}

#[test]
fn configured_theme_drives_the_settings_chrome_colors() {
    let temp = tempfile::tempdir().unwrap();
    let path = temp.path().join("config.toml");
    std::fs::write(&path, "theme = \"Dracula\"\n").unwrap();
    let settings = SettingsWindow::new(
        Env {
            home: Some(temp.path().into()),
            xdg_config_home: Some(temp.path().into()),
            ghostty_resources: None,
        },
        Some(path),
    );
    let view = settings.view();
    assert_eq!(view["chrome"]["mode"], "fixed");
    let mut p = SettingsPage::default();
    p.update(view);
    assert_eq!(p.chrome.fixed, Some(true));
    let palette = p.chrome.palette(false);
    assert_eq!(palette, p.chrome.palette(true));
    assert_ne!(palette.background, Chrome::default().dark.background);
    assert_ne!(palette.background, Chrome::default().light.background);
}

#[test]
fn chrome_palette_follows_color_overrides() {
    let temp = tempfile::tempdir().unwrap();
    let path = temp.path().join("config.toml");
    std::fs::write(
        &path,
        "theme = \"Sotty Dark\"\n\n[colors.ui]\nchrome_background = \"#112233\"\n",
    )
    .unwrap();
    let settings = SettingsWindow::new(
        Env {
            home: Some(temp.path().into()),
            xdg_config_home: Some(temp.path().into()),
            ghostty_resources: None,
        },
        Some(path),
    );
    let view = settings.view();
    assert_eq!(view["chrome"]["light"]["background"], "#112233");
    assert_eq!(view["chrome"]["dark"]["background"], "#112233");
}

#[test]
fn shortcut_rows_keep_keys_and_actions_on_the_command_line() {
    let mut p = page();
    activate(&mut p, "nav/shortcuts");
    let titles: Vec<_> = p
        .labels
        .iter()
        .filter(|l| l.id.starts_with("label/command/"))
        .cloned()
        .collect();
    assert!(titles.len() > 3);
    assert!(titles[1].rect.y - titles[0].rect.y <= 40.0);
    for label in &titles {
        let id = label.id.strip_prefix("label/command/").unwrap();
        let controls: Vec<_> = p
            .controls
            .iter()
            .filter(|c| c.id.starts_with(&format!("shortcut/{id}/")))
            .collect();
        assert!(!controls.is_empty(), "{id}");
        for c in controls {
            assert!(
                c.rect.y < label.rect.y + label.rect.h && c.rect.y + c.rect.h > label.rect.y,
                "{} is not on the command line",
                c.id
            );
        }
    }
}

#[test]
fn customized_shortcut_shows_restore_after_the_key_chip() {
    let temp = tempfile::tempdir().unwrap();
    let path = temp.path().join("config.toml");
    std::fs::write(&path, "[shortcuts]\nnew_tab=['cmd+ctrl+y']\n").unwrap();
    let settings = SettingsWindow::new(
        Env {
            home: Some(temp.path().into()),
            xdg_config_home: Some(temp.path().into()),
            ghostty_resources: None,
        },
        Some(path),
    );
    let view = settings.view();
    let mut p = SettingsPage::default();
    p.update(view);
    activate(&mut p, "nav/shortcuts");
    let rect = |id: &str| {
        p.controls
            .iter()
            .find(|c| c.id == id)
            .unwrap_or_else(|| panic!("missing {id}"))
            .rect
    };
    let change = rect("shortcut/new_tab/change/0");
    let remove = rect("shortcut/new_tab/remove/0");
    let add = rect("shortcut/new_tab/add");
    let restore = rect("shortcut/new_tab/restore");
    for r in [change, remove, add, restore] {
        assert!(r.y < change.y + change.h && r.y + r.h > change.y);
    }
    assert!(change.x < remove.x && remove.x < add.x && add.x < restore.x);
}

#[test]
fn recording_replaces_the_key_chip_in_place() {
    let mut p = page();
    let mut state = (*p.state).clone();
    state["_ui"] = json!({
        "recording_command": "new_window",
        "recording_index": 0,
        "capturing": true,
    });
    p.update(state);
    activate(&mut p, "nav/shortcuts");
    let recording = p
        .controls
        .iter()
        .find(|c| c.id == "shortcut/new_window/recording")
        .unwrap();
    let title = p
        .labels
        .iter()
        .find(|l| l.id == "label/command/new_window")
        .unwrap();
    assert!(
        recording.rect.y < title.rect.y + title.rect.h
            && recording.rect.y + recording.rect.h > title.rect.y
    );
    let cancel = p
        .controls
        .iter()
        .find(|c| c.id == "shortcut/cancel")
        .unwrap();
    assert_eq!(cancel.rect.y, recording.rect.y);
    assert_eq!(cancel.rect.h, recording.rect.h);
    assert!(!p.labels.iter().any(|l| l.id == "recording/new_window"));
    assert!(!p.controls.iter().any(|c| {
        c.id.starts_with("shortcut/new_window/remove/") || c.id == "shortcut/new_window/add"
    }));
    let next = p
        .labels
        .iter()
        .find(|l| l.id == "label/command/new_tab")
        .unwrap();
    assert_eq!(next.rect.y - title.rect.y, 38.0);
}

#[test]
fn focus_ring_follows_keyboard_navigation_not_mouse_clicks() {
    let mut p = page();
    p.input(&json!({"type":"down","x":10,"y":120}));
    assert!(!p.keyboard);
    p.input(&json!({"type":"key","key":"tab"}));
    assert!(p.keyboard);
    p.input(&json!({"type":"down","x":10,"y":120}));
    assert!(!p.keyboard);
}

#[test]
fn override_equal_to_default_hides_restore_and_customized_filter() {
    let temp = tempfile::tempdir().unwrap();
    let path = temp.path().join("config.toml");
    std::fs::write(&path, "[shortcuts]\nopen_settings = ['cmd+,']\n").unwrap();
    let settings = SettingsWindow::new(
        Env {
            home: Some(temp.path().into()),
            xdg_config_home: Some(temp.path().into()),
            ghostty_resources: None,
        },
        Some(path),
    );
    let view = settings.view();
    let row = view["shortcuts"]["commands"]
        .as_array()
        .unwrap()
        .iter()
        .find(|c| c["id"] == "open_settings")
        .unwrap();
    assert_eq!(row["customized"], false);
    let mut p = SettingsPage::default();
    p.update(view);
    activate(&mut p, "nav/shortcuts");
    assert!(
        !p.controls
            .iter()
            .any(|c| c.id == "shortcut/open_settings/restore")
    );
    activate(&mut p, "filter/customized");
    assert!(
        !p.labels
            .iter()
            .any(|l| l.id == "label/command/open_settings")
    );
}
