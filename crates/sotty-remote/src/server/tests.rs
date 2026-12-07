use super::*;
use crate::client::PinnedClient;
use ring::digest;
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
/// 在 127.0.0.1 的随机端口上听。
fn listening(identity: &Identity, sink: Arc<dyn Sink>) -> ServerHandle {
    let mut server = Server::start(identity, sink).unwrap();
    let results = server.set_listeners(&["127.0.0.1:0".parse().unwrap()]);
    results[0].1.as_ref().unwrap();
    server
}
fn server() -> (ServerHandle, sync_mpsc::Receiver<&'static str>) {
    let (tx, rx) = sync_mpsc::channel();
    (
        listening(
            &Identity::generate().unwrap(),
            Arc::new(Echo { events: tx }),
        ),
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
    // 各用一个服务端：同一个来源失败一次以后就要退避，第二次连不到 token 那一步。
    let (first, events) = server();
    let mut pairing = first.pairing("127.0.0.1");
    pairing.fingerprint = "0".repeat(64);
    assert!(PinnedClient::connect(&pairing, "Phone").is_err());
    assert!(events.try_recv().is_err());
    let (second, events) = server();
    let mut pairing = second.pairing("127.0.0.1");
    pairing.token = "0".repeat(64);
    assert!(
        PinnedClient::connect_tls(&pairing).is_ok(),
        "the pin itself is right"
    );
    assert!(PinnedClient::connect(&pairing, "Phone").is_err());
    assert!(events.try_recv().is_err());
}

#[test]
fn oversized_frames_and_shutdown_revoke_connections() {
    let (mut server, events) = server();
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
    let server = listening(&Identity::generate().unwrap(), sink.clone());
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
    let server = listening(&Identity::generate().unwrap(), sink);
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
        crate::identity::hex(digest::digest(&digest::SHA256, &got).as_ref()),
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

/// 一个两边都空着的端口：先在 127.0.0.1 上随机拿一个，再看 [::1] 上同一个端口能不能绑。
fn free_port_on_both() -> u16 {
    for _ in 0..50 {
        let v4 = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let port = v4.local_addr().unwrap().port();
        if std::net::TcpListener::bind(("::1", port)).is_ok() {
            return port;
        }
    }
    panic!("no port free on both loopback addresses");
}

/// 下一个连上或断开（跳过 Echo 记的 request）。
fn link(rx: &sync_mpsc::Receiver<&'static str>) -> &'static str {
    loop {
        match event(rx) {
            "request" => continue,
            other => return other,
        }
    }
}

fn catalog_round_trip(client: &mut PinnedClient, id: u64) {
    client.send(&Request::Catalog { id }).unwrap();
    assert!(matches!(client.receive().unwrap(), Response::Ack { id: n, .. } if n == id));
}

#[test]
fn listens_on_several_addresses_and_rebinding_keeps_connections() {
    let (tx, events) = sync_mpsc::channel();
    let identity = Identity::generate().unwrap();
    let mut server = Server::start(&identity, Arc::new(Echo { events: tx })).unwrap();
    let port = free_port_on_both();
    let v4: SocketAddr = format!("127.0.0.1:{port}").parse().unwrap();
    let v6: SocketAddr = format!("[::1]:{port}").parse().unwrap();
    let bound = server.set_listeners(&[v4, v6, v4]);
    assert_eq!(bound.len(), 2, "duplicates count once");
    assert!(bound.iter().all(|(_, r)| r.is_ok()));
    assert_eq!(server.local_addrs(), [v4, v6]);
    let mut over_v4 = PinnedClient::connect(&server.pairing("127.0.0.1"), "Phone").unwrap();
    assert_eq!(link(&events), "connected");
    let over_v6 = PinnedClient::connect(&server.pairing("::1"), "Phone").unwrap();
    assert_eq!(link(&events), "connected");
    drop(over_v6);
    assert_eq!(link(&events), "disconnected");

    // 去掉 127.0.0.1：已有的连接照常，新的连不上；端口当场就放掉了，别人能绑。
    let bound = server.set_listeners(&[v6]);
    assert_eq!(bound.len(), 1);
    catalog_round_trip(&mut over_v4, 1);
    assert!(PinnedClient::connect(&server.pairing("127.0.0.1"), "Phone").is_err());
    drop(std::net::TcpListener::bind(v4).expect("the removed listener is closed"));
    PinnedClient::connect(&server.pairing("::1"), "Phone").unwrap();
    assert_eq!(link(&events), "connected");
    assert_eq!(link(&events), "disconnected");

    // 加回来。
    let bound = server.set_listeners(&[v4, v6]);
    assert!(bound.iter().all(|(_, r)| r.is_ok()));
    catalog_round_trip(&mut over_v4, 2);
    PinnedClient::connect(&server.pairing("127.0.0.1"), "Phone").unwrap();
    assert_eq!(link(&events), "connected");
    assert_eq!(link(&events), "disconnected");

    // 停了以后两个地址都放掉。
    server.stop();
    assert_eq!(link(&events), "disconnected");
    drop(std::net::TcpListener::bind(v4).expect("stop closes the listeners"));
    drop(std::net::TcpListener::bind(v6).expect("stop closes the listeners"));
}

#[test]
fn a_busy_address_reports_its_error_and_the_rest_still_listen() {
    let (tx, _events) = sync_mpsc::channel();
    let mut server = Server::start(
        &Identity::generate().unwrap(),
        Arc::new(Echo { events: tx }),
    )
    .unwrap();
    let taken = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let busy = taken.local_addr().unwrap();
    let results = server.set_listeners(&[busy, "[::1]:0".parse().unwrap()]);
    assert_eq!(
        results[0].1.as_ref().unwrap_err().kind(),
        io::ErrorKind::AddrInUse
    );
    assert!(results[1].1.is_ok());
    assert_eq!(server.local_addrs().len(), 1);
}

#[test]
fn a_persistent_identity_gives_the_same_pairing_after_a_restart() {
    let identity = Identity::generate().unwrap();
    let (tx, events) = sync_mpsc::channel();
    let sink: Arc<dyn Sink> = Arc::new(Echo { events: tx });
    let mut first = listening(&identity, sink.clone());
    let pairing = first.pairing("127.0.0.1");
    assert_eq!(pairing.fingerprint, identity.fingerprint());
    assert_eq!(
        pairing.fingerprint,
        crate::identity::hex(digest::digest(&digest::SHA256, identity.cert_der()).as_ref())
    );
    assert_eq!(pairing.token, identity.token());
    let port = first.local_addrs()[0];
    first.stop();
    let mut second = Server::start(&identity, sink).unwrap();
    assert!(second.set_listeners(&[port])[0].1.is_ok());
    PinnedClient::connect(&pairing, "Phone").expect("the old pairing still works");
    assert_eq!(link(&events), "connected");
}

#[test]
fn the_client_falls_back_to_the_listed_addresses() {
    let (server, events) = server();
    let mut pairing = server.pairing("::1");
    assert!(
        PinnedClient::connect(&pairing, "Phone").is_err(),
        "nothing on ::1"
    );
    pairing.addresses = vec!["127.0.0.1".into()];
    PinnedClient::connect(&pairing, "Phone").unwrap();
    assert_eq!(link(&events), "connected");
}

#[test]
fn pairing_addresses_are_optional_on_the_wire() {
    let mut pairing = Pairing {
        version: wire::VERSION,
        host: "HenrydeMacBook-Pro.local".into(),
        port: 9237,
        fingerprint: "a".repeat(64),
        token: "b".repeat(64),
        addresses: Vec::new(),
    };
    let bare = serde_json::to_string(&pairing).unwrap();
    assert!(!bare.contains("addresses"));
    let old: Pairing = serde_json::from_str(&bare).unwrap();
    assert!(old.addresses.is_empty());
    pairing.addresses = vec!["192.168.1.20".into()];
    let with = serde_json::to_string(&pairing).unwrap();
    assert!(
        with.ends_with(r#","addresses":["192.168.1.20"]}"#),
        "{with}"
    );
    let shown = format!("{pairing:?}");
    assert!(!shown.contains(&pairing.token) && !shown.contains("192.168"));
}

/// 二维码的字节数（remote-qr-pairing.md §8 引用这几个数）。
#[test]
fn pairing_lengths() {
    let length = |host: &str, addresses: &[&str]| {
        serde_json::to_string(&Pairing {
            version: wire::VERSION,
            host: host.into(),
            port: 9237,
            fingerprint: "a".repeat(64),
            token: "b".repeat(64),
            addresses: addresses.iter().map(|a| a.to_string()).collect(),
        })
        .unwrap()
        .len()
    };
    let name = "HenrydeMacBook-Pro.local";
    let long = format!("{}.local", "a".repeat(63));
    let mixed = ["192.168.100.200", "172.16.100.200", "10.100.100.200"];
    let widest = [
        "192.168.100.200",
        "192.168.100.201",
        "192.168.200.200",
        "192.168.200.201",
    ];
    assert_eq!(length("100.101.102.103", &[]), 206);
    assert_eq!(length("192.168.1.20", &[]), 203);
    assert_eq!(length(name, &["192.168.1.20"]), 244);
    assert_eq!(length(name, &["192.168.1.20", "192.168.1.21"]), 259);
    assert_eq!(length(name, &mixed), 281);
    assert_eq!(length(&long, &widest), 346);
}

#[test]
fn the_gate_limits_unauthenticated_connections_in_total_and_per_source() {
    let now = std::time::Instant::now();
    let ip = |n: u8| IpAddr::from([10, 0, 0, n]);
    let mut gate = Gate::default();
    assert!(gate.admit(ip(1), now));
    assert!(gate.admit(ip(1), now));
    assert!(!gate.admit(ip(1), now), "a third one from the same source");
    for n in 2..=7 {
        assert!(gate.admit(ip(n), now));
    }
    assert!(!gate.admit(ip(8), now), "the ninth one in total");
    gate.release(ip(1));
    assert!(gate.admit(ip(8), now));
    assert!(!gate.admit(ip(9), now));
    gate.release(ip(5));
    assert!(
        gate.admit(ip(1), now),
        "a slot from another source frees one for anyone"
    );
}

#[test]
fn failures_back_off_by_doubling() {
    let start = std::time::Instant::now();
    let ip = IpAddr::from([192, 168, 1, 9]);
    let mut gate = Gate::default();
    let mut now = start;
    let mut waits = Vec::new();
    for _ in 0..9 {
        gate.failed(ip, now);
        let mut wait = Duration::ZERO;
        while !gate.admit(ip, now + wait) {
            wait += Duration::from_millis(250);
        }
        gate.release(ip);
        waits.push(wait.as_secs());
        now += wait;
    }
    assert_eq!(waits, [1, 2, 4, 8, 16, 32, 60, 60, 60]);
    // 认证成功清掉记录。
    gate.failed(ip, now);
    gate.succeeded(ip);
    assert!(gate.admit(ip, now));
}

/// 10 分钟没再失败就从头算：差一秒时还记着。
#[test]
fn failures_are_forgotten_after_ten_minutes() {
    let start = std::time::Instant::now();
    let ip = IpAddr::from([192, 168, 1, 9]);
    let mut gate = Gate::default();
    gate.failed(ip, start);
    // 9 分 59 秒后又失败：第二次，等 2 秒。
    let second = start + Duration::from_secs(599);
    gate.failed(ip, second);
    assert!(!gate.admit(ip, second + Duration::from_millis(1900)));
    assert!(gate.admit(ip, second + Duration::from_secs(2)));
    gate.release(ip);
    // 整 10 分钟后又失败：从头算，等 1 秒。
    let fresh = second + Duration::from_secs(600);
    gate.failed(ip, fresh);
    assert!(!gate.admit(ip, fresh + Duration::from_millis(900)));
    assert!(gate.admit(ip, fresh + Duration::from_secs(1)));
    gate.release(ip);
    // 不再失败：9 分 59 秒时记录还在，整 10 分钟时进来的连接把它清掉。
    assert!(gate.admit(ip, fresh + Duration::from_secs(599)));
    gate.release(ip);
    assert!(gate.failures.contains_key(&ip));
    assert!(gate.admit(ip, fresh + Duration::from_secs(600)));
    gate.release(ip);
    assert!(!gate.failures.contains_key(&ip));
}

#[test]
fn the_backoff_table_keeps_the_256_most_recent_failures() {
    let start = std::time::Instant::now();
    let mut gate = Gate::default();
    let ip = |n: u16| IpAddr::from([10, 1, (n >> 8) as u8, n as u8]);
    for n in 0..=256u16 {
        gate.failed(ip(n), start + Duration::from_millis(u64::from(n)));
    }
    assert_eq!(gate.failures.len(), 256);
    assert!(!gate.failures.contains_key(&ip(0)), "the oldest one went");
    assert!(gate.failures.contains_key(&ip(1)));
    assert!(gate.failures.contains_key(&ip(256)));
}

/// 每分钟最多写一条；压下的到一分钟时补写，下一次失败已经自己写了就不补；停的时候写剩下的。
#[test]
fn failure_logs_are_at_most_one_a_minute_and_none_are_lost() {
    let start = std::time::Instant::now();
    let at = |s: u64| start + Duration::from_secs(s);
    let ip = IpAddr::from([10, 0, 0, 1]);
    let mut gate = Gate::default();
    assert_eq!(gate.failed(ip, start), Report::Now(1));
    assert_eq!(
        gate.failed(ip, at(1)),
        Report::Later {
            due: at(60),
            round: 1
        }
    );
    for s in 2..60 {
        assert_eq!(gate.failed(ip, at(s)), Report::Queued);
    }
    assert_eq!(gate.flush(1, at(60)), Some(59));
    assert_eq!(gate.flush(1, at(60)), None, "written once");
    // 补写也算一条：之后一分钟里的又压下。
    assert_eq!(
        gate.failed(ip, at(61)),
        Report::Later {
            due: at(120),
            round: 2
        }
    );
    // 一分钟到了时正好又失败：这一次连同压下的一起写，约好的补写不再写。
    assert_eq!(gate.failed(ip, at(120)), Report::Now(2));
    assert_eq!(gate.flush(2, at(120)), None);
    assert_eq!(
        gate.failed(ip, at(121)),
        Report::Later {
            due: at(180),
            round: 3
        }
    );
    assert_eq!(gate.drain(), Some(1), "stopping writes what is left");
    assert_eq!(gate.drain(), None);
    assert_eq!(gate.flush(3, at(180)), None);
}

/// 读一下：对方关了（0 字节或出错）返回 true，超时还开着返回 false。
fn closed_by_peer(stream: &mut std::net::TcpStream) -> bool {
    use std::io::Read;
    stream
        .set_read_timeout(Some(Duration::from_millis(300)))
        .unwrap();
    match stream.read(&mut [0; 1]) {
        Ok(0) => true,
        Ok(_) => false,
        Err(e) => !matches!(
            e.kind(),
            io::ErrorKind::WouldBlock | io::ErrorKind::TimedOut
        ),
    }
}

#[test]
fn a_third_unauthenticated_connection_from_one_address_is_closed_at_once() {
    let (server, events) = server();
    let addr = server.local_addrs()[0];
    let mut first = std::net::TcpStream::connect(addr).unwrap();
    let mut second = std::net::TcpStream::connect(addr).unwrap();
    // 让服务端先把前两个收下。
    std::thread::sleep(Duration::from_millis(100));
    let mut third = std::net::TcpStream::connect(addr).unwrap();
    assert!(closed_by_peer(&mut third));
    assert!(!closed_by_peer(&mut first));
    assert!(!closed_by_peer(&mut second));
    assert!(events.try_recv().is_err());
}

#[test]
fn a_failed_attempt_backs_off_new_connections_but_not_authenticated_ones() {
    let (server, events) = server();
    let pairing = server.pairing("127.0.0.1");
    let mut phone = PinnedClient::connect(&pairing, "Phone").unwrap();
    assert_eq!(link(&events), "connected");
    let mut wrong = pairing.clone();
    wrong.token = "0".repeat(64);
    assert!(PinnedClient::connect(&wrong, "Guess").is_err());
    let failed_at = std::time::Instant::now();
    // 退避中：TLS 都不做就关了。连着的手机不受影响。
    let mut early = std::net::TcpStream::connect(server.local_addrs()[0]).unwrap();
    assert!(closed_by_peer(&mut early));
    catalog_round_trip(&mut phone, 1);
    // 一秒以后可以再连。
    std::thread::sleep(
        Duration::from_secs(1).saturating_sub(failed_at.elapsed()) + Duration::from_millis(50),
    );
    let mut again = PinnedClient::connect(&pairing, "Phone").unwrap();
    assert_eq!(link(&events), "connected");
    catalog_round_trip(&mut again, 2);
    catalog_round_trip(&mut phone, 3);
}

fn paused_runtime() -> tokio::runtime::Runtime {
    tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .start_paused(true)
        .build()
        .unwrap()
}

/// 手机这一头：按 `fingerprint` 固定证书握 TLS。
async fn tls_to(
    fingerprint: &str,
    end: tokio::io::DuplexStream,
) -> io::Result<tokio_rustls::client::TlsStream<tokio::io::DuplexStream>> {
    let connector =
        tokio_rustls::TlsConnector::from(Arc::new(crate::client::pinned_config(fingerprint)?));
    let name = rustls::pki_types::ServerName::try_from(crate::identity::SERVER_NAME).unwrap();
    connector.connect(name, end).await
}

async fn send_hello(tls: &mut (impl AsyncWrite + Unpin), token: &str, version: u32) {
    let hello = encode(&Request::Hello {
        id: 1,
        version,
        token: token.into(),
        device: "Phone".into(),
    })
    .unwrap();
    let _ = tls.write_u32(hello.len() as u32).await;
    let _ = tls.write_all(&hello).await;
    let _ = tls.flush().await;
}

/// TLS 握手和 hello 合计 5 秒：各自都不到 5 秒、加起来超过也不行。用暂停的时钟，不真等。
#[test]
fn tls_and_hello_share_one_five_second_deadline() {
    paused_runtime().block_on(async {
        let identity = Identity::generate().unwrap();
        let acceptor = TlsAcceptor::from(Arc::new(identity.server_config().unwrap()));
        // (TLS 之前等多少毫秒, hello 之前再等多少毫秒, 能不能认证)
        for (before_tls, before_hello, ok) in [
            (0, 0, true),
            (2000, 2000, true),
            (2400, 2500, true),
            (2500, 3000, false),
            (3000, 3000, false),
            (0, 6000, false),
        ] {
            let (server_end, client_end) = tokio::io::duplex(64 * 1024);
            let (fingerprint, token) = (
                identity.fingerprint().to_owned(),
                identity.token().to_owned(),
            );
            let client = tokio::spawn(async move {
                tokio::time::sleep(Duration::from_millis(before_tls)).await;
                let Ok(mut tls) = tls_to(&fingerprint, client_end).await else {
                    return;
                };
                tokio::time::sleep(Duration::from_millis(before_hello)).await;
                send_hello(&mut tls, &token, wire::VERSION).await;
                // 拿着连接，等服务端决定。
                tokio::time::sleep(Duration::from_secs(60)).await;
            });
            let started = tokio::time::Instant::now();
            let got = authenticate(server_end, &acceptor, identity.token()).await;
            let took = started.elapsed();
            let case = format!("tls after {before_tls} ms, hello {before_hello} ms later");
            if ok {
                assert!(matches!(got, Auth::Passed(..)), "{case}");
                assert!(took < Duration::from_secs(5), "{case}: {took:?}");
            } else {
                assert!(matches!(got, Auth::TimedOut), "{case}");
                assert!(
                    took >= Duration::from_secs(5)
                        && took <= Duration::from_secs(5) + Duration::from_millis(1),
                    "{case}: {took:?}"
                );
            }
            client.abort();
        }
    });
}

const PHONE: IpAddr = IpAddr::V4(std::net::Ipv4Addr::new(192, 168, 1, 30));

/// 网络线程上的共用部分，宿主是 [`Echo`]。返回的接收端要拿着：Echo 往里面报事件。
fn shared_for(identity: &Identity) -> (Arc<Shared>, sync_mpsc::Receiver<&'static str>) {
    let (tx, rx) = sync_mpsc::channel();
    let sink = Arc::new(Echo { events: tx });
    let shared = Shared::new(identity, sink, Arc::default(), Arc::default()).unwrap();
    (Arc::new(shared), rx)
}

/// 超时（什么也不发、hello 来得太晚）不记失败；token 不对、版本不对、手机拒绝我们的证书记一次。
/// 都让出未认证的名额。
#[test]
fn timeouts_do_not_back_off_but_rejections_do() {
    #[derive(Clone, Copy, Debug)]
    enum Phone {
        Silent,
        LateHello,
        WrongToken,
        WrongVersion,
        RejectsCertificate,
    }
    paused_runtime().block_on(async {
        let identity = Identity::generate().unwrap();
        let other = Identity::generate().unwrap();
        for (phone, counted) in [
            (Phone::Silent, false),
            (Phone::LateHello, false),
            (Phone::WrongToken, true),
            (Phone::WrongVersion, true),
            (Phone::RejectsCertificate, true),
        ] {
            let (shared, _events) = shared_for(&identity);
            let ticket = Ticket::admit(&shared.gate, PHONE, std::time::Instant::now()).unwrap();
            let (server_end, client_end) = tokio::io::duplex(64 * 1024);
            let pin = match phone {
                Phone::RejectsCertificate => other.fingerprint(),
                _ => identity.fingerprint(),
            }
            .to_owned();
            let token = identity.token().to_owned();
            let client = tokio::spawn(async move {
                let hold = Duration::from_secs(60);
                if let Phone::Silent = phone {
                    let _held = client_end;
                    return tokio::time::sleep(hold).await;
                }
                let Ok(mut tls) = tls_to(&pin, client_end).await else {
                    return;
                };
                match phone {
                    Phone::LateHello => {
                        tokio::time::sleep(Duration::from_secs(6)).await;
                        send_hello(&mut tls, &token, wire::VERSION).await;
                    }
                    Phone::WrongToken => send_hello(&mut tls, &"0".repeat(64), wire::VERSION).await,
                    Phone::WrongVersion => send_hello(&mut tls, &token, wire::VERSION + 1).await,
                    Phone::Silent | Phone::RejectsCertificate => {}
                }
                tokio::time::sleep(hold).await;
            });
            connection(server_end, shared.clone(), 1, ticket).await;
            client.abort();
            let gate = lock(&shared.gate);
            assert_eq!(gate.failures.contains_key(&PHONE), counted, "{phone:?}");
            assert_eq!(gate.total, 0, "{phone:?}: the unauthenticated slot is free");
            assert!(gate.pending.is_empty(), "{phone:?}");
        }
    });
}

/// welcome 带着现在的配对地址，手机据此更新存着的旧地址（Mac 换了网络）。
#[test]
fn welcome_carries_the_current_pairing_addresses() {
    let rt = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .unwrap();
    rt.block_on(async {
        let identity = Identity::generate().unwrap();
        let (shared, _events) = shared_for(&identity);
        *shared.reach.lock().unwrap() = Reach {
            host: "mac.local".into(),
            addresses: vec!["10.0.0.12".into()],
        };
        let ticket = Ticket::admit(&shared.gate, PHONE, std::time::Instant::now()).unwrap();
        let (server_end, client_end) = tokio::io::duplex(64 * 1024);
        let _server = tokio::spawn(connection(server_end, shared.clone(), 1, ticket));
        let mut tls = tls_to(identity.fingerprint(), client_end).await.unwrap();
        send_hello(&mut tls, identity.token(), wire::VERSION).await;
        let welcome = read_frame(&mut tls, wire::MAX_FRAME).await.unwrap();
        match serde_json::from_slice(&welcome).unwrap() {
            Response::Welcome {
                host, addresses, ..
            } => {
                assert_eq!(host, "mac.local");
                assert_eq!(addresses, ["10.0.0.12"]);
            }
            _ => panic!("expected welcome"),
        }
    });
}

/// 认证成功的那一刻（连接还开着）：让出未认证的名额，清掉这个来源的失败记录。
#[test]
fn authenticating_frees_the_unauthenticated_slot_and_forgets_failures() {
    let rt = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .unwrap();
    rt.block_on(async {
        let identity = Identity::generate().unwrap();
        let (shared, events) = shared_for(&identity);
        let now = std::time::Instant::now();
        // 两秒前失败过一次：1 秒的退避已经过了，记录还在。
        lock(&shared.gate).failed(PHONE, now.checked_sub(Duration::from_secs(2)).unwrap());
        let ticket = Ticket::admit(&shared.gate, PHONE, now).unwrap();
        assert_eq!(lock(&shared.gate).total, 1);
        let (server_end, client_end) = tokio::io::duplex(64 * 1024);
        let server = tokio::spawn(connection(server_end, shared.clone(), 1, ticket));
        let mut tls = tls_to(identity.fingerprint(), client_end).await.unwrap();
        send_hello(&mut tls, identity.token(), wire::VERSION).await;
        let welcome = read_frame(&mut tls, wire::MAX_FRAME).await.unwrap();
        assert!(matches!(
            serde_json::from_slice(&welcome).unwrap(),
            Response::Welcome { .. }
        ));
        assert_eq!(events.try_recv(), Ok("connected"));
        {
            let gate = lock(&shared.gate);
            assert_eq!(gate.total, 0, "the unauthenticated slot is free");
            assert!(gate.pending.is_empty());
            assert!(
                !gate.failures.contains_key(&PHONE),
                "the failure is forgotten"
            );
        }
        assert!(!server.is_finished(), "still connected");
        drop(tls);
        server.await.unwrap();
    });
}

/// 16 个名额只给认证过的：认证途中不占；占满时认证过的连接被关，不算失败，宿主不知道它。
#[test]
fn authenticated_slots_are_taken_only_after_authenticating() {
    let rt = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .unwrap();
    rt.block_on(async {
        let identity = Identity::generate().unwrap();
        let (shared, events) = shared_for(&identity);
        let connect = |peer| {
            let ticket = Ticket::admit(&shared.gate, PHONE, std::time::Instant::now()).unwrap();
            let (server_end, client_end) = tokio::io::duplex(64 * 1024);
            let server = tokio::spawn(connection(server_end, shared.clone(), peer, ticket));
            (server, client_end)
        };

        let (first, end) = connect(1);
        let mut tls = tls_to(identity.fingerprint(), end).await.unwrap();
        assert_eq!(shared.slots.available_permits(), 16, "authenticating");
        send_hello(&mut tls, identity.token(), wire::VERSION).await;
        read_frame(&mut tls, wire::MAX_FRAME).await.unwrap();
        assert_eq!(events.try_recv(), Ok("connected"));
        assert_eq!(shared.slots.available_permits(), 15);
        drop(tls);
        first.await.unwrap();
        assert_eq!(events.try_recv(), Ok("disconnected"));

        let full = shared.slots.clone().try_acquire_many_owned(16).unwrap();
        let (second, end) = connect(2);
        let mut tls = tls_to(identity.fingerprint(), end)
            .await
            .expect("TLS goes ahead while the slots are full");
        send_hello(&mut tls, identity.token(), wire::VERSION).await;
        assert!(
            read_frame(&mut tls, wire::MAX_FRAME).await.is_err(),
            "closed"
        );
        second.await.unwrap();
        assert!(events.try_recv().is_err(), "the host never saw it");
        assert!(!lock(&shared.gate).failures.contains_key(&PHONE));
        drop(full);
    });
}

/// 压下的失败次数到一分钟时补写（一次性的定时），不等下一次失败。
#[test]
fn suppressed_failures_are_written_when_their_minute_is_up() {
    paused_runtime().block_on(async {
        let identity = Identity::generate().unwrap();
        let (shared, _events) = shared_for(&identity);
        let start = std::time::Instant::now();
        for n in 0..2 {
            // 第二次在第一次的退避过了以后进来。
            let at = start + Duration::from_secs(10 * n);
            let ticket = Ticket::admit(&shared.gate, PHONE, at).unwrap();
            let (server_end, client_end) = tokio::io::duplex(64 * 1024);
            let pin = identity.fingerprint().to_owned();
            let client = tokio::spawn(async move {
                if let Ok(mut tls) = tls_to(&pin, client_end).await {
                    send_hello(&mut tls, &"0".repeat(64), wire::VERSION).await;
                    tokio::time::sleep(Duration::from_secs(60)).await;
                }
            });
            connection(server_end, shared.clone(), n + 1, ticket).await;
            client.abort();
        }
        assert_eq!(lock(&shared.gate).unlogged, 1, "the second one waits");
        tokio::time::sleep(Duration::from_secs(70)).await;
        assert_eq!(
            lock(&shared.gate).unlogged,
            0,
            "written when the minute was up"
        );
    });
}

/// 空闲开销（`docs/design/remote-qr-pairing.md` §6.1）：不共享和监听无连接各量一段，交替跑 3 轮。
/// 线程数用 `ps -M`，RSS 用 `ps -o rss`，CPU 时间和空闲唤醒用 `top`（不要 sudo）。不在默认测试
/// 里跑：3 轮约 3.5 分钟。
/// `cargo test -p sotty-remote --lib idle_listening_cost -- --ignored --nocapture`
#[test]
#[ignore = "measurement, about 4 minutes"]
fn idle_listening_cost() {
    const WINDOW: u64 = 30;
    let pid = std::process::id().to_string();
    let ps = |args: &[&str]| {
        let out = std::process::Command::new("ps")
            .args(args)
            .output()
            .unwrap();
        String::from_utf8(out.stdout).unwrap()
    };
    let threads = || ps(&["-M", "-p", &pid]).lines().count() - 1;
    let rss_kib = || {
        ps(&["-o", "rss=", "-p", &pid])
            .trim()
            .parse::<u64>()
            .unwrap()
    };
    // top 隔 WINDOW 秒取两个样本，第二个的 CPU 是这段时间的百分比。
    let top = || {
        let out = std::process::Command::new("top")
            .args(["-l", "2", "-s", &WINDOW.to_string(), "-pid", &pid])
            .args(["-stats", "pid,cpu,idlew,th"])
            .output()
            .unwrap();
        let text = String::from_utf8(out.stdout).unwrap();
        // 两个样本都给：IDLEW 是不是累计的，看两行的差。
        text.lines()
            .filter(|l| l.trim_start().starts_with(&pid))
            .map(|l| l.split_whitespace().collect::<Vec<_>>().join(" "))
            .collect::<Vec<_>>()
            .join(" | ")
    };
    let identity = Identity::generate().unwrap();
    let (tx, _rx) = sync_mpsc::channel();
    let sink: Arc<dyn Sink> = Arc::new(Echo { events: tx });
    for round in 1..=3 {
        std::thread::sleep(Duration::from_secs(5));
        let (t, r) = (threads(), rss_kib());
        let line = top();
        println!("round {round} off:    threads {t}, rss {r} KiB, top [{line}]");
        let server = listening(&identity, sink.clone());
        std::thread::sleep(Duration::from_secs(5));
        let (t, r) = (threads(), rss_kib());
        let line = top();
        println!("round {round} listen: threads {t}, rss {r} KiB, top [{line}]");
        drop(server);
    }
}

/// tab 请求的额度：同时在途一个，名额在 TabSlot drop 时让出；任意 1 秒内最多两个，被拒的不算数。
#[test]
fn tab_gate_allows_one_in_flight_and_two_per_second() {
    let mut gate = TabGate::default();
    let t0 = std::time::Instant::now();
    let first = gate.admit(t0).expect("first");
    assert!(gate.admit(t0).is_none(), "one in flight");
    drop(first);
    let second = gate.admit(t0 + Duration::from_millis(10)).expect("second");
    drop(second);
    assert!(
        gate.admit(t0 + Duration::from_millis(500)).is_none(),
        "two per second"
    );
    assert!(gate.admit(t0 + Duration::from_millis(999)).is_none());
    let third = gate
        .admit(t0 + Duration::from_millis(1000))
        .expect("window moved");
    drop(third);
    assert!(gate.admit(t0 + Duration::from_millis(1009)).is_none());
    assert!(gate.admit(t0 + Duration::from_millis(1010)).is_some());
}

/// 把请求原样交给测试线程，测试自己决定什么时候回复。
struct Forward(sync_mpsc::Sender<Incoming>);
impl Sink for Forward {
    fn connected(&self, _: PeerId, _: String, _: Responses) -> bool {
        true
    }
    fn request(&self, incoming: Incoming) -> bool {
        self.0.send(incoming).is_ok()
    }
    fn disconnected(&self, _: PeerId) {}
}

/// 经真实 TLS：宿主还没回复时第二个 tab 请求在网络线程回 busy，不送到宿主；回复写出去以后才
/// 让出名额；1 秒内第三个也是 busy。别的请求不受影响。
#[test]
fn tab_requests_are_limited_on_the_network_thread() {
    let (tx, rx) = sync_mpsc::channel();
    let server = listening(&Identity::generate().unwrap(), Arc::new(Forward(tx)));
    let mut client = PinnedClient::connect(&server.pairing("127.0.0.1"), "Phone").unwrap();
    let new_tab = |id| Request::NewTab {
        id,
        lease: 1,
        folder: "home".into(),
        window: None,
    };
    let next = || rx.recv_timeout(Duration::from_secs(10)).unwrap();
    client.send(&new_tab(1)).unwrap();
    let mut held = next();
    assert_eq!(held.request.id(), 1);
    let slot = held.take_tab_slot().expect("tab requests carry a slot");
    let responses = held.responses.clone();
    drop(held);
    client
        .send(&Request::CloseTab {
            id: 2,
            lease: 1,
            tab: 0,
        })
        .unwrap();
    assert_eq!(error_code(client.receive().unwrap()), "busy");
    // 别的请求照常送到宿主，不占名额。
    client.send(&Request::Catalog { id: 3 }).unwrap();
    let mut catalog = next();
    assert_eq!(catalog.request.id(), 3);
    assert!(catalog.take_tab_slot().is_none());
    drop(catalog);
    client.send(&new_tab(4)).unwrap();
    assert_eq!(
        error_code(client.receive().unwrap()),
        "busy",
        "still in flight"
    );
    assert!(rx.try_recv().is_err(), "busy requests never reach the host");
    // 宿主回复，名额跟着回复写出去才让出。
    responses
        .send_after_write(Response::TabClosed { id: 1, tab: 0 }, Some(slot))
        .unwrap();
    assert!(matches!(
        client.receive().unwrap(),
        Response::TabClosed { id: 1, .. }
    ));
    client.send(&new_tab(5)).unwrap();
    let mut second = next();
    assert_eq!(second.request.id(), 5);
    drop(second.take_tab_slot());
    drop(second);
    client.send(&new_tab(6)).unwrap();
    assert_eq!(
        error_code(client.receive().unwrap()),
        "busy",
        "two per second"
    );
    std::thread::sleep(Duration::from_millis(1100));
    client.send(&new_tab(7)).unwrap();
    assert_eq!(next().request.id(), 7);
    assert!(rx.try_recv().is_err());
}

/// tab 回复只是排进可靠队列时名额还占着，整帧写出去才让出；连接关了、回复被丢掉时也让出。
#[test]
fn a_tab_slot_is_released_when_the_reply_is_written() {
    let rt = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .unwrap();
    rt.block_on(async {
        let (out, mut rx) = outbox();
        let mut gate = TabGate::default();
        let t0 = std::time::Instant::now();
        let slot = gate.admit(t0).unwrap();
        out.send_after_write(Response::TabClosed { id: 1, tab: 7 }, Some(slot))
            .unwrap();
        assert!(gate.admit(t0).is_none(), "queued but not written");
        let queued = rx.try_recv().unwrap();
        assert!(gate.admit(t0).is_none(), "taken by the writer");
        let (mut writer, mut reader) = tokio::io::duplex(4096);
        send_reliable(&mut writer, queued).await.unwrap();
        let bytes = read_frame(&mut reader, wire::MAX_FRAME).await.unwrap();
        assert!(matches!(
            serde_json::from_slice(&bytes).unwrap(),
            Response::TabClosed { id: 1, tab: 7 }
        ));
        let slot = gate.admit(t0).expect("released once written");
        // 写不出去：队列连同回复一起丢掉，名额跟着让出。
        out.send_after_write(Response::TabClosed { id: 2, tab: 7 }, Some(slot))
            .unwrap();
        assert!(gate.admit(t0 + Duration::from_secs(1)).is_none());
        drop(rx);
        assert!(gate.admit(t0 + Duration::from_secs(1)).is_some(), "dropped");
    });
}
