use super::*;
use crate::settings::SettingsWindow;
use kelp_import::Env;
fn page() -> SettingsPage {
    let temp = tempfile::tempdir().unwrap();
    let settings = SettingsWindow::new(
        Env {
            home: Some(temp.path().into()),
            xdg_config_home: Some(temp.path().into()),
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
    for method in ["escape", "close", "select", "outside", "blur", "update"] {
        let mut p = page();
        activate(&mut p, "nav/appearance");
        activate(&mut p, "theme/dark");
        activate(&mut p, "picker_filter");
        match method {
            "escape" => {
                p.input(&json!({"type":"key","key":"escape"}));
            }
            "close" => {
                activate(&mut p, "picker_close");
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
    let geometry = p.edit_geometry(width, p.draft.as_ref());
    assert!(geometry.offset > 0.0);
    // 用绘制中的实际前缀宽度定位最后一个字符前的插入点；若忽略水平滚动会命中开头。
    let prefix = &value[..value.len() - 1];
    let expected = prefix.encode_utf16().count();
    let x = EDIT_PAD + p.edit_width(prefix) - geometry.offset;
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
    let x = EDIT_PAD + p.edit_width("a😀");
    let emoji = p
        .input(&json!({"type":"edit_pointer","id":"search","x":x}))
        .unwrap();
    assert_eq!(emoji["index"], 3);
}
