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
fn outbox() -> (Responses, mpsc::Receiver<Reliable>) {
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
    let (out, mut rx) = outbox();
    out.send(Response::Watching { id: 1, view: 1 }).unwrap();
    for revision in 0..1000 {
        out.replace_latest(state(1, revision)).unwrap();
    }
    assert_eq!(out.0.latest.lock().unwrap().states.len(), 1);
    assert_eq!(out.0.latest.lock().unwrap().states[&1].revision, 999);
    out.remove_view(1);
    assert!(out.0.latest.lock().unwrap().states.is_empty());
    drop(rx.try_recv().unwrap());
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
    latest.register(1).unwrap().store(true, Ordering::Release);
    latest.register(2).unwrap().store(true, Ordering::Release);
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

#[test]
fn state_never_overtakes_watching_behind_more_than_eight_responses() {
    let rt = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .unwrap();
    rt.block_on(async {
        let (out, rx) = outbox();
        for id in 0..9 {
            out.send(Response::Ack {
                id,
                status: wire::AckStatus::Ok,
                written: 0,
            })
            .unwrap();
        }
        out.send(Response::Watching { id: 9, view: 1 }).unwrap();
        out.replace_latest(state(1, 1)).unwrap();
        let (writer, mut reader) = tokio::io::duplex(4096);
        let task = tokio::spawn(write_responses(writer, rx, out));
        for expected in 0..11 {
            let bytes = tokio::time::timeout(
                Duration::from_secs(1),
                read_frame(&mut reader, wire::MAX_FRAME),
            )
            .await
            .unwrap()
            .unwrap();
            let response: Response = serde_json::from_slice(&bytes).unwrap();
            match expected {
                0..=8 => assert!(matches!(response, Response::Ack { id, .. } if id == expected)),
                9 => assert!(matches!(response, Response::Watching { view: 1, .. })),
                _ => assert!(matches!(response, Response::State(State { view: 1, .. }))),
            }
        }
        task.abort();
    });
}

#[test]
fn empty_queue_race_keeps_state_blocked_until_watching_has_been_written() {
    let rt = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .unwrap();
    rt.block_on(async {
        let (out, mut rx) = outbox();
        // writer刚确认可靠队列为空，producer随后一次投递Watching和state。
        assert!(rx.try_recv().is_err());
        out.send(Response::Watching { id: 1, view: 1 }).unwrap();
        out.replace_latest(state(1, 1)).unwrap();
        assert!(out.0.latest.lock().unwrap().pop().is_none());
        let watching = rx.try_recv().unwrap();
        let (mut writer, _reader) = tokio::io::duplex(4096);
        send_reliable(&mut writer, watching).await.unwrap();
        assert_eq!(out.0.latest.lock().unwrap().pop().unwrap().view, 1);
        // remove不允许迟到的Watching完成回调重新激活view。
        out.send(Response::Watching { id: 2, view: 2 }).unwrap();
        let watching = rx.try_recv().unwrap();
        out.remove_view(2);
        send_reliable(&mut writer, watching).await.unwrap();
        assert_eq!(out.replace_latest(state(2, 1)), Err(SendError::Closed));
    });
}

fn shelf_font(server: &ServerHandle, path: &std::path::Path) -> String {
    let (font, stamp) = crate::font::hash_file(path).unwrap();
    server.fonts().set(vec![crate::font::Listed {
        info: wire::Font {
            font: font.clone(),
            family: "Test".into(),
            style: "Regular".into(),
            roles: vec![wire::FontRole::Symbols],
            bytes: stamp.len(),
            format: wire::FontFormat::Ttf,
        },
        path: path.into(),
        stamp,
    }]);
    font
}
fn error_code(response: Response) -> String {
    match response {
        Response::Error { code, .. } => code,
        _ => panic!("expected an error"),
    }
}

#[test]
fn fonts_download_in_chunks_and_reject_unknown_offsets_and_changes() {
    use base64::Engine;
    let (server, events) = server();
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("Symbols.ttf");
    let bytes: Vec<u8> = (0..crate::font::CHUNK * 3 + 5)
        .map(|i| (i % 251) as u8)
        .collect();
    std::fs::write(&path, &bytes).unwrap();
    let font = shelf_font(&server, &path);
    let mut client = PinnedClient::connect(&server.pairing("127.0.0.1"), "Phone").unwrap();
    assert_eq!(event(&events), "connected");
    let mut got = Vec::new();
    let mut id = 1;
    loop {
        client
            .send(&Request::Font {
                id,
                font: font.clone(),
                offset: got.len() as u64,
            })
            .unwrap();
        match client.receive().unwrap() {
            Response::FontChunk {
                id: n,
                font: f,
                offset,
                total,
                data,
            } => {
                assert_eq!((n, &f, offset), (id, &font, got.len() as u64));
                let data = base64::engine::general_purpose::STANDARD
                    .decode(data)
                    .unwrap();
                assert!(data.len() <= crate::font::CHUNK);
                got.extend(data);
                if got.len() as u64 == total {
                    break;
                }
            }
            _ => panic!("expected a chunk"),
        }
        id += 1;
    }
    assert_eq!(id, 4, "three full chunks and a short last one");
    assert_eq!(
        crate::server::hex(digest::digest(&digest::SHA256, &got).as_ref()),
        font
    );
    let mut ask = |id, font: &str, offset| {
        client
            .send(&Request::Font {
                id,
                font: font.into(),
                offset,
            })
            .unwrap();
        error_code(client.receive().unwrap())
    };
    assert_eq!(ask(10, &"a".repeat(64), 0), "unknown_font");
    assert_eq!(ask(11, &font, bytes.len() as u64 + 1), "bad_offset");
    // 同样大小的新文件原子替换进来。
    let other = dir.path().join("Other.ttf");
    std::fs::write(&other, &bytes).unwrap();
    std::fs::rename(&other, &path).unwrap();
    assert_eq!(ask(12, &font, 0), "font_changed");
    assert!(server.fonts().take_changed());
    assert!(events.try_recv().is_err(), "fonts never reach the host");
}

#[test]
fn font_requests_need_authentication() {
    let (server, events) = server();
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("Symbols.ttf");
    std::fs::write(&path, b"font").unwrap();
    let font = shelf_font(&server, &path);
    let mut client = PinnedClient::connect_tls(&server.pairing("127.0.0.1")).unwrap();
    client
        .send(&Request::Font {
            id: 1,
            font,
            offset: 0,
        })
        .unwrap();
    assert!(client.receive().is_err());
    assert!(events.try_recv().is_err());
}

/// 不等回复连发 font 请求：最多 MAX_FONT_REQUESTS 块排在可靠队列里，其余回 busy；一块整帧写出去
/// 以后才让出名额。
#[test]
fn queued_font_chunks_per_connection_are_bounded_until_written() {
    let rt = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .unwrap();
    rt.block_on(async {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("Symbols.ttf");
        std::fs::write(&path, vec![7u8; crate::font::CHUNK * 3]).unwrap();
        let (font, stamp) = crate::font::hash_file(&path).unwrap();
        let shelf = Arc::new(Shelf::default());
        shelf.set(vec![crate::font::Listed {
            info: wire::Font {
                font: font.clone(),
                family: "Test".into(),
                style: "Regular".into(),
                roles: vec![wire::FontRole::Primary],
                bytes: stamp.len(),
                format: wire::FontFormat::Otf,
            },
            path,
            stamp,
        }]);
        let (out, mut rx) = outbox();
        let in_flight = Arc::new(AtomicUsize::new(0));
        let permits = Arc::new(Semaphore::new(MAX_PENDING));
        let ask = |id: u64| {
            let permit = permits.clone().try_acquire_owned().unwrap();
            serve_font(&shelf, &in_flight, &out, (id, font.clone(), 0), permit).unwrap();
        };
        for id in 1..=10 {
            ask(id);
        }
        // 让读文件的任务跑完、回复入队。
        let mut queued = Vec::new();
        while queued.len() < 10 {
            let next = tokio::time::timeout(Duration::from_secs(5), rx.recv())
                .await
                .unwrap()
                .unwrap();
            queued.push(next);
        }
        let chunks = queued
            .iter()
            .filter(|r| matches!(r.response, Response::FontChunk { .. }))
            .count();
        let busy = queued
            .iter()
            .filter(|r| matches!(&r.response, Response::Error { code, .. } if code == "busy"))
            .count();
        assert_eq!((chunks, busy), (MAX_FONT_REQUESTS, 10 - MAX_FONT_REQUESTS));
        // 还没写出去：仍然 busy，名额和请求额度都还占着。
        ask(11);
        let next = rx.recv().await.unwrap();
        assert!(
            matches!(&next.response, Response::Error { id: Some(11), code, .. } if code == "busy")
        );
        assert_eq!(permits.available_permits(), MAX_PENDING - MAX_FONT_REQUESTS);
        // 写出一块，让出一个名额。
        let (mut chunks, _busy): (Vec<_>, Vec<_>) = queued
            .into_iter()
            .partition(|r| matches!(r.response, Response::FontChunk { .. }));
        let written = chunks.pop().unwrap();
        let (mut writer, mut reader) = tokio::io::duplex(1 << 20);
        send_reliable(&mut writer, written).await.unwrap();
        assert_eq!(in_flight.load(Ordering::Acquire), MAX_FONT_REQUESTS - 1);
        read_frame(&mut reader, wire::MAX_FRAME).await.unwrap();
        ask(12);
        let next = tokio::time::timeout(Duration::from_secs(5), rx.recv())
            .await
            .unwrap()
            .unwrap();
        assert!(matches!(next.response, Response::FontChunk { id: 12, .. }));
    });
}

#[test]
fn a_large_font_chunk_does_not_let_state_pass_watching() {
    let rt = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .unwrap();
    rt.block_on(async {
        let (out, rx) = outbox();
        let chunk = Response::FontChunk {
            id: 1,
            font: "f".repeat(64),
            offset: 0,
            total: 1 << 20,
            data: "A".repeat(crate::font::CHUNK * 4 / 3),
        };
        out.send(chunk.clone()).unwrap();
        out.send(Response::Watching { id: 2, view: 1 }).unwrap();
        out.send(chunk).unwrap();
        out.replace_latest(state(1, 1)).unwrap();
        // 小缓冲：大帧要分很多次写完，期间 state 不能插进来。
        let (writer, mut reader) = tokio::io::duplex(512);
        let task = tokio::spawn(write_responses(writer, rx, out));
        let mut kinds = Vec::new();
        for _ in 0..4 {
            let bytes = tokio::time::timeout(
                Duration::from_secs(5),
                read_frame(&mut reader, wire::MAX_FRAME),
            )
            .await
            .unwrap()
            .unwrap();
            let response: Response = serde_json::from_slice(&bytes).unwrap();
            kinds.push(match response {
                Response::FontChunk { .. } => "chunk",
                Response::Watching { .. } => "watching",
                Response::State(_) => "state",
                _ => "other",
            });
        }
        assert_eq!(kinds, ["chunk", "watching", "chunk", "state"]);
        task.abort();
    });
}
