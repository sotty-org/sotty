//! 按进程树认出 pane 前台跑的 agent（设计草案 §6.3，调研 §6.5）。
//!
//! 流程：PTY 的前台进程组（`tcgetpgrp`，sotty-term 的 `ForegroundProbe`）→ 组里的进程 →
//! 每个进程的可执行文件路径和 argv → 按路径认 Claude / Codex。
//!
//! 只看可执行文件路径，不看用户敲的命令：用户常给 `claude`、`codex` 配 alias，带着权限绕过
//! 参数（调研 §5）。`KERN_PROCARGS2` 只能查同一用户的进程，正好够用；`proc_pidpath` 别的用户的
//! 进程也读得到（实测：root 的 launchd）。

use std::path::{Path, PathBuf};

use crate::AgentKind;
use crate::resume::{self, Agent};

/// 前台进程组里的一个进程。
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ProcInfo {
    pub pid: u32,
    pub exe: PathBuf,
    pub argv: Vec<String>,
}

/// 认出来的 agent。
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct DetectedAgent {
    pub kind: AgentKind,
    pub pid: u32,
    /// 从可执行文件路径里取出的版本号（Claude 装在 `…/claude/versions/<ver>`）。
    pub version: Option<String>,
    /// 带着绕过权限确认的参数启动（tab 上要能看出来，参考 Otty）。
    pub bypass: bool,
    /// 恢复会话时要带上的启动参数（[`resume::launch_args`]）；不是交互会话时是 None。
    pub resume_args: Option<Vec<String>>,
    /// 从进程开着的会话文件认出来的会话 id（Codex 的 rollout 文件、agy 的 presence 锁文件；
    /// [`foreground_agent`] 填）。
    pub session: Option<String>,
    /// agent 进程的目录（[`foreground_agent`] 填）。
    pub cwd: Option<PathBuf>,
}

/// 认出 agent。Claude：路径在 `…/claude/versions/<ver>` 下，或者文件名就是 `claude`。
/// Codex：原生二进制文件名是 `codex`；也认 node 包装（可执行文件是 node，argv 里有
/// `@openai/codex`）。只看 argv 会把 `less …/@openai/codex/README.md` 也认成 Codex。
/// agy：可执行文件名是 `antigravity`（Homebrew Caskroom 包装 exec 出来的二进制）或 `agy`。
pub fn classify(exe: &Path, argv: &[String]) -> Option<DetectedAgent> {
    let name = exe.file_name()?.to_str()?;
    let components: Vec<&str> = exe.iter().filter_map(|c| c.to_str()).collect();
    let claude_version = components
        .windows(3)
        .find(|w| w[0] == "claude" && w[1] == "versions")
        .map(|w| w[2].to_owned());
    let kind = if claude_version.is_some() || name == "claude" {
        AgentKind::Claude
    } else if name == "codex"
        || (name == "node" && argv.iter().any(|a| a.contains("@openai/codex")))
    {
        AgentKind::Codex
    } else if name == "antigravity" || name == "agy" {
        AgentKind::Agy
    } else {
        return None;
    };
    // `--` 之后是给 agent 的提示文字（`claude -- --yolo`），不是参数。
    let flags = &argv[..argv.iter().position(|a| a == "--").unwrap_or(argv.len())];
    let bypass = flags.iter().any(|a| {
        matches!(
            a.as_str(),
            "--dangerously-skip-permissions"
                | "--dangerously-bypass-approvals-and-sandbox"
                | "--yolo"
        ) || a == "--permission-mode=bypassPermissions"
            || (kind == AgentKind::Agy
                && matches!(
                    a.as_str(),
                    "-dangerously-skip-permissions"
                        | "--dangerously-skip-permissions=true"
                        | "-dangerously-skip-permissions=true"
                ))
    }) || flags
        .windows(2)
        .any(|w| w[0] == "--permission-mode" && w[1] == "bypassPermissions");
    // 程序后面的参数。node 包装是 `node …/@openai/codex/bin/codex.js <参数>`。
    let skip = match name {
        "node" => argv.iter().position(|a| a.contains("@openai/codex"))? + 1,
        _ => 1,
    };
    let resume_args = Agent::from_kind(&kind)
        .and_then(|agent| resume::launch_args(agent, argv.get(skip..).unwrap_or_default()));
    Some(DetectedAgent {
        kind,
        pid: 0,
        version: claude_version,
        bypass,
        resume_args,
        session: None,
        cwd: None,
    })
}

/// 前台进程组里第一个认得出的 agent。组里的进程按 pid 从小到大看，父进程（真正的 agent）
/// 一般 pid 更小；它再起的 `claude -p` 之类的子进程排在后面。
pub fn foreground_agent(pgid: i32, launches: &mut CodexLaunches) -> Option<DetectedAgent> {
    let mut procs = process_group(pgid);
    procs.sort_by_key(|p| p.pid);
    let mut agent = procs.iter().find_map(|p| {
        classify(&p.exe, &p.argv).map(|mut agent| {
            agent.pid = p.pid;
            agent
        })
    })?;
    // 进程的目录继承自启动它的地方，agent 自己不换目录时就是启动的目录（子 shell、脚本里起的
    // 也对，父进程的目录就不一定）；自己换了的（`claude -w` 进 worktree）会话也在那里。
    agent.cwd = cwd(agent.pid);
    match agent.kind {
        AgentKind::Codex => {
            let native = |pid: u32| procs.iter().any(|p| p.pid == pid && is_native_codex(&p.exe));
            let group_children = |pid: u32| -> Vec<u32> {
                children(pid)
                    .into_iter()
                    .filter(|c| procs.iter().any(|p| p.pid == *c))
                    .collect()
            };
            let natives = native_codex(agent.pid, group_children, native);
            agent.session = natives
                .iter()
                .flat_map(|&pid| open_rollouts(pid))
                .max_by_key(|(modified, _)| *modified)
                .map(|(_, session)| session)
                // Codex 0.172 起会话由共用的 app-server 写，终端里的 codex 不开 rollout 文件。
                .or_else(|| launches.session(*natives.first()?));
        }
        AgentKind::Agy => {
            agent.session = open_agy_presence(agent.pid);
        }
        AgentKind::Claude | AgentKind::Other(_) => {}
    }
    Some(agent)
}

/// 一个原生 codex 进程：什么时候启动、在哪个目录干活。Codex 0.172 起终端里的 codex 不开会话文件，
/// 只能按它启动后几秒内在同一目录建的会话对上（[`crate::transcript::codex_session_started`]）。
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct CodexLaunch {
    pub pid: u32,
    pub started: std::time::SystemTime,
    /// `-C`/`--cd` 给的目录，没给时是进程的目录：Codex 记在会话里的是前者。
    pub cwd: PathBuf,
}

/// 对上过的 codex 进程和会话。对上以后不再扫会话目录、列进程：探测每秒都可能来一次。
#[derive(Default)]
pub struct CodexLaunches(std::collections::HashMap<(u32, std::time::SystemTime), String>);

impl CodexLaunches {
    /// 原生 codex `pid` 启动时建的会话；会话文件还没写出来（第一条消息之前）、对不上时是 None。
    fn session(&mut self, pid: u32) -> Option<String> {
        let me = codex_launch(pid)?;
        let key = (me.pid, me.started);
        if let Some(session) = self.0.get(&key) {
            return Some(session.clone());
        }
        let home = PathBuf::from(std::env::var_os("HOME")?);
        let session = crate::transcript::codex_session_started(&home, &me, &live_codex())?;
        // 进程会退出，留着的条目没用了：攒多了就从头记。
        if self.0.len() >= 64 {
            self.0.clear();
        }
        self.0.insert(key, session.clone());
        Some(session)
    }
}

/// 原生 codex 的可执行文件名。
fn is_native_codex(exe: &Path) -> bool {
    exe.file_name()
        .and_then(|n| n.to_str())
        .is_some_and(|n| n == "codex" || n.starts_with("codex-"))
}

fn codex_launch(pid: u32) -> Option<CodexLaunch> {
    let dir = cwd(pid)?;
    let argv = argv(libc::pid_t::try_from(pid).ok()?).unwrap_or_default();
    let flag = argv.iter().enumerate().find_map(|(i, a)| match a.as_str() {
        "-C" | "--cd" => argv.get(i + 1).map(String::as_str),
        _ => a.strip_prefix("--cd=").or_else(|| a.strip_prefix("-C").filter(|d| !d.is_empty())),
    });
    let cwd = match flag {
        Some(d) => std::fs::canonicalize(dir.join(d)).unwrap_or_else(|_| dir.join(d)),
        None => dir,
    };
    Some(CodexLaunch {
        pid,
        started: started(pid)?,
        cwd,
    })
}

/// 本机所有在跑的原生 codex。
fn live_codex() -> Vec<CodexLaunch> {
    all_pids()
        .into_iter()
        .filter(|&pid| {
            libc::pid_t::try_from(pid)
                .ok()
                .and_then(exe_path)
                .is_some_and(|exe| is_native_codex(&exe))
        })
        .filter_map(codex_launch)
        .collect()
}

#[cfg(target_os = "macos")]
fn all_pids() -> Vec<u32> {
    let mut pids = vec![0 as libc::c_int; 8192];
    let bytes = (pids.len() * std::mem::size_of::<libc::c_int>()) as libc::c_int;
    // SAFETY: 缓冲区有 bytes 字节，返回值是写进去的 pid 个数。
    let n = unsafe { libc::proc_listallpids(pids.as_mut_ptr().cast(), bytes) };
    pids.truncate(n.max(0) as usize);
    pids.into_iter()
        .filter_map(|p| u32::try_from(p).ok())
        .filter(|&p| p > 0)
        .collect()
}

#[cfg(not(target_os = "macos"))]
fn all_pids() -> Vec<u32> {
    Vec::new()
}

/// 开着会话 rollout 文件的原生 codex：从 agent 往下，每一支停在第一个原生 codex（直接起的就是
/// agent 自己，node 包装、npx 起的在下面几层）。不往它下面找：它跑的命令里可能还有一个 codex，
/// 开着另一个会话；它这会儿没开着 rollout 文件时宁可认不出（用 hook 报的会话），也不拿别人的。
fn native_codex(
    agent: u32,
    children: impl Fn(u32) -> Vec<u32>,
    native: impl Fn(u32) -> bool,
) -> Vec<u32> {
    let mut found = Vec::new();
    let mut next = vec![agent];
    while let Some(pid) = next.pop() {
        if native(pid) {
            found.push(pid);
        } else {
            next.extend(children(pid));
        }
    }
    found
}

/// 进程开着的所有 vnode 文件路径。
#[cfg(target_os = "macos")]
fn open_vnodes(pid: u32) -> Vec<PathBuf> {
    let Ok(pid) = libc::c_int::try_from(pid) else {
        return Vec::new();
    };
    let mut fds = vec![unsafe { std::mem::zeroed::<libc::proc_fdinfo>() }; 1024];
    let bytes = (fds.len() * std::mem::size_of::<libc::proc_fdinfo>()) as libc::c_int;
    // SAFETY: 缓冲区有 bytes 字节，返回值是写进去的字节数。
    let got = unsafe {
        libc::proc_pidinfo(
            pid,
            libc::PROC_PIDLISTFDS,
            0,
            fds.as_mut_ptr().cast(),
            bytes,
        )
    };
    fds.truncate(got.max(0) as usize / std::mem::size_of::<libc::proc_fdinfo>());
    fds.iter()
        .filter(|fd| fd.proc_fdtype == libc::PROX_FDTYPE_VNODE as u32)
        .filter_map(|fd| fd_path(pid, fd.proc_fd))
        .collect()
}

/// 进程开着的 Codex rollout 文件（`…/sessions/YYYY/MM/DD/rollout-*.jsonl`），各自的修改时间和
/// 所属的会话（[`session_of_rollout`]）。开着好几个时（`/new` 以后旧的还没关）调用方取最近
/// 写过的：fd 的大小说明不了先后，内核给的是最小的空闲号。
#[cfg(target_os = "macos")]
fn open_rollouts(pid: u32) -> Vec<(std::time::SystemTime, String)> {
    open_vnodes(pid)
        .iter()
        .filter_map(|path| session_of_rollout(path))
        .collect()
}

#[cfg(not(target_os = "macos"))]
fn open_rollouts(_pid: u32) -> Vec<(std::time::SystemTime, String)> {
    Vec::new()
}

/// 进程开着的 agy presence 锁文件（`…/presence/<uuid>.lock`）对应的会话 id。
/// 只有一个时不碰磁盘；开着好几个时用 `lstat` 取最近改过的。
#[cfg(target_os = "macos")]
fn open_agy_presence(pid: u32) -> Option<String> {
    let mut found: Vec<(PathBuf, String)> = Vec::new();
    for path in open_vnodes(pid) {
        if let Some(id) = session_of_agy_presence(&path)
            && !found.iter().any(|(_, existing)| existing == &id)
        {
            found.push((path, id));
        }
    }
    if found.len() <= 1 {
        return found.pop().map(|(_, id)| id);
    }
    found
        .into_iter()
        .filter_map(|(path, id)| {
            let modified = std::fs::symlink_metadata(&path).ok()?.modified().ok()?;
            Some((modified, id))
        })
        .max_by_key(|(modified, _)| *modified)
        .map(|(_, id)| id)
}

#[cfg(not(target_os = "macos"))]
fn open_agy_presence(_pid: u32) -> Option<String> {
    None
}

/// `…/presence/<uuid>.lock` 路径里的会话 id。只看路径，不打开文件。
fn session_of_agy_presence(path: &Path) -> Option<String> {
    if path.parent()?.file_name()?.to_str()? != "presence" {
        return None;
    }
    let id = path.file_name()?.to_str()?.strip_suffix(".lock")?;
    resume::is_session_id(id).then(|| id.to_owned())
}

/// `<sys/proc_info.h>` 的 `struct vnode_fdinfowithpath`（libc 没有）。
#[cfg(target_os = "macos")]
#[repr(C)]
struct VnodeFdInfoWithPath {
    pfi: [u8; 24],
    pvip: libc::vnode_info_path,
}

#[cfg(target_os = "macos")]
fn fd_path(pid: libc::c_int, fd: i32) -> Option<PathBuf> {
    const PROC_PIDFDVNODEPATHINFO: libc::c_int = 2;
    let mut info: VnodeFdInfoWithPath = unsafe { std::mem::zeroed() };
    let size = std::mem::size_of::<VnodeFdInfoWithPath>() as libc::c_int;
    // SAFETY: info 有 size 字节，返回值是写进去的字节数。
    let got = unsafe {
        libc::proc_pidfdinfo(
            pid,
            fd,
            PROC_PIDFDVNODEPATHINFO,
            (&raw mut info).cast(),
            size,
        )
    };
    (got == size).then(|| vip_path(&info.pvip)).flatten()
}

#[cfg(target_os = "macos")]
/// `vip_path` 是以 NUL 结尾的 MAXPATHLEN 字节（libc 把它拆成了 32×32）；空的是 None。
fn vip_path(info: &libc::vnode_info_path) -> Option<PathBuf> {
    use std::os::unix::ffi::OsStrExt;
    let raw = info.vip_path.as_flattened();
    // SAFETY: c_char 和 u8 大小、对齐一样，长度不变。
    let bytes = unsafe { std::slice::from_raw_parts(raw.as_ptr().cast::<u8>(), raw.len()) };
    let len = bytes.iter().position(|&b| b == 0).filter(|&n| n > 0)?;
    Some(PathBuf::from(std::ffi::OsStr::from_bytes(&bytes[..len])))
}

/// rollout 文件的修改时间，和它第一行 `session_meta` 里的 `session_id`：能 `codex resume` 的那个
/// 会话。不取文件名里的 id：Codex 给会话开的子线程（审查之类）也有自己的 rollout 文件，文件名是
/// 子线程的 id，`session_id` 才是它所属的会话。不是 `sessions` 目录下的 rollout 文件时是 None。
fn session_of_rollout(path: &Path) -> Option<(std::time::SystemTime, String)> {
    let name = path.file_name()?.to_str()?;
    if !path.iter().any(|c| c == "sessions")
        || !name.starts_with("rollout-")
        || !name.ends_with(".jsonl")
    {
        return None;
    }
    let (modified, first) = rollout_meta(path)?;
    // 没有 session_id 的旧版本不认：认不出它的子线程，接错线程比接不回更糟。
    let id = first.pointer("/payload/session_id")?.as_str()?;
    resume::is_session_id(id).then(|| (modified, id.to_owned()))
}

/// rollout 文件的修改时间和第一行的 `session_meta`；第一行不是 `session_meta` 时是 None。
pub(crate) fn rollout_meta(path: &Path) -> Option<(std::time::SystemTime, serde_json::Value)> {
    use std::io::{BufRead, Read};
    use std::os::unix::fs::OpenOptionsExt;
    // 第一行带着系统提示，实测 20–23 KB。
    const MAX_LINE: u64 = 256 * 1024;
    // O_NONBLOCK：路径万一是 FIFO，open 不会卡住探测线程；不是普通文件的不读。
    let file = std::fs::OpenOptions::new()
        .read(true)
        .custom_flags(libc::O_NONBLOCK)
        .open(path)
        .ok()?;
    let meta = file.metadata().ok().filter(|m| m.is_file())?;
    let mut line = Vec::new();
    std::io::BufReader::new(file.take(MAX_LINE))
        .read_until(b'\n', &mut line)
        .ok()?;
    let first: serde_json::Value = serde_json::from_slice(&line).ok()?;
    if first["type"] != "session_meta" {
        return None;
    }
    Some((meta.modified().ok()?, first))
}

/// 进程组里的所有进程（拿不到路径的跳过，比如别的用户的进程）。
#[cfg(target_os = "macos")]
pub fn process_group(pgid: i32) -> Vec<ProcInfo> {
    let mut pids = vec![0 as libc::pid_t; 256];
    let bytes = (pids.len() * std::mem::size_of::<libc::pid_t>()) as libc::c_int;
    // 返回值是填进去的 pid 个数。
    let n = unsafe { libc::proc_listpgrppids(pgid, pids.as_mut_ptr().cast(), bytes) };
    if n <= 0 {
        return Vec::new();
    }
    pids.truncate(n as usize);
    pids.into_iter()
        .filter(|&pid| pid > 0)
        .filter_map(|pid| {
            Some(ProcInfo {
                pid: pid as u32,
                exe: exe_path(pid)?,
                argv: argv(pid).unwrap_or_default(),
            })
        })
        .collect()
}

#[cfg(not(target_os = "macos"))]
pub fn process_group(_pgid: i32) -> Vec<ProcInfo> {
    // TODO(linux): 读 /proc/<pid>/stat 的 pgrp、/proc/<pid>/exe 和 cmdline。
    Vec::new()
}

/// 一个进程的可执行文件路径和 argv，和 [`process_group`] 里的一项一样。进程已经退出时是
/// None；别的用户的进程（`sudo`）读得到路径，读不到 argv（是空的）。
#[cfg(target_os = "macos")]
pub fn process(pid: u32) -> Option<ProcInfo> {
    let raw = libc::pid_t::try_from(pid).ok()?;
    Some(ProcInfo {
        pid,
        exe: exe_path(raw)?,
        argv: argv(raw).unwrap_or_default(),
    })
}

#[cfg(not(target_os = "macos"))]
pub fn process(_pid: u32) -> Option<ProcInfo> {
    // TODO(linux): /proc/<pid>/exe 和 cmdline，和 process_group 一起做。
    None
}

/// 进程的父进程 pid（`proc_pidinfo` 的 `pbi_ppid`）。查不到（进程已退出、别的用户的）时是 None。
#[cfg(target_os = "macos")]
pub fn parent_pid(pid: u32) -> Option<u32> {
    bsd_info(pid).map(|info| info.pbi_ppid)
}

/// 进程启动的时刻（`pbi_start_tvsec`、`pbi_start_tvusec`）。
#[cfg(target_os = "macos")]
fn started(pid: u32) -> Option<std::time::SystemTime> {
    let info = bsd_info(pid)?;
    let since_epoch = std::time::Duration::from_secs(info.pbi_start_tvsec)
        + std::time::Duration::from_micros(info.pbi_start_tvusec);
    Some(std::time::UNIX_EPOCH + since_epoch)
}

#[cfg(not(target_os = "macos"))]
fn started(_pid: u32) -> Option<std::time::SystemTime> {
    None
}

#[cfg(target_os = "macos")]
fn bsd_info(pid: u32) -> Option<libc::proc_bsdinfo> {
    let mut info: libc::proc_bsdinfo = unsafe { std::mem::zeroed() };
    let size = std::mem::size_of::<libc::proc_bsdinfo>() as libc::c_int;
    // SAFETY: info 是足够大的 proc_bsdinfo，proc_pidinfo 只往里写 size 字节。
    let got = unsafe {
        libc::proc_pidinfo(
            libc::c_int::try_from(pid).ok()?,
            libc::PROC_PIDTBSDINFO,
            0,
            (&raw mut info).cast(),
            size,
        )
    };
    (got == size).then_some(info)
}

/// `/proc/<pid>/stat`：`pid (comm) state ppid …`，comm 里可能有空格和括号，按最后一个 `)` 切。
#[cfg(not(target_os = "macos"))]
pub fn parent_pid(pid: u32) -> Option<u32> {
    let stat = std::fs::read_to_string(format!("/proc/{pid}/stat")).ok()?;
    stat.rsplit_once(')')?
        .1
        .split_whitespace()
        .nth(1)?
        .parse()
        .ok()
}

/// 进程当前的工作目录（`proc_pidinfo` 的 `PROC_PIDVNODEPATHINFO`，取 `pvi_cdir`）。
/// 查不到（进程已退出、别的用户的）时是 None。
#[cfg(target_os = "macos")]
pub fn cwd(pid: u32) -> Option<PathBuf> {
    let mut info: libc::proc_vnodepathinfo = unsafe { std::mem::zeroed() };
    let size = std::mem::size_of::<libc::proc_vnodepathinfo>() as libc::c_int;
    // SAFETY: info 是足够大的 proc_vnodepathinfo，proc_pidinfo 只往里写 size 字节。
    let got = unsafe {
        libc::proc_pidinfo(
            libc::c_int::try_from(pid).ok()?,
            libc::PROC_PIDVNODEPATHINFO,
            0,
            (&raw mut info).cast(),
            size,
        )
    };
    (got == size).then(|| vip_path(&info.pvi_cdir)).flatten()
}

#[cfg(not(target_os = "macos"))]
pub fn cwd(pid: u32) -> Option<PathBuf> {
    std::fs::read_link(format!("/proc/{pid}/cwd")).ok()
}

/// 进程的直接子进程（`proc_listchildpids`）。
#[cfg(target_os = "macos")]
pub fn children(pid: u32) -> Vec<u32> {
    let Ok(pid) = libc::pid_t::try_from(pid) else {
        return Vec::new();
    };
    let mut pids = vec![0 as libc::pid_t; 64];
    let bytes = (pids.len() * std::mem::size_of::<libc::pid_t>()) as libc::c_int;
    // 返回值是填进去的 pid 个数。
    let n = unsafe { libc::proc_listchildpids(pid, pids.as_mut_ptr().cast(), bytes) };
    if n <= 0 {
        return Vec::new();
    }
    pids.truncate(n as usize);
    pids.into_iter()
        .filter(|&p| p > 0)
        .map(|p| p as u32)
        .collect()
}

#[cfg(not(target_os = "macos"))]
pub fn children(_pid: u32) -> Vec<u32> {
    // TODO(linux): 读 /proc/<pid>/task/<pid>/children。现在只有 macOS 的 login 包装用得到。
    Vec::new()
}

#[cfg(target_os = "macos")]
fn exe_path(pid: libc::pid_t) -> Option<PathBuf> {
    let mut buf = vec![0u8; libc::PROC_PIDPATHINFO_MAXSIZE as usize];
    let n = unsafe { libc::proc_pidpath(pid, buf.as_mut_ptr().cast(), buf.len() as u32) };
    if n <= 0 {
        return None;
    }
    buf.truncate(n as usize);
    use std::os::unix::ffi::OsStringExt;
    Some(PathBuf::from(std::ffi::OsString::from_vec(buf)))
}

/// `KERN_PROCARGS2` 的内容：int argc，然后是可执行文件路径和若干 NUL 填充，再是 argc 个
/// 以 NUL 结尾的参数（后面还有环境变量，这里不读）。
#[cfg(target_os = "macos")]
fn argv(pid: libc::pid_t) -> Option<Vec<String>> {
    let mut mib = [libc::CTL_KERN, libc::KERN_PROCARGS2, pid];
    let mut size: libc::size_t = 0;
    let ok = unsafe {
        libc::sysctl(
            mib.as_mut_ptr(),
            3,
            std::ptr::null_mut(),
            &mut size,
            std::ptr::null_mut(),
            0,
        )
    };
    if ok != 0 || size < 4 {
        return None;
    }
    let mut buf = vec![0u8; size];
    let ok = unsafe {
        libc::sysctl(
            mib.as_mut_ptr(),
            3,
            buf.as_mut_ptr().cast(),
            &mut size,
            std::ptr::null_mut(),
            0,
        )
    };
    if ok != 0 {
        return None;
    }
    buf.truncate(size);
    parse_procargs(&buf)
}

fn parse_procargs(buf: &[u8]) -> Option<Vec<String>> {
    let argc = i32::from_ne_bytes(buf.get(..4)?.try_into().ok()?);
    let mut rest = &buf[4..];
    // 跳过可执行文件路径和它后面的 NUL 填充。
    let path_end = rest.iter().position(|&b| b == 0)?;
    rest = &rest[path_end..];
    let start = rest.iter().position(|&b| b != 0)?;
    rest = &rest[start..];
    let argv: Vec<String> = rest
        .split(|&b| b == 0)
        .take(usize::try_from(argc).ok()?)
        .map(|s| String::from_utf8_lossy(s).into_owned())
        .collect();
    Some(argv)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn args(list: &[&str]) -> Vec<String> {
        list.iter().map(|s| s.to_string()).collect()
    }

    /// 会话只从第一个原生 codex 读，不往它下面找：它跑的命令里的 codex 开着别的会话。
    #[test]
    fn codex_session_comes_from_the_first_native_codex_only() {
        // npx(1) → sh(2) → node(3) → codex(4) → 工具命令 codex exec(5)；node(3) 下还有 tee(6)。
        let tree = |pid| match pid {
            1 => vec![2],
            2 => vec![3],
            3 => vec![4, 6],
            4 => vec![5],
            _ => vec![],
        };
        let native = |pid| pid == 4 || pid == 5;
        assert_eq!(native_codex(1, tree, native), vec![4]);
        // 直接起的：就是它自己。
        assert_eq!(native_codex(4, tree, native), vec![4]);
        // 下面没有原生 codex：认不出，不拿别的进程的。
        assert_eq!(native_codex(6, tree, native), Vec::<u32>::new());
    }

    #[test]
    fn classifies_by_executable_path() {
        let claude = classify(
            Path::new("/Users/u/.local/share/claude/versions/2.1.304"),
            &args(&["claude", "--dangerously-skip-permissions"]),
        )
        .unwrap();
        assert_eq!(claude.kind, AgentKind::Claude);
        assert_eq!(claude.version.as_deref(), Some("2.1.304"));
        assert!(claude.bypass);

        let codex = classify(
            Path::new("/opt/homebrew/lib/node_modules/@openai/codex/vendor/aarch64-apple-darwin/codex/codex"),
            &args(&["codex", "--dangerously-bypass-approvals-and-sandbox"]),
        )
        .unwrap();
        assert_eq!(codex.kind, AgentKind::Codex);
        assert!(codex.bypass);

        // node 包装：exe 是 node，argv 里有 @openai/codex。
        let wrapped = classify(
            Path::new("/usr/local/bin/node"),
            &args(&["node", "/x/@openai/codex/bin/codex.js"]),
        );
        assert_eq!(wrapped.unwrap().kind, AgentKind::Codex);
        // 复查发现：`--` 之后是提示文字，不是参数。
        for argv in [
            ["claude", "--", "--yolo"].as_slice(),
            &["claude", "--", "--dangerously-skip-permissions"],
            &["claude", "--", "--permission-mode", "bypassPermissions"],
        ] {
            assert!(
                !classify(Path::new("/x/claude"), &args(argv))
                    .unwrap()
                    .bypass,
                "{argv:?}"
            );
        }
        assert!(
            classify(
                Path::new("/x/claude"),
                &args(&["claude", "--yolo", "--", "hi"])
            )
            .unwrap()
            .bypass
        );
        // 审查发现的 bug：别的程序的参数里出现 @openai/codex 路径，不是 Codex。
        for (exe, argv) in [
            (
                "/usr/bin/less",
                ["less", "/x/node_modules/@openai/codex/README.md"],
            ),
            ("/usr/bin/vim", ["vim", "/x/@openai/codex/bin/codex.js"]),
        ] {
            assert!(classify(Path::new(exe), &args(&argv)).is_none(), "{exe}");
        }

        // 敲的命令叫 claude 但实际是别的程序（alias 的反面）：只认路径。
        assert!(classify(Path::new("/bin/zsh"), &args(&["-zsh"])).is_none());
        assert!(classify(Path::new("/usr/bin/vim"), &args(&["vim", "claude.md"])).is_none());
        assert!(
            !classify(Path::new("/x/claude"), &args(&["claude"]))
                .unwrap()
                .bypass
        );
        assert!(
            classify(
                Path::new("/x/claude"),
                &args(&["claude", "--permission-mode", "bypassPermissions"])
            )
            .unwrap()
            .bypass
        );

        let agy = classify(
            Path::new("/opt/homebrew/Caskroom/antigravity-cli/1.5.12/antigravity"),
            &args(&["antigravity", "--dangerously-skip-permissions"]),
        )
        .unwrap();
        assert_eq!(agy.kind, AgentKind::Agy);
        assert!(agy.bypass);
        assert!(
            classify(
                Path::new("/usr/local/bin/agy"),
                &args(&["agy", "-dangerously-skip-permissions"])
            )
            .unwrap()
            .bypass
        );
        assert!(
            classify(
                Path::new("/usr/local/bin/agy"),
                &args(&["agy", "--dangerously-skip-permissions=true"])
            )
            .unwrap()
            .bypass
        );
        assert!(
            !classify(
                Path::new("/usr/local/bin/agy"),
                &args(&["agy", "--dangerously-skip-permissions=false"])
            )
            .unwrap()
            .bypass
        );
        // 桌面端二进制首字母大写，不认成 CLI。
        assert!(
            classify(
                Path::new("/Applications/Antigravity.app/Contents/MacOS/Antigravity"),
                &args(&["Antigravity"])
            )
            .is_none()
        );
    }

    #[test]
    fn extracts_session_from_agy_presence_lock() {
        let id = "a88e3c0e-b143-463b-b0fc-7ef0d74ca30c";
        assert_eq!(
            session_of_agy_presence(Path::new(&format!(
                "/Users/u/.gemini/antigravity-cli/presence/{id}.lock"
            )))
            .as_deref(),
            Some(id)
        );
        for other in [
            format!("/Users/u/.gemini/antigravity-cli/conversations/{id}.db"),
            format!("/Users/u/.gemini/antigravity-cli/conversations/{id}.lock"),
            "/Users/u/.gemini/antigravity-cli/presence/not-a-uuid.lock".into(),
            format!("/Users/u/.gemini/antigravity-cli/presence/{id}"),
            format!(
                "/Users/u/.gemini/antigravity-cli/presence/{}.lock",
                id.to_ascii_uppercase()
            ),
        ] {
            assert_eq!(session_of_agy_presence(Path::new(&other)), None, "{other}");
        }
    }

    #[test]
    fn parses_procargs_layout() {
        let mut buf = 3i32.to_ne_bytes().to_vec();
        buf.extend_from_slice(b"/bin/sleep\0\0\0\0sleep\0--flag\x005\0HOME=/x\0");
        assert_eq!(
            parse_procargs(&buf).unwrap(),
            args(&["sleep", "--flag", "5"])
        );
        assert!(parse_procargs(&[1, 0]).is_none());
    }

    /// 单个进程：路径和 argv。
    #[test]
    #[cfg(target_os = "macos")]
    fn reads_one_real_process() {
        let mut child = std::process::Command::new("/bin/sleep")
            .arg("5")
            .spawn()
            .unwrap();
        let info = process(child.id());
        child.kill().unwrap();
        let _ = child.wait();
        let info = info.unwrap();
        assert_eq!(info.exe, Path::new("/bin/sleep"));
        assert_eq!(info.argv, ["/bin/sleep", "5"]);
        // 已经退出、被回收的进程查不到。
        assert_eq!(process(child.id()), None);
        // 别的用户的进程：路径读得到，argv 读不到（launchd 是 root 的）。root 读得到 argv，
        // 跳过这一句。
        let launchd = process(1).unwrap();
        assert_eq!(launchd.exe, Path::new("/sbin/launchd"));
        // SAFETY: geteuid 没有前置条件。
        if unsafe { libc::geteuid() } != 0 {
            assert!(launchd.argv.is_empty(), "{:?}", launchd.argv);
        }
    }

    #[test]
    fn parent_pid_of_a_child_is_us() {
        let mut child = std::process::Command::new("/bin/sleep")
            .arg("5")
            .spawn()
            .unwrap();
        let parent = parent_pid(child.id());
        child.kill().unwrap();
        let _ = child.wait();
        assert_eq!(parent, Some(std::process::id()));
    }

    /// 真实子进程：sh cd 到临时目录再 sleep，读到的 cwd 是那个目录（不是我们自己的），
    /// 它也出现在我们的子进程列表里。cd 发生在 spawn 之后，最多等 10 s。
    #[test]
    fn cwd_and_children_of_a_real_process() {
        let dir = tempfile::tempdir().unwrap();
        let want = dir.path().canonicalize().unwrap();
        let mut child = std::process::Command::new("/bin/sh")
            .arg("-c")
            .arg("cd \"$1\" && exec /bin/sleep 30")
            .arg("sh")
            .arg(dir.path())
            .spawn()
            .unwrap();
        let pid = child.id();
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(10);
        let mut got = cwd(pid);
        while got.as_deref() != Some(want.as_path()) && std::time::Instant::now() < deadline {
            std::thread::sleep(std::time::Duration::from_millis(20));
            got = cwd(pid);
        }
        let kids = children(std::process::id());
        child.kill().unwrap();
        let _ = child.wait();
        assert_eq!(got.as_deref(), Some(want.as_path()));
        #[cfg(target_os = "macos")]
        assert!(kids.contains(&pid), "{kids:?}");
        let _ = kids;
        assert_eq!(cwd(u32::MAX), None);
    }

    /// 真实进程：起一个自成进程组的子进程，确认能列出它、拿到路径和 argv。
    #[test]
    #[cfg(target_os = "macos")]
    fn lists_a_real_process_group() {
        use std::os::unix::process::CommandExt;
        let mut child = std::process::Command::new("/bin/sleep")
            .arg("5")
            .process_group(0)
            .spawn()
            .unwrap();
        let pgid = child.id() as i32;
        let procs = process_group(pgid);
        child.kill().unwrap();
        let _ = child.wait();
        let me = procs
            .iter()
            .find(|p| p.pid == pgid as u32)
            .expect("child is in its own group");
        assert_eq!(me.exe, Path::new("/bin/sleep"));
        assert_eq!(me.argv, args(&["/bin/sleep", "5"]));
        assert!(foreground_agent(pgid, &mut CodexLaunches::default()).is_none(), "sleep is not an agent");
    }

    /// 装在 `…/claude/versions/<ver>` 下的程序会被认成 Claude，版本号取自路径。
    /// 用一份 `/bin/sleep` 的拷贝冒充，前台进程组里第一个就是它。
    #[test]
    #[cfg(target_os = "macos")]
    fn detects_an_agent_by_its_install_path() {
        use std::os::unix::process::CommandExt;
        let tmp = tempfile::tempdir().unwrap();
        let dir = tmp.path().join("claude/versions");
        std::fs::create_dir_all(&dir).unwrap();
        let exe = dir.join("9.9.9");
        std::fs::copy("/bin/sleep", &exe).unwrap();
        let mut child = std::process::Command::new(&exe)
            .args(["5", "--dangerously-skip-permissions"])
            .process_group(0)
            .spawn()
            .unwrap();
        let pgid = child.id() as i32;
        let found = foreground_agent(pgid, &mut CodexLaunches::default());
        child.kill().unwrap();
        let _ = child.wait();
        let found = found.expect("claude detected");
        assert_eq!(found.kind, AgentKind::Claude);
        assert_eq!(found.pid, pgid as u32);
        assert_eq!(found.version.as_deref(), Some("9.9.9"));
        assert!(found.bypass);
    }

    /// 真实进程：冒充 `antigravity` 并开着 `presence/<uuid>.lock`，探测出 Agy 和会话 id。
    #[test]
    #[cfg(target_os = "macos")]
    fn detects_agy_session_from_its_open_presence_lock() {
        use std::os::unix::process::CommandExt;
        use std::process::Stdio;
        let tmp = tempfile::tempdir().unwrap();
        let exe = tmp.path().join("antigravity");
        std::fs::copy("/bin/sleep", &exe).unwrap();
        let presence = tmp.path().join("presence");
        std::fs::create_dir_all(&presence).unwrap();
        let id = "a88e3c0e-b143-463b-b0fc-7ef0d74ca30c";
        let lock = std::fs::File::create(presence.join(format!("{id}.lock"))).unwrap();
        let mut child = std::process::Command::new(&exe)
            .args(["5", "--model", "gemini"])
            .stdin(Stdio::from(lock))
            .process_group(0)
            .spawn()
            .unwrap();
        let pgid = child.id() as i32;
        let found = foreground_agent(pgid, &mut CodexLaunches::default());
        child.kill().unwrap();
        let _ = child.wait();
        let found = found.expect("agy detected");
        assert_eq!(found.kind, AgentKind::Agy);
        assert_eq!(found.session.as_deref(), Some(id));
        assert_eq!(
            found.resume_args.as_deref(),
            Some(&["--model".to_owned(), "gemini".to_owned()][..])
        );
    }
}
