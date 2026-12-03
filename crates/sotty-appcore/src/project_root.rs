//! 按文件夹分组时 tab 的项目根（`docs/design/sidebar-groups.md` §4）：从 cwd 往上找 `.git`，
//! 目录或文件都算（worktree 和 submodule 的 `.git` 是文件），找到的那一层就是项目根，一直找不到
//! 就用 cwd 本身。
//!
//! 每一层要 stat 一次，网络盘上可能卡住，所以在一个常驻的后台线程里找（[`Finder`]），结果交给
//! `deliver`（Session 里是发进主线程队列）。主线程按 cwd 记下结果（[`Roots`]），只在 cwd 变了时
//! 再找；还没找完时 tab 留在上一次的组里。

use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::sync::{Arc, mpsc};

use crate::tabs::TabId;

/// `cwd` 的项目根。会 stat `cwd` 和它上面的每一层，不要在主线程上调。
pub fn find(cwd: &Path) -> PathBuf {
    cwd.ancestors()
        .find(|dir| dir.join(".git").symlink_metadata().is_ok())
        .unwrap_or(cwd)
        .to_path_buf()
}

/// 找项目根的后台线程，按收到的顺序一个一个找。一处 stat 卡住时后面的跟着等，那些 tab 留在
/// 原来的组里。Finder drop 后线程找完手上的就退出。
pub struct Finder {
    tx: mpsc::Sender<Arc<Path>>,
}

impl Finder {
    /// 起线程。每找完一个调一次 `deliver(cwd, 项目根)`。
    pub fn start(deliver: impl Fn(Arc<Path>, Arc<Path>) + Send + 'static) -> std::io::Result<Self> {
        let (tx, rx) = mpsc::channel::<Arc<Path>>();
        std::thread::Builder::new()
            .name("sotty-project-root".into())
            .spawn(move || {
                for cwd in rx {
                    let root = Arc::from(find(&cwd));
                    deliver(cwd, root);
                }
            })?;
        Ok(Finder { tx })
    }

    /// 交给线程去找。线程已经没了时返回 false。
    pub fn send(&self, cwd: Arc<Path>) -> bool {
        self.tx.send(cwd).is_ok()
    }
}

/// 主线程这头：找过的结果、在找的 cwd，和每个 tab 上一次用的项目根。
#[derive(Debug, Default)]
pub struct Roots {
    known: HashMap<Arc<Path>, Arc<Path>>,
    pending: HashSet<Arc<Path>>,
    /// 焦点 pane 的 cwd 换了、新的还没找完时，tab 用这里的（没有就是 None，归 Other）。
    last: HashMap<TabId, Option<Arc<Path>>>,
}

impl Roots {
    /// `tab` 现在的项目根，`cwd` 是它的焦点 pane 报的本机目录，没有时是 None。找过的直接给；
    /// 没找过的放进 `wanted`（不在找、还没放过的才放），先给上一次的。
    pub fn of_tab(
        &mut self,
        tab: TabId,
        cwd: Option<&Arc<Path>>,
        wanted: &mut Vec<Arc<Path>>,
    ) -> Option<Arc<Path>> {
        let root = match cwd {
            None => None,
            Some(cwd) => match self.known.get(cwd) {
                Some(root) => Some(root.clone()),
                None => {
                    if !self.pending.contains(cwd) && !wanted.contains(cwd) {
                        wanted.push(cwd.clone());
                    }
                    return self.last.get(&tab).cloned().flatten();
                }
            },
        };
        self.last.insert(tab, root.clone());
        root
    }

    /// 已经交给 [`Finder`] 了。
    pub fn sent(&mut self, cwd: Arc<Path>) {
        self.pending.insert(cwd);
    }

    /// 找完了。不在等的（用它的 pane 都换了目录、线程换过）丢掉，返回 false。
    pub fn arrived(&mut self, cwd: Arc<Path>, root: Arc<Path>) -> bool {
        if !self.pending.remove(&cwd) {
            return false;
        }
        self.known.insert(cwd, root);
        true
    }

    /// 找的线程没了：在等的都作废，下次用到时重新找。
    pub fn lost(&mut self) {
        self.pending.clear();
    }

    /// 只留 `used` 的 cwd：没有 pane 在那里了，回来时重新找（中间可能 `git init` 过）。
    pub fn retain(&mut self, used: impl Fn(&Path) -> bool) {
        self.known.retain(|cwd, _| used(cwd));
        self.pending.retain(|cwd| used(cwd));
    }

    /// 新开的 `tab` 从 `dir` 起 shell，来源是 `from`：`dir` 在 `from` 上一次的项目根下面时，
    /// 先用这个项目根，找到 `dir` 的以前不落进 Other。不在下面（拖进来别处的目录）不继承：先在
    /// 来源的组里出现再跳走更怪。
    pub fn inherit(&mut self, tab: TabId, from: TabId, dir: &Path) {
        if let Some(Some(root)) = self.last.get(&from)
            && dir.starts_with(root)
        {
            self.last.insert(tab, Some(root.clone()));
        }
    }

    /// `tab` 上一次用的项目根（存进恢复数据）。
    pub fn last_of(&self, tab: TabId) -> Option<&Arc<Path>> {
        self.last.get(&tab)?.as_ref()
    }

    /// 恢复出来的 `tab` 先用存下的项目根，后台找到它现在的以前不落进 Other。找到以后由
    /// [`Roots::of_tab`] 照常换掉。
    pub fn seed(&mut self, tab: TabId, root: Arc<Path>) {
        self.last.insert(tab, Some(root));
    }

    /// tab 关掉了。
    pub fn forget(&mut self, tab: TabId) {
        self.last.remove(&tab);
    }

    /// 记着 `cwd` 的项目根（测试看没人用的删掉没有）。
    #[cfg(test)]
    pub fn knows(&self, cwd: &Path) -> bool {
        self.known.contains_key(cwd)
    }

    /// 记着几个 tab 上一次的项目根（测试看 tab 关掉以后删干净没有）。
    #[cfg(test)]
    pub fn tabs(&self) -> usize {
        self.last.len()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::tabs::TabIds;
    use std::time::Duration;

    fn path(p: &Path) -> Arc<Path> {
        Arc::from(p)
    }

    /// 新 tab 只在新目录落在来源 tab 的项目根里面时继承，按整段目录名比：/w/a 下面有 /w/a/src，
    /// 没有 /w/ab。
    #[test]
    fn a_new_tab_inherits_only_below_the_root() {
        let mut ids = TabIds::default();
        let from = ids.alloc();
        let mut roots = Roots::default();
        let root = path(Path::new("/w/a"));
        roots.last.insert(from, Some(root.clone()));
        let mut inherit = |roots: &mut Roots, dir: &str| {
            let tab = ids.alloc();
            roots.inherit(tab, from, Path::new(dir));
            roots.last.get(&tab).cloned().flatten()
        };
        assert_eq!(inherit(&mut roots, "/w/a"), Some(root.clone()));
        assert_eq!(inherit(&mut roots, "/w/a/src"), Some(root.clone()));
        assert_eq!(
            inherit(&mut roots, "/w/ab"),
            None,
            "a sibling with the same prefix"
        );
        assert_eq!(inherit(&mut roots, "/w"), None);
        // 来源 tab 自己还没有项目根：不继承。
        roots.last.insert(from, None);
        assert_eq!(inherit(&mut roots, "/w/a/src"), None);
    }

    /// `.git` 是目录或文件都算，找最近的那一层；一直没有就用 cwd 本身。
    #[test]
    fn the_nearest_git_marks_the_root() {
        let dir = tempfile::tempdir().unwrap();
        let repo = dir.path().join("repo");
        let deep = repo.join("src/a");
        std::fs::create_dir_all(&deep).unwrap();
        assert_eq!(find(&deep), deep, "no .git anywhere above");
        std::fs::create_dir(repo.join(".git")).unwrap();
        assert_eq!(find(&deep), repo);
        assert_eq!(find(&repo), repo);
        let sub = repo.join("src");
        std::fs::write(sub.join(".git"), "gitdir: ../.git/modules/src\n").unwrap();
        assert_eq!(find(&deep), sub, "a .git file counts");
        let gone = dir.path().join("gone");
        assert_eq!(find(&gone), gone, "a missing directory is its own root");
    }

    #[test]
    fn the_finder_delivers_in_order() {
        let dir = tempfile::tempdir().unwrap();
        let repo = dir.path().join("repo");
        std::fs::create_dir_all(repo.join(".git")).unwrap();
        std::fs::create_dir_all(repo.join("src")).unwrap();
        let (tx, rx) = mpsc::channel();
        let finder = Finder::start(move |cwd, root| tx.send((cwd, root)).unwrap()).unwrap();
        let a = path(&repo.join("src"));
        let b = path(dir.path());
        assert!(finder.send(a.clone()));
        assert!(finder.send(b.clone()));
        let got: Vec<_> = (0..2)
            .map(|_| rx.recv_timeout(Duration::from_secs(5)).unwrap())
            .collect();
        assert_eq!(got, [(a, path(&repo)), (b.clone(), b)]);
    }

    /// 没找完时 tab 留在上一次的项目根，新 tab 是 None；同一个 cwd 只找一次。
    #[test]
    fn a_tab_keeps_its_root_until_the_new_one_arrives() {
        let mut ids = TabIds::default();
        let (t1, t2) = (ids.alloc(), ids.alloc());
        let mut roots = Roots::default();
        let a = path(Path::new("/w/a/src"));
        let a_root = path(Path::new("/w/a"));
        let b = path(Path::new("/w/b"));

        let mut wanted = Vec::new();
        assert_eq!(roots.of_tab(t1, Some(&a), &mut wanted), None);
        assert_eq!(roots.of_tab(t2, Some(&a), &mut wanted), None);
        assert_eq!(wanted, std::slice::from_ref(&a), "asked once");
        roots.sent(a.clone());
        let mut again = Vec::new();
        roots.of_tab(t1, Some(&a), &mut again);
        assert!(again.is_empty(), "already being found");

        assert!(roots.arrived(a.clone(), a_root.clone()));
        let mut wanted = Vec::new();
        assert_eq!(
            roots.of_tab(t1, Some(&a), &mut wanted),
            Some(a_root.clone())
        );
        assert!(wanted.is_empty());

        assert_eq!(
            roots.of_tab(t1, Some(&b), &mut wanted),
            Some(a_root.clone()),
            "stays until b is found"
        );
        assert_eq!(wanted, std::slice::from_ref(&b));
        assert_eq!(roots.of_tab(t1, None, &mut wanted), None, "no local cwd");
        assert_eq!(roots.of_tab(t1, Some(&b), &mut wanted), None);

        roots.forget(t2);
        assert_eq!(roots.of_tab(t2, Some(&b), &mut Vec::new()), None);
    }

    /// 没在等的结果丢掉；线程没了时在等的作废，再用到时重新找；没人用的 cwd 下次重新找。
    #[test]
    fn stale_results_are_dropped() {
        let mut ids = TabIds::default();
        let t = ids.alloc();
        let mut roots = Roots::default();
        let a = path(Path::new("/w/a"));
        assert!(!roots.arrived(a.clone(), a.clone()), "never asked");

        roots.sent(a.clone());
        roots.lost();
        assert!(!roots.arrived(a.clone(), a.clone()), "the finder was lost");
        let mut wanted = Vec::new();
        roots.of_tab(t, Some(&a), &mut wanted);
        assert_eq!(wanted, std::slice::from_ref(&a), "asked again");

        roots.sent(a.clone());
        roots.retain(|_| false);
        assert!(!roots.arrived(a.clone(), a.clone()), "nobody is there now");

        roots.sent(a.clone());
        assert!(roots.arrived(a.clone(), a.clone()));
        roots.retain(|cwd| cwd != &*a);
        let mut wanted = Vec::new();
        roots.of_tab(t, Some(&a), &mut wanted);
        assert_eq!(wanted, [a], "found again after everyone left");
    }
}
