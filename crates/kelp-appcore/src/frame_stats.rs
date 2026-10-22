//! 帧的统计（`frame-stats` feature，默认关；macos-shell.md §1.2 的 1b 测量）。关着时这个模块和
//! Session 里所有调用它的地方都不编译，热路径上一条指令也不加。
//!
//! 打开时每次运行写一个文件：state 目录（`state.toml` 所在的目录）下的
//! `frame-stats/<前端>-<启动时刻>-<pid>.jsonl`。只记时间戳和计数，**不记屏幕内容、按键字符、
//! 路径**。每行一条记录，时间都是从启动起的微秒：
//!
//! - `start`：`frontend`（`winit` 或 `swift`）；
//! - `frame`：画完一帧。`dur` 从开始画到 present 返回；`ok` 是不是真的上屏了；`cpu` 是进程到这时
//!   的 CPU 时间（用户加系统）；`ticks` 是从上一条记录起前端调了几次 [`Session::tick`]；`slack` 是
//!   display link 的目标显示时间减去 present 返回的时刻，没有 display link 时没有这一项；
//! - `key`：一次按下的键从 [`Session::key`] 进来，到它之后第一次有输出、再画完的那一帧 present
//!   返回（`lat`）。持续输出时"之后的第一次输出"不一定是这个键的回显，量的是"按键到画面更新"；
//! - `mark`：遮挡、焦点这类状态变化，也带 `cpu`，空闲时段的 CPU 靠它们和帧记录算。
//!
//! [`Session::tick`]: crate::session::Session::tick
//! [`Session::key`]: crate::session::Session::key

use std::collections::VecDeque;
use std::fs::File;
use std::io::{BufWriter, Write};
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant, SystemTime};

/// 隔这么久至少落一次盘，进程被杀掉时丢得不多。
const FLUSH_EVERY: Duration = Duration::from_secs(10);
/// 按下以后这么久还没有输出，就不再等它（快捷键之类不回显的键）。
const KEY_GIVE_UP: Duration = Duration::from_secs(1);

pub(crate) struct FrameStats {
    t0: Instant,
    out: Option<BufWriter<File>>,
    flushed: Instant,
    /// 还没算出延迟的按键：按下的时刻，和之后来没来过输出。
    keys: VecDeque<(Instant, bool)>,
    ticks: u32,
    /// 这一帧 display link 给的目标显示时间（秒，`CLOCK_UPTIME_RAW`，和 `CACurrentMediaTime`
    /// 同一个时基）。
    target: Option<f64>,
}

impl FrameStats {
    pub(crate) fn new() -> Self {
        let now = Instant::now();
        FrameStats {
            t0: now,
            out: None,
            flushed: now,
            keys: VecDeque::new(),
            ticks: 0,
            target: None,
        }
    }

    /// 开始记录。`state_path` 是 `state.toml` 的路径，文件放在它旁边的 `frame-stats` 目录里。
    pub(crate) fn open(&mut self, state_path: Option<&Path>, frontend: &'static str) {
        let Some(dir) = state_path
            .and_then(Path::parent)
            .map(|d| d.join("frame-stats"))
        else {
            log::warn!("frame-stats: no state directory, not recording");
            return;
        };
        match create(&dir, frontend) {
            Ok((path, file)) => {
                log::info!("frame-stats: recording to {}", path.display());
                self.out = Some(BufWriter::with_capacity(64 * 1024, file));
                self.line(format_args!(
                    r#"{{"ev":"start","t":0,"frontend":"{frontend}"}}"#
                ));
            }
            Err(err) => log::warn!(
                "frame-stats: can't create a file in {}: {err}",
                dir.display()
            ),
        }
    }

    pub(crate) fn tick(&mut self) {
        self.ticks = self.ticks.saturating_add(1);
    }

    pub(crate) fn key(&mut self, now: Instant) {
        if self.out.is_some() {
            self.keys.push_back((now, false));
        }
    }

    /// 活动 tab 有新的输出。
    pub(crate) fn output(&mut self, now: Instant) {
        while self
            .keys
            .front()
            .is_some_and(|(t, seen)| !seen && now.duration_since(*t) > KEY_GIVE_UP)
        {
            self.keys.pop_front();
        }
        for (_, seen) in &mut self.keys {
            *seen = true;
        }
    }

    pub(crate) fn vsync(&mut self, target: f64) {
        self.target = (target > 0.0).then_some(target);
    }

    /// 画完一帧：`start` 是开始画的时刻。
    pub(crate) fn frame(&mut self, start: Instant, presented: bool) {
        if self.out.is_none() {
            return;
        }
        let end = Instant::now();
        let t = self.us(end);
        let dur = end.duration_since(start).as_micros();
        let cpu = cpu_us();
        let ticks = std::mem::take(&mut self.ticks);
        let ok = u8::from(presented);
        match self.target.take() {
            Some(target) => {
                let slack = ((target - uptime_s()) * 1e6).round() as i64;
                self.line(format_args!(
                    r#"{{"ev":"frame","t":{t},"dur":{dur},"ok":{ok},"cpu":{cpu},"ticks":{ticks},"slack":{slack}}}"#
                ));
            }
            None => self.line(format_args!(
                r#"{{"ev":"frame","t":{t},"dur":{dur},"ok":{ok},"cpu":{cpu},"ticks":{ticks}}}"#
            )),
        }
        if !presented {
            return;
        }
        while self.keys.front().is_some_and(|(_, seen)| *seen) {
            let (k, _) = self.keys.pop_front().expect("checked");
            let kt = self.us(k);
            let lat = end.duration_since(k).as_micros();
            self.line(format_args!(r#"{{"ev":"key","t":{kt},"lat":{lat}}}"#));
        }
    }

    pub(crate) fn mark(&mut self, name: &'static str) {
        if self.out.is_none() {
            return;
        }
        let t = self.us(Instant::now());
        let cpu = cpu_us();
        let ticks = std::mem::take(&mut self.ticks);
        match wakeups() {
            Some((idle, interrupt)) => self.line(format_args!(
                r#"{{"ev":"mark","t":{t},"name":"{name}","cpu":{cpu},"ticks":{ticks},"wk":{interrupt},"idlew":{idle}}}"#
            )),
            None => self.line(format_args!(
                r#"{{"ev":"mark","t":{t},"name":"{name}","cpu":{cpu},"ticks":{ticks}}}"#
            )),
        }
    }

    pub(crate) fn flush(&mut self) {
        if let Some(out) = &mut self.out
            && let Err(err) = out.flush()
        {
            log::warn!("frame-stats: write failed, not recording: {err}");
            self.out = None;
        }
    }

    fn us(&self, t: Instant) -> u128 {
        t.duration_since(self.t0).as_micros()
    }

    fn line(&mut self, args: std::fmt::Arguments<'_>) {
        let Some(out) = &mut self.out else { return };
        if let Err(err) = writeln!(out, "{args}") {
            log::warn!("frame-stats: write failed, not recording: {err}");
            self.out = None;
            return;
        }
        if self.flushed.elapsed() >= FLUSH_EVERY {
            self.flushed = Instant::now();
            self.flush();
        }
    }
}

impl Drop for FrameStats {
    fn drop(&mut self) {
        self.mark("exit");
        self.flush();
    }
}

fn create(dir: &Path, frontend: &str) -> std::io::Result<(PathBuf, File)> {
    use std::os::unix::fs::{DirBuilderExt, OpenOptionsExt};
    std::fs::DirBuilder::new()
        .recursive(true)
        .mode(0o700)
        .create(dir)?;
    let started = SystemTime::now()
        .duration_since(SystemTime::UNIX_EPOCH)
        .map_or(0, |d| d.as_secs());
    let path = dir.join(format!("{frontend}-{started}-{}.jsonl", std::process::id()));
    let file = std::fs::OpenOptions::new()
        .write(true)
        .create_new(true)
        .mode(0o600)
        .open(&path)?;
    Ok((path, file))
}

/// 进程到现在用掉的 CPU 时间（用户加系统），微秒。
fn cpu_us() -> i64 {
    // SAFETY: getrusage 只写传进去的结构体。
    let mut usage: libc::rusage = unsafe { std::mem::zeroed() };
    if unsafe { libc::getrusage(libc::RUSAGE_SELF, &mut usage) } != 0 {
        return -1;
    }
    let us = |tv: libc::timeval| tv.tv_sec * 1_000_000 + i64::from(tv.tv_usec);
    us(usage.ru_utime) + us(usage.ru_stime)
}

/// 进程到现在的唤醒次数（累计）：(把 CPU 从空闲里叫醒的, 所有中断唤醒)，取自
/// `proc_pid_rusage` 的 `ri_pkg_idle_wkups`、`ri_interrupt_wkups`（top 的 IDLEW 是前一个）。
/// 【实测】每 100 ms 睡醒一次的进程每 2 秒中断唤醒 19–20 次，空闲唤醒 0；每 1 ms 一次的
/// 1579–1604 次，空闲唤醒 9–196 次（系统负载 5–10）。空闲唤醒只在 CPU 本来闲着时才算，随系统负载
/// 变，只当旁证；中断唤醒和定时器一一对应。
#[cfg(target_os = "macos")]
fn wakeups() -> Option<(u64, u64)> {
    let mut info: libc::rusage_info_v2 = unsafe { std::mem::zeroed() };
    // SAFETY: flavor 是 V2，缓冲区就是 rusage_info_v2，只写它。
    let ok = unsafe {
        libc::proc_pid_rusage(
            std::process::id() as libc::c_int,
            libc::RUSAGE_INFO_V2,
            (&raw mut info).cast(),
        )
    } == 0;
    ok.then_some((info.ri_pkg_idle_wkups, info.ri_interrupt_wkups))
}

#[cfg(not(target_os = "macos"))]
fn wakeups() -> Option<(u64, u64)> {
    None
}

/// `CLOCK_UPTIME_RAW`，秒：和 `CACurrentMediaTime`（display link 的时间戳）同一个时基。
fn uptime_s() -> f64 {
    #[cfg(target_os = "macos")]
    let clock = libc::CLOCK_UPTIME_RAW;
    #[cfg(not(target_os = "macos"))]
    let clock = libc::CLOCK_MONOTONIC;
    // SAFETY: clock_gettime 只写传进去的结构体。
    let mut ts: libc::timespec = unsafe { std::mem::zeroed() };
    unsafe { libc::clock_gettime(clock, &mut ts) };
    ts.tv_sec as f64 + ts.tv_nsec as f64 * 1e-9
}

#[cfg(test)]
mod tests {
    use super::*;

    fn lines(dir: &Path) -> Vec<serde_json::Value> {
        let file = std::fs::read_dir(dir.join("frame-stats"))
            .unwrap()
            .next()
            .unwrap()
            .unwrap()
            .path();
        std::fs::read_to_string(file)
            .unwrap()
            .lines()
            .map(|l| serde_json::from_str(l).unwrap())
            .collect()
    }

    /// 键的延迟算到它之后有输出、再上屏的那一帧；没上屏的帧不算，不回显的键过一阵就不等了。
    #[test]
    fn a_key_is_timed_to_the_first_presented_frame_after_output() {
        let dir = tempfile::tempdir().unwrap();
        let mut stats = FrameStats::new();
        stats.open(Some(&dir.path().join("state.toml")), "swift");
        let t = Instant::now();
        stats.key(t);
        stats.frame(t, true);
        stats.output(t + Duration::from_millis(1));
        stats.frame(t, false);
        stats.vsync(uptime_s() + 0.008);
        stats.tick();
        stats.frame(t, true);
        // 不回显的键：一秒后来的输出不算它的。
        stats.key(t);
        stats.output(t + Duration::from_secs(2));
        stats.frame(t, true);
        drop(stats);

        let lines = lines(dir.path());
        let ev: Vec<_> = lines.iter().map(|l| l["ev"].as_str().unwrap()).collect();
        assert_eq!(
            ev,
            ["start", "frame", "frame", "frame", "key", "frame", "mark"],
            "{lines:?}"
        );
        assert_eq!(lines[0]["frontend"], "swift");
        assert!(lines[1].get("slack").is_none());
        assert_eq!(lines[2]["ok"], 0);
        assert_eq!(lines[3]["ticks"], 1);
        let slack = lines[3]["slack"].as_i64().unwrap();
        assert!((0..=8000).contains(&slack), "{slack}");
        assert!(lines[4]["lat"].as_u64().unwrap() > 0);
        assert!(lines[3]["cpu"].as_i64().unwrap() > 0);
        assert_eq!(lines[6]["name"], "exit");
        // 只有数字和固定的标签。
        for line in &lines {
            for (k, v) in line.as_object().unwrap() {
                assert!(
                    v.is_number() || matches!(k.as_str(), "ev" | "frontend" | "name"),
                    "{k}: {v}"
                );
            }
        }
    }

    /// mark 带着进程累计的唤醒次数：两条 mark 之间睡醒 50 次，中断唤醒至少多出 50 次。
    #[test]
    #[cfg(target_os = "macos")]
    fn marks_count_the_wakeups_in_between() {
        let dir = tempfile::tempdir().unwrap();
        let mut stats = FrameStats::new();
        stats.open(Some(&dir.path().join("state.toml")), "swift");
        stats.mark("idle");
        for _ in 0..50 {
            std::thread::sleep(Duration::from_millis(2));
        }
        stats.mark("typing");
        drop(stats);
        let lines = lines(dir.path());
        let count = |name: &str, key: &str| {
            let mark = lines.iter().find(|l| l["name"] == name).unwrap();
            mark[key]
                .as_u64()
                .unwrap_or_else(|| panic!("{key} in {mark}"))
        };
        let woke = count("typing", "wk") - count("idle", "wk");
        assert!(woke >= 50, "{woke}");
        assert!(count("typing", "idlew") >= count("idle", "idlew"));
    }

    #[test]
    fn nothing_is_written_without_a_state_directory() {
        let mut stats = FrameStats::new();
        stats.open(None, "winit");
        stats.key(Instant::now());
        assert!(stats.keys.is_empty());
        stats.frame(Instant::now(), true);
    }
}
