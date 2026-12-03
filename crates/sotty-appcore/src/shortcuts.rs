//! macOS 快捷键的候选配置与有效快照。候选必须整份通过校验，不能按声明顺序选赢家。
//!
//! 本模块不读写文件，不安装菜单，也不改变当前 Session。接入方先完成持久化，再一次性替换
//! 快照，菜单、输入路由与设置页共读该快照。省略命令表示默认，空列表表示解绑。

mod stroke;
pub use stroke::Stroke;

use std::collections::BTreeMap;

use sotty_core::{Key, Modifiers};

use crate::commands::{self, Action, COMMANDS, CommandState, Dispatch};
use crate::spec::{KeyEquivalent, MenuBarSpec, MenuItemSpec};

/// 一条校验错误。命令 ID 和冲突来源分开提供，界面无需从错误文字里猜。
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Problem {
    pub command: String,
    pub kind: ProblemKind,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ProblemKind {
    Invalid(String),
    Conflict { stroke: Stroke, owner: String },
}

impl std::fmt::Display for Problem {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        let command = crate::sanitize::clean(&self.command, 64);
        match &self.kind {
            ProblemKind::Invalid(reason) => write!(f, "{command}: {reason}"),
            ProblemKind::Conflict { stroke, owner } => write!(
                f,
                "{command}: {} is already assigned to {}.",
                stroke.text(),
                crate::sanitize::clean(owner, 64)
            ),
        }
    }
}

fn invalid(command: &str, message: impl Into<String>) -> Problem {
    Problem {
        command: command.to_owned(),
        kind: ProblemKind::Invalid(message.into()),
    }
}

/// 已解析的用户覆盖；通过 Snapshot::compile 才能成为有效配置。
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Overrides(BTreeMap<String, Vec<Stroke>>);

impl Overrides {
    /// 解析 `[shortcuts]` 对应的 TOML 值。None 等同于未配置。
    pub fn parse(value: Option<&toml::Value>) -> Result<Self, Vec<Problem>> {
        let Some(value) = value else {
            return Ok(Self::default());
        };
        let Some(table) = value.as_table() else {
            return Err(vec![invalid("", "Shortcuts must be a table.")]);
        };
        let mut out = Self::default();
        let mut problems = Vec::new();
        for (id, value) in table {
            if let Err(error) = editable(id) {
                problems.push(error);
                continue;
            }
            let Some(values) = value.as_array() else {
                problems.push(invalid(id, "Shortcuts must be a list of key combinations."));
                continue;
            };
            let mut strokes = Vec::new();
            for value in values {
                let result = value
                    .as_str()
                    .ok_or("A shortcut must be a string.")
                    .and_then(Stroke::parse);
                match result {
                    Ok(stroke) => {
                        // 大小写和符号别名不是两个快捷键；保留首次出现的顺序。
                        if !strokes.contains(&stroke) {
                            strokes.push(stroke);
                        }
                    }
                    Err(error) => problems.push(invalid(id, error)),
                }
            }
            out.0.insert(id.clone(), strokes);
        }
        if problems.is_empty() {
            Ok(out)
        } else {
            Err(problems)
        }
    }

    pub fn get(&self, command: &str) -> Option<&[Stroke]> {
        self.0.get(command).map(Vec::as_slice)
    }

    /// 供持久化层写入配置的值；None 与空数组的语义保持不同。
    pub fn to_table(&self) -> toml::Table {
        self.0
            .iter()
            .map(|(id, strokes)| {
                (
                    id.clone(),
                    toml::Value::Array(
                        strokes
                            .iter()
                            .map(|s| toml::Value::String(s.text()))
                            .collect(),
                    ),
                )
            })
            .collect()
    }
}

fn editable(id: &str) -> Result<usize, Problem> {
    let index = COMMANDS
        .iter()
        .position(|c| c.id == id)
        .ok_or_else(|| invalid(id, "Unknown shortcut command."))?;
    if matches!(COMMANDS[index].action, Action::TextEdit(_)) {
        return Err(invalid(
            id,
            "Use the macOS Text Editing setting for this command.",
        ));
    }
    Ok(index)
}

/// 不可变的有效映射。索引只在进程内使用，持久化始终使用命令字符串 ID。
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Snapshot {
    overrides: Overrides,
    bindings: Vec<Vec<Stroke>>,
    text_editing: bool,
}

impl Snapshot {
    pub fn compile(overrides: Overrides, text_editing: bool) -> Result<Self, Vec<Problem>> {
        let bindings: Vec<Vec<Stroke>> = COMMANDS
            .iter()
            .map(|c| {
                if matches!(c.action, Action::TextEdit(_)) && !text_editing {
                    return Vec::new();
                }
                overrides
                    .get(c.id)
                    .map(<[Stroke]>::to_vec)
                    .unwrap_or_else(|| defaults(c))
            })
            .collect();
        let mut owners: BTreeMap<String, (Stroke, String)> = BTreeMap::new();
        for (text, owner) in [
            ("cmd+h", "Hide Sotty"),
            ("cmd+alt+h", "Hide Others"),
            ("cmd+m", "Minimize"),
            ("cmd+z", "Undo"),
            ("cmd+shift+z", "Redo"),
        ] {
            let stroke = Stroke::parse(text).expect("valid native shortcut");
            owners.insert(stroke.text(), (stroke, owner.into()));
        }
        let mut problems = Vec::new();
        for (command, strokes) in COMMANDS.iter().zip(&bindings) {
            for &stroke in strokes {
                let key = stroke.text();
                if let Some((_, owner)) = owners.get(&key) {
                    if owner != command.id {
                        problems.push(Problem {
                            command: command.id.into(),
                            kind: ProblemKind::Conflict {
                                stroke,
                                owner: owner.clone(),
                            },
                        });
                    }
                } else {
                    owners.insert(key, (stroke, command.id.into()));
                }
            }
        }
        if problems.is_empty() {
            Ok(Self {
                overrides,
                bindings,
                text_editing,
            })
        } else {
            Err(problems)
        }
    }

    pub fn text_editing(&self) -> bool {
        self.text_editing
    }

    pub fn overrides(&self) -> &Overrides {
        &self.overrides
    }

    pub fn bindings(&self, command: &str) -> Option<&[Stroke]> {
        COMMANDS
            .iter()
            .position(|c| c.id == command)
            .map(|i| self.bindings[i].as_slice())
    }

    /// 实际绑定和内置默认不同才算自定义。文件里写了和默认一样的显式项时不算，
    /// 否则 UI 会给出一个点了没有变化的 Restore Default。
    pub fn customized(&self, command: &str) -> bool {
        COMMANDS
            .iter()
            .position(|c| c.id == command)
            .is_some_and(|i| self.bindings[i] != defaults(&COMMANDS[i]))
    }

    pub fn lookup(&self, key: Key, mods: Modifiers) -> Option<Action> {
        let stroke = Stroke::from_event(key, mods);
        self.bindings
            .iter()
            .position(|v| v.contains(&stroke))
            .map(|i| COMMANDS[i].action)
    }

    pub fn dispatch(
        &self,
        key: Key,
        mods: Modifiers,
        repeat: bool,
        state: &dyn CommandState,
    ) -> Dispatch {
        match self.lookup(key, mods) {
            None => Dispatch::Unbound,
            Some(action)
                if commands::runs_on(action, repeat) && commands::available(action, state) =>
            {
                Dispatch::Run(action)
            }
            Some(_) => Dispatch::Swallow,
        }
    }

    /// 用同一快照更新菜单及右键菜单的标注。没有 Command 修饰键时不装原生 key equivalent。
    pub fn mac_shortcut(&self, action: Action) -> Option<KeyEquivalent> {
        let i = COMMANDS.iter().position(|c| c.action == action)?;
        self.bindings[i].iter().find_map(Stroke::key_equivalent)
    }

    pub fn menu_bar(&self) -> MenuBarSpec {
        let mut menu = commands::menu_bar();
        self.update_items(&mut menu.app_items);
        for entry in &mut menu.menus {
            self.update_items(&mut entry.items);
        }
        menu.quit.1 = self.mac_shortcut(Action::Quit);
        menu.restart.1 = self.mac_shortcut(Action::Restart);
        menu
    }

    // 这里只处理菜单栏 COMMANDS 索引；右键菜单有独立 ID，必须按 Action 查 mac_shortcut。
    fn update_items(&self, items: &mut [MenuItemSpec]) {
        for item in items {
            match item {
                MenuItemSpec::Command { id, shortcut, .. } => {
                    *shortcut = commands::action(*id).and_then(|a| self.mac_shortcut(a));
                }
                MenuItemSpec::Submenu { items, .. } => self.update_items(items),
                _ => {}
            }
        }
    }

    /// 编辑是纯事务：返回候选新快照，失败时 self 不变；调用方仍需先写盘再发布。
    /// replace_conflicts 仅用于用户明确选择 Replace，不能移除原生菜单或兼容编辑映射。
    pub fn edit(&self, edit: Edit<'_>, replace_conflicts: bool) -> Result<Self, Vec<Problem>> {
        let mut next = self.overrides.clone();
        let target = match edit {
            Edit::Set {
                command,
                ref shortcuts,
            } => {
                editable(command).map_err(|e| vec![e])?;
                let mut unique = Vec::new();
                for &stroke in shortcuts {
                    if !unique.contains(&stroke) {
                        unique.push(stroke);
                    }
                }
                next.0.insert(command.into(), unique);
                Some(command)
            }
            Edit::Restore { command } => {
                editable(command).map_err(|e| vec![e])?;
                next.0.remove(command);
                Some(command)
            }
            Edit::RestoreAll => {
                next.0.clear();
                None
            }
        };
        if replace_conflicts && let Some(target) = target {
            let index = editable(target).map_err(|e| vec![e])?;
            let wanted = next
                .get(target)
                .map(<[Stroke]>::to_vec)
                .unwrap_or_else(|| defaults(&COMMANDS[index]));
            for (i, command) in COMMANDS.iter().enumerate() {
                if command.id == target || matches!(command.action, Action::TextEdit(_)) {
                    continue;
                }
                let previous = &self.bindings[i];
                let remaining: Vec<_> = previous
                    .iter()
                    .copied()
                    .filter(|s| !wanted.contains(s))
                    .collect();
                if remaining != *previous {
                    next.0.insert(command.id.into(), remaining);
                }
            }
        }
        Self::compile(next, self.text_editing)
    }
}

#[derive(Clone)]
pub enum Edit<'a> {
    Set {
        command: &'a str,
        shortcuts: Vec<Stroke>,
    },
    Restore {
        command: &'a str,
    },
    RestoreAll,
}

fn defaults(command: &commands::Command) -> Vec<Stroke> {
    let mut out = Vec::new();
    for chord in command.mac {
        let key = match chord.key {
            commands::ChordKey::Char(s) => {
                Key::Char(s.chars().next().expect("nonempty default key"))
            }
            commands::ChordKey::Named(key) => Key::Named(key),
        };
        let stroke = Stroke::from_event(key, chord.mods);
        if !out.contains(&stroke) {
            out.push(stroke);
        }
    }
    out
}

#[cfg(test)]
mod tests;
