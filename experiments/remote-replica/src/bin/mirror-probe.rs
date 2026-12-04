//! 端到端验证副本流：走真实的 TLS 连上一个开着共享的 Sotty，同一个终端同时订阅 v2 的屏幕状态（Host
//! 自己画好的格子）和 v3 的副本流，在本地用副本建一个 sotty-vt；输出停下来以后逐行比两份屏幕。
//! 然后断开、带着读到的位置重连，看是不是只补后面的、不重发快照。
//!
//! mirror-probe PAIRING.json [COMMAND]
//!
//! COMMAND 是接管以后在第一个终端里打的一行（默认打一大段输出），之后 Host 那边的输出都会进副本。

use std::io;
use std::time::{Duration, Instant};

use base64::Engine;
use sotty_core::{CellFlags, GridSize, RenderSnapshot, TerminalCore};
use sotty_remote::client::PinnedClient;
use sotty_remote::wire::{self, Input, MirrorFrame, Request, Response};
use sotty_remote::Pairing;
use sotty_vt::Terminal;

fn b64(s: &str) -> Vec<u8> {
    base64::engine::general_purpose::STANDARD.decode(s).unwrap()
}

/// 副本这一端：快照换掉整个终端，之后每帧接着前一帧。
struct Replica {
    term: Option<Terminal>,
    seq: u64,
    snapshots: usize,
    frames: usize,
    /// Host 带来的校验值，比了几次、对不上几次。
    digests: usize,
    bad: usize,
}

impl Replica {
    fn apply(&mut self, frames: Vec<MirrorFrame>) {
        for f in frames {
            self.frames += 1;
            match f {
                MirrorFrame::Snapshot { seq, data, cell_width, cell_height } => {
                    let mut config = remote_replica::config(80, 24);
                    (config.size.cell_width_px, config.size.cell_height_px) = (cell_width, cell_height);
                    let t = Terminal::import_state(&mut &b64(&data)[..], config);
                    self.term = Some(t.expect("快照导入失败"));
                    self.seq = seq;
                    self.snapshots += 1;
                }
                MirrorFrame::Output { seq, data } => {
                    assert_eq!(seq, self.seq, "输出没接上");
                    let bytes = b64(&data);
                    self.seq += bytes.len() as u64;
                    self.term.as_mut().expect("快照之前来了输出").advance(&bytes, Instant::now());
                }
                MirrorFrame::Digest { seq, value } => {
                    assert_eq!(seq, self.seq, "校验值没接上");
                    let want = u64::from_str_radix(&value, 16).expect("校验值不是十六进制");
                    if let Some(mine) = self.term.as_ref().and_then(Terminal::replica_digest) {
                        self.digests += 1;
                        self.bad += usize::from(mine != want);
                    }
                }
                MirrorFrame::Resize { seq, cols, rows, cell_width, cell_height } => {
                    assert_eq!(seq, self.seq, "改尺寸没接上");
                    self.seq += 1;
                    self.term.as_mut().expect("快照之前来了改尺寸").resize(GridSize {
                        cols,
                        rows,
                        cell_width_px: cell_width,
                        cell_height_px: cell_height,
                    });
                }
            }
        }
    }

    fn screen(&mut self) -> Vec<String> {
        let mut snap = RenderSnapshot::default();
        self.term.as_mut().unwrap().snapshot(&mut snap);
        snap.rows
            .iter()
            .map(|r| {
                r.cells
                    .iter()
                    .filter(|c| !c.flags.contains(CellFlags::WIDE_SPACER))
                    .map(|c| c.ch)
                    .collect::<String>()
                    .trim_end()
                    .to_owned()
            })
            .collect()
    }
}

fn state_screen(s: &wire::State) -> Vec<String> {
    s.lines
        .iter()
        .map(|glyphs| {
            let mut row = vec![" ".to_owned(); s.cols as usize];
            for g in glyphs {
                row[g.col as usize] = g.text.clone();
                if g.width == 2 && (g.col as usize + 1) < row.len() {
                    row[g.col as usize + 1] = String::new();
                }
            }
            row.concat().trim_end().to_owned()
        })
        .collect()
}

/// 收到安静 `quiet` 为止：副本帧照单全收并确认，v2 状态留最新一份。
fn pump(
    c: &mut PinnedClient,
    replica: &mut Replica,
    mirror_view: u64,
    latest: &mut Option<wire::State>,
    quiet: Duration,
    deadline: Instant,
) -> io::Result<()> {
    c.set_read_timeout(quiet)?;
    let mut ack = 1000;
    while Instant::now() < deadline {
        match c.receive() {
            Ok(Response::Mirror { view, frames }) if view == mirror_view => {
                replica.apply(frames);
                ack += 1;
                c.send(&Request::MirrorAck { id: ack, view, seq: replica.seq })?;
            }
            Ok(Response::State(s)) => *latest = Some(s),
            Ok(Response::Error { code, .. }) => eprintln!("error {code}"),
            Ok(_) => {}
            Err(e) if matches!(e.kind(), io::ErrorKind::WouldBlock | io::ErrorKind::TimedOut) => {
                return Ok(());
            }
            Err(e) => return Err(e),
        }
    }
    Ok(())
}

fn expect<T>(c: &mut PinnedClient, id: u64, pick: impl Fn(Response) -> Option<T>) -> T {
    loop {
        let r = c.receive().unwrap();
        if let Response::Error { id: Some(i), code, .. } = &r
            && *i == id
        {
            panic!("request {id} failed: {code}");
        }
        if let Some(v) = pick(r) {
            return v;
        }
    }
}

fn main() {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let pairing: Pairing = serde_json::from_slice(&std::fs::read(&args[0]).unwrap()).unwrap();
    let command = args.get(1).cloned().unwrap_or_else(|| {
        "for i in $(seq 1 1500); do printf '%05d %s\\n' $i 'mirror probe line with some width to wrap a little further than eighty columns of text'; done\r".into()
    });

    let mut c = PinnedClient::connect(&pairing, "mirror-probe").unwrap();
    c.send(&Request::Catalog { id: 1 }).unwrap();
    let (terminal, cols, rows) = expect(&mut c, 1, |r| match r {
        Response::Catalog { terminals, .. } => {
            let t = terminals.first().expect("Host 没有终端");
            Some((t.terminal, t.cols, t.rows))
        }
        _ => None,
    });
    println!("terminal {terminal} {cols}x{rows}, replica version {}", sotty_vt::REPLICA_VERSION);

    c.send(&Request::Watch { id: 2, terminal, rows }).unwrap();
    expect(&mut c, 2, |r| matches!(r, Response::Watching { .. }).then_some(()));
    c.send(&Request::Mirror { id: 3, terminal, replica: sotty_vt::REPLICA_VERSION.into(), from: None }).unwrap();
    let mirror_view = expect(&mut c, 3, |r| match r {
        Response::Watching { id: 3, view } => Some(view),
        _ => None,
    });
    c.send(&Request::Acquire { id: 4 }).unwrap();
    let lease = expect(&mut c, 4, |r| match r {
        Response::Control { lease, .. } => Some(lease),
        _ => None,
    });
    c.send(&Request::Input { id: 5, terminal, lease, seq: 1, input: Input::Text { text: command } })
        .unwrap();

    let mut replica = Replica { term: None, seq: 0, snapshots: 0, frames: 0, digests: 0, bad: 0 };
    let mut latest = None;
    let t0 = Instant::now();
    pump(&mut c, &mut replica, mirror_view, &mut latest, Duration::from_millis(1500), t0 + Duration::from_secs(60))
        .unwrap();
    c.send(&Request::Release { id: 6, lease }).unwrap();
    let mine = replica.screen();
    let host = state_screen(latest.as_ref().expect("没收到 v2 状态"));
    let differ = mine.iter().zip(&host).filter(|(a, b)| a != b).count();
    println!(
        "first connection: {} snapshot(s), {} frames, seq {}, history {} rows, screen {} rows, {} differ, digests {} bad {}",
        replica.snapshots,
        replica.frames,
        replica.seq,
        replica.term.as_ref().unwrap().history(),
        mine.len(),
        differ,
        replica.digests,
        replica.bad
    );
    for (i, (a, b)) in mine.iter().zip(&host).enumerate().filter(|(_, (a, b))| a != b).take(5) {
        println!("  row {i}\n    replica {a:?}\n    host    {b:?}");
    }

    // 断开，带着位置重连：接得上就不该再有快照。
    drop(c);
    let before = replica.snapshots;
    let mut c = PinnedClient::connect(&pairing, "mirror-probe").unwrap();
    c.send(&Request::Mirror { id: 1, terminal, replica: sotty_vt::REPLICA_VERSION.into(), from: Some(replica.seq) })
        .unwrap();
    let mirror_view = expect(&mut c, 1, |r| match r {
        Response::Watching { id: 1, view } => Some(view),
        _ => None,
    });
    c.send(&Request::Watch { id: 2, terminal, rows }).unwrap();
    let mut latest = None;
    pump(&mut c, &mut replica, mirror_view, &mut latest, Duration::from_millis(1500), Instant::now() + Duration::from_secs(10))
        .unwrap();
    let host = state_screen(latest.as_ref().expect("重连后没收到 v2 状态"));
    let mine = replica.screen();
    let differ = mine.iter().zip(&host).filter(|(a, b)| a != b).count();
    println!(
        "resumed: {} new snapshot(s), seq {}, {} differ",
        replica.snapshots - before,
        replica.seq,
        differ
    );
}
