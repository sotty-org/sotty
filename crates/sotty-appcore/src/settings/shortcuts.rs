//! 设置窗口的快捷键事务：文件与有效快照双重并发检查，冲突确认只对同一提案有效。

use std::cell::RefCell;

use serde_json::{Value, json};
use sotty_import::edit;

use super::{SettingsWindow, backup};
use crate::commands::{Action, COMMANDS, Command};
use crate::config;
use crate::config_write::{self, SaveError};
use crate::groups::GroupBy;
use crate::shortcuts::{Edit, ProblemKind, Snapshot, Stroke};

#[derive(Clone, PartialEq, Eq)]
struct Observation {
    file: Option<edit::Config>,
    session_revision: u64,
    problem: Option<String>,
}

#[derive(Default)]
struct Observed {
    generation: u64,
    value: Option<Observation>,
}

#[derive(Default)]
pub(super) struct Editor {
    observed: RefCell<Observed>,
    result: Option<Value>,
    pending: Option<(u64, Value)>,
}

impl SettingsWindow {
    pub(super) fn shortcuts_view(&self, snapshot: &Snapshot, session_revision: u64) -> Value {
        let observed = self.observe_shortcuts(snapshot, session_revision);
        let mut previous = self.shortcut_editor.observed.borrow_mut();
        if previous.value.as_ref() != Some(&observed) {
            previous.generation = previous.generation.wrapping_add(1);
            previous.value = Some(observed.clone());
        }
        let rows: Vec<_> = COMMANDS.iter().filter(|c| !matches!(c.action, Action::TextEdit(_))).map(|command| {
            json!({
                "id": command.id,
                "title": list_title(command),
                "group": group(command.action),
                "bindings": snapshot.bindings(command.id).unwrap_or_default().iter().map(binding).collect::<Vec<_>>(),
                "customized": snapshot.customized(command.id),
            })
        }).collect();
        json!({
            "revision": previous.generation,
            "editable": observed.problem.is_none(),
            "problem": observed.problem,
            "commands": rows,
            "result": self.shortcut_editor.result,
            "labels": labels(),
        })
    }

    fn observe_shortcuts(&self, snapshot: &Snapshot, session_revision: u64) -> Observation {
        let mut observation = Observation {
            file: None,
            session_revision,
            problem: None,
        };
        let checked = (|| -> Result<_, String> {
            let path = self
                .path
                .as_deref()
                .ok_or("Neither XDG_CONFIG_HOME nor HOME is set.")?;
            let file = edit::read(path).map_err(|e| e.to_string())?;
            let text = file
                .as_ref()
                .map(|f| std::str::from_utf8(&f.bytes))
                .transpose()
                .map_err(|e| e.to_string())?
                .unwrap_or("");
            let checked = config::parse_checked(text).map_err(|errors| errors.join("\n"))?;
            // 只拦与绑定有关的语义错误；别的设置仍可由自己的表单修复。
            if let Some(problem) = checked.problems.iter().find(|p| {
                p.key == "shortcuts" || p.key == "keyboard" || p.key.starts_with("keyboard.")
            }) {
                return Err(problem.text.clone());
            }
            if &checked.config.shortcuts != snapshot.overrides()
                || checked.config.keyboard.macos_text_editing != snapshot.text_editing()
            {
                return Err(
                    "The settings file has changed. Refresh settings before editing shortcuts."
                        .into(),
                );
            }
            Ok(file)
        })();
        match checked {
            Ok(file) => observation.file = file,
            Err(problem) => {
                // 即使有错误也记录原文，修复/第二次修改不能复用旧确认。
                observation.file = self
                    .path
                    .as_deref()
                    .and_then(|p| edit::read(p).ok().flatten());
                observation.problem = Some(problem);
            }
        }
        observation
    }

    pub fn record_shortcut(&mut self, request_id: &str, result: Result<Stroke, String>) {
        self.shortcut_editor.result = Some(match result {
            Ok(stroke) => {
                json!({ "request_id": request_id, "status": "recorded", "message": "", "can_replace": false, "binding": binding(&stroke) })
            }
            Err(message) => result_value(request_id, "invalid", &message, false),
        });
    }

    /// 返回 false 代表不是快捷键修改事件；录制由 FFI 先转换原生按键，再调 record_shortcut。
    pub fn handle_shortcut_event(
        &mut self,
        event: &Value,
        snapshot: &Snapshot,
        session_revision: u64,
    ) -> bool {
        let Some(action @ ("shortcuts_set" | "shortcuts_restore" | "shortcuts_restore_all")) =
            event["action"].as_str()
        else {
            return false;
        };
        let request_id = event["request_id"].as_str().unwrap_or("");
        let answer = self.edit_shortcuts(event, action, snapshot, session_revision);
        self.shortcut_editor.result = Some(match answer {
            Ok(()) => result_value(request_id, "saved", "Shortcut settings were saved.", false),
            Err((status, message, replace)) => result_value(request_id, status, &message, replace),
        });
        true
    }

    fn edit_shortcuts(
        &mut self,
        event: &Value,
        action: &str,
        snapshot: &Snapshot,
        session_revision: u64,
    ) -> Result<(), (&'static str, String, bool)> {
        let reject = |status, message: &str| (status, message.to_owned(), false);
        let expected = self.shortcut_editor.observed.borrow();
        let observation = expected.value.clone();
        let generation = expected.generation;
        drop(expected);
        let Some(observation) = observation else {
            return Err(reject(
                "stale",
                "Refresh settings before editing shortcuts.",
            ));
        };
        if event["revision"].as_u64() != Some(generation)
            || observation != self.observe_shortcuts(snapshot, session_revision)
        {
            self.shortcut_editor.pending = None;
            return Err(reject(
                "stale",
                "The settings file changed. Review the current shortcuts and save again.",
            ));
        }
        if let Some(problem) = observation.problem {
            return Err(("invalid", problem, false));
        }
        let command = event["command"].as_str().unwrap_or("");
        let edit = match action {
            "shortcuts_set" => {
                let values = event["shortcuts"]
                    .as_array()
                    .ok_or_else(|| reject("invalid", "Shortcuts must be a list."))?;
                let shortcuts = values
                    .iter()
                    .map(|v| {
                        v.as_str()
                            .ok_or("A shortcut must be a string.")
                            .and_then(Stroke::parse)
                    })
                    .collect::<Result<Vec<_>, _>>()
                    .map_err(|e| reject("invalid", e))?;
                Edit::Set { command, shortcuts }
            }
            "shortcuts_restore" => Edit::Restore { command },
            _ => Edit::RestoreAll,
        };
        let mut proposal = event.clone();
        if let Some(object) = proposal.as_object_mut() {
            object.remove("request_id");
            object.remove("replace_conflicts");
        }
        let replace = event["replace_conflicts"].as_bool().unwrap_or(false);
        if replace && self.shortcut_editor.pending.as_ref() != Some(&(generation, proposal.clone()))
        {
            return Err(reject(
                "stale",
                "Review the shortcut conflict again before replacing it.",
            ));
        }
        let attempt = snapshot.edit(edit.clone(), replace);
        let next = match attempt {
            Ok(next) => next,
            Err(problems) => {
                let conflict = problems
                    .iter()
                    .any(|p| matches!(p.kind, ProblemKind::Conflict { .. }));
                let replacement = conflict.then(|| snapshot.edit(edit, true).ok()).flatten();
                let can_replace = replacement.is_some();
                let message = if let Some(ref replaced) = replacement {
                    replacement_message(snapshot, replaced, command)
                } else {
                    problems
                        .iter()
                        .map(ToString::to_string)
                        .collect::<Vec<_>>()
                        .join("\n")
                };
                self.shortcut_editor.pending = can_replace.then_some((generation, proposal));
                return Err((
                    if conflict { "conflict" } else { "invalid" },
                    message,
                    can_replace,
                ));
            }
        };
        let snippet = snippet(&next);
        let path = self
            .path
            .clone()
            .ok_or_else(|| reject("save_failed", "No settings file path is available."))?;
        let backed_up = &mut self.backed_up;
        config_write::replace_section_checked(&path, observation.file.as_ref(), "shortcuts", &snippet,
            |text| {
                let checked = config::parse_checked(text).map_err(|p| p.join("\n"))?;
                if let Some(problem) = checked.problems.iter().find(|p| p.key == "shortcuts" || p.key.starts_with("keyboard")) { return Err(problem.text.clone()); }
                if &checked.config.shortcuts != next.overrides() { return Err("The saved shortcuts do not match the requested change.".into()); }
                Ok(())
            },
            |old| {
                if let (Some(old), false) = (old, *backed_up) { backup(&path, old)?; *backed_up = true; }
                Ok(())
            })
            .map_err(|e| match e {
                SaveError::Changed => reject("stale", "The settings file changed while saving. Review the current shortcuts and try again."),
                SaveError::Syntax => reject("invalid", "Fix the syntax error in config.toml first."),
                SaveError::Other(message) => ("save_failed", message, false),
            })?;
        self.shortcut_editor.pending = None;
        self.notice = None;
        Ok(())
    }
}

fn result_value(request: &str, status: &str, message: &str, can_replace: bool) -> Value {
    json!({ "request_id": request, "status": status, "message": message, "can_replace": can_replace })
}

fn binding(stroke: &Stroke) -> Value {
    json!({ "value": stroke.text(), "display": stroke.display() })
}

fn snippet(snapshot: &Snapshot) -> String {
    let mut text = String::from("[shortcuts]\n");
    for (key, value) in snapshot.overrides().to_table() {
        let values = value
            .as_array()
            .unwrap()
            .iter()
            .map(|v| config::toml_string(v.as_str().unwrap()))
            .collect::<Vec<_>>()
            .join(", ");
        text.push_str(&format!("{key} = [{values}]\n"));
    }
    text
}

fn replacement_message(before: &Snapshot, after: &Snapshot, target: &str) -> String {
    let mut lines = Vec::new();
    for command in COMMANDS.iter().filter(|c| c.id != target) {
        let old = before.bindings(command.id).unwrap_or_default();
        let new = after.bindings(command.id).unwrap_or_default();
        let removed = old
            .iter()
            .filter(|s| !new.contains(s))
            .map(Stroke::display)
            .collect::<Vec<_>>();
        if removed.is_empty() {
            continue;
        }
        let unassigned = if new.is_empty() {
            " This command will have no shortcut."
        } else {
            ""
        };
        lines.push(format!(
            "{} will be removed from {}.{unassigned}",
            removed.join(", "),
            command.title
        ));
    }
    lines.join("\n")
}

/// 快捷键列表（和侧栏搜索）里的标题。菜单里的标题有的要靠所在的菜单、子菜单才看得懂（Group Tabs
/// 子菜单里的 "None"），有的随状态变（Show/Hide Sidebar）；列表里没有这些上下文，在这里写全。
/// 菜单栏照旧用 [`Command::title`]。
fn list_title(command: &Command) -> &'static str {
    match command.action {
        Action::Quit => "Quit Sotty",
        Action::Restart => "Restart Sotty",
        Action::GroupTabs(GroupBy::None) => "Don't Group Tabs",
        Action::GroupTabs(GroupBy::Status) => "Group Tabs by Status",
        Action::GroupTabs(GroupBy::Folder) => "Group Tabs by Project",
        Action::ToggleSidebar => "Show or Hide Sidebar",
        Action::ToggleFullScreen => "Enter or Exit Full Screen",
        _ => command.title,
    }
}

fn group(action: Action) -> &'static str {
    use Action::*;
    match action {
        NewWindow | NewTab | Close | CloseTab | SelectTab(_) | SelectLastTab | NextTab
        | PrevTab | GroupTabs(_) => "Windows & Tabs",
        Split(_) | PrevPane | NextPane | FocusPane(_) | MoveDivider(_) | EqualizePanes
        | ZoomPane | MovePaneToNewTab => "Panes",
        Copy | Paste | SelectAll | Find | FindNext | FindPrevious | UseSelectionForFind
        | ClearToStart | TextEdit(_) => "Editing",
        ScrollPageUp | ScrollPageDown | ScrollToTop | ScrollToBottom => "Navigation",
        // 和菜单栏的 View 菜单对应。
        IncreaseFontSize | DecreaseFontSize | ResetFontSize | ToggleFullScreen | ToggleSidebar => {
            "View"
        }
        _ => "Application",
    }
}

/// 快捷键页的文案。`remove_one` 里的 `{shortcut}` 由界面换成那条组合的 display。
fn labels() -> Value {
    json!({
        "show": "Show", "all": "All Shortcuts", "customized": "Customized", "unassigned": "Unassigned",
        "change": "Change Shortcut", "add": "Add Shortcut", "remove_one": "Remove {shortcut}",
        "unbind": "Remove All Shortcuts", "restore": "Restore Default", "restore_all": "Restore All Defaults…",
        "record_prompt": "Press a key combination.", "record_hint": "Records a new shortcut.",
        "cancel": "Cancel", "replace": "Replace", "conflict_title": "This shortcut is already in use.",
        "restore_all_title": "Restore All Shortcut Defaults", "restore_all_confirm": "Restore All Defaults",
        "restore_all_message": "This removes all custom shortcut assignments. Other settings are kept.",
        "scope_note": "All shortcuts work in the focused terminal. Other windows use only the primary shortcut shown in the menu.",
        "terminal_note": "Custom shortcuts take priority over terminal programs. Only known Sotty conflicts can be detected.",
        "open_file": "Open Settings File…", "no_results": "No shortcuts found."
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use sotty_import::Env;
    use std::fs;

    fn setup(text: &str) -> (tempfile::TempDir, SettingsWindow, Snapshot) {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("config.toml");
        fs::write(&path, text).unwrap();
        let snapshot = Snapshot::compile(config::parse(text).config.shortcuts, true).unwrap();
        let window = SettingsWindow::new(
            Env {
                home: Some(dir.path().into()),
                xdg_config_home: None,
                ghostty_resources: None,
            },
            Some(path),
        );
        (dir, window, snapshot)
    }

    fn event(
        window: &SettingsWindow,
        snapshot: &Snapshot,
        command: &str,
        shortcuts: Value,
    ) -> Value {
        let revision = window.shortcuts_view(snapshot, 1)["revision"].clone();
        json!({ "action": "shortcuts_set", "request_id": "first", "revision": revision, "command": command, "shortcuts": shortcuts })
    }

    fn status(window: &SettingsWindow) -> &str {
        window.shortcut_editor.result.as_ref().unwrap()["status"]
            .as_str()
            .unwrap()
    }

    #[test]
    fn conflict_confirmation_is_bound_to_the_same_proposal_and_revision() {
        let (_dir, mut window, snapshot) = setup("# original\n");
        let mut request = event(&window, &snapshot, "new_tab", json!(["cmd+d"]));
        assert!(window.handle_shortcut_event(&request, &snapshot, 1));
        assert_eq!(status(&window), "conflict");
        assert_eq!(
            fs::read_to_string(window.path.as_ref().unwrap()).unwrap(),
            "# original\n"
        );
        let result = window.shortcut_editor.result.as_ref().unwrap();
        assert_eq!(result["can_replace"], true);
        assert!(result["message"].as_str().unwrap().contains("no shortcut"));
        request["replace_conflicts"] = json!(true);
        request["request_id"] = json!("second");
        window.handle_shortcut_event(&request, &snapshot, 1);
        assert_eq!(status(&window), "saved");
        let saved = config::load(window.path.as_ref().unwrap());
        let compiled = Snapshot::compile(saved.config.shortcuts, true).unwrap();
        assert_eq!(
            compiled.bindings("new_tab").unwrap(),
            &[Stroke::parse("cmd+d").unwrap()]
        );
        assert_eq!(
            fs::read_to_string(
                window
                    .path
                    .as_ref()
                    .unwrap()
                    .with_file_name(super::super::BACKUP_NAME)
            )
            .unwrap(),
            "# original\n"
        );
    }

    #[test]
    fn altered_confirmation_and_external_edit_do_not_write() {
        let (_dir, mut window, snapshot) = setup("# original\n");
        let mut request = event(&window, &snapshot, "new_tab", json!(["cmd+d"]));
        window.handle_shortcut_event(&request, &snapshot, 1);
        request["replace_conflicts"] = json!(true);
        request["shortcuts"] = json!(["cmd+w"]);
        window.handle_shortcut_event(&request, &snapshot, 1);
        assert_eq!(status(&window), "stale");
        let path = window.path.as_ref().unwrap();
        assert_eq!(fs::read_to_string(path).unwrap(), "# original\n");
        fs::write(path, "# external\n").unwrap();
        request["shortcuts"] = json!(["cmd+d"]);
        window.handle_shortcut_event(&request, &snapshot, 1);
        assert_eq!(status(&window), "stale");
        assert_eq!(
            fs::read_to_string(window.path.as_ref().unwrap()).unwrap(),
            "# external\n"
        );
    }

    #[test]
    fn restore_removes_override_and_preserves_comment() {
        let (_dir, mut window, snapshot) = setup("[shortcuts]\nnew_tab = [] # mine\n");
        let mut request = event(&window, &snapshot, "new_tab", json!([]));
        request["action"] = json!("shortcuts_restore");
        window.handle_shortcut_event(&request, &snapshot, 1);
        assert_eq!(status(&window), "saved");
        let text = fs::read_to_string(window.path.as_ref().unwrap()).unwrap();
        assert!(text.contains("# mine"));
        let next = Snapshot::compile(config::parse(&text).config.shortcuts, true).unwrap();
        assert!(!next.customized("new_tab"));
        assert!(!next.bindings("new_tab").unwrap().is_empty());
    }

    #[test]
    fn invalid_or_stale_requests_and_recording_never_write() {
        let (_dir, mut window, snapshot) = setup("# original\n");
        let request = event(&window, &snapshot, "new_tab", json!(["a"]));
        window.handle_shortcut_event(&request, &snapshot, 1);
        assert_eq!(status(&window), "invalid");
        window.handle_shortcut_event(&request, &snapshot, 2);
        assert_eq!(status(&window), "stale");
        window.record_shortcut(
            "record",
            Stroke::parse("cmd+shift+t").map_err(str::to_owned),
        );
        assert_eq!(status(&window), "recorded");
        assert_eq!(
            window.shortcut_editor.result.as_ref().unwrap()["binding"]["display"],
            "⇧⌘T"
        );
        assert_eq!(
            fs::read_to_string(window.path.as_ref().unwrap()).unwrap(),
            "# original\n"
        );
    }
    #[test]
    fn an_explicit_default_override_is_not_customized_but_can_be_restored() {
        let (_dir, mut window, snapshot) = setup("[shortcuts]\nnew_tab = ['cmd+t']\n");
        assert!(!snapshot.customized("new_tab"));
        let mut request = event(&window, &snapshot, "new_tab", json!([]));
        request["action"] = json!("shortcuts_restore");
        window.handle_shortcut_event(&request, &snapshot, 1);
        assert_eq!(status(&window), "saved");
        let checked = config::load(window.path.as_ref().unwrap());
        let next = Snapshot::compile(checked.config.shortcuts, true).unwrap();
        assert!(!next.customized("new_tab"));
        assert_eq!(next.bindings("new_tab"), snapshot.bindings("new_tab"));
    }
    #[test]
    fn restoring_a_stolen_default_requires_confirmation() {
        let (_dir, mut window, snapshot) =
            setup("[shortcuts]\nnew_tab = []\nsplit_right = ['cmd+t']\n");
        let mut request = event(&window, &snapshot, "new_tab", json!([]));
        request["action"] = json!("shortcuts_restore");
        window.handle_shortcut_event(&request, &snapshot, 1);
        assert_eq!(status(&window), "conflict");
        request["replace_conflicts"] = json!(true);
        window.handle_shortcut_event(&request, &snapshot, 1);
        assert_eq!(status(&window), "saved");
        let checked = config::load(window.path.as_ref().unwrap());
        let next = Snapshot::compile(checked.config.shortcuts, true).unwrap();
        assert!(!next.customized("new_tab"));
        assert!(next.bindings("split_right").unwrap().is_empty());
    }

    /// 文件 A→B→A：内容和打开时一样，但中间有人改过。打开时拿到的 revision 已经过期，只靠 revision
    /// 的比对拦下，回 stale、不写盘；用现在的 revision 才能保存。
    #[test]
    fn a_revision_from_before_an_a_b_a_edit_is_stale() {
        let (_dir, mut window, snapshot) = setup("# a\n");
        let path = window.path.clone().unwrap();
        let old = window.shortcuts_view(&snapshot, 1)["revision"].clone();
        fs::write(&path, "# b\n").unwrap();
        window.shortcuts_view(&snapshot, 1);
        fs::write(&path, "# a\n").unwrap();
        let current = window.shortcuts_view(&snapshot, 1)["revision"].clone();
        assert_ne!(old, current);
        let mut request = json!({
            "action": "shortcuts_set", "request_id": "old", "revision": old,
            "command": "new_tab", "shortcuts": ["cmd+ctrl+alt+t"], "replace_conflicts": false,
        });
        assert!(window.handle_shortcut_event(&request, &snapshot, 1));
        assert_eq!(status(&window), "stale");
        assert_eq!(fs::read_to_string(&path).unwrap(), "# a\n");
        request["revision"] = current;
        request["request_id"] = json!("current");
        window.handle_shortcut_event(&request, &snapshot, 1);
        assert_eq!(status(&window), "saved");
        let saved = config::load(&path);
        let compiled = Snapshot::compile(saved.config.shortcuts, true).unwrap();
        assert_eq!(
            compiled.bindings("new_tab").unwrap(),
            &[Stroke::parse("cmd+ctrl+alt+t").unwrap()]
        );
    }

    /// 列表里的标题脱离菜单也看得懂：Group Tabs 子菜单的三项写全、换到 Windows & Tabs；随状态变的
    /// 两项写出两种结果；标题不重复。菜单栏的标题不变。
    #[test]
    fn list_titles_make_sense_outside_the_menu() {
        let (_dir, window, snapshot) = setup("");
        let view = window.shortcuts_view(&snapshot, 1);
        let rows = view["commands"].as_array().unwrap();
        let row = |id: &str| rows.iter().find(|r| r["id"] == id).unwrap();
        for (id, title, group) in [
            ("group_tabs_none", "Don't Group Tabs", "Windows & Tabs"),
            (
                "group_tabs_by_status",
                "Group Tabs by Status",
                "Windows & Tabs",
            ),
            (
                "group_tabs_by_folder",
                "Group Tabs by Project",
                "Windows & Tabs",
            ),
            ("toggle_sidebar", "Show or Hide Sidebar", "View"),
            ("toggle_full_screen", "Enter or Exit Full Screen", "View"),
            ("increase_font_size", "Increase Font Size", "View"),
            ("quit", "Quit Sotty", "Application"),
        ] {
            assert_eq!(row(id)["title"], title, "{id}");
            assert_eq!(row(id)["group"], group, "{id}");
        }
        let mut titles: Vec<_> = rows.iter().map(|r| r["title"].as_str().unwrap()).collect();
        titles.sort_unstable();
        let count = titles.len();
        titles.dedup();
        assert_eq!(titles.len(), count, "duplicate list titles");
        let menu = COMMANDS.iter().find(|c| c.id == "group_tabs_none").unwrap();
        assert_eq!(menu.title, "None");
    }

    #[test]
    fn restore_all_and_backup_failure_keep_transaction_boundaries() {
        let (_dir, mut window, snapshot) = setup("[shortcuts]\nnew_tab = []\ncopy = []\n");
        let mut request = event(&window, &snapshot, "", json!([]));
        request["action"] = json!("shortcuts_restore_all");
        let path = window.path.clone().unwrap();
        let before = fs::read(&path).unwrap();
        let backup_path = path.with_file_name(super::super::BACKUP_NAME);
        fs::create_dir(&backup_path).unwrap();
        window.handle_shortcut_event(&request, &snapshot, 1);
        assert_eq!(status(&window), "save_failed");
        assert_eq!(fs::read(&path).unwrap(), before);
        fs::remove_dir(backup_path).unwrap();
        window.handle_shortcut_event(&request, &snapshot, 1);
        assert_eq!(status(&window), "saved");
        let checked = config::load(&path);
        assert_eq!(checked.config.shortcuts, Default::default());
    }
}
