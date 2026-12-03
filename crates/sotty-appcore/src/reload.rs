//! 配置热重载（`docs/design/sotty-shell.md` §9.2）：监视配置文件和主题文件所在的目录，
//! 相关文件变了就通知主线程；主线程去抖 100 ms 后重读，比较新旧配置，只重建变了的部分。
//!
//! 这里放和窗口无关的部分：要盯哪些路径、事件和路径是否相关、去抖、新旧配置的差异。

use std::path::{Path, PathBuf};
use std::sync::{Arc, mpsc};
use std::thread;
use std::time::{Duration, Instant};

use log::warn;
use notify::{EventKind, RecursiveMode, Watcher as _};

use crate::config::Config;

/// 编辑器保存一次常常是好几步（先截断再写，或者写临时文件再改名），FSEvents 还会合并
/// 事件。最后一个事件之后再等这么久才重读。
pub const DEBOUNCE: Duration = Duration::from_millis(100);

/// 关心的文件和目录。每个路径同时记原样和解析过符号链接的样子：dotfiles 常把配置放成
/// 符号链接，FSEvents 按真实路径报事件（【推断】，见设计文档 §9.2）。
///
/// 比较两个 `Targets` 时也比较建的时候实际存在的目录：主题目录启动后才建时，路径没变，
/// 但要重新监视才盯得上它。
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Targets {
    files: Vec<PathBuf>,
    /// 这些目录里的任何 `.toml` 变了都算（用户主题目录）。
    toml_dirs: Vec<PathBuf>,
    /// 建的时候存在的目录，就是要监视的目录。
    existing: Vec<PathBuf>,
}

impl Targets {
    /// `config` 是配置文件，`theme_files` 是当前引用的绝对路径主题，`themes_dir` 是用户主题目录。
    pub fn new(config: &Path, theme_files: &[PathBuf], themes_dir: Option<&Path>) -> Self {
        let mut t = Targets::default();
        for file in std::iter::once(config).chain(theme_files.iter().map(PathBuf::as_path)) {
            push_unique(&mut t.files, file.to_path_buf());
            if let Some(real) = real_path(file) {
                push_unique(&mut t.files, real);
            }
        }
        if let Some(dir) = themes_dir {
            push_unique(&mut t.toml_dirs, dir.to_path_buf());
            if let Ok(real) = dir.canonicalize() {
                push_unique(&mut t.toml_dirs, real);
            }
        }
        for file in &t.files {
            if let Some(parent) = file.parent() {
                push_unique(&mut t.existing, parent.to_path_buf());
            }
        }
        for dir in &t.toml_dirs {
            push_unique(&mut t.existing, dir.clone());
        }
        t.existing.retain(|d| d.is_dir());
        t
    }

    /// 要监视的目录（不递归）：每个文件所在的目录，加上主题目录。建 `Targets` 时不存在的
    /// 目录跳过。
    pub fn dirs(&self) -> Vec<PathBuf> {
        self.existing.clone()
    }

    /// 事件里的这个路径是不是我们关心的文件。目录里别的文件（比如 Sotty 自己写的会话记录）
    /// 不算，免得自己触发重载。主题目录本身被建出来也算：重载之后才会重新监视，盯上它。
    pub fn matches(&self, path: &Path) -> bool {
        if self.files.iter().any(|f| f == path) || self.toml_dirs.iter().any(|d| d == path) {
            return true;
        }
        path.extension().is_some_and(|e| e == "toml")
            && path
                .parent()
                .is_some_and(|p| self.toml_dirs.iter().any(|d| d == p))
    }
}

fn push_unique(list: &mut Vec<PathBuf>, path: PathBuf) {
    if !list.contains(&path) {
        list.push(path);
    }
}

/// 文件解析过符号链接后的真实路径。文件还不存在（或者刚被改名替换掉）时，用父目录的
/// 真实路径接上文件名。
fn real_path(file: &Path) -> Option<PathBuf> {
    file.canonicalize().ok().or_else(|| {
        let parent = file.parent()?.canonicalize().ok()?;
        Some(parent.join(file.file_name()?))
    })
}

/// 只读不改的事件（打开、读取）不算变化。
fn is_change(kind: &EventKind) -> bool {
    !matches!(kind, EventKind::Access(_))
}

/// 运行中的监视。drop 后停止。只在 [`WatchThread`] 的线程上建和放。
struct Watcher {
    _inner: notify::RecommendedWatcher,
}

/// 开始监视。`on_change` 在 notify 的线程上调用，只应该给主线程发个消息。一个目录也
/// 盯不上时返回 None，这时只能靠菜单里的 Reload Configuration。
///
/// 【限制】启动时配置目录还不存在，之后才建的，盯不到；手动重载一次（菜单）或者重启后才会
/// 盯上。主题目录后建的没有这个问题：建目录的事件会触发重载，重载后重新监视。
fn watch(targets: Targets, on_change: impl Fn() + Send + 'static) -> Option<Watcher> {
    let dirs = targets.dirs();
    let handler = move |event: notify::Result<notify::Event>| match event {
        Ok(event) if is_change(&event.kind) && event.paths.iter().any(|p| targets.matches(p)) => {
            on_change()
        }
        Ok(_) => {}
        Err(err) => warn!("config watcher: {err}"),
    };
    let mut inner = match notify::recommended_watcher(handler) {
        Ok(inner) => inner,
        Err(err) => {
            warn!("cannot watch the config: {err}");
            return None;
        }
    };
    let mut watching = 0;
    for dir in &dirs {
        match inner.watch(dir, RecursiveMode::NonRecursive) {
            Ok(()) => watching += 1,
            Err(err) => warn!("cannot watch {}: {err}", dir.display()),
        }
    }
    (watching > 0).then_some(Watcher { _inner: inner })
}

/// 线程名，日志和测试里认它。
pub const WATCH_THREAD: &str = "sotty-config-watch";

/// 在单独的线程上建、换、放掉 [`Watcher`]，主线程只发一条消息、不等。notify 8.2 在 macOS 上
/// 每次 `watch` 都要 join 旧的 FSEvents 线程、等新线程起好，`Watcher` drop 时也要 join
/// （notify 的 `src/fsevent.rs`），放在主线程上会让 user-interactive 的主线程等 Default QoS 的
/// 线程（sotty-shell.md §9.2）。
///
/// 发送端（这个结构体）drop 以后，线程放掉手上的监视再退出；没有人 join 它。
pub struct WatchThread {
    tx: mpsc::Sender<Targets>,
    thread: thread::JoinHandle<()>,
}

#[cfg(test)]
thread_local! {
    /// 这个线程上 [`WatchThread::spawn`] 起过几次线程，测试数重起的次数。
    pub(crate) static SPAWNS: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
    /// 设上以后，这个线程上 [`WatchThread::spawn`] 交出的都是已经没了的线程（模拟 panic）。
    pub(crate) static SPAWN_DEAD: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
}

impl WatchThread {
    /// 起线程。`on_change` 在 notify 的线程上调用，只应该给主线程发个消息。线程起不来时
    /// 返回 None，记一条 warn，这时只能靠菜单的 Reload Configuration。
    pub fn spawn(on_change: impl Fn() + Send + Sync + 'static) -> Option<WatchThread> {
        #[cfg(test)]
        {
            SPAWNS.with(|n| n.set(n.get() + 1));
            if SPAWN_DEAD.with(std::cell::Cell::get) {
                return Some(Self::dead());
            }
        }
        let on_change: Arc<dyn Fn() + Send + Sync> = Arc::new(on_change);
        let (tx, rx) = mpsc::channel::<Targets>();
        let spawned = thread::Builder::new()
            .name(WATCH_THREAD.into())
            .spawn(move || {
                let mut current: Option<(Targets, Watcher)> = None;
                for targets in rx {
                    // 路径没变、也盯上了：不重建。上次一个目录也没盯上的，同样的路径再试一次。
                    if current.as_ref().is_some_and(|(t, _)| *t == targets) {
                        continue;
                    }
                    let on_change = on_change.clone();
                    let next = watch(targets.clone(), move || on_change())
                        .map(|watcher| (targets, watcher));
                    // 先建新的再放旧的：中间不漏事件，两个都开着时多报的一次由去抖合并。
                    drop(std::mem::replace(&mut current, next));
                }
            });
        match spawned {
            Ok(thread) => Some(WatchThread { tx, thread }),
            Err(err) => {
                warn!("cannot start the config watcher thread: {err}");
                None
            }
        }
    }

    /// 改成监视 `targets`，和正在监视的一样时线程那边什么也不做。不等线程做完。发不出去时
    /// 返回 false：线程只会在发送端 drop 之后退出，发不出去只可能是它 panic 了。
    #[must_use]
    pub fn watch(&self, targets: Targets) -> bool {
        self.tx.send(targets).is_ok()
    }

    /// 已经没了的线程（测试模拟线程 panic）。
    #[cfg(test)]
    pub(crate) fn dead() -> WatchThread {
        let (tx, rx) = mpsc::channel();
        drop(rx);
        let thread = thread::Builder::new()
            .name(WATCH_THREAD.into())
            .spawn(|| {})
            .unwrap();
        WatchThread { tx, thread }
    }

    /// 放掉发送端（Session 释放时也是这样），交出线程，测试看它退出了没有。
    #[cfg(test)]
    fn close(self) -> thread::JoinHandle<()> {
        let WatchThread { tx, thread } = self;
        drop(tx);
        thread
    }

    /// 线程名，测试核对用。
    pub fn thread_name(&self) -> Option<&str> {
        self.thread.thread().name()
    }
}

/// 去抖：每来一个事件就把重读的时间往后推。
#[derive(Debug, Default)]
pub struct Debounce {
    due: Option<Instant>,
}

impl Debounce {
    pub fn poke(&mut self, now: Instant) {
        self.due = Some(now + DEBOUNCE);
    }

    pub fn due(&self) -> Option<Instant> {
        self.due
    }

    /// 到点了就清掉并返回 true。
    pub fn take_due(&mut self, now: Instant) -> bool {
        if self.due.is_some_and(|t| t <= now) {
            self.due = None;
            true
        } else {
            false
        }
    }
}

/// 新旧配置之间哪些部分变了。
#[derive(Debug, Default, PartialEq, Eq)]
pub struct Changes {
    /// 字号。运行时用 Cmd+=/- 调过的字号只在它变了时才被覆盖（设计文档 §9.2）。
    pub font_size: bool,
    /// 字体族、回退列表：要重建字体。
    pub font_face: bool,
    pub cell_height: bool,
    /// 笔画加粗：要重新光栅化字形。
    pub thicken: bool,
    pub theme: bool,
    pub text: bool,
    /// `[cursor]`（光标闪烁和形状）。
    pub cursor: bool,
    pub window: bool,
}

impl Changes {
    pub fn between(old: &Config, new: &Config) -> Self {
        Changes {
            font_size: old.font.size != new.font.size,
            font_face: old.font.family != new.font.family || old.font.fallback != new.font.fallback,
            cell_height: old.font.cell_height != new.font.cell_height,
            thicken: old.font.thicken != new.font.thicken,
            theme: old.theme != new.theme || old.colors != new.colors,
            text: old.text != new.text,
            cursor: old.cursor != new.cursor,
            window: old.window != new.window,
        }
    }
}

/// 要不要再弹一次问题提示：有上次没提示过的问题才弹，免得每保存一次就弹一次。只是少了
/// 几条（比如启动时报过的缺字体，字体设置没变时重载不会再报）不算新问题。手动重载时总要
/// 有回应，有问题就弹。
pub fn should_report(problems: &[String], last: &[String], manual: bool) -> bool {
    !problems.is_empty() && (manual || problems.iter().any(|p| !last.contains(p)))
}

/// 系统换了明暗、主题重新选过之后，上次提示过的问题应该是什么样：去掉旧主题的问题，接上
/// 新主题的问题，配置本身的问题不动。这样它和重载时的问题列表口径一样，下次保存配置时
/// 同样的问题不会再弹一次。
pub fn replace_theme_problems(
    reported: &[String],
    old_theme: &[String],
    new_theme: &[String],
) -> Vec<String> {
    let mut out: Vec<String> = reported
        .iter()
        .filter(|p| !old_theme.contains(p))
        .cloned()
        .collect();
    out.extend(new_theme.iter().cloned());
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::chrome::TabPlacement;
    use crate::config::ThemeSpec;

    #[test]
    fn appearance_changes_swap_only_the_theme_problems() {
        let s = |v: &[&str]| v.iter().map(|p| (*p).to_owned()).collect::<Vec<_>>();
        let reported = s(&[
            "font.size: bad",
            "theme `Night` was not found; using Sotty Dark",
        ]);
        let dark = s(&["theme `Night` was not found; using Sotty Dark"]);
        // 切到浅色，浅色那边没问题：只剩配置的问题。
        let light = replace_theme_problems(&reported, &dark, &[]);
        assert_eq!(light, s(&["font.size: bad"]));
        // 再切回深色：和最初一样，重载时同样的列表不会再弹。
        let back = replace_theme_problems(&light, &[], &dark);
        assert_eq!(back, reported);
        assert!(!should_report(&back, &reported, false));
    }

    #[test]
    fn only_the_watched_files_match() {
        let tmp = tempfile::tempdir().unwrap();
        let dir = tmp.path().canonicalize().unwrap();
        let config = dir.join("config.toml");
        let themes = dir.join("themes");
        std::fs::create_dir(&themes).unwrap();
        let t = Targets::new(&config, &[], Some(&themes));
        assert!(t.matches(&config));
        assert!(t.matches(&themes.join("nord.toml")));
        // 同目录下别的文件（Sotty 自己写的会话记录、编辑器的备份）不触发
        assert!(!t.matches(&dir.join("sessions.json")));
        assert!(!t.matches(&dir.join("config.toml~")));
        // create_template 的临时文件
        assert!(!t.matches(&dir.join(".config.toml.sotty-import-1-1")));
        assert!(!t.matches(&themes.join("README.md")));
        assert!(!t.matches(&themes.join("sub/nord.toml")));
        assert_eq!(t.dirs(), [dir.clone(), themes.clone()]);
    }

    #[test]
    #[cfg(unix)]
    fn symlinked_config_watches_the_real_directory() {
        let tmp = tempfile::tempdir().unwrap();
        let root = tmp.path().canonicalize().unwrap();
        let dotfiles = root.join("dotfiles");
        let home = root.join("config");
        std::fs::create_dir_all(&dotfiles).unwrap();
        std::fs::create_dir_all(&home).unwrap();
        let real = dotfiles.join("sotty.toml");
        std::fs::write(&real, "").unwrap();
        let link = home.join("config.toml");
        std::os::unix::fs::symlink(&real, &link).unwrap();

        let t = Targets::new(&link, &[], None);
        assert!(t.matches(&link));
        assert!(t.matches(&real), "edits in the dotfiles repo");
        assert_eq!(t.dirs(), [home, dotfiles]);
    }

    #[test]
    fn missing_directories_are_skipped() {
        let tmp = tempfile::tempdir().unwrap();
        let config = tmp.path().join("no/such/dir/config.toml");
        let t = Targets::new(&config, &[], Some(&tmp.path().join("themes")));
        assert!(t.dirs().is_empty());
        // 文件还不存在也能匹配（之后才建的）
        assert!(t.matches(&config));
    }

    /// 启动时配置目录在、themes/ 还没建。建了之后重新算出的 `Targets` 要和原来不同，
    /// `watch_config` 才会重新监视；建目录这件事本身也要触发重载。
    #[test]
    fn themes_directory_created_later_is_picked_up() {
        let tmp = tempfile::tempdir().unwrap();
        let dir = tmp.path().canonicalize().unwrap();
        let config = dir.join("config.toml");
        let themes = dir.join("themes");
        let before = Targets::new(&config, &[], Some(&themes));
        assert_eq!(before.dirs(), std::slice::from_ref(&dir));

        std::fs::create_dir(&themes).unwrap();
        assert!(
            before.matches(&themes),
            "creating themes/ triggers a reload"
        );
        let after = Targets::new(&config, &[], Some(&themes));
        assert_ne!(after, before);
        assert_eq!(after.dirs(), [dir, themes]);
    }

    #[test]
    fn absolute_theme_files_are_watched() {
        let tmp = tempfile::tempdir().unwrap();
        let dir = tmp.path().canonicalize().unwrap();
        let theme = dir.join("elsewhere/mine.toml");
        std::fs::create_dir_all(theme.parent().unwrap()).unwrap();
        let t = Targets::new(&dir.join("config.toml"), std::slice::from_ref(&theme), None);
        assert!(t.matches(&theme));
        assert!(t.dirs().contains(&dir.join("elsewhere")));
    }

    /// 真的起一个 notify 监视（macOS 上是 FSEvents），确认改配置会报、改旁边的文件不报。
    #[test]
    fn watcher_reports_config_edits_only() {
        let tmp = tempfile::tempdir().unwrap();
        let dir = tmp.path().canonicalize().unwrap();
        let config = dir.join("config.toml");
        std::fs::write(&config, "").unwrap();
        let (tx, rx) = std::sync::mpsc::channel();
        let tx = std::sync::Mutex::new(tx);
        let _watcher = watch(Targets::new(&config, &[], None), move || {
            let _ = tx.lock().unwrap().send(());
        })
        .expect("watching a temp dir");
        // FSEvents 刚建流时可能把之前的事件也报上来，先等它安静下来。
        std::thread::sleep(Duration::from_millis(300));
        while rx.try_recv().is_ok() {}

        std::fs::write(dir.join("sessions.json"), "{}").unwrap();
        assert!(
            rx.recv_timeout(Duration::from_millis(500)).is_err(),
            "unrelated file triggered a reload"
        );
        // 编辑器常见的保存方式：写临时文件再改名盖过去。
        let tmp_file = dir.join(".config.toml.swp");
        std::fs::write(&tmp_file, "[font]\nsize = 14\n").unwrap();
        std::fs::rename(&tmp_file, &config).unwrap();
        rx.recv_timeout(Duration::from_secs(5))
            .expect("config edit was reported");
    }

    /// 监视线程：按发来的路径监视，换了主题文件以后盯新的、不再盯旧的。线程做完了不回话，监视
    /// 建好之前写的收不到（sotty-shell.md §9.2 的限制），所以一直写到收到为止，不按固定的时间
    /// 等：负载高时 FSEvents 起得慢，固定等 300 ms 偶尔不够。
    #[test]
    fn the_watch_thread_follows_new_targets() {
        let tmp = tempfile::tempdir().unwrap();
        let dir = tmp.path().canonicalize().unwrap();
        let config = dir.join("config.toml");
        let (old, new) = (dir.join("a/theme.toml"), dir.join("b/theme.toml"));
        for file in [&config, &old, &new] {
            std::fs::create_dir_all(file.parent().unwrap()).unwrap();
            std::fs::write(file, "").unwrap();
        }
        let (tx, rx) = std::sync::mpsc::channel();
        let thread = WatchThread::spawn(move || {
            let _ = tx.send(());
        })
        .expect("spawning the watch thread");
        assert_eq!(thread.thread_name(), Some(WATCH_THREAD));
        let reported = |file: &Path, what: &str| {
            let deadline = Instant::now() + Duration::from_secs(10);
            for n in 0.. {
                assert!(Instant::now() < deadline, "{what} was not reported");
                std::fs::write(file, format!("# {n}\n")).unwrap();
                if rx.recv_timeout(Duration::from_millis(100)).is_ok() {
                    break;
                }
            }
            // 一次写可能报好几个事件，等它们都到了再往下。
            std::thread::sleep(Duration::from_millis(300));
            while rx.try_recv().is_ok() {}
        };

        assert!(thread.watch(Targets::new(&config, std::slice::from_ref(&old), None)));
        reported(&old, "the first theme file");

        assert!(thread.watch(Targets::new(&config, std::slice::from_ref(&new), None)));
        // 新文件报上来时新的监视已经建好；旧的在线程的同一步里紧跟着放掉了。
        reported(&new, "the new theme file");
        std::fs::write(&old, "").unwrap();
        assert!(
            rx.recv_timeout(Duration::from_millis(500)).is_err(),
            "the old theme file is still watched"
        );
    }

    /// 发送端 drop 以后（Session 释放时），监视线程放掉监视、自己退出。
    #[test]
    fn the_watch_thread_exits_when_its_sender_is_dropped() {
        let tmp = tempfile::tempdir().unwrap();
        let config = tmp.path().canonicalize().unwrap().join("config.toml");
        std::fs::write(&config, "").unwrap();
        let thread = WatchThread::spawn(|| {}).expect("spawning the watch thread");
        assert!(thread.watch(Targets::new(&config, &[], None)));
        let thread = thread.close();
        let deadline = Instant::now() + Duration::from_secs(5);
        while !thread.is_finished() {
            assert!(
                Instant::now() < deadline,
                "the watch thread is still running"
            );
            std::thread::sleep(Duration::from_millis(10));
        }
    }

    #[test]
    fn debounce_waits_for_the_last_event() {
        let t0 = Instant::now();
        let mut d = Debounce::default();
        assert!(!d.take_due(t0));
        d.poke(t0);
        d.poke(t0 + Duration::from_millis(60));
        assert!(!d.take_due(t0 + Duration::from_millis(120)), "pushed back");
        assert_eq!(d.due(), Some(t0 + Duration::from_millis(160)));
        assert!(d.take_due(t0 + Duration::from_millis(160)));
        assert!(!d.take_due(t0 + Duration::from_millis(200)), "only once");
        assert_eq!(d.due(), None);
    }

    #[test]
    fn changes_are_per_part() {
        let old = Config::default();
        assert_eq!(Changes::between(&old, &old), Changes::default());

        let mut new = old.clone();
        new.font.size = 15.0;
        assert_eq!(
            Changes::between(&old, &new),
            Changes {
                font_size: true,
                ..Changes::default()
            }
        );
        let mut new = old.clone();
        new.font.fallback.push("PingFang SC".into());
        new.window.tab_position = TabPlacement::Left;
        assert_eq!(
            Changes::between(&old, &new),
            Changes {
                font_face: true,
                window: true,
                ..Changes::default()
            }
        );
        let mut new = old.clone();
        new.theme = ThemeSpec::Fixed("Nord".into());
        assert!(Changes::between(&old, &new).theme);
        let mut new = old.clone();
        new.colors.insert("ui".into(), toml::Table::new().into());
        assert!(Changes::between(&old, &new).theme);
        let mut new = old.clone();
        new.text.bold_is_bright = true;
        assert!(Changes::between(&old, &new).text);
        let mut new = old.clone();
        new.cursor.blink = false;
        assert_eq!(
            Changes::between(&old, &new),
            Changes {
                cursor: true,
                ..Changes::default()
            }
        );
        let mut new = old.clone();
        new.font.cell_height = 1.2;
        assert_eq!(
            Changes::between(&old, &new),
            Changes {
                cell_height: true,
                ..Changes::default()
            }
        );
        let mut new = old.clone();
        new.font.thicken = true;
        assert_eq!(
            Changes::between(&old, &new),
            Changes {
                thicken: true,
                ..Changes::default()
            }
        );
    }

    #[test]
    fn repeated_problems_are_not_reported_again() {
        let a = vec!["font.size should be a number; using the default".to_owned()];
        assert!(should_report(&a, &[], false));
        assert!(
            !should_report(&a, &a, false),
            "same problems after another save"
        );
        assert!(should_report(&a, &a, true), "manual reload always answers");
        // 启动时还报了缺字体；重载时字体没变，只剩配置的问题，不是新问题。
        let font = "Font not found: Foo, using Menlo".to_owned();
        let startup = [a.clone(), vec![font.clone()]].concat();
        assert!(!should_report(&a, &startup, false), "fewer problems");
        // 字体换不上时每次保存都会再报一次同样的问题。
        let font = vec![font];
        assert!(!should_report(&font, &font, false));
        let b = vec!["theme: no theme named \"x\"".to_owned()];
        assert!(
            should_report(&[a.clone(), b].concat(), &a, false),
            "one new problem"
        );
        assert!(!should_report(&[], &a, true), "nothing to report");
    }
}
