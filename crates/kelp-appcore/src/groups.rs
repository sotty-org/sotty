//! 侧栏分组（`docs/design/sidebar-groups.md`）：按什么分、每个 tab 归哪个组、组的顺序和看到的
//! 顺序。只有 tab 在侧栏里时分组；tab 在上方时 tab 条不分组。
//!
//! 窗口里只有一份规范顺序（`Tabs`，不分组时的顺序）。分组不另存顺序：每组的成员按规范顺序里
//! 的相对顺序排，组和组按 [`arrange`] 的规则排。

use std::collections::HashMap;
use std::path::Path;
use std::sync::Arc;

use crate::tabbar::TabStatus;
use crate::tabs::TabId;

/// 按什么分组，全 app 一个，记在状态文件里（`state_file`）。
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub enum GroupBy {
    #[default]
    None,
    Status,
    Folder,
}

impl GroupBy {
    /// 状态文件里的写法。
    pub fn name(self) -> &'static str {
        match self {
            GroupBy::None => "none",
            GroupBy::Status => "status",
            GroupBy::Folder => "folder",
        }
    }

    pub fn from_name(name: &str) -> Option<Self> {
        [GroupBy::None, GroupBy::Status, GroupBy::Folder]
            .into_iter()
            .find(|g| g.name() == name)
    }
}

/// 一个组。按状态分时是前三种；按文件夹分时是项目根，没有本地目录的 tab 归 `Other`。
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub enum GroupKey {
    NeedsAttention,
    Working,
    Folder(Arc<Path>),
    Other,
}

/// 推导组时依据的那条事实。用户把 tab 拖到别的组时记下它；它一变，拖动的结果就作废。
#[derive(Clone, Debug, PartialEq)]
pub enum Basis {
    /// tab 汇总出来的状态（`TabStatus::summary`），Blocked 带着原因一起比：从等权限变成等输入
    /// 也算变了，这是一个新的问题在等用户回答。
    Status(Option<TabStatus>),
    /// 焦点 pane 所在的项目根；没有本地目录时是 None。
    Folder(Option<Arc<Path>>),
}

/// `tab` 推导出的组和依据。不分组时没有组。
pub fn derive(
    by: GroupBy,
    status: Option<TabStatus>,
    root: Option<&Arc<Path>>,
) -> Option<(GroupKey, Basis)> {
    match by {
        GroupBy::None => None,
        GroupBy::Status => {
            let key = match status {
                Some(TabStatus::Blocked(_) | TabStatus::Done | TabStatus::Error) => {
                    GroupKey::NeedsAttention
                }
                Some(TabStatus::Working) => GroupKey::Working,
                Some(TabStatus::DoneSeen) | None => GroupKey::Other,
            };
            Some((key, Basis::Status(status)))
        }
        GroupBy::Folder => {
            let key = root.map_or(GroupKey::Other, |r| GroupKey::Folder(r.clone()));
            Some((key, Basis::Folder(root.cloned())))
        }
    }
}

/// 用户跨组拖出来的结果：（分组方式，tab）→（组，拖的时候推导出的依据）。依据还没变时 tab
/// 留在拖去的组，变了就作废，回到推导出的组。每种方式各存各的，切换方式不丢。只放内存。
#[derive(Debug, Default)]
pub struct Overrides(HashMap<(GroupBy, TabId), (GroupKey, Basis)>);

impl Overrides {
    /// `tab` 现在归哪个组。`derived` 是现在推导出的组和依据。依据变了的覆盖在这里删掉，之后
    /// 依据变回来也不再生效。
    pub fn resolve(&mut self, by: GroupBy, tab: TabId, derived: (GroupKey, Basis)) -> GroupKey {
        let (key, basis) = derived;
        match self.0.get(&(by, tab)) {
            Some((to, at)) if *at == basis => to.clone(),
            Some(_) => {
                self.0.remove(&(by, tab));
                key
            }
            None => key,
        }
    }

    /// 用户把 `tab` 放进了组 `to`。拖回推导出的组时删掉覆盖，不记"覆盖成原来的组"。
    pub fn place(&mut self, by: GroupBy, tab: TabId, to: GroupKey, derived: (GroupKey, Basis)) {
        let (key, basis) = derived;
        if to == key {
            self.0.remove(&(by, tab));
        } else {
            self.0.insert((by, tab), (to, basis));
        }
    }

    /// tab 关掉了，或者离开了这个窗口。
    pub fn forget(&mut self, tab: TabId) {
        self.0.retain(|&(_, t), _| t != tab);
    }

    /// 记着几条覆盖（测试看 tab 关掉以后删干净没有）。
    #[cfg(test)]
    pub fn count(&self) -> usize {
        self.0.len()
    }
}

/// 侧栏上的一个组：组标题和它的成员，成员按规范顺序。
#[derive(Clone, Debug, PartialEq)]
pub struct Group {
    pub key: GroupKey,
    pub tabs: Vec<TabId>,
}

/// 把规范顺序 `order` 分成组。`key_of` 是每个 tab 归的组（[`Overrides::resolve`] 的结果）。
/// 没有成员的组不出现。组的顺序：
/// - 按状态：Needs Attention、Working、Other，固定；
/// - 按文件夹：按每组第一个成员在规范顺序里的位置，Other 总在最后（它不是一个真正的文件夹）。
pub fn arrange(by: GroupBy, order: &[TabId], key_of: impl Fn(TabId) -> GroupKey) -> Vec<Group> {
    let mut groups: Vec<Group> = Vec::new();
    for &tab in order {
        let key = key_of(tab);
        match groups.iter_mut().find(|g| g.key == key) {
            Some(group) => group.tabs.push(tab),
            None => groups.push(Group {
                key,
                tabs: vec![tab],
            }),
        }
    }
    let rank = |key: &GroupKey| match (by, key) {
        (GroupBy::Status, GroupKey::NeedsAttention) => 0,
        (GroupBy::Status, GroupKey::Working) => 1,
        (_, GroupKey::Other) => 2,
        _ => 1,
    };
    // 稳定排序：按文件夹分时 Folder 都是同一档，保持第一次出现的先后。
    groups.sort_by_key(|g| rank(&g.key));
    groups
}

/// 看到的顺序：各组成员接起来。收起的组只留当前 tab（`active`，在这个组里的话），⌘ 数字、
/// Show Next Tab 都按这个顺序，跳过藏起来的 tab。
pub fn visible(
    groups: &[Group],
    collapsed: impl Fn(&GroupKey) -> bool,
    active: Option<TabId>,
) -> Vec<TabId> {
    groups
        .iter()
        .flat_map(|g| {
            let hide = collapsed(&g.key);
            g.tabs
                .iter()
                .copied()
                .filter(move |&t| !hide || Some(t) == active)
        })
        .collect()
}

/// 各组标题上的文字，和 `groups` 一一对应：按状态分组是固定的三个名字，按文件夹分组是
/// [`folder_titles`]，没有本地目录的组叫 "Other"。`home` 是家目录。
pub fn titles(groups: &[Group], home: Option<&Path>) -> Vec<String> {
    let roots: Vec<Arc<Path>> = groups
        .iter()
        .filter_map(|g| match &g.key {
            GroupKey::Folder(root) => Some(root.clone()),
            _ => None,
        })
        .collect();
    let mut folders = folder_titles(&roots, home).into_iter();
    groups
        .iter()
        .map(|g| match &g.key {
            GroupKey::NeedsAttention => "Needs Attention".to_owned(),
            GroupKey::Working => "Working".to_owned(),
            GroupKey::Other => "Other".to_owned(),
            GroupKey::Folder(_) => folders.next().unwrap_or_default(),
        })
        .collect()
}

/// 按文件夹分组时各组的标题（§4），和 `roots` 一一对应：项目根的目录名，家目录写 "~"。重名时
/// 往上加目录，直到分得开，写成 "kelp — hjdm-labs"、"kelp — myproject/hjdm-labs"。
///
/// 路径来自 OSC 7，内核已经丢掉了带控制字符和 bidi 字符的路径，项目根是它的上层，这里不再清理。
pub fn folder_titles(roots: &[Arc<Path>], home: Option<&Path>) -> Vec<String> {
    // 每个项目根从自己往上的名字，到家目录（"~"）或者根（"/"）为止。
    let names: Vec<Vec<String>> = roots
        .iter()
        .map(|root| {
            let mut names = Vec::new();
            for dir in root.ancestors() {
                if Some(dir) == home {
                    names.push("~".to_owned());
                    break;
                }
                match dir.file_name() {
                    Some(name) => names.push(name.to_string_lossy().into_owned()),
                    None => {
                        names.push("/".to_owned());
                        break;
                    }
                }
            }
            names
        })
        .collect();
    let mut depth = vec![1; roots.len()];
    loop {
        let label = |i: usize| &names[i][..depth[i].min(names[i].len())];
        let longer: Vec<usize> = (0..roots.len())
            .filter(|&i| depth[i] < names[i].len())
            .filter(|&i| (0..roots.len()).any(|j| j != i && label(j) == label(i)))
            .collect();
        if longer.is_empty() {
            break;
        }
        for i in longer {
            depth[i] += 1;
        }
    }
    names
        .iter()
        .zip(depth)
        .map(|(names, depth)| {
            let (name, above) = names[..depth.min(names.len())]
                .split_first()
                .expect("a path has at least one name");
            if above.is_empty() {
                return name.clone();
            }
            let mut parent = String::new();
            for (n, dir) in above.iter().rev().enumerate() {
                if n > 0 && !parent.ends_with('/') {
                    parent.push('/');
                }
                parent.push_str(dir);
            }
            format!("{name} \u{2014} {parent}")
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use std::collections::HashSet;

    use kelp_agents::BlockedReason;

    use super::*;

    fn t(n: u64) -> TabId {
        TabId::from_raw(n)
    }

    fn root(p: &str) -> Arc<Path> {
        Arc::from(Path::new(p))
    }

    #[test]
    fn names_round_trip() {
        for by in [GroupBy::None, GroupBy::Status, GroupBy::Folder] {
            assert_eq!(GroupBy::from_name(by.name()), Some(by));
        }
        assert_eq!(GroupBy::from_name("Status"), None);
        assert_eq!(GroupBy::from_name(""), None);
    }

    /// 按状态的三组（方案第 3 节）。
    #[test]
    fn statuses_fall_into_three_groups() {
        let key = |s| derive(GroupBy::Status, s, None).unwrap().0;
        let permission = Some(BlockedReason::Permission);
        assert_eq!(
            key(Some(TabStatus::Blocked(permission))),
            GroupKey::NeedsAttention
        );
        assert_eq!(
            key(Some(TabStatus::Blocked(None))),
            GroupKey::NeedsAttention
        );
        assert_eq!(key(Some(TabStatus::Done)), GroupKey::NeedsAttention);
        assert_eq!(key(Some(TabStatus::Error)), GroupKey::NeedsAttention);
        assert_eq!(key(Some(TabStatus::Working)), GroupKey::Working);
        assert_eq!(key(Some(TabStatus::DoneSeen)), GroupKey::Other);
        assert_eq!(key(None), GroupKey::Other);
        assert_eq!(derive(GroupBy::None, Some(TabStatus::Done), None), None);
    }

    #[test]
    fn folders_group_by_project_root() {
        let kelp = root("/src/kelp");
        assert_eq!(
            derive(GroupBy::Folder, None, Some(&kelp)),
            Some((
                GroupKey::Folder(kelp.clone()),
                Basis::Folder(Some(kelp.clone()))
            ))
        );
        assert_eq!(
            derive(GroupBy::Folder, Some(TabStatus::Error), None),
            Some((GroupKey::Other, Basis::Folder(None)))
        );
    }

    /// 拖到别的组：依据不变时留在那里；依据一变就作废，变回来也不再生效。
    #[test]
    fn an_override_lasts_until_its_basis_changes() {
        let by = GroupBy::Status;
        let done = || derive(by, Some(TabStatus::Done), None).unwrap();
        let working = || derive(by, Some(TabStatus::Working), None).unwrap();
        let mut o = Overrides::default();
        o.place(by, t(1), GroupKey::Other, done());
        assert_eq!(o.resolve(by, t(1), done()), GroupKey::Other);
        assert_eq!(o.resolve(by, t(1), working()), GroupKey::Working);
        assert_eq!(o.resolve(by, t(1), done()), GroupKey::NeedsAttention);
    }

    /// Blocked 的原因变了也算依据变了。
    #[test]
    fn a_new_blocked_reason_ends_the_override() {
        let by = GroupBy::Status;
        let blocked = |r| derive(by, Some(TabStatus::Blocked(Some(r))), None).unwrap();
        let mut o = Overrides::default();
        o.place(
            by,
            t(1),
            GroupKey::Other,
            blocked(BlockedReason::Permission),
        );
        assert_eq!(
            o.resolve(by, t(1), blocked(BlockedReason::Permission)),
            GroupKey::Other
        );
        assert_eq!(
            o.resolve(by, t(1), blocked(BlockedReason::Question)),
            GroupKey::NeedsAttention
        );
    }

    /// 拖回推导出的组时删掉覆盖；每种分组方式各存各的；关掉 tab 时全删。
    #[test]
    fn overrides_are_kept_per_mode_and_dropped_with_the_tab() {
        let status = derive(GroupBy::Status, Some(TabStatus::Done), None).unwrap();
        let kelp = root("/src/kelp");
        let folder = derive(GroupBy::Folder, None, Some(&kelp)).unwrap();
        let mut o = Overrides::default();
        o.place(GroupBy::Status, t(1), GroupKey::Other, status.clone());
        o.place(GroupBy::Folder, t(1), GroupKey::Other, folder.clone());
        assert_eq!(
            o.resolve(GroupBy::Status, t(1), status.clone()),
            GroupKey::Other
        );
        o.place(
            GroupBy::Status,
            t(1),
            GroupKey::NeedsAttention,
            status.clone(),
        );
        assert_eq!(o.0.len(), 1, "moving back drops the override");
        assert_eq!(
            o.resolve(GroupBy::Folder, t(1), folder.clone()),
            GroupKey::Other
        );
        o.place(GroupBy::Status, t(1), GroupKey::Working, status.clone());
        o.place(GroupBy::Status, t(2), GroupKey::Working, status.clone());
        o.forget(t(1));
        assert_eq!(
            o.resolve(GroupBy::Folder, t(1), folder),
            GroupKey::Folder(kelp)
        );
        assert_eq!(
            o.resolve(GroupBy::Status, t(1), status.clone()),
            GroupKey::NeedsAttention
        );
        assert_eq!(o.resolve(GroupBy::Status, t(2), status), GroupKey::Working);
    }

    /// 按状态：三组顺序固定，空组不出现，组内按规范顺序。
    #[test]
    fn status_groups_keep_a_fixed_order() {
        let keys = [
            (t(1), GroupKey::Other),
            (t(2), GroupKey::Working),
            (t(3), GroupKey::NeedsAttention),
            (t(4), GroupKey::Other),
            (t(5), GroupKey::NeedsAttention),
        ];
        let key_of = |tab| keys.iter().find(|(t, _)| *t == tab).unwrap().1.clone();
        let order: Vec<_> = keys.iter().map(|(t, _)| *t).collect();
        assert_eq!(
            arrange(GroupBy::Status, &order, key_of),
            [
                Group {
                    key: GroupKey::NeedsAttention,
                    tabs: vec![t(3), t(5)]
                },
                Group {
                    key: GroupKey::Working,
                    tabs: vec![t(2)]
                },
                Group {
                    key: GroupKey::Other,
                    tabs: vec![t(1), t(4)]
                },
            ]
        );
        let groups = arrange(GroupBy::Status, &[t(1), t(3)], key_of);
        assert_eq!(
            groups.iter().map(|g| g.key.clone()).collect::<Vec<_>>(),
            [GroupKey::NeedsAttention, GroupKey::Other]
        );
    }

    /// 按文件夹：按第一个成员出现的先后，Other 在最后。
    #[test]
    fn folder_groups_follow_their_first_member() {
        let (a, b) = (root("/src/a"), root("/src/b"));
        let keys = [
            (t(1), GroupKey::Other),
            (t(2), GroupKey::Folder(b.clone())),
            (t(3), GroupKey::Folder(a.clone())),
            (t(4), GroupKey::Folder(b.clone())),
        ];
        let key_of = |tab| keys.iter().find(|(t, _)| *t == tab).unwrap().1.clone();
        let order: Vec<_> = keys.iter().map(|(t, _)| *t).collect();
        assert_eq!(
            arrange(GroupBy::Folder, &order, key_of),
            [
                Group {
                    key: GroupKey::Folder(b),
                    tabs: vec![t(2), t(4)]
                },
                Group {
                    key: GroupKey::Folder(a),
                    tabs: vec![t(3)]
                },
                Group {
                    key: GroupKey::Other,
                    tabs: vec![t(1)]
                },
            ]
        );
    }

    /// 收起的组只露出当前 tab。
    #[test]
    fn collapsed_groups_hide_all_but_the_active_tab() {
        let groups = [
            Group {
                key: GroupKey::NeedsAttention,
                tabs: vec![t(3), t(5)],
            },
            Group {
                key: GroupKey::Other,
                tabs: vec![t(1), t(4)],
            },
        ];
        let shut: HashSet<GroupKey> = [GroupKey::Other].into();
        let collapsed = |k: &GroupKey| shut.contains(k);
        assert_eq!(visible(&groups, |_| false, None), [t(3), t(5), t(1), t(4)]);
        assert_eq!(visible(&groups, collapsed, Some(t(5))), [t(3), t(5)]);
        assert_eq!(visible(&groups, collapsed, Some(t(4))), [t(3), t(5), t(4)]);
    }

    /// 不重名只用目录名；重名往上加，加一级还重名就再加；家目录是 "~"，根是 "/"。
    #[test]
    fn folder_titles_grow_until_they_differ() {
        let home = Path::new("/Users/me");
        let titles = |paths: &[&str]| {
            let roots: Vec<_> = paths.iter().map(|p| root(p)).collect();
            folder_titles(&roots, Some(home))
        };
        assert_eq!(titles(&["/Users/me/src/kelp", "/opt/zed"]), ["kelp", "zed"]);
        assert_eq!(
            titles(&["/Users/me/a/kelp", "/Users/me/b/kelp", "/Users/me/c/other"]),
            ["kelp \u{2014} a", "kelp \u{2014} b", "other"]
        );
        assert_eq!(
            titles(&[
                "/Users/me/x/a/kelp",
                "/Users/me/y/a/kelp",
                "/Users/me/z/b/kelp"
            ]),
            ["kelp \u{2014} x/a", "kelp \u{2014} y/a", "kelp \u{2014} b"],
            "only the ones still alike grow"
        );
        assert_eq!(titles(&["/Users/me", "/"]), ["~", "/"]);
        assert_eq!(
            titles(&["/Users/me/kelp", "/opt/kelp", "/kelp"]),
            ["kelp \u{2014} ~", "kelp \u{2014} opt", "kelp \u{2014} /"]
        );
        assert_eq!(
            titles(&["/a/kelp", "/b/a/kelp"]),
            ["kelp \u{2014} /a", "kelp \u{2014} b/a"],
            "one runs out of names first"
        );
        assert_eq!(
            folder_titles(&[root("/Users/me/kelp")], None),
            ["kelp"],
            "no home directory"
        );
    }

    /// 按状态是固定的名字；按文件夹是目录名，重名的照 [`folder_titles`] 加上一级；没有目录的是
    /// Other。
    #[test]
    fn titles_follow_the_group_keys() {
        let g = |key: GroupKey| Group {
            key,
            tabs: vec![t(0)],
        };
        assert_eq!(
            titles(
                &[
                    g(GroupKey::NeedsAttention),
                    g(GroupKey::Working),
                    g(GroupKey::Other)
                ],
                None
            ),
            ["Needs Attention", "Working", "Other"]
        );
        assert_eq!(
            titles(
                &[
                    g(GroupKey::Folder(root("/a/kelp"))),
                    g(GroupKey::Folder(root("/b/kelp"))),
                    g(GroupKey::Other)
                ],
                None
            ),
            ["kelp \u{2014} a", "kelp \u{2014} b", "Other"]
        );
    }
}
