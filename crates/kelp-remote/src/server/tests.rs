use super::*;
use crate::client::PinnedClient;
use std::sync::mpsc as sync_mpsc;

struct Echo {
    events: sync_mpsc::Sender<&'static str>,
}
impl Sink for Echo {
    fn connected(&self, _: PeerId, _: String, _: Responses) -> bool {
        self.events.send("connected").unwrap();
        true
    }
    fn request(&self, incoming: Incoming) -> bool {
        self.events.send("request").unwrap();
        incoming
            .responses
            .send(Response::Ack {
                id: incoming.request.id(),
                status: wire::AckStatus::Ok,
                written: 0,
            })
            .is_ok()
    }
    fn disconnected(&self, _: PeerId) {
        let _ = self.events.send("disconnected");
    }
}
fn server() -> (ServerHandle, sync_mpsc::Receiver<&'static str>) {
    let (tx, rx) = sync_mpsc::channel();
    (
        Server::start(
            "127.0.0.1:0".parse().unwrap(),
            Arc::new(Echo { events: tx }),
        )
        .unwrap(),
        rx,
    )
}
fn event(rx: &sync_mpsc::Receiver<&'static str>) -> &'static str {
    rx.recv_timeout(Duration::from_secs(10)).unwrap()
}

#[test]
fn pinned_tls_authenticates_and_pipelines_requests() {
    let (server, events) = server();
    let mut client = PinnedClient::connect(&server.pairing("127.0.0.1"), "Phone").unwrap();
    assert_eq!(event(&events), "connected");
    for id in 1..=8 {
        client.send(&Request::Catalog { id }).unwrap();
    }
    for id in 1..=8 {
        assert_eq!(event(&events), "request");
        assert!(matches!(client.receive().unwrap(), Response::Ack { id: n, .. } if n == id));
    }
    drop(client);
    assert_eq!(event(&events), "disconnected");
}

#[test]
fn bad_pin_and_bad_token_never_reach_the_host() {
    let (server, events) = server();
    let mut pairing = server.pairing("127.0.0.1");
    pairing.fingerprint = "0".repeat(64);
    assert!(PinnedClient::connect(&pairing, "Phone").is_err());
    let mut pairing = server.pairing("127.0.0.1");
    pairing.token = "0".repeat(64);
    assert!(PinnedClient::connect(&pairing, "Phone").is_err());
    assert!(events.try_recv().is_err());
}

#[test]
fn oversized_frames_and_shutdown_revoke_connections() {
    let (server, events) = server();
    let mut client = PinnedClient::connect(&server.pairing("127.0.0.1"), "Phone").unwrap();
    assert_eq!(event(&events), "connected");
    client
        .write_raw(&((MAX_REQUEST + 1) as u32).to_be_bytes())
        .unwrap();
    assert_eq!(event(&events), "disconnected");
    assert!(client.receive().is_err());
    let mut client = PinnedClient::connect(&server.pairing("127.0.0.1"), "Phone").unwrap();
    assert_eq!(event(&events), "connected");
    server.stop();
    assert_eq!(event(&events), "disconnected");
    assert!(client.receive().is_err());
}

fn state(view: u64, revision: u64) -> State {
    State {
        view,
        revision,
        cols: 1,
        rows: 1,
        foreground: 0xffffff,
        background: 0,
        cursor: wire::Cursor {
            row: 0,
            col: 0,
            visible: false,
        },
        lines: vec![vec![]],
    }
}
fn outbox() -> (Responses, mpsc::Receiver<Response>) {
    let (tx, rx) = mpsc::channel(MAX_PENDING);
    let (close, _) = watch::channel(false);
    (
        Responses(Arc::new(Outbox {
            _slot: None,
            reliable: tx,
            latest: Mutex::new(Latest::default()),
            notify: Notify::new(),
            close,
        })),
        rx,
    )
}
#[test]
fn pending_state_is_latest_only_and_reliable_overflow_closes() {
    let (out, _rx) = outbox();
    for revision in 0..1000 {
        out.replace_latest(state(1, revision)).unwrap();
    }
    assert_eq!(out.0.latest.lock().unwrap().states.len(), 1);
    assert_eq!(out.0.latest.lock().unwrap().states[&1].revision, 999);
    out.remove_view(1);
    assert!(out.0.latest.lock().unwrap().states.is_empty());
    for id in 0..MAX_PENDING {
        out.send(Response::Ack {
            id: id as u64,
            status: wire::AckStatus::Ok,
            written: 0,
        })
        .unwrap();
    }
    assert_eq!(
        out.send(Response::Ack {
            id: 999,
            status: wire::AckStatus::Ok,
            written: 0
        }),
        Err(SendError::Full)
    );
    assert!(out.is_closed());
}
#[test]
fn writes_have_a_deadline_and_partial_frames_do_not_count_as_complete() {
    let rt = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .unwrap();
    rt.block_on(async {
        let (mut writer, _reader) = tokio::io::duplex(1);
        assert_eq!(
            send_frame(
                &mut writer,
                &Response::Ack {
                    id: 1,
                    status: wire::AckStatus::Ok,
                    written: 0
                }
            )
            .await
            .unwrap_err()
            .kind(),
            io::ErrorKind::TimedOut
        );
        let (mut writer, mut reader) = tokio::io::duplex(16);
        writer.write_u32(5).await.unwrap();
        writer.write_all(b"xx").await.unwrap();
        drop(writer);
        assert_eq!(
            read_frame(&mut reader, MAX_REQUEST)
                .await
                .unwrap_err()
                .kind(),
            io::ErrorKind::UnexpectedEof
        );
    });
}

#[test]
fn latest_state_rotates_views_instead_of_starving_higher_ids() {
    let mut latest = Latest::default();
    latest.states.insert(1, state(1, 1));
    latest.states.insert(2, state(2, 1));
    assert_eq!(latest.pop().unwrap().view, 1);
    latest.states.insert(1, state(1, 2));
    assert_eq!(latest.pop().unwrap().view, 2);
    assert_eq!(latest.pop().unwrap().revision, 2);
}

struct Hold {
    connected: sync_mpsc::Sender<Responses>,
    requests: Mutex<Vec<Incoming>>,
    disconnected: sync_mpsc::Sender<PeerId>,
}
impl Sink for Hold {
    fn connected(&self, _: PeerId, _: String, responses: Responses) -> bool {
        self.connected.send(responses).is_ok()
    }
    fn request(&self, incoming: Incoming) -> bool {
        self.requests.lock().unwrap().push(incoming);
        true
    }
    fn disconnected(&self, peer: PeerId) {
        let _ = self.disconnected.send(peer);
    }
}
#[test]
fn unread_host_requests_are_bounded_and_close_marks_retained_outboxes() {
    let (tx, rx) = sync_mpsc::channel();
    let (gone_tx, gone) = sync_mpsc::channel();
    let sink = Arc::new(Hold {
        connected: tx,
        requests: Mutex::new(Vec::new()),
        disconnected: gone_tx,
    });
    let server = Server::start("127.0.0.1:0".parse().unwrap(), sink.clone()).unwrap();
    let mut client = PinnedClient::connect(&server.pairing("127.0.0.1"), "Phone").unwrap();
    let out = rx.recv_timeout(Duration::from_secs(5)).unwrap();
    for id in 1..=65 {
        client.send(&Request::Catalog { id }).unwrap();
    }
    gone.recv_timeout(Duration::from_secs(5)).unwrap();
    assert_eq!(sink.requests.lock().unwrap().len(), 64);
    assert!(out.is_closed());
    assert_eq!(out.replace_latest(state(1, 1)), Err(SendError::Closed));
}

#[test]
fn disconnected_peers_still_count_until_host_releases_their_outboxes() {
    let (tx, rx) = sync_mpsc::channel();
    let (gone_tx, gone) = sync_mpsc::channel();
    let sink = Arc::new(Hold {
        connected: tx,
        requests: Mutex::new(Vec::new()),
        disconnected: gone_tx,
    });
    let server = Server::start("127.0.0.1:0".parse().unwrap(), sink).unwrap();
    let pairing = server.pairing("127.0.0.1");
    let mut retained = Vec::new();
    for _ in 0..MAX_CONNECTIONS {
        let client = PinnedClient::connect(&pairing, "Phone").unwrap();
        retained.push(rx.recv_timeout(Duration::from_secs(5)).unwrap());
        drop(client);
        gone.recv_timeout(Duration::from_secs(5)).unwrap();
    }
    assert!(PinnedClient::connect(&pairing, "Overflow").is_err());
    drop(retained.pop());
    let client = PinnedClient::connect(&pairing, "Next").unwrap();
    let next = rx.recv_timeout(Duration::from_secs(5)).unwrap();
    drop(client);
    gone.recv_timeout(Duration::from_secs(5)).unwrap();
    drop(next);
}
