//! 查找（S1）：一个窗口一份的查找状态，和在后台线程上扫 scrollback 的任务。接口见 sotty.h 的
//! `SOTTY_EFFECT_FIND_*`，内核那一半见 `docs/design/sotty-vt-search.md`。
//!
//! 状态（查询串、匹配、当前项）都在主线程的 [`FindState`] 里。后台线程只拿 [`Job`] 里的东西，
//! 一块一块地调内核的 `find`，每次调用只持一次锁（内核按工作量预算限住，约 5 ms 以内），块与块
//! 之间放锁，结果经主线程队列交回（[`Reply`]）。一个 app 一个后台线程（[`Worker`]），新任务一来，
//! 同一个窗口的旧任务在下一块之前就停。

use std::ops::Range;
use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::mpsc;

use log::debug;
use sotty_core::{FindOutcome, GridPos, SearchMatch, SearchQuery, SearchSpace};
use sotty_render::FindSpan;

use crate::pane::SharedCore;

/// 一个查找会话最多留多少处匹配。到了就不再扫，在这些里循环。
pub const MAX_MATCHES: usize = 1000;

/// 内核的查询串上限：折过大小写以后的码点数（Unicode scalar）。超过的什么都不匹配。
const MAX_QUERY_CHARS: usize = 4096;

/// 一次交回多少行的结果。每次 `find` 调用的工作量由内核限住，这里只决定多久交回一批：离视口近的
/// 先到，当前项早点定下来。
const CHUNK_ROWS: u64 = 2000;

/// 每次 `find` 调用最多报多少处（sotty-vt-search.md §0 第 4 条）。
const PER_CALL: usize = 256;

/// 查询串太长，内核什么都不会匹配：查找栏要显示 "Text Too Long"，不能只显示没有匹配。和内核一样
/// 先按字节数拒绝，粘贴进来几 MB 的文字不用整个折一遍。
pub fn too_long(text: &str, case_sensitive: bool) -> bool {
    if text.len() > 4 * MAX_QUERY_CHARS {
        return true;
    }
    let chars: usize = if case_sensitive {
        text.chars().count()
    } else {
        text.chars().map(|c| c.to_lowercase().count()).sum()
    };
    chars > MAX_QUERY_CHARS
}

/// 后台任务扫哪里。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Scan {
    /// 整个重扫：先从 `bottom`（视口最后一行的稳定行号）往上，再扫它下面的。
    Full { bottom: u64 },
    /// 有新输出：从 `row`（上次的 `live_from`）扫到最新一行。`layout` 和现在的不一样时退成整个重扫。
    From { row: u64, layout: u64, bottom: u64 },
}

/// 交给后台线程的一次扫描。
pub struct Job {
    pub id: u64,
    /// 这个窗口最新的任务编号：和 `id` 不一样了就是被新任务换掉了，下一块之前停。
    pub latest: Arc<AtomicU64>,
    pub core: SharedCore,
    pub text: String,
    pub case_sensitive: bool,
    pub scan: Scan,
    /// 最多再找多少处（[`MAX_MATCHES`] 减去留下来的）。
    pub limit: usize,
    /// `limit` 里算作留下来的旧匹配的起点行，排好的。扫的时候才知道哪些修剪掉了（比 `space.first`
    /// 小），退成整个重扫时全部作废：作废的让回给 `limit`。
    pub kept: Vec<u64>,
}

impl Job {
    fn cancelled(&self) -> bool {
        self.latest.load(Ordering::Relaxed) != self.id
    }
}

/// 后台线程交回来的。按这个顺序到：一个或几个 `Begin`（扫到一半布局变了会从头再来）、若干
/// `Chunk`、最后一个 `End` 或 `Nothing`。被换掉的任务可能在中途停下，什么都不再发。
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Reply {
    /// 这次扫的范围。`full`：整个重扫，之前的匹配全部作废。否则作废的是起点 `>= from` 和起点
    /// `< space.first` 的（修剪掉了）。
    Begin {
        space: SearchSpace,
        full: bool,
        from: u64,
    },
    /// 一块的结果，按位置排好；块和块不重叠。`up`：往上扫那一段的，离视口近的块先到。
    Chunk { up: bool, matches: Vec<SearchMatch> },
    /// 扫完了。`missed`：到了上限，有没交回的匹配（没扫到的、扫到了截掉的），在哪边。
    End { missed: Option<Missed> },
    /// 内核不支持搜索，或者查询串什么都不匹配（空的、太长的）。
    Nothing,
}

/// 到了上限时没交回的匹配在哪边。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Missed {
    /// 起点都在这一行或更早：离视口远的旧的那头。最老一行修剪到它下面以后就都没了。
    Above(u64),
    /// 新的那头也有，说不清在哪里。
    Unknown,
}

impl Missed {
    /// 和之前记下的合起来：都在某一行和它上面时取更靠下的那一行，否则说不清。
    fn join(before: Option<Missed>, now: Missed) -> Missed {
        match (before, now) {
            (None, m) => m,
            (Some(Missed::Above(a)), Missed::Above(b)) => Missed::Above(a.max(b)),
            _ => Missed::Unknown,
        }
    }
}

/// 在调用线程上把 `job` 扫完，结果交给 `send`。后台线程调它；测试里直接调。
pub fn run(job: &Job, mut send: impl FnMut(Reply)) {
    let query = SearchQuery::new(&job.text, job.case_sensitive);
    let mut scan = job.scan;
    'restart: loop {
        let Some(space) = job.core.lock().search_space(&query) else {
            send(Reply::Nothing);
            return;
        };
        let (full, from, bottom) = match scan {
            Scan::Full { bottom } => (true, space.first, bottom),
            Scan::From {
                row,
                layout,
                bottom,
            } if layout == space.layout => (false, row.clamp(space.first, space.end), bottom),
            Scan::From { bottom, .. } => (true, space.first, bottom),
        };
        send(Reply::Begin { space, full, from });
        let dropped = if full {
            job.kept.len()
        } else {
            job.kept.partition_point(|&row| row < space.first)
        };
        let limit = job.limit + dropped;
        let plan = if full {
            plan_full(&space, bottom)
        } else {
            chunks_down(from..space.end)
        };
        let mut found = 0;
        // 交回的最老一处在哪一行：往上的块从新往旧到，最后交回的那块的第一处。
        let mut oldest = None;
        // 有没交回的匹配：在哪边。
        let mut missed = None;
        for (rows, up) in plan {
            // 名额用完以后剩下的块只探还有没有匹配，不交回。比交回的都旧的（往上的块）有了就在那
            // 最老一处上面，已经记下了就不用再探；说不清在哪了，什么都不用再探。
            let probing = found >= limit;
            if probing && (missed == Some(Missed::Unknown) || (up && missed.is_some())) {
                continue;
            }
            let mut out = Vec::new();
            let mut start = rows.start;
            loop {
                if job.cancelled() {
                    return;
                }
                // 内核在一块里从旧往新扫。往下的块比名额多要一处，凑够了就停：留下的正是离视口近的
                // 旧的那头，多出来的那处说明还有没交回的。往上的块离视口近的是新的那头，要扫完整块，
                // 扫完再从旧的那头截掉超出名额的。
                let per_call = if probing {
                    1
                } else if up {
                    PER_CALL
                } else {
                    PER_CALL
                        .min((limit + 1).saturating_sub(found + out.len()))
                        .max(1)
                };
                let outcome =
                    job.core
                        .lock()
                        .find(&query, space.layout, start..rows.end, per_call, &mut out);
                match outcome {
                    FindOutcome::Stale => {
                        let bottom = match scan {
                            Scan::Full { bottom } | Scan::From { bottom, .. } => bottom,
                        };
                        scan = Scan::Full { bottom };
                        continue 'restart;
                    }
                    FindOutcome::Done { next: None } => break,
                    FindOutcome::Done { next: Some(next) } => {
                        if (probing || !up) && found + out.len() > limit {
                            break;
                        }
                        start = next;
                    }
                }
            }
            if found + out.len() > limit {
                // 超出名额的不交回（满屏都是匹配时往上的一块有几千处，主线程用不上），记下在哪边：往上
                // 的块截掉的、探到的都比交回的旧。
                let over = found + out.len() - limit;
                let m = if up {
                    out.drain(..over);
                    out.first()
                        .map(|m| m.start.row)
                        .or(oldest)
                        .map_or(Missed::Unknown, Missed::Above)
                } else {
                    out.truncate(out.len() - over);
                    Missed::Unknown
                };
                missed = Some(Missed::join(missed, m));
            }
            found += out.len();
            if let Some(first) = out.first() {
                if up {
                    oldest = Some(first.start.row);
                }
                send(Reply::Chunk { up, matches: out });
            }
        }
        send(Reply::End { missed });
        return;
    }
}

/// 整个重扫的顺序：从 `bottom` 那一行往上一块一块扫到最老一行，再从它下面一行往下扫到最新一行。
fn plan_full(space: &SearchSpace, bottom: u64) -> Vec<(Range<u64>, bool)> {
    let split = bottom.saturating_add(1).clamp(space.first, space.end);
    let mut plan = Vec::new();
    let mut hi = split;
    while hi > space.first {
        let lo = hi.saturating_sub(CHUNK_ROWS).max(space.first);
        plan.push((lo..hi, true));
        hi = lo;
    }
    plan.extend(chunks_down(split..space.end));
    plan
}

fn chunks_down(rows: Range<u64>) -> Vec<(Range<u64>, bool)> {
    let mut plan = Vec::new();
    let mut lo = rows.start;
    while lo < rows.end {
        let hi = lo.saturating_add(CHUNK_ROWS).min(rows.end);
        plan.push((lo..hi, false));
        lo = hi;
    }
    plan
}

/// 交给后台线程的一项：任务，和把结果交回去的回调。
type Item = (Job, Box<dyn FnMut(u64, Reply) + Send>);

/// 一个 app 一个的后台扫描线程。第一次用时才起。
#[derive(Default)]
pub struct Worker {
    tx: Option<mpsc::Sender<Item>>,
}

impl Worker {
    /// 交给后台线程扫，结果连同任务编号交给 `deliver`（Session 里是发进主线程队列）。线程起不来时
    /// 当场回 `Nothing`。
    pub fn start(&mut self, job: Job, deliver: impl FnMut(u64, Reply) + Send + 'static) {
        let id = job.id;
        let mut item: Option<Item> = Some((job, Box::new(deliver)));
        if let Some(tx) = &self.tx {
            match tx.send(item.take().unwrap()) {
                Ok(()) => return,
                Err(mpsc::SendError(back)) => item = Some(back),
            }
        }
        let (tx, rx) = mpsc::channel::<Item>();
        let spawned = std::thread::Builder::new()
            .name("sotty-find".into())
            .spawn(move || {
                set_thread_qos();
                for (job, mut deliver) in rx {
                    if job.cancelled() {
                        continue;
                    }
                    run(&job, |reply| deliver(job.id, reply));
                }
            });
        let (job, mut deliver) = item.unwrap();
        match spawned {
            Ok(_) => {
                // 刚起的线程的接收端还在，send 不会失败。
                let _ = tx.send((job, deliver));
                self.tx = Some(tx);
            }
            Err(e) => {
                debug!("find thread did not start: {e}");
                deliver(id, Reply::Nothing);
            }
        }
    }
}

/// 扫描线程的 QoS 设成 user-initiated：用户在等结果，比 default 高、比主线程低。utility 级的线程
/// 可能落到能效核上，持锁时间变长（sotty-vt-search.md §4 的推断），挡住 PTY 线程更久。
#[cfg(target_os = "macos")]
fn set_thread_qos() {
    // SAFETY: 只改调用线程自己的 QoS。
    let rc = unsafe {
        libc::pthread_set_qos_class_self_np(libc::qos_class_t::QOS_CLASS_USER_INITIATED, 0)
    };
    if rc != 0 {
        debug!("pthread_set_qos_class_self_np failed: {rc}");
    }
}

#[cfg(not(target_os = "macos"))]
fn set_thread_qos() {}

/// 报给查找栏的进度（sotty.h 的 `sotty_find_status_s`）。
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Status {
    pub total: u32,
    /// 当前项按位置排第几，0 起。
    pub current: Option<u32>,
    pub searching: bool,
    pub capped: bool,
    pub too_long: bool,
    /// 这一次是跳了一步以后发的。
    pub stepped: bool,
}

/// 一个窗口的查找状态。
pub struct FindState {
    /// 查找栏开着。
    pub open: bool,
    pub query: String,
    pub case_sensitive: bool,
    /// 在查的 pane（[`FindState::pane`] 变了就在新的上面重查）。
    pub pane: Option<crate::pane_tree::PaneId>,
    layout: Option<u64>,
    /// 上次扫完时的 `live_from`：有新输出时从这里重扫。
    live_from: Option<u64>,
    matches: Vec<SearchMatch>,
    current: Option<SearchMatch>,
    /// 当前项被新输出丢掉了：扫完以后取同一个位置、后面最近的、前面最近的。
    anchor: Option<GridPos>,
    /// 关着时按 ⌘G、⇧⌘G 打开：扫完以后从记下的位置往后（false）或往前（true）取。
    deferred: Option<bool>,
    /// 收起时记下的当前项和它的布局代号。
    remembered: Option<(SearchMatch, u64)>,
    /// 这次扫描开始时视口最后一行（新查询选当前项用）。
    bottom: u64,
    /// 最老一行（上次 `Begin` 的 `space.first`），比它小的行修剪掉了。
    first: u64,
    /// 这次是有新输出时的增量重扫：新找到的当前项不滚过去（视口不因为查找额外滚动）。
    incremental: bool,
    job: Option<u64>,
    next_job: u64,
    latest: Arc<AtomicU64>,
    searching: bool,
    /// 到了上限时没交回的匹配在哪边（[`FindState::capped`]）。
    missed: Option<Missed>,
    stepped: bool,
    /// 有新输出还没重扫（任务在飞时攒着，扫完再起一次）。
    dirty: bool,
    /// 上次报给查找栏的进度，变了才再报。
    sent: Option<Status>,
    /// 在飞的增量重扫攒下的结果，扫完一起换进 `matches`（[`Staged`]）。
    staged: Option<Staged>,
    /// 测试用：调过几次 [`FindState::output`]。
    #[cfg(test)]
    pub outputs: u64,
}

impl Default for FindState {
    fn default() -> Self {
        FindState {
            open: false,
            query: String::new(),
            case_sensitive: false,
            pane: None,
            layout: None,
            live_from: None,
            matches: Vec::new(),
            current: None,
            anchor: None,
            deferred: None,
            remembered: None,
            bottom: 0,
            first: 0,
            incremental: false,
            job: None,
            next_job: 1,
            // 0 不是任何任务的编号。
            latest: Arc::new(AtomicU64::new(0)),
            searching: false,
            missed: None,
            stepped: false,
            dirty: false,
            sent: None,
            staged: None,
            #[cfg(test)]
            outputs: 0,
        }
    }
}

/// 窗口关掉时停掉它在飞的任务，后台线程不再替它扫。
impl Drop for FindState {
    fn drop(&mut self) {
        self.cancel();
    }
}

/// 增量重扫的结果先攒着，扫完再一起换掉旧的：中途不报一个变少了的计数（旧的活动区匹配已经丢了、
/// 新的还没到），一直有输出时计数不来回跳。
struct Staged {
    /// 起点 `>=` 这一行的旧匹配作废（上次的 `live_from`）。
    from: u64,
    /// 这次的最老一行，起点更早的旧匹配修剪掉了。
    first: u64,
    live_from: u64,
    matches: Vec<SearchMatch>,
}

/// [`FindState::reply`] 之后调用方要做的。
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Applied {
    /// 当前项定下来了（新查询、关着时的 ⌘G），要滚到它。
    pub reveal: bool,
    /// 这个任务结束了，攒着新输出：再起一次增量重扫。
    pub rescan: bool,
}

impl FindState {
    /// 有查询串可扫：查找栏开着、查询串不空、不太长。
    pub fn wants_scan(&self) -> bool {
        self.open && !self.query.is_empty() && !too_long(&self.query, self.case_sensitive)
    }

    /// 在飞的任务。
    pub fn busy(&self) -> bool {
        self.job.is_some()
    }

    /// 测试用：起过几次任务。
    #[cfg(test)]
    pub fn jobs_begun(&self) -> u64 {
        self.next_job - 1
    }

    /// 起一次新任务：分配编号，换掉在飞的（它在下一块之前停）。`full` 为 true 时丢掉所有匹配，
    /// 从视口最后一行 `bottom` 起整个重扫。返回任务编号、扫哪里、还能找多少处、算作留下来的旧匹配
    /// 的起点行（[`Job::kept`]）。
    pub fn begin(
        &mut self,
        full: bool,
        bottom: u64,
    ) -> (u64, Arc<AtomicU64>, Scan, usize, Vec<u64>) {
        let id = self.next_job;
        self.next_job += 1;
        self.latest.store(id, Ordering::Relaxed);
        self.job = Some(id);
        self.dirty = false;
        self.staged = None;
        self.bottom = bottom;
        let scan = match (full, self.layout, self.live_from) {
            (false, Some(layout), Some(row)) => Scan::From {
                row,
                layout,
                bottom,
            },
            _ => Scan::Full { bottom },
        };
        // 只有整个重扫算"还在扫"：增量重扫一直有输出时一直在发生，不能让 "+" 跟着闪。
        self.searching = matches!(scan, Scan::Full { .. });
        // 还能找多少处按扫完会留下的旧匹配算：增量重扫换进来时，起点在 `row` 以后的旧匹配会丢掉。
        // 修剪掉的要扫的时候才知道（[`Job::kept`]）。
        let kept: Vec<u64> = match scan {
            Scan::Full { .. } => {
                self.clear_matches();
                Vec::new()
            }
            Scan::From { row, .. } => self
                .matches
                .iter()
                .map(|m| m.start.row)
                .take_while(|&r| r < row)
                .collect(),
        };
        (
            id,
            self.latest.clone(),
            scan,
            MAX_MATCHES.saturating_sub(kept.len()),
            kept,
        )
    }

    /// 换查询串或大小写开关：没变时返回 false，什么也不做。变了就停掉在飞的任务、清掉匹配，收起时
    /// 记下的位置也不再用（那是旧查询串的匹配）。调用方接着整个重扫。
    pub fn set_query(&mut self, text: &str, case_sensitive: bool) -> bool {
        if self.query == text && self.case_sensitive == case_sensitive {
            return false;
        }
        self.query = text.to_owned();
        self.case_sensitive = case_sensitive;
        self.remembered = None;
        self.cancel();
        self.clear_matches();
        true
    }

    /// 停掉在飞的任务（查找栏收起、查询串清空）。它之后交回来的都丢掉。
    pub fn cancel(&mut self) {
        self.latest.store(0, Ordering::Relaxed);
        self.job = None;
        self.searching = false;
        self.dirty = false;
        self.staged = None;
    }

    /// 清掉匹配、当前项和布局（新的查询串、换了被查的 pane）。
    pub fn clear_matches(&mut self) {
        self.matches.clear();
        self.current = None;
        self.anchor = None;
        self.layout = None;
        self.live_from = None;
        self.missed = None;
        self.incremental = false;
        self.staged = None;
    }

    /// 被查的 pane 有新输出。
    pub fn output(&mut self) {
        #[cfg(test)]
        {
            self.outputs += 1;
        }
        if self.wants_scan() {
            self.dirty = true;
        }
    }

    /// 攒着新输出、没有任务在飞：该起一次增量重扫了。
    pub fn needs_rescan(&self) -> bool {
        self.dirty && self.job.is_none() && self.wants_scan()
    }

    /// 后台任务 `job` 交回来的一条。不是在飞的那个任务的就丢掉。
    pub fn reply(&mut self, job: u64, reply: Reply) -> Applied {
        if self.job != Some(job) {
            return Applied::default();
        }
        let mut applied = Applied::default();
        match reply {
            Reply::Begin { space, full, from } => {
                self.layout = Some(space.layout);
                if full {
                    // 整个重扫（新查询，或者增量重扫时发现布局变了）：旧的位置全部作废，按新查询的
                    // 规则选当前项。
                    self.matches.clear();
                    self.current = None;
                    self.anchor = None;
                    self.missed = None;
                    self.incremental = false;
                    self.searching = true;
                    self.staged = None;
                    self.live_from = Some(space.live_from);
                    self.first = space.first;
                } else {
                    self.incremental = true;
                    self.staged = Some(Staged {
                        from,
                        first: space.first,
                        live_from: space.live_from,
                        matches: Vec::new(),
                    });
                }
            }
            Reply::Chunk { matches, .. } if self.staged.is_some() => {
                if let Some(staged) = &mut self.staged {
                    staged.matches.extend(matches);
                }
            }
            Reply::Chunk { up, mut matches } => {
                let room = MAX_MATCHES.saturating_sub(self.matches.len());
                if matches.len() > room {
                    // 留下离视口近的：往上的块留新的那头，往下的块留旧的那头。
                    if up {
                        let cut = matches.len() - room;
                        self.miss(Missed::Above(matches[cut - 1].start.row));
                        matches.drain(..cut);
                    } else {
                        matches.truncate(room);
                        self.miss(Missed::Unknown);
                    }
                }
                let picks =
                    self.current.is_none() && self.anchor.is_none() && self.deferred.is_none();
                if picks {
                    let pick = if up { matches.last() } else { matches.first() };
                    if let Some(&m) = pick {
                        self.current = Some(m);
                        applied.reveal = !self.incremental;
                    }
                }
                if let Some(first) = matches.first() {
                    let at = self.matches.partition_point(|m| m < first);
                    self.matches.splice(at..at, matches);
                }
            }
            Reply::End { missed } => {
                self.job = None;
                self.searching = false;
                if let Some(staged) = self.staged.take() {
                    self.commit(staged);
                }
                if let Some(missed) = missed {
                    self.miss(missed);
                }
                if let Some(at) = self.anchor.take() {
                    self.current = self
                        .matches
                        .iter()
                        .find(|m| m.start >= at)
                        .or_else(|| self.matches.last())
                        .copied();
                }
                if let Some(backward) = self.deferred.take() {
                    self.current = self.step_from_remembered(backward);
                    self.stepped = self.current.is_some();
                    applied.reveal = self.current.is_some();
                } else if self.current.is_none() {
                    // 增量重扫才找到第一处（查询串先到、输出后到）：照新查询的规则选，不滚过去。
                    self.current = self.nearest();
                }
                applied.rescan = self.dirty && self.wants_scan();
            }
            Reply::Nothing => {
                self.job = None;
                self.searching = false;
                self.staged = None;
                self.deferred = None;
                self.anchor = None;
                applied.rescan = false;
            }
        }
        applied
    }

    /// 增量重扫扫完：丢掉作废的旧匹配，换进新的。当前项作废了就记下它的位置，扫完以后取同一个位置、
    /// 后面最近的、前面最近的。
    fn commit(&mut self, staged: Staged) {
        let Staged {
            from,
            first,
            live_from,
            mut matches,
        } = staged;
        self.matches
            .retain(|m| m.start.row >= first && m.start.row < from);
        if let Some(cur) = self.current
            && (cur.start.row < first || cur.start.row >= from)
        {
            self.current = None;
            self.anchor = Some(cur.start);
        }
        let room = MAX_MATCHES.saturating_sub(self.matches.len());
        if matches.len() > room {
            // 新的都在旧的下面：留旧的那头，离已有的近。
            matches.truncate(room);
            self.miss(Missed::Unknown);
        }
        // 留下来的起点都 `< from`，新的都 `>= from`：接在后面还是排好的。
        self.matches.extend(matches);
        self.live_from = Some(live_from);
        self.first = first;
    }

    /// 关着时按 ⌘G、⇧⌘G 打开以后定当前项：记下的位置还有效就从它往后（往前）取，到头循环；
    /// 无效了（布局变了、行修剪掉了、没记下）就按新查询的规则选。
    fn step_from_remembered(&self, backward: bool) -> Option<SearchMatch> {
        let valid = self
            .remembered
            .filter(|(m, layout)| Some(*layout) == self.layout && m.start.row >= self.first);
        match valid {
            Some((at, _)) => self.neighbour(at, backward),
            None => self.nearest(),
        }
    }

    /// 新查询的当前项：起点在视口最后一行或更上面、离它最近的；上面没有就取下面最近的。
    fn nearest(&self) -> Option<SearchMatch> {
        let below = self.matches.partition_point(|m| m.start.row <= self.bottom);
        below
            .checked_sub(1)
            .and_then(|i| self.matches.get(i))
            .or_else(|| self.matches.get(below))
            .copied()
    }

    /// `at` 后面（`backward` 时前面）的第一处，到头循环。`at` 本身不算。
    fn neighbour(&self, at: SearchMatch, backward: bool) -> Option<SearchMatch> {
        if backward {
            let i = self.matches.partition_point(|m| *m < at);
            i.checked_sub(1)
                .and_then(|i| self.matches.get(i))
                .or_else(|| self.matches.last())
                .copied()
        } else {
            let i = self.matches.partition_point(|m| *m <= at);
            self.matches
                .get(i)
                .or_else(|| self.matches.first())
                .copied()
        }
    }

    /// 上一个、下一个（往新是下一个），到头循环。还在扫时在已经找到的里跳。没有当前项时取新查询
    /// 规则选出的那一处。返回新的当前项（要滚到它）。
    pub fn step(&mut self, backward: bool) -> Option<SearchMatch> {
        let next = match self.current {
            Some(cur) => self.neighbour(cur, backward),
            None => self.nearest(),
        };
        self.anchor = None;
        if next.is_some() {
            self.current = next;
        }
        self.stepped = true;
        self.current
    }

    /// 关着时按 ⌘G、⇧⌘G：打开以后扫完再从记下的位置跳一步。
    pub fn defer_step(&mut self, backward: bool) {
        self.deferred = Some(backward);
    }

    /// 收起：记下当前项（下次 ⌘G 从它往后），停掉任务，清掉匹配。返回当前项和布局（设成选区用）。
    pub fn close(&mut self) -> Option<(SearchMatch, u64)> {
        let cur = self.current.zip(self.layout);
        self.remembered = cur;
        self.open = false;
        self.deferred = None;
        self.cancel();
        self.clear_matches();
        self.sent = None;
        cur
    }

    pub fn current(&self) -> Option<SearchMatch> {
        self.current
    }

    pub fn layout(&self) -> Option<u64> {
        self.layout
    }

    /// 记下没交回的匹配在哪边，和之前记下的合起来。
    fn miss(&mut self, missed: Missed) {
        self.missed = Some(Missed::join(self.missed, missed));
    }

    /// 查找栏的计数带 "+"：到了上限，或者有没交回的匹配。没交回的只在修剪掉的行里时不算，
    /// scrollback 满着时老匹配修剪光了就不再带。
    fn capped(&self) -> bool {
        self.matches.len() >= MAX_MATCHES
            || match self.missed {
                None => false,
                Some(Missed::Above(row)) => row >= self.first,
                Some(Missed::Unknown) => true,
            }
    }

    /// 现在的进度。
    pub fn status(&self) -> Status {
        let too_long = !self.query.is_empty() && too_long(&self.query, self.case_sensitive);
        Status {
            total: self.matches.len() as u32,
            current: self
                .current
                .and_then(|c| self.matches.binary_search(&c).ok())
                .map(|i| i as u32),
            searching: self.searching,
            capped: self.capped(),
            too_long,
            stepped: false,
        }
    }

    /// 要报给查找栏的进度：变了才有；跳了一步以后不管变没变都有一次，带 `stepped`。查找栏收起时没有。
    pub fn take_status(&mut self) -> Option<Status> {
        if !self.open {
            return None;
        }
        let mut status = self.status();
        let stepped = std::mem::take(&mut self.stepped);
        if !stepped && self.sent == Some(status) {
            return None;
        }
        self.sent = Some(status);
        status.stepped = stepped;
        Some(status)
    }

    /// 让下一次 [`FindState::take_status`] 一定报（查找栏刚打开：Swift 收起时清掉了显示）。
    pub fn resend_status(&mut self) {
        self.sent = None;
    }

    /// 视口里要画的高亮：视口第一行的稳定行号 `top`、`rows` 行、`cols` 列。被查 pane 的网格大小
    /// 变了时调用方先整个重扫（[`FindState::begin`]），旧的位置不拿来画。
    pub fn spans(&self, top: u64, rows: u16, cols: u16) -> Vec<FindSpan> {
        let mut out = Vec::new();
        if !self.open || cols == 0 {
            return out;
        }
        let end = top + u64::from(rows);
        for m in &self.matches {
            if m.end.row < top || m.start.row >= end {
                continue;
            }
            let current = Some(*m) == self.current;
            for row in m.start.row.max(top)..=m.end.row.min(end - 1) {
                let start_col = if row == m.start.row { m.start.col } else { 0 };
                let end_col = if row == m.end.row {
                    m.end.col
                } else {
                    cols - 1
                };
                out.push(FindSpan {
                    row: (row - top) as u16,
                    start_col: start_col.min(cols - 1),
                    end_col: end_col.min(cols - 1),
                    current,
                });
            }
        }
        out
    }
}

#[cfg(test)]
mod tests {
    use std::time::{Duration, Instant};

    use sotty_core::{ClipboardPolicy, GridSize, Identity, Palette, TermConfig, TerminalCore};
    use sotty_term::sync::FairMutex;

    use super::*;

    fn core(cols: u16, rows: u16) -> SharedCore {
        core_with(cols, rows, 64 << 20)
    }

    fn core_with(cols: u16, rows: u16, scrollback_bytes: usize) -> SharedCore {
        let term = sotty_vt::Terminal::new(TermConfig {
            size: GridSize {
                cols,
                rows,
                cell_width_px: 8,
                cell_height_px: 16,
            },
            scrollback_bytes,
            palette: Palette::xterm(),
            identity: Identity {
                name: "Sotty".into(),
                version: "0".into(),
            },
            clipboard: ClipboardPolicy::default(),
            sync_timeout: Duration::from_millis(150),
        });
        Arc::new(FairMutex::new(Box::new(term) as Box<dyn TerminalCore>))
    }

    fn write(core: &SharedCore, text: &str) {
        core.lock().advance(text.as_bytes(), Instant::now());
    }

    /// `n` 行，第 i 行是 "line i"，`hit(i)` 的行后面加 " hit"。
    fn lines(core: &SharedCore, n: u64, hit: impl Fn(u64) -> bool) {
        let mut text = String::new();
        for i in 0..n {
            text.push_str(&format!("line {i}{}\r\n", if hit(i) { " hit" } else { "" }));
        }
        write(core, &text);
    }

    fn space(core: &SharedCore, text: &str) -> SearchSpace {
        core.lock()
            .search_space(&SearchQuery::new(text, false))
            .unwrap()
    }

    fn job(core: &SharedCore, text: &str, scan: Scan, limit: usize) -> Job {
        Job {
            id: 1,
            latest: Arc::new(AtomicU64::new(1)),
            core: core.clone(),
            text: text.into(),
            case_sensitive: false,
            scan,
            limit,
            kept: Vec::new(),
        }
    }

    fn replies(job: &Job) -> Vec<Reply> {
        let mut out = Vec::new();
        run(job, |r| out.push(r));
        out
    }

    fn rows_of(replies: &[Reply]) -> Vec<(bool, Vec<u64>)> {
        replies
            .iter()
            .filter_map(|r| match r {
                Reply::Chunk { up, matches } => {
                    Some((*up, matches.iter().map(|m| m.start.row).collect()))
                }
                _ => None,
            })
            .collect()
    }

    /// 上限和内核一致：4096 个码点的查询串能匹配，4097 个什么都不匹配，[`too_long`] 正好在这里
    /// 翻过来。不区分大小写时按折过以后的码点数算（'İ' 折成两个）。
    #[test]
    fn too_long_agrees_with_the_kernel() {
        let c = core(80, 24);
        write(&c, &"a".repeat(5000));
        for (n, matches) in [(4096, true), (4097, false)] {
            let text = "a".repeat(n);
            assert_eq!(too_long(&text, false), !matches, "{n}");
            let found = replies(&job(&c, &text, Scan::Full { bottom: 1000 }, 1000));
            let any = found.iter().any(|r| matches!(r, Reply::Chunk { .. }));
            assert_eq!(any, matches, "{n}");
        }
        assert!(!too_long(&"İ".repeat(2048), false));
        assert!(too_long(&"İ".repeat(2049), false));
        assert!(!too_long(&"İ".repeat(2049), true));
        assert!(too_long(&"a".repeat(4 * MAX_QUERY_CHARS + 1), true));
    }

    /// 整个重扫先从视口最后一行往上、一块一块往旧的扫，再扫下面的；每块按位置排好、块和块不重叠，
    /// 合起来就是全部的匹配。
    #[test]
    fn a_full_scan_goes_up_from_the_viewport_then_down() {
        let c = core(40, 10);
        lines(&c, 6000, |i| i % 500 == 0);
        let bottom = 3000;
        let r = replies(&job(&c, "hit", Scan::Full { bottom }, MAX_MATCHES));
        assert!(
            matches!(r[0], Reply::Begin { full: true, .. }),
            "{:?}",
            r[0]
        );
        assert_eq!(r.last(), Some(&Reply::End { missed: None }));
        let chunks = rows_of(&r);
        let ups: Vec<_> = chunks.iter().take_while(|(up, _)| *up).collect();
        let downs: Vec<_> = chunks.iter().skip(ups.len()).collect();
        assert!(downs.iter().all(|(up, _)| !*up), "{chunks:?}");
        assert_eq!(
            ups[0].1.last(),
            Some(&3000),
            "nearest at or above the bottom first"
        );
        for w in ups.windows(2) {
            assert!(w[1].1.last() < w[0].1.first(), "{chunks:?}");
        }
        assert!(downs[0].1[0] > bottom);
        let mut all: Vec<u64> = chunks.iter().flat_map(|(_, rows)| rows.clone()).collect();
        all.sort();
        let want: Vec<u64> = (0..6000).filter(|i| i % 500 == 0).collect();
        assert_eq!(all, want);
    }

    /// 到了上限就停，报没交回的在哪边。往下的块多要一处，凑够了当场停，超出上限的不交回，没交回的
    /// 说不清在哪；往上的块要扫完整块（离视口近的是新的那头），截掉旧的那头再交回，没交回的都在交回的
    /// 最老一处那一行和它上面，更旧的块不再扫。视口下面没扫的行只探有没有，有就说不清在哪。
    #[test]
    fn a_scan_stops_at_the_limit() {
        let c = core(40, 10);
        lines(&c, 3000, |_| true);
        let end = space(&c, "hit").end;
        let r = replies(&job(&c, "hit", Scan::Full { bottom: end - 1 }, 300));
        assert_eq!(
            r.last(),
            Some(&Reply::End {
                missed: Some(Missed::Above(2700))
            })
        );
        let chunks = rows_of(&r);
        assert_eq!(chunks.len(), 1, "one upward chunk");
        let (up, rows) = &chunks[0];
        assert!(*up);
        assert_eq!(
            (rows.len(), rows.first(), rows.last()),
            (300, Some(&2700), Some(&2999))
        );
        let r = replies(&job(&c, "hit", Scan::Full { bottom: 2000 }, 300));
        assert_eq!(
            r.last(),
            Some(&Reply::End {
                missed: Some(Missed::Unknown)
            }),
            "rows below the viewport are not scanned"
        );

        let down = Scan::From {
            row: 0,
            layout: space(&c, "hit").layout,
            bottom: 0,
        };
        let r = replies(&job(&c, "hit", down, 300));
        assert_eq!(
            r.last(),
            Some(&Reply::End {
                missed: Some(Missed::Unknown)
            })
        );
        let rows: Vec<u64> = rows_of(&r).into_iter().flat_map(|(_, rows)| rows).collect();
        assert_eq!(rows, (0..300).collect::<Vec<u64>>(), "the oldest 300 rows");
    }

    /// 增量重扫：布局没变就只扫 `row` 以后的；布局变了（resize）退成整个重扫。
    #[test]
    fn a_rescan_from_live_from_scans_only_the_new_rows() {
        let c = core(40, 10);
        lines(&c, 100, |i| i % 10 == 0);
        let before = space(&c, "hit");
        lines(&c, 20, |_| true);
        let scan = Scan::From {
            row: before.live_from,
            layout: before.layout,
            bottom: 0,
        };
        let r = replies(&job(&c, "hit", scan, MAX_MATCHES));
        let Reply::Begin { full, from, .. } = r[0] else {
            panic!("{r:?}")
        };
        assert!(!full);
        assert_eq!(from, before.live_from);
        let rows: Vec<u64> = rows_of(&r).into_iter().flat_map(|(_, rows)| rows).collect();
        assert!(rows.iter().all(|&row| row >= before.live_from), "{rows:?}");
        assert_eq!(rows.len(), 20, "{rows:?}");

        c.lock().resize(GridSize {
            cols: 30,
            rows: 10,
            cell_width_px: 8,
            cell_height_px: 16,
        });
        let r = replies(&job(&c, "hit", scan, MAX_MATCHES));
        assert!(
            matches!(r[0], Reply::Begin { full: true, .. }),
            "{:?}",
            r[0]
        );
        let n: usize = rows_of(&r).iter().map(|(_, rows)| rows.len()).sum();
        assert_eq!(n, 30);
    }

    /// 只让回修剪掉的名额：起点正好在最老一行上的旧匹配还在，照样占着。
    #[test]
    fn a_kept_match_on_the_oldest_row_keeps_its_place() {
        let c = core(40, 10);
        lines(&c, 50, |_| true);
        let sp = space(&c, "hit");
        let scan = Scan::From {
            row: sp.first + 5,
            layout: sp.layout,
            bottom: sp.end - 1,
        };
        let mut j = job(&c, "hit", scan, 10);
        j.kept = vec![sp.first; MAX_MATCHES - 10];
        let r = replies(&j);
        let n: usize = rows_of(&r).iter().map(|(_, rows)| rows.len()).sum();
        assert_eq!(n, 10);
        assert_eq!(
            r.last(),
            Some(&Reply::End {
                missed: Some(Missed::Unknown)
            })
        );
    }

    /// 增量重扫退成整个重扫（布局变了）：旧匹配全部作废，算作留下来的名额都让回来。
    #[test]
    fn a_rescan_that_turns_full_gets_the_whole_limit() {
        let c = core(40, 10);
        lines(&c, 1500, |i| i % 2 == 0);
        let sp = space(&c, "hit");
        let scan = Scan::From {
            row: sp.live_from,
            layout: sp.layout + 1,
            bottom: sp.end - 1,
        };
        let mut j = job(&c, "hit", scan, 10);
        j.kept = (0..MAX_MATCHES as u64 - 10).collect();
        let r = replies(&j);
        assert!(matches!(r[0], Reply::Begin { full: true, .. }));
        assert_eq!(r.last(), Some(&Reply::End { missed: None }), "all 750");
    }

    /// 被新任务换掉的任务在下一块之前停，不再交回结果。
    #[test]
    fn a_replaced_job_stops() {
        let c = core(40, 10);
        lines(&c, 100, |_| true);
        let j = job(&c, "hit", Scan::Full { bottom: 99 }, MAX_MATCHES);
        j.latest.store(2, Ordering::Relaxed);
        let r = replies(&j);
        assert!(r.iter().all(|r| matches!(r, Reply::Begin { .. })), "{r:?}");
    }

    /// 内核不支持搜索：Nothing。空查询串什么都不匹配（Session 不为它起任务）。
    #[test]
    fn a_core_without_search_answers_nothing() {
        let fake: SharedCore = Arc::new(FairMutex::new(Box::new(
            crate::fake_core::FakeCore::default(),
        ) as Box<dyn TerminalCore>));
        assert_eq!(
            replies(&job(&fake, "hit", Scan::Full { bottom: 9 }, 10)),
            [Reply::Nothing]
        );
        let c = core(40, 10);
        lines(&c, 10, |_| true);
        let r = replies(&job(&c, "", Scan::Full { bottom: 9 }, 10));
        assert!(rows_of(&r).is_empty(), "{r:?}");
    }

    fn at(row: u64, col: u16, len: u16) -> SearchMatch {
        SearchMatch {
            start: GridPos { row, col },
            end: GridPos {
                row,
                col: col + len - 1,
            },
        }
    }

    fn open(query: &str) -> FindState {
        let mut f = FindState::default();
        f.open = true;
        f.query = query.into();
        f
    }

    fn sp(first: u64, live_from: u64, end: u64) -> SearchSpace {
        SearchSpace {
            layout: 1,
            first,
            live_from,
            end,
        }
    }

    /// 新查询：往上那一段里离视口最近的一块先到，当前项是它最新的那一处，要滚过去；之后的块不换
    /// 当前项。匹配合起来按位置排。
    #[test]
    fn the_first_upward_chunk_picks_the_current_match() {
        let mut f = open("hit");
        let (id, ..) = f.begin(true, 50);
        f.reply(
            id,
            Reply::Begin {
                space: sp(0, 40, 60),
                full: true,
                from: 0,
            },
        );
        let a = f.reply(
            id,
            Reply::Chunk {
                up: true,
                matches: vec![at(30, 0, 3), at(45, 2, 3)],
            },
        );
        assert!(a.reveal);
        assert_eq!(f.current(), Some(at(45, 2, 3)));
        let a = f.reply(
            id,
            Reply::Chunk {
                up: true,
                matches: vec![at(5, 0, 3)],
            },
        );
        assert!(!a.reveal);
        f.reply(
            id,
            Reply::Chunk {
                up: false,
                matches: vec![at(55, 0, 3)],
            },
        );
        f.reply(id, Reply::End { missed: None });
        let s = f.status();
        assert_eq!((s.total, s.current, s.searching), (4, Some(2), false));
    }

    /// 视口和它上面都没有：取下面最近的那一处。
    #[test]
    fn with_nothing_above_the_first_match_below_is_current() {
        let mut f = open("hit");
        let (id, ..) = f.begin(true, 50);
        f.reply(
            id,
            Reply::Begin {
                space: sp(0, 40, 60),
                full: true,
                from: 0,
            },
        );
        let a = f.reply(
            id,
            Reply::Chunk {
                up: false,
                matches: vec![at(52, 0, 3), at(58, 0, 3)],
            },
        );
        assert!(a.reveal);
        assert_eq!(f.current(), Some(at(52, 0, 3)));
    }

    /// 到了上限：往上的块留新的那头，往下的块留旧的那头（离视口近的）。
    #[test]
    fn the_cap_keeps_the_matches_nearest_the_viewport() {
        let mut f = open("x");
        let (id, ..) = f.begin(true, 5000);
        f.reply(
            id,
            Reply::Begin {
                space: sp(0, 4990, 6000),
                full: true,
                from: 0,
            },
        );
        let up: Vec<_> = (0..900).map(|i| at(4000 + i, 0, 1)).collect();
        f.reply(
            id,
            Reply::Chunk {
                up: true,
                matches: up,
            },
        );
        let up: Vec<_> = (0..200).map(|i| at(3000 + i, 0, 1)).collect();
        f.reply(
            id,
            Reply::Chunk {
                up: true,
                matches: up,
            },
        );
        f.reply(
            id,
            Reply::End {
                missed: Some(Missed::Unknown),
            },
        );
        let s = f.status();
        assert_eq!(s.total as usize, MAX_MATCHES);
        assert!(s.capped);
        assert_eq!(
            f.matches[0],
            at(3100, 0, 1),
            "kept the newer end of the upward chunk"
        );
    }

    /// 窗口关掉（查找状态丢掉）：在飞的任务停下，后台线程不再替它扫。
    #[test]
    fn dropping_the_state_cancels_its_job() {
        let mut f = open("hit");
        let (id, latest, ..) = f.begin(true, 0);
        assert_eq!(latest.load(Ordering::Relaxed), id);
        drop(f);
        assert_eq!(latest.load(Ordering::Relaxed), 0);
    }

    /// 像 Session 那样起一次任务，在调用线程上用真内核扫完，结果交给 `f`。
    fn drive(f: &mut FindState, core: &SharedCore, full: bool, bottom: u64) {
        let (id, latest, scan, limit, kept) = f.begin(full, bottom);
        let job = Job {
            id,
            latest,
            core: core.clone(),
            text: f.query.clone(),
            case_sensitive: f.case_sensitive,
            scan,
            limit,
            kept,
        };
        run(&job, |r| {
            f.reply(id, r);
        });
    }

    fn rows_kept(f: &FindState) -> (u64, u64, usize) {
        let first = f.matches.first().unwrap().start.row;
        let last = f.matches.last().unwrap().start.row;
        (first, last, f.matches.len())
    }

    /// 真内核，1500 行都有匹配，视口在底部：留下的是离视口近的第 500–1499 行，当前项是最后一行，
    /// 屏幕上的行都有高亮。内核在一块里从旧往新扫，往上的块不能凑够数就停。
    #[test]
    fn over_the_cap_the_rows_nearest_the_viewport_stay() {
        let c = core(40, 10);
        lines(&c, 1500, |_| true);
        let bottom = space(&c, "hit").end - 1;
        let mut f = open("hit");
        drive(&mut f, &c, true, bottom);
        assert_eq!(rows_kept(&f), (500, 1499, MAX_MATCHES));
        assert!(f.status().capped);
        assert_eq!(f.current().map(|m| m.start.row), Some(1499));
        let on_screen = f.spans(bottom - 9, 10, 40);
        assert_eq!(on_screen.len(), 9, "{on_screen:?}");
    }

    /// 到了上限以后再有新输出：增量重扫能找多少处按会留下的旧匹配算（活动区的旧匹配换进来时要丢
    /// 掉），活动区的匹配找回来，总数不掉。
    #[test]
    fn new_output_at_the_cap_keeps_the_live_matches() {
        let c = core(40, 10);
        lines(&c, 1500, |_| true);
        let mut f = open("hit");
        drive(&mut f, &c, true, space(&c, "hit").end - 1);
        assert_eq!(rows_kept(&f), (500, 1499, MAX_MATCHES));
        let live_from = space(&c, "hit").live_from;
        assert!(live_from <= 1499, "the premise: hits in the live area");
        lines(&c, 3, |_| false);
        f.output();
        drive(&mut f, &c, false, space(&c, "hit").end - 1);
        assert_eq!(rows_kept(&f), (500, 1499, MAX_MATCHES));
    }

    /// scrollback 满着、到了上限以后有新输出，把留着的最老几行修剪掉了：增量重扫能找多少处不算这些
    /// 修剪掉的旧匹配，新行里的匹配都找得回来，和整个重扫的结果一样。没交回的老匹配都修剪光了，
    /// 计数不再带 "+"。
    #[test]
    fn trimmed_matches_make_room_for_new_ones() {
        // 留 2000 多行：修剪按页来，一次修剪掉的比留着的匹配少。
        let c = core_with(40, 10, 512 << 10);
        lines(&c, 5000, |_| true);
        let mut f = open("hit");
        drive(&mut f, &c, true, space(&c, "hit").end - 1);
        assert!(f.status().capped);
        let (oldest, ..) = rows_kept(&f);
        // 没有匹配的新行，写到修剪掉留着的最老几行为止，最后几行有匹配。
        while space(&c, "hit").first <= oldest {
            lines(&c, 10, |_| false);
        }
        lines(&c, 5, |_| true);
        let sp = space(&c, "hit");
        f.output();
        drive(&mut f, &c, false, sp.end - 1);

        let mut fresh = open("hit");
        drive(&mut fresh, &c, true, sp.end - 1);
        assert!(
            fresh.matches.len() < MAX_MATCHES,
            "the premise: all of them fit"
        );
        assert_eq!(rows_kept(&f), rows_kept(&fresh));
        assert_eq!(f.matches, fresh.matches);
        assert!(!f.status().capped);
    }

    /// 没交回的在某一行和它上面：最老一行还是那一行时带 "+"，修剪过它才不带。主线程截掉往上块的
    /// 旧的那头时也记下，和后台线程报的合起来，取更靠下的那一行。
    #[test]
    fn the_cap_clears_only_past_the_rows_left_out() {
        let mut f = open("hit");
        let (id, ..) = f.begin(true, 100);
        f.reply(
            id,
            Reply::Begin {
                space: sp(0, 90, 130),
                full: true,
                from: 0,
            },
        );
        // 第 10、11 行的两处截掉，留下第 20–119 行的 1000 处。
        let mut chunk = vec![at(10, 0, 1), at(11, 0, 1)];
        chunk.extend((0..1000).map(|i| at(20 + i / 10, (i % 10) as u16 * 2, 1)));
        f.reply(
            id,
            Reply::Chunk {
                up: true,
                matches: chunk,
            },
        );
        f.reply(
            id,
            Reply::End {
                missed: Some(Missed::Above(5)),
            },
        );
        assert_eq!(f.matches.len(), MAX_MATCHES);
        // 增量重扫：第 90 行以后的丢掉，剩 700 处。
        let rescan = |f: &mut FindState, first: u64, live_from: u64| {
            f.output();
            let (id, _, scan, ..) = f.begin(false, 100);
            let Scan::From { row, .. } = scan else {
                panic!("{scan:?}");
            };
            f.reply(
                id,
                Reply::Begin {
                    space: sp(first, live_from, 130),
                    full: false,
                    from: row,
                },
            );
            f.reply(id, Reply::End { missed: None });
        };
        rescan(&mut f, 11, 125);
        assert_eq!(f.matches.len(), 700);
        assert!(f.status().capped, "row 11 is still there");
        rescan(&mut f, 12, 126);
        assert_eq!(f.matches.len(), 700);
        assert!(!f.status().capped, "trimmed past row 11");
    }

    /// 往上的一块正好凑满名额：更旧的块里还有匹配就记下在交回的最老一处上面，没有就不算有没交回的。
    #[test]
    fn a_chunk_that_just_fills_the_limit_looks_further_up() {
        let c = core(40, 10);
        lines(&c, 3000, |_| true);
        let end = space(&c, "hit").end;
        let first_chunk = |r: &[Reply]| rows_of(r)[0].1.len();
        let r = replies(&job(&c, "hit", Scan::Full { bottom: end - 1 }, 10_000));
        let n = first_chunk(&r);
        assert!(n < 3000, "the premise: older chunks have matches");
        let r = replies(&job(&c, "hit", Scan::Full { bottom: end - 1 }, n));
        assert_eq!(first_chunk(&r), n);
        let oldest = rows_of(&r)[0].1[0];
        assert_eq!(
            r.last(),
            Some(&Reply::End {
                missed: Some(Missed::Above(oldest))
            })
        );

        let c = core(40, 10);
        lines(&c, 3000, |i| i >= 2000);
        let end = space(&c, "hit").end;
        let r = replies(&job(&c, "hit", Scan::Full { bottom: end - 1 }, 1000));
        assert_eq!(first_chunk(&r), 1000);
        assert_eq!(r.last(), Some(&Reply::End { missed: None }));
    }

    /// 到了上限以后有新输出、新行里没有匹配：增量重扫把活动区原有的匹配找回来，正好凑满名额，不算
    /// 有没交回的，没交回的照旧只在老的那头。
    #[test]
    fn refilling_the_room_exactly_misses_nothing_new() {
        let c = core(40, 10);
        lines(&c, 1500, |_| true);
        let mut f = open("hit");
        drive(&mut f, &c, true, space(&c, "hit").end - 1);
        assert_eq!(f.missed, Some(Missed::Above(500)));
        lines(&c, 3, |_| false);
        f.output();
        drive(&mut f, &c, false, space(&c, "hit").end - 1);
        assert_eq!(rows_kept(&f), (500, 1499, MAX_MATCHES));
        assert_eq!(f.missed, Some(Missed::Above(500)));
    }

    /// 和 Session 一样每次有输出都增量重扫：scrollback 满着、老匹配修剪光以后不再带 "+"，和同一时刻
    /// 整个重扫的结果一样。
    #[test]
    fn rescanning_on_every_output_clears_the_cap() {
        let c = core_with(40, 10, 512 << 10);
        lines(&c, 5000, |_| true);
        let mut f = open("hit");
        drive(&mut f, &c, true, space(&c, "hit").end - 1);
        let (oldest, ..) = rows_kept(&f);
        let rescan = |f: &mut FindState| {
            f.output();
            drive(f, &c, false, space(&c, "hit").end - 1);
        };
        while space(&c, "hit").first <= oldest {
            lines(&c, 10, |_| false);
            rescan(&mut f);
        }
        lines(&c, 5, |_| true);
        rescan(&mut f);

        let mut fresh = open("hit");
        drive(&mut fresh, &c, true, space(&c, "hit").end - 1);
        assert_eq!(f.matches, fresh.matches);
        assert!(!fresh.status().capped, "the premise");
        assert!(!f.status().capped);
    }

    /// 增量重扫退成整个重扫（布局变了、扫到一半 Stale）只经过 `Begin`：之前记下的没交回的作废，
    /// 按这次扫的重新算。
    #[test]
    fn a_rescan_turned_full_forgets_what_was_left_out() {
        let mut f = open("hit");
        let (id, ..) = f.begin(true, 100);
        let begin = |full| Reply::Begin {
            space: sp(0, 90, 130),
            full,
            from: 0,
        };
        let ten = || Reply::Chunk {
            up: true,
            matches: (0..10).map(|i| at(10 + i, 0, 3)).collect(),
        };
        f.reply(id, begin(true));
        f.reply(id, ten());
        f.reply(
            id,
            Reply::End {
                missed: Some(Missed::Unknown),
            },
        );
        assert!(f.status().capped);
        f.output();
        let (id, ..) = f.begin(false, 100);
        f.reply(id, begin(true));
        f.reply(id, ten());
        f.reply(id, Reply::End { missed: None });
        assert!(!f.status().capped);
    }

    /// 到了上限以后活动区的匹配没了（清屏），总数掉到上限以下，可没交回的老匹配还没修剪掉：照样带
    /// "+"。
    #[test]
    fn older_matches_left_out_keep_the_cap() {
        let c = core(40, 10);
        lines(&c, 1500, |_| true);
        let mut f = open("hit");
        drive(&mut f, &c, true, space(&c, "hit").end - 1);
        assert_eq!(rows_kept(&f), (500, 1499, MAX_MATCHES));
        write(&c, "\x1b[2J");
        f.output();
        drive(&mut f, &c, false, space(&c, "hit").end - 1);
        assert!(f.matches.len() < MAX_MATCHES, "the premise: fewer kept");
        assert!(f.status().capped, "rows 0-499 still have matches");
    }

    /// 有新输出：丢掉起点在上次 live_from 以后的和修剪掉的；当前项被丢掉了，扫完取同一个位置或者
    /// 后面最近的，不滚过去。
    #[test]
    fn a_rescan_keeps_the_current_position_without_scrolling() {
        let mut f = open("hit");
        let (id, ..) = f.begin(true, 50);
        f.reply(
            id,
            Reply::Begin {
                space: sp(0, 40, 60),
                full: true,
                from: 0,
            },
        );
        f.reply(
            id,
            Reply::Chunk {
                up: true,
                matches: vec![at(2, 0, 3), at(20, 0, 3), at(42, 0, 3)],
            },
        );
        f.reply(id, Reply::End { missed: None });
        assert_eq!(f.current(), Some(at(42, 0, 3)));

        f.output();
        assert!(f.needs_rescan());
        let (id, _, scan, ..) = f.begin(false, 50);
        assert_eq!(
            scan,
            Scan::From {
                row: 40,
                layout: 1,
                bottom: 50
            }
        );
        f.reply(
            id,
            Reply::Begin {
                space: sp(10, 50, 70),
                full: false,
                from: 40,
            },
        );
        let a = f.reply(
            id,
            Reply::Chunk {
                up: false,
                matches: vec![at(43, 1, 3), at(48, 0, 3), at(60, 0, 3)],
            },
        );
        assert!(!a.reveal);
        // 扫完以前进度不变：旧的留着，新的攒着；增量重扫不算"还在扫"。
        let during = f.status();
        assert_eq!((during.total, during.current), (3, Some(2)));
        assert!(!during.searching);
        let a = f.reply(id, Reply::End { missed: None });
        assert!(!a.reveal);
        // 修剪掉的第 2 行、作废的第 42 行没了，换进 43、48 和 60；当前项取 42 后面最近的 43，不是
        // 新查询规则选的（视口最后一行往上最近的 48）。
        assert_eq!(
            f.matches,
            [at(20, 0, 3), at(43, 1, 3), at(48, 0, 3), at(60, 0, 3)]
        );
        assert_eq!(f.current(), Some(at(43, 1, 3)));
    }

    /// 查询串先到、输出后到：整个扫描什么都没找到，增量重扫才找到。当前项照新查询的规则选（视口
    /// 最后一行或更上面、最近的；正好在最后一行上的也算），不滚过去。
    #[test]
    fn the_first_matches_from_a_rescan_pick_the_nearest_above() {
        let mut f = open("hit");
        let (id, ..) = f.begin(true, 23);
        f.reply(
            id,
            Reply::Begin {
                space: sp(0, 0, 1),
                full: true,
                from: 0,
            },
        );
        f.reply(id, Reply::End { missed: None });
        assert_eq!(f.current(), None);
        f.output();
        let (id, ..) = f.begin(false, 23);
        f.reply(
            id,
            Reply::Begin {
                space: sp(0, 0, 40),
                full: false,
                from: 0,
            },
        );
        f.reply(
            id,
            Reply::Chunk {
                up: false,
                matches: vec![at(1, 0, 3), at(20, 0, 3), at(23, 0, 3), at(30, 0, 3)],
            },
        );
        let a = f.reply(id, Reply::End { missed: None });
        assert!(!a.reveal);
        assert_eq!(f.current(), Some(at(23, 0, 3)));
    }

    /// 任务在飞时来了几次输出，只攒成一次：扫完以后再起一次增量重扫。
    #[test]
    fn output_during_a_scan_coalesces_into_one_rescan() {
        let mut f = open("hit");
        let (id, ..) = f.begin(true, 50);
        f.reply(
            id,
            Reply::Begin {
                space: sp(0, 40, 60),
                full: true,
                from: 0,
            },
        );
        for _ in 0..5 {
            f.output();
            assert!(!f.needs_rescan(), "busy");
        }
        let a = f.reply(id, Reply::End { missed: None });
        assert!(a.rescan);
        let (id, _, scan, ..) = f.begin(false, 50);
        assert!(matches!(scan, Scan::From { .. }));
        assert!(!f.needs_rescan());
        let a = f.reply(id, Reply::End { missed: None });
        assert!(!a.rescan, "one rescan for all five");
    }

    /// 上一个、下一个到头循环；跳一步以后的进度一定报，带 stepped，没变也报；其余时候变了才报。
    #[test]
    fn steps_wrap_and_are_always_reported() {
        let mut f = open("hit");
        let (id, ..) = f.begin(true, 100);
        f.reply(
            id,
            Reply::Begin {
                space: sp(0, 90, 100),
                full: true,
                from: 0,
            },
        );
        f.reply(
            id,
            Reply::Chunk {
                up: true,
                matches: vec![at(10, 0, 3), at(20, 0, 3)],
            },
        );
        f.reply(id, Reply::End { missed: None });
        assert!(f.take_status().is_some());
        assert_eq!(f.take_status(), None, "unchanged");
        assert_eq!(f.step(false), Some(at(10, 0, 3)), "wraps to the first");
        assert_eq!(f.step(true), Some(at(20, 0, 3)), "wraps to the last");
        let s = f.take_status().unwrap();
        assert!(s.stepped);
        assert_eq!(f.take_status(), None);

        let mut one = open("hit");
        let (id, ..) = one.begin(true, 100);
        one.reply(
            id,
            Reply::Begin {
                space: sp(0, 90, 100),
                full: true,
                from: 0,
            },
        );
        one.reply(
            id,
            Reply::Chunk {
                up: true,
                matches: vec![at(10, 0, 3)],
            },
        );
        one.reply(id, Reply::End { missed: None });
        one.take_status();
        one.step(false);
        let s = one
            .take_status()
            .expect("a step with one match is still reported");
        assert_eq!((s.current, s.stepped), (Some(0), true));
    }

    /// 关掉时记下当前项；关着时 ⌘G 打开：扫完从记下的位置往后取，⇧⌘G 往前；记下的位置失效了按
    /// 新查询的规则选。
    #[test]
    fn find_next_after_reopening_starts_from_the_remembered_match() {
        let full = |f: &mut FindState, layout: u64, matches: Vec<SearchMatch>| {
            let (id, ..) = f.begin(true, 100);
            f.reply(
                id,
                Reply::Begin {
                    space: SearchSpace {
                        layout,
                        ..sp(0, 90, 100)
                    },
                    full: true,
                    from: 0,
                },
            );
            f.reply(id, Reply::Chunk { up: true, matches });
            f.reply(id, Reply::End { missed: None })
        };
        let three = || vec![at(10, 0, 3), at(20, 0, 3), at(30, 0, 3)];
        let mut f = open("hit");
        full(&mut f, 1, three());
        f.step(false);
        f.step(false);
        assert_eq!(f.current(), Some(at(20, 0, 3)));
        assert_eq!(f.close(), Some((at(20, 0, 3), 1)));
        assert_eq!(f.take_status(), None, "closed");

        f.open = true;
        f.defer_step(false);
        let a = full(&mut f, 1, three());
        assert!(a.reveal);
        assert_eq!(f.current(), Some(at(30, 0, 3)));
        assert!(f.take_status().unwrap().stepped);

        f.close();
        f.open = true;
        f.defer_step(true);
        full(&mut f, 1, three());
        assert_eq!(f.current(), Some(at(20, 0, 3)));

        f.close();
        f.open = true;
        f.defer_step(false);
        full(&mut f, 2, three());
        assert_eq!(
            f.current(),
            Some(at(30, 0, 3)),
            "layout changed: nearest the bottom"
        );

        // 关着时 ⌘E 换了查询串：记下的是旧查询串的匹配，⇧⌘G 不从它往前跳，按新查询的规则选。
        f.close();
        assert!(f.set_query("other", false));
        f.open = true;
        f.defer_step(true);
        full(&mut f, 2, three());
        assert_eq!(f.current(), Some(at(30, 0, 3)), "a new query forgets");
    }

    /// 关着时 ⌘G 打开：扫的途中不选当前项、不滚，扫完才跳；记下的那一行已经修剪掉时按新查询的规则
    /// 选。扫描回 Nothing 时这一步作废，下一次扫描照普通的新查询来。
    #[test]
    fn a_deferred_step_waits_for_the_end_and_skips_trimmed_rows() {
        let three = || vec![at(30, 0, 3), at(40, 0, 3), at(50, 0, 3)];
        let begin = |f: &mut FindState| {
            let (id, ..) = f.begin(true, 100);
            f.reply(
                id,
                Reply::Begin {
                    space: sp(25, 90, 100),
                    full: true,
                    from: 25,
                },
            );
            id
        };
        let mut f = open("hit");
        f.remembered = Some((at(20, 0, 3), 1));
        f.defer_step(false);
        let id = begin(&mut f);
        let a = f.reply(
            id,
            Reply::Chunk {
                up: true,
                matches: three(),
            },
        );
        assert!(!a.reveal);
        assert_eq!(f.current(), None, "not before the end");
        let a = f.reply(id, Reply::End { missed: None });
        assert!(a.reveal);
        assert_eq!(
            f.current(),
            Some(at(50, 0, 3)),
            "row 20 is trimmed: nearest the bottom, not the one after it"
        );

        f.defer_step(false);
        let (id, ..) = f.begin(true, 100);
        f.reply(id, Reply::Nothing);
        let id = begin(&mut f);
        let a = f.reply(
            id,
            Reply::Chunk {
                up: true,
                matches: three(),
            },
        );
        assert!(a.reveal, "an ordinary new search after Nothing");
    }

    /// 高亮按行切开，裁到视口里；跨行的匹配中间几行占满整行。
    #[test]
    fn spans_split_matches_by_row_and_clip_to_the_viewport() {
        let mut f = open("x");
        let (id, ..) = f.begin(true, 20);
        f.reply(
            id,
            Reply::Begin {
                space: sp(0, 20, 30),
                full: true,
                from: 0,
            },
        );
        let wrapped = SearchMatch {
            start: GridPos { row: 9, col: 7 },
            end: GridPos { row: 12, col: 1 },
        };
        f.reply(
            id,
            Reply::Chunk {
                up: true,
                matches: vec![at(5, 0, 2), wrapped, at(13, 3, 2)],
            },
        );
        let spans = f.spans(10, 3, 10);
        let s = |row, start_col, end_col, current| FindSpan {
            row,
            start_col,
            end_col,
            current,
        };
        assert_eq!(
            spans,
            [s(0, 0, 9, false), s(1, 0, 9, false), s(2, 0, 1, false)],
            "row 9 and row 13 are outside, row 5 too"
        );
        assert_eq!(f.current(), Some(at(13, 3, 2)));
        assert_eq!(f.spans(13, 1, 10), [s(0, 3, 4, true)]);
        f.close();
        assert!(f.spans(10, 3, 10).is_empty());
    }

    /// 测量（不在平时跑）：10 万行 scrollback，80×24，上限 10 MiB（只留得住约 1.6 万行）和 64 MiB（装得下）各一遍。四种查询串：
    /// 每 100 行一处（正好 1000 处，最后一块才到上限）、每行都有（第一块就超过上限，往上的块照样扫完
    /// 整块）、全部只有 10 处（扫完整个 scrollback）、没有匹配。报：
    /// 整个扫描（`run`）的时间；每次 `find` 调用（就是一次持锁）的时间，按 `run` 的分块和每次上限
    /// 照做一遍；另一个线程一直抢锁时等得最久的一次。
    /// `cargo test --release -p sotty-appcore --lib -- find::tests::measure_scan --ignored --nocapture`
    #[test]
    #[ignore]
    fn measure_scan_100k() {
        const LINES: u64 = 100_000;
        for bytes in [10 << 20, 64 << 20] {
            let c = core_with(80, 24, bytes);
            let mut text = String::new();
            for i in 0..LINES {
                let tag = if i % 100 == 7 { " every" } else { "" };
                let rare = if i % 10_000 == 3 { " rare" } else { "" };
                text.push_str(&format!(
                    "{i:06} the quick brown fox jumps over the lazy dog{tag}{rare}\r\n"
                ));
            }
            write(&c, &text);
            let sp = space(&c, "x");
            let rows = sp.end - sp.first;
            println!("scrollback {} MiB: {rows} rows kept", bytes >> 20);
            if rows < LINES {
                continue;
            }
            for query in ["every", "fox", "rare", "absent"] {
                let bottom = sp.end - 1;
                // 整个扫描，5 次取中位数和最大值。
                let mut totals: Vec<f64> = (0..5)
                    .map(|_| {
                        let j = job(&c, query, Scan::Full { bottom }, MAX_MATCHES);
                        let t = Instant::now();
                        let r = replies(&j);
                        assert!(matches!(r.last(), Some(Reply::End { .. })));
                        t.elapsed().as_secs_f64() * 1e3
                    })
                    .collect();
                totals.sort_by(f64::total_cmp);
                // 每次 find 调用（持锁）的时间：和 run 一样的分块、每次上限。
                let q = SearchQuery::new(query, false);
                let mut holds = Vec::new();
                let mut found = 0usize;
                'plan: for (rows, up) in plan_full(&sp, bottom) {
                    let mut start = rows.start;
                    let mut out = Vec::new();
                    loop {
                        let per_call = if up {
                            PER_CALL
                        } else {
                            PER_CALL
                                .min(MAX_MATCHES.saturating_sub(found + out.len()))
                                .max(1)
                        };
                        let t = Instant::now();
                        let outcome =
                            c.lock()
                                .find(&q, sp.layout, start..rows.end, per_call, &mut out);
                        holds.push(t.elapsed().as_secs_f64() * 1e3);
                        match outcome {
                            FindOutcome::Done { next: Some(next) }
                                if up || found + out.len() < MAX_MATCHES =>
                            {
                                start = next
                            }
                            _ => break,
                        }
                    }
                    found += out.len();
                    if found >= MAX_MATCHES {
                        break 'plan;
                    }
                }
                holds.sort_by(f64::total_cmp);
                let p99 = holds[(holds.len() * 99 / 100).min(holds.len() - 1)];
                // 另一个线程一直抢锁：等得最久的一次。
                let stop = Arc::new(std::sync::atomic::AtomicBool::new(false));
                let contender = {
                    let (c, stop) = (c.clone(), stop.clone());
                    std::thread::spawn(move || {
                        let mut worst = 0f64;
                        while !stop.load(Ordering::Relaxed) {
                            let t = Instant::now();
                            drop(c.lock());
                            worst = worst.max(t.elapsed().as_secs_f64() * 1e3);
                            std::thread::yield_now();
                        }
                        worst
                    })
                };
                let j = job(&c, query, Scan::Full { bottom }, MAX_MATCHES);
                let t = Instant::now();
                let r = replies(&j);
                let contended = t.elapsed().as_secs_f64() * 1e3;
                stop.store(true, Ordering::Relaxed);
                let worst_wait = contender.join().unwrap();
                let total = r
                    .iter()
                    .map(|r| match r {
                        Reply::Chunk { matches, .. } => matches.len(),
                        _ => 0,
                    })
                    .sum::<usize>();
                println!(
                    "{query:>6}: {total} matches returned; scan median {:.2} ms, max {:.2} ms; {} find calls, \
                     hold p50 {:.3} ms, p99 {:.3} ms, max {:.3} ms; with a contender: scan {contended:.2} ms, \
                     longest wait {worst_wait:.3} ms",
                    totals[2],
                    totals[4],
                    holds.len(),
                    holds[holds.len() / 2],
                    p99,
                    holds[holds.len() - 1],
                );
            }
        }
    }

    /// 测量（不在平时跑）：10 万行、每行都有匹配时，一块交回多少处，主线程处理一块
    /// （[`FindState::reply`]，不拿内核的锁）要多久。"fox" 每行一处，"o" 每行四处。每种查询串整个
    /// 扫 5 次，报每块的处数最大值、处理一块的 p50 和最大值。
    /// `cargo test --release -p sotty-appcore --lib -- find::tests::measure_reply --ignored --nocapture`
    #[test]
    #[ignore]
    fn measure_reply_100k() {
        const LINES: u64 = 100_000;
        let c = core_with(80, 24, 64 << 20);
        let mut text = String::new();
        for i in 0..LINES {
            text.push_str(&format!(
                "{i:06} the quick brown fox jumps over the lazy dog\r\n"
            ));
        }
        write(&c, &text);
        let bottom = space(&c, "x").end - 1;
        assert!(bottom - space(&c, "x").first >= LINES, "all rows kept");
        for query in ["fox", "o"] {
            let (mut sizes, mut times) = (Vec::new(), Vec::new());
            for _ in 0..5 {
                let mut f = open(query);
                let (id, latest, scan, limit, kept) = f.begin(true, bottom);
                let job = Job {
                    id,
                    latest,
                    core: c.clone(),
                    text: query.into(),
                    case_sensitive: false,
                    scan,
                    limit,
                    kept,
                };
                let mut out = Vec::new();
                run(&job, |r| out.push(r));
                for r in out {
                    let n = match &r {
                        Reply::Chunk { matches, .. } => Some(matches.len()),
                        _ => None,
                    };
                    let t = Instant::now();
                    f.reply(id, r);
                    if let Some(n) = n {
                        sizes.push(n);
                        times.push(t.elapsed().as_secs_f64() * 1e3);
                    }
                }
                assert_eq!(f.matches.len(), MAX_MATCHES);
            }
            times.sort_by(f64::total_cmp);
            println!(
                "{query:>3}: {} chunks, largest {} matches; reply p50 {:.3} ms, max {:.3} ms",
                sizes.len(),
                sizes.iter().max().unwrap(),
                times[times.len() / 2],
                times[times.len() - 1],
            );
        }
    }
}
