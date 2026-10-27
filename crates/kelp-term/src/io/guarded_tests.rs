use super::*;
use crate::input::{InputAuthority, InputStatus};

#[derive(Default)]
struct FakePty {
    written: Vec<u8>,
    sizes: Vec<(usize, PtySize)>,
    allowance: usize,
    reader: io::Empty,
}
impl Write for FakePty {
    fn write(&mut self, bytes: &[u8]) -> io::Result<usize> {
        if self.allowance == 0 {
            return Err(ErrorKind::WouldBlock.into());
        }
        let n = bytes.len().min(self.allowance);
        self.written.extend_from_slice(&bytes[..n]);
        self.allowance -= n;
        Ok(n)
    }
    fn flush(&mut self) -> io::Result<()> {
        Ok(())
    }
}
impl pty::EventedReadWrite for FakePty {
    type Reader = io::Empty;
    type Writer = Self;
    unsafe fn register(&mut self, _: &Arc<Poller>, _: PollingEvent, _: PollMode) -> io::Result<()> {
        Ok(())
    }
    fn reregister(&mut self, _: &Arc<Poller>, _: PollingEvent, _: PollMode) -> io::Result<()> {
        Ok(())
    }
    fn deregister(&mut self, _: &Arc<Poller>) -> io::Result<()> {
        Ok(())
    }
    fn reader(&mut self) -> &mut Self::Reader {
        &mut self.reader
    }
    fn writer(&mut self) -> &mut Self::Writer {
        self
    }
}
impl EventedPty for FakePty {
    fn next_child_event(&mut self) -> Option<pty::ChildEvent> {
        None
    }
}
impl OnResize for FakePty {
    fn on_resize(&mut self, size: PtySize) {
        self.sizes.push((self.written.len(), size));
    }
}
#[derive(Default)]
struct Handler(Vec<GridSize>);
impl PtyHandler for Handler {
    fn resize(&mut self, size: GridSize) -> io::Result<()> {
        self.0.push(size);
        Ok(())
    }
    fn advance(&mut self, _: &[u8], _: Instant) {}
    fn take_replies(&mut self, _: &mut Vec<u8>) {}
    fn drain_events(&mut self, _: &mut Vec<TermEvent>) {}
    fn tick(&mut self, _: Instant) -> Option<Instant> {
        None
    }
    fn on_child_exit(&mut self) {}
}
struct Listener;
impl PtyListener for Listener {
    fn wakeup(&self) {}
    fn events(&self, _: Vec<TermEvent>) {}
    fn child_exit(&self, _: Option<ExitStatus>) {}
}
fn harness() -> (PtyIo<FakePty, Handler, Listener>, PtySender) {
    let poll = Arc::new(Poller::new().unwrap());
    let (tx, rx) = mpsc::channel();
    let sender = PtySender {
        sender: tx,
        poller: poll.clone(),
    };
    (
        PtyIo {
            poll,
            pty: FakePty::default(),
            rx,
            handler: Arc::new(FairMutex::new(Handler::default())),
            listener: Listener,
            drain_on_exit: false,
        },
        sender,
    )
}
fn size() -> GridSize {
    GridSize {
        cols: 40,
        rows: 12,
        cell_width_px: 8,
        cell_height_px: 16,
    }
}

#[test]
fn writes_and_resizes_follow_one_queue_and_revoke_discards_the_remaining_suffix() {
    let (mut io, sender) = harness();
    let authority = InputAuthority::new(32);
    let permit = authority.permit();
    let first = sender.guarded_input(b"first".to_vec(), &permit).unwrap();
    let resize = sender.guarded_resize(size(), &permit).unwrap();
    let last = sender.guarded_input(b"last".to_vec(), &permit).unwrap();
    let mut state = State::default();
    io.drain_recv_channel(&mut state);
    io.pty.allowance = 2;
    io.pty_write(&mut state).unwrap();
    assert_eq!(io.pty.written, b"fi");
    assert!(io.pty.sizes.is_empty());
    assert_eq!(first.status(), InputStatus::Accepted { written: 2 });
    io.pty.allowance = 5;
    io.pty_write(&mut state).unwrap();
    assert_eq!(io.pty.written, b"firstla");
    assert_eq!(io.pty.sizes[0].0, 5);
    assert_eq!(io.handler.lock().0, [size()]);
    assert_eq!(resize.status(), InputStatus::Written { bytes: 0 });
    authority.revoke();
    io.pty.allowance = 32;
    // 不经过 drain 清理也必须在真正 write 的入口挡住旧代后缀。
    io.pty_write(&mut state).unwrap();
    assert_eq!(io.pty.written, b"firstla");
    let fresh = sender
        .guarded_input(b"new".to_vec(), &authority.permit())
        .unwrap();
    state.queue_reply(b"reply".to_vec());
    io.drain_recv_channel(&mut state);
    io.pty.allowance = 32;
    io.pty_write(&mut state).unwrap();
    assert_eq!(io.pty.written, b"firstlareplynew");
    assert_eq!(first.status(), InputStatus::Written { bytes: 5 });
    assert_eq!(last.status(), InputStatus::Partial { written: 2 });
    assert_eq!(fresh.status(), InputStatus::Written { bytes: 3 });
    assert_eq!(state.pending_replies, 0);
}

#[test]
fn revoked_channel_messages_and_resize_are_never_applied() {
    let (mut io, sender) = harness();
    let authority = InputAuthority::new(8);
    let permit = authority.permit();
    let input = sender.guarded_input(b"old".to_vec(), &permit).unwrap();
    let resize = sender.guarded_resize(size(), &permit).unwrap();
    authority.revoke();
    let mut state = State::default();
    io.drain_recv_channel(&mut state);
    io.pty.allowance = 100;
    io.pty_write(&mut state).unwrap();
    assert!(io.pty.written.is_empty() && io.pty.sizes.is_empty());
    assert_eq!(input.status(), InputStatus::Canceled);
    assert_eq!(resize.status(), InputStatus::Canceled);
}

#[test]
fn closed_receiver_and_handoff_do_not_replay_controlled_bytes() {
    let (mut io, sender) = harness();
    let authority = InputAuthority::new(8);
    let permit = authority.permit();
    let receipt = sender.guarded_input(b"secret".to_vec(), &permit).unwrap();
    let mut state = State::default();
    io.drain_recv_channel(&mut state);
    state.queue_reply(b"reply".to_vec());
    assert_eq!(state.unwritten(), b"reply");
    drop(state);
    assert_eq!(receipt.status(), InputStatus::Failed { written: 0 });
    drop(io);
    assert!(matches!(
        sender.guarded_input(b"x".to_vec(), &permit),
        Err(InputError::Closed)
    ));
    assert!(
        permit.reserve(8, false).is_ok(),
        "failed send released budget"
    );
}

#[test]
fn revocation_after_channel_drain_blocks_a_queued_resize_and_empty_input_finishes() {
    let (mut io, sender) = harness();
    let authority = InputAuthority::new(8);
    let permit = authority.permit();
    let resize = sender.guarded_resize(size(), &permit).unwrap();
    let mut state = State::default();
    io.drain_recv_channel(&mut state);
    authority.revoke();
    io.pty_write(&mut state).unwrap();
    assert!(io.pty.sizes.is_empty());
    assert_eq!(resize.status(), InputStatus::Canceled);
    let empty = sender
        .guarded_input(Vec::new(), &authority.permit())
        .unwrap();
    io.drain_recv_channel(&mut state);
    io.pty_write(&mut state).unwrap();
    assert_eq!(empty.status(), InputStatus::Written { bytes: 0 });
    assert!(!state.needs_write());
}

#[test]
fn handoff_preserves_only_unrevoked_local_input_in_order() {
    let (mut io, sender) = harness();
    let authority = InputAuthority::new(32);
    let local = authority.local_permit();
    let first = sender.guarded_input(b"local".to_vec(), &local).unwrap();
    let remote = sender
        .guarded_input(b"remote".to_vec(), &authority.permit())
        .unwrap();
    let mut state = State::default();
    io.drain_recv_channel(&mut state);
    io.pty.allowance = 2;
    io.pty_write(&mut state).unwrap();
    state.queue_reply(b"reply".to_vec());
    let last = sender.guarded_input(b"last".to_vec(), &local).unwrap();
    io.drain_recv_channel(&mut state);
    assert_eq!(state.unwritten(), b"calreplylast");
    assert_eq!(
        first.status(),
        InputStatus::Transferred {
            written: 2,
            remaining: 3
        }
    );
    assert_eq!(
        last.status(),
        InputStatus::Transferred {
            written: 0,
            remaining: 4
        }
    );
    drop(state);
    assert_eq!(remote.status(), InputStatus::Failed { written: 0 });

    let stale = sender.guarded_input(b"stale".to_vec(), &local).unwrap();
    let mut state = State::default();
    io.drain_recv_channel(&mut state);
    authority.revoke();
    assert!(state.unwritten().is_empty());
    assert_eq!(stale.status(), InputStatus::Canceled);
}

#[test]
fn explicit_wakeup_clears_revoked_full_resize_queue() {
    let (mut io, sender) = harness();
    let authority = InputAuthority::new(8);
    let permit = authority.permit();
    sender.guarded_input(b"blocked".to_vec(), &permit).unwrap();
    for _ in 0..64 {
        sender.guarded_resize(size(), &permit).unwrap();
    }
    let mut state = State::default();
    io.drain_recv_channel(&mut state);
    io.pty_write(&mut state).unwrap(); // WouldBlock, all resize operations wait behind it.
    authority.revoke();
    assert!(matches!(
        sender.guarded_resize(size(), &authority.permit()),
        Err(InputError::Full)
    ));
    // 控制方撤销以后必须独立唤醒，不能依赖下一次成功入队的输入。
    sender.send(PtyMsg::Activity).unwrap();
    io.drain_recv_channel(&mut state);
    assert!(!state.needs_write());
    assert!(sender.guarded_resize(size(), &authority.permit()).is_ok());
}

#[test]
fn expired_lease_blocks_actual_write_without_a_session_tick() {
    let (mut io, sender) = harness();
    let authority = InputAuthority::new(32);
    authority.set_deadline(Some(Instant::now() + Duration::from_secs(60)));
    let permit = authority.permit();
    let input = sender.guarded_input(b"blocked".to_vec(), &permit).unwrap();
    let resize = sender.guarded_resize(size(), &permit).unwrap();
    let mut state = State::default();
    io.drain_recv_channel(&mut state);
    io.pty.allowance = 2;
    io.pty_write(&mut state).unwrap();
    authority.set_deadline(Some(Instant::now() - Duration::from_secs(1)));
    // 没有 Session tick、revoke 或 drain；PTY 变可写时必须自行拒绝过期的输入和尺寸。
    io.pty.allowance = 100;
    io.pty_write(&mut state).unwrap();
    assert_eq!(io.pty.written, b"bl");
    assert!(io.pty.sizes.is_empty());
    assert_eq!(input.status(), InputStatus::Partial { written: 2 });
    assert_eq!(resize.status(), InputStatus::Canceled);
}

#[test]
fn expiry_changes_the_cached_generation_and_clears_pending_budget() {
    let (mut io, sender) = harness();
    let authority = InputAuthority::new(8);
    authority.set_deadline(Some(Instant::now() + Duration::from_secs(60)));
    let permit = authority.permit();
    let receipt = sender.guarded_input(b"fullfull".to_vec(), &permit).unwrap();
    let mut state = State::default();
    io.drain_recv_channel(&mut state);
    authority.set_deadline(Some(Instant::now() - Duration::from_secs(1)));
    io.drain_recv_channel(&mut state);
    assert!(!state.needs_write());
    assert_eq!(receipt.status(), InputStatus::Canceled);
    authority.revoke();
    assert!(
        sender
            .guarded_input(vec![0; 8], &authority.permit())
            .is_ok()
    );
}
