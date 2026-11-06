//! Controlled scheduler tests: no timing sleeps establish admission or cancellation.
#![allow(
    clippy::unwrap_used,
    reason = "controlled real catalog and socket fixtures"
)]
use super::*;
use sc_db::{Db, MasterRef};
use serde_json::{Value, json};

struct Fixture {
    s: Arc<Shared>,
    client: Arc<Client>,
    peer: UnixStream,
    publisher: super::super::ViewPublisher,
    db: Db,
}
fn fixture(limits: Limits, nets: u32) -> Fixture {
    let mut db = Db::new();
    db.configure_view_accounting(1_000_000);
    let mut tx = db.begin();
    let top = tx.add_module("top");
    let child = tx.add_module("unit");
    tx.add_inst("u0", top, MasterRef::Module(child)).unwrap();
    tx.set_top(Some(top)).unwrap();
    for i in 0..nets {
        tx.add_net(&format!("n{i}"), top).unwrap();
    }
    let _ = tx.commit("server fixture");
    let (catalog, mut publisher) = ViewCatalog::new(
        &limits,
        super::super::ViewConfig {
            handoff_slots: 2,
            anchors: 4,
            poll_interval: Duration::from_millis(1),
        },
        Arc::new(super::super::SystemClock::default()),
    )
    .unwrap();
    let session = SessionId([9; 16]);
    assert_eq!(
        publisher.try_publish(&db, session, 1, super::super::PublicationKind::InputReset),
        super::super::PublishOutcome::Queued
    );
    catalog.synchronize();
    let credit = catalog.budget().reserve(4096).unwrap();
    let s = Arc::new(Shared {
        wake: readiness::Wake::new().unwrap(),
        readiness_failed: AtomicBool::new(false),
        state: Mutex::new(State {
            clients: vec![],
            queue: VecDeque::new(),
        }),
        changed: Condvar::new(),
        closed: AtomicBool::new(false),
        catalog: Arc::new(catalog),
        session,
        limits,
        config: ServerConfig {
            poll_interval: Duration::from_millis(1),
            cancel_requests: 1,
        },
        _credit: credit,
        timing: None,
        writer: None,
    });
    let (client, peer) = client(&s, 1);
    Fixture {
        s,
        client,
        peer,
        publisher,
        db,
    }
}
fn client(s: &Shared, id: u64) -> (Arc<Client>, UnixStream) {
    let (socket, peer) = UnixStream::pair().unwrap();
    socket.set_nonblocking(true).unwrap();
    let lease = s.catalog.acquire_latest(ClientId(id)).unwrap();
    let credit = s.catalog.budget().reserve(4096).unwrap();
    (
        Arc::new(Client {
            id: ClientId(id),
            socket,
            state: Mutex::new(Connection {
                input: Input::new(),
                hello: true,
                last_id: 0,
                leases: vec![lease],
                active: Vec::with_capacity(
                    usize::try_from(s.limits.requests_per_client).unwrap()
                        + s.config.cancel_requests,
                ),
                output: VecDeque::with_capacity(
                    usize::try_from(s.limits.requests_per_client).unwrap()
                        + s.config.cancel_requests
                        + 1,
                ),
                output_bytes: 0,
                output_budget: output::Budget::new(s).unwrap(),
                closed: false,
            }),
            _credit: credit,
        }),
        peer,
    )
}
fn dispatch_json(
    s: &Shared,
    client: &Arc<Client>,
    id: u64,
    method: &str,
    params: &Value,
    queue: &mut VecDeque<Task>,
) {
    let bytes = serde_json::to_vec(
        &json!({"jsonrpc":"2.0","id":id.to_string(),"method":method,"params":params}),
    )
    .unwrap();
    let rpc::Incoming::Request(req) = rpc::decode(&bytes, id, &s.limits).unwrap() else {
        panic!("request")
    };
    let mut credit = Some(s.catalog.budget().reserve(bytes.len() * 8 + 4096).unwrap());
    dispatch(
        s,
        client,
        &mut lock(&client.state),
        queue,
        &req,
        &mut credit,
    )
    .unwrap();
}
fn search(s: &Shared, client: &Arc<Client>, id: u64, text: &str, queue: &mut VecDeque<Task>) {
    let lease = lock(&client.state).leases[0];
    dispatch_json(
        s,
        client,
        id,
        "search_query",
        &json!({"lease":lease.id,"key":lease.key,"text":text,"limit":1,"cursor":null}),
        queue,
    );
}
fn last(client: &Client) -> Value {
    let c = lock(&client.state);
    let output = c.output.back().unwrap();
    serde_json::from_slice(&output.bytes[HEADER_BYTES..]).unwrap()
}
fn assert_error(value: &Value, kind: &str, message: &str) {
    assert_eq!(value["error"]["data"]["kind"], kind);
    assert!(
        value["error"]["message"]
            .as_str()
            .unwrap()
            .contains(message),
        "{value}"
    );
}
#[test]
#[expect(
    clippy::too_many_lines,
    reason = "one bounded-work witness checks die projection parity and cache isolation"
)]
fn die_only_tiles_do_not_build_or_cache_unrelated_geometry() {
    use sc_core::geom::{Point, Rect};
    use sc_view::request::{LayerKind, TileBounds, TileQuery};
    for present in [true, false] {
        let mut f = fixture(Limits::default(), 0);
        let mut tx = f.db.begin();
        if present {
            tx.set_die(Some(Rect::new(
                Point { x: -10, y: -20 },
                Point { x: 100, y: 200 },
            )))
            .unwrap();
        }
        for x in 0..128 {
            tx.add_blockage(
                sc_db::BlockageKind::Placement,
                Rect::new(Point { x, y: 0 }, Point { x: x + 1, y: 1 }),
                0.0,
                None,
            )
            .unwrap();
        }
        let _ = tx.commit("die projection fixture");
        assert_eq!(
            f.publisher.try_publish(
                &f.db,
                f.s.session,
                1,
                super::super::PublicationKind::Accepted,
            ),
            super::super::PublishOutcome::Queued
        );
        f.s.catalog.synchronize();
        (f.client, f.peer) = client(&f.s, 2);
        let lease = lock(&f.client.state).leases[0];
        let reference = super::super::SceneIndex::build(
            &f.s.catalog,
            lease.id,
            lease.key,
            &f.s.limits,
            &Job::new(None),
        )
        .unwrap();
        let mut id = 0;
        for bounds in [TileBounds::Clipped, TileBounds::Source] {
            for lod in 0..=3 {
                id += 1;
                let query = TileQuery {
                    min_area: 0,
                    lease: lease.id,
                    key: lease.key,
                    rect: Rect::new(Point { x: 0, y: 0 }, Point { x: 50, y: 60 }),
                    lod,
                    layers: vec![LayerKind::Die],
                    max_records: 1,
                    bounds,
                };
                let expected = reference
                    .tile(&f.s.catalog, &query, &f.s.limits, &Job::new(None))
                    .unwrap();
                let mut queue = VecDeque::new();
                dispatch_json(
                    &f.s,
                    &f.client,
                    id,
                    "tile_query",
                    &serde_json::to_value(&query).unwrap(),
                    &mut queue,
                );
                let job = Job::new(Some(256));
                lock(&f.client.state)
                    .active
                    .iter_mut()
                    .find(|active| active.id == id)
                    .unwrap()
                    .job = job.clone();
                execute(&f.s, &queue.pop_front().unwrap());
                let connection = lock(&f.client.state);
                let bytes = &connection.output.back().unwrap().bytes;
                let frames = sc_view::frame::FrameDecoder::new(&f.s.limits)
                    .feed(bytes)
                    .unwrap();
                let metadata: Value = serde_json::from_slice(&frames[0].payload).unwrap();
                assert!(
                    metadata["error"].is_null(),
                    "die query must fit 256 visits; actual response: {metadata}"
                );
                assert_eq!(frames.len(), 2, "die query must return paired tile frames");
                assert_eq!(
                    metadata["result"],
                    serde_json::to_value(&expected.metadata).unwrap()
                );
                assert_eq!(
                    frames[1].payload,
                    sc_view::tile::encode_tile(&expected.tile, &f.s.limits).unwrap()
                );
                assert!(job.progress().done <= 256);
            }
        }
        let error =
            f.s.catalog
                .scene(lease.id, lease.key, &f.s.limits, &Job::new(Some(256)))
                .unwrap_err();
        assert_eq!(error.kind, ErrorKind::ResourceExhausted);
        assert_eq!(error.message, "view query work exhausted");
    }
}
#[test]
fn die_only_tiles_preserve_indivisible_insertion_stride() {
    use sc_core::geom::{Point, Rect};
    for present in [true, false] {
        let mut f = fixture(
            Limits {
                query_check_visits: 1,
                ..Limits::default()
            },
            0,
        );
        if present {
            let mut tx = f.db.begin();
            tx.set_die(Some(Rect::new(
                Point { x: 0, y: 0 },
                Point { x: 100, y: 100 },
            )))
            .unwrap();
            let _ = tx.commit("stored die");
            assert_eq!(
                f.publisher.try_publish(
                    &f.db,
                    f.s.session,
                    1,
                    super::super::PublicationKind::Accepted,
                ),
                super::super::PublishOutcome::Queued
            );
            f.s.catalog.synchronize();
            (f.client, f.peer) = client(&f.s, 2);
        }
        let lease = lock(&f.client.state).leases[0];
        let mut queue = VecDeque::new();
        dispatch_json(
            &f.s,
            &f.client,
            1,
            "tile_query",
            &json!({"lease":lease.id,"key":lease.key,"rect":{"lo":{"x":0,"y":0},"hi":{"x":100,"y":100}},
                "lod":2,"min_area":0,"layers":["die"],"bounds":"clipped","max_records":1}),
            &mut queue,
        );
        execute(&f.s, &queue.pop_front().unwrap());
        let connection = lock(&f.client.state);
        let frames = sc_view::frame::FrameDecoder::new(&f.s.limits)
            .feed(&connection.output.back().unwrap().bytes)
            .unwrap();
        let response: Value = serde_json::from_slice(&frames[0].payload).unwrap();
        if present {
            assert!(
                response["error"].is_object(),
                "stride-one die insertion must fail; actual response: {response}"
            );
            assert_error(
                &response,
                "resource_exhausted",
                "configured stride is below the indivisible scene insertion visit bound",
            );
            assert_eq!(response["error"]["code"], -32004);
        } else {
            assert_eq!(frames.len(), 2);
            assert_eq!(
                response["result"]["data"]["unavailable_layers"][0]["reason"],
                "die is absent"
            );
        }
    }
}
#[test]
fn configured_index_is_prepaid_for_all_connections_before_startup() {
    let config = super::super::ViewConfig {
        handoff_slots: 2,
        anchors: 4,
        poll_interval: Duration::from_millis(1),
    };
    let limits = Limits {
        string_bytes: 16,
        ..Limits::default()
    };
    let (catalog, _publisher) = ViewCatalog::new(
        &limits,
        config,
        Arc::new(super::super::SystemClock::default()),
    )
    .unwrap();
    let catalog = Arc::new(catalog);
    let fixed = usize::try_from(limits.view_bytes).unwrap() - catalog.budget().available_bytes();
    let before = catalog.budget().available_bytes();
    let server = ReadOnlyServer::new(
        catalog.clone(),
        SessionId([1; 16]),
        limits.clone(),
        ServerConfig {
            poll_interval: Duration::from_millis(1),
            cancel_requests: 1,
        },
    )
    .unwrap();
    let one_slot_server = before - catalog.budget().available_bytes();
    server.join().unwrap();
    drop(server);
    let limits = Limits {
        lease_per_client: 3,
        view_bytes: u64::try_from(fixed + one_slot_server).unwrap(),
        ..limits
    };
    let (catalog, _publisher) = ViewCatalog::new(
        &limits,
        config,
        Arc::new(super::super::SystemClock::default()),
    )
    .unwrap();
    let before = catalog.budget().available_bytes();
    let catalog = Arc::new(catalog);
    let result = ReadOnlyServer::new(
        catalog.clone(),
        SessionId([1; 16]),
        limits.clone(),
        ServerConfig {
            poll_interval: Duration::from_millis(1),
            cancel_requests: 1,
        },
    );
    let error = match result {
        Err(error) => error,
        Ok(server) => {
            server.join().unwrap();
            panic!("unfunded configured index started server")
        }
    };
    assert_eq!(error.kind, ErrorKind::ResourceExhausted);
    assert_eq!(error.message, "view byte budget exhausted");
    assert_eq!(catalog.budget().available_bytes(), before);
    eprintln!(
        "server requested layouts: lease={} connection={} client={} index_N3={} aggregate_N3={}",
        std::mem::size_of::<Lease>(),
        std::mem::size_of::<Connection>(),
        std::mem::size_of::<Client>(),
        sc_db::accounting::fresh_vec_layout::<Lease>(3)
            .unwrap()
            .size(),
        sc_db::accounting::fresh_vec_layout::<Lease>(3)
            .unwrap()
            .size()
            * usize::try_from(limits.connections).unwrap()
    );
}
#[test]
fn queue_and_inflight_admission_reject_before_adding_work() {
    let f = fixture(
        Limits {
            query_queue: 1,
            ..Limits::default()
        },
        1,
    );
    let mut queue = VecDeque::with_capacity(1);
    search(&f.s, &f.client, 1, "n0", &mut queue);
    search(&f.s, &f.client, 2, "n0", &mut queue);
    assert_error(&last(&f.client), "resource_exhausted", "global query queue");
    assert_eq!(queue.len(), 1);
    assert_eq!(queue[0].id, 1);
    execute(&f.s, &queue.pop_front().unwrap());
    assert_eq!(last(&f.client)["result"]["data"][0]["name"], "n0");
    let f = fixture(
        Limits {
            requests_per_client: 1,
            ..Limits::default()
        },
        1,
    );
    let mut queue = VecDeque::new();
    search(&f.s, &f.client, 1, "n0", &mut queue);
    search(&f.s, &f.client, 2, "n0", &mut queue);
    assert_error(&last(&f.client), "resource_exhausted", "per-client request");
    assert_eq!(queue.len(), 1);
    assert_eq!(lock(&f.client.state).active.len(), 1);
}
#[test]
fn cancel_ownership_and_queued_deadline_never_cancel_engine_or_start_query() {
    let f = fixture(Limits::default(), 1);
    let engine = Job::new(None);
    let (other, _other_peer) = client(&f.s, 2);
    let mut queue = VecDeque::new();
    search(&f.s, &f.client, 1, "n0", &mut queue);
    dispatch_json(
        &f.s,
        &other,
        1,
        "cancel_query",
        &json!({"request":1}),
        &mut queue,
    );
    assert_eq!(last(&other)["result"], false);
    let job = lock(&f.client.state).active[0].job.clone();
    assert!(!job.is_cancelled());
    dispatch_json(
        &f.s,
        &f.client,
        2,
        "cancel_query",
        &json!({"request":1}),
        &mut queue,
    );
    assert_eq!(last(&f.client)["result"], true);
    execute(&f.s, &queue.pop_front().unwrap());
    assert_error(&last(&f.client), "cancelled", "query cancelled");
    assert_eq!(job.progress().done, 0);
    assert!(!engine.is_cancelled());
    engine.charge(1).unwrap();
    search(&f.s, &f.client, 3, "n0", &mut queue);
    let job = {
        let mut c = lock(&f.client.state);
        let active = c.active.iter_mut().find(|a| a.id == 3).unwrap();
        active.deadline = now().checked_sub(Duration::from_secs(1)).unwrap();
        active.job.clone()
    };
    execute(&f.s, &queue.pop_front().unwrap());
    assert_error(&last(&f.client), "cancelled", "deadline");
    assert_eq!(job.progress().done, 0);
}
#[test]
#[allow(
    clippy::disallowed_methods,
    reason = "joined scoped thread controls a foreign query while cancel admission holds the connection lock"
)]
fn cancellation_during_real_running_query_is_independent_of_producer() {
    let mut f = fixture(Limits::default(), 60_000);
    let engine = Job::new(None);
    let mut queue = VecDeque::new();
    search(&f.s, &f.client, 1, "not-present-anywhere", &mut queue);
    let task = queue.pop_front().unwrap();
    let job = lock(&f.client.state).active[0].job.clone();
    let s = Arc::clone(&f.s);
    let started = Arc::new(std::sync::Barrier::new(2));
    let barrier = Arc::clone(&started);
    let prepared = Arc::new(std::sync::Barrier::new(2));
    let preparation = Arc::clone(&prepared);
    let bytes = serde_json::to_vec(
        &json!({"jsonrpc":"2.0","id":"2","method":"cancel_query","params":{"request":1}}),
    )
    .unwrap();
    let rpc::Incoming::Request(cancel) = rpc::decode(&bytes, 2, &f.s.limits).unwrap() else {
        panic!("request")
    };
    let mut credit = Some(
        f.s.catalog
            .budget()
            .reserve(bytes.len() * 8 + 4096)
            .unwrap(),
    );
    thread::scope(|scope| {
        let worker = scope.spawn(move || {
            let job = prepare_query(&s, &task).unwrap();
            preparation.wait();
            barrier.wait();
            run_query(&s, &task, &job);
        });
        prepared.wait();
        // The worker has passed real admission and authority checks. Holding this
        // lock lets its real projection run but prevents completion publication.
        let mut c = lock(&f.client.state);
        started.wait();
        let bound = now() + Duration::from_secs(60);
        while job.progress().done == 0 && now() < bound {
            thread::yield_now();
        }
        assert!(
            job.progress().done > 0,
            "query must enter real projection work"
        );
        assert!(
            !c.active[0].ready,
            "query must still be running at cancellation admission"
        );
        dispatch(&f.s, &f.client, &mut c, &mut queue, &cancel, &mut credit).unwrap();
        let acknowledgement: Value = serde_json::from_slice(
            &c.output.iter().find(|out| out.id == 2).unwrap().bytes[HEADER_BYTES..],
        )
        .unwrap();
        assert_eq!(acknowledgement["id"], "2");
        assert_eq!(acknowledgement["result"], true);
        drop(c);
        worker.join().unwrap();
    });
    let response = last(&f.client);
    assert_eq!(response["id"], "1");
    assert_error(&response, "cancelled", "query cancelled");
    assert!(!engine.is_cancelled());
    engine.charge(7).unwrap();
    assert_eq!(
        f.publisher.try_publish(
            &f.db,
            f.s.session,
            1,
            super::super::PublicationKind::Accepted
        ),
        super::super::PublishOutcome::Queued
    );
}
#[test]
fn completion_rechecks_cancel_and_deadline_after_encoding() {
    let f = fixture(
        Limits {
            query_soft_deadline_ms: 10,
            ..Limits::default()
        },
        1,
    );
    let mut queue = VecDeque::new();
    search(&f.s, &f.client, 1, "n0", &mut queue);
    let task = queue.pop_front().unwrap();
    let job = lock(&f.client.state).active[0].job.clone();
    complete(&f.s, &task, |c| {
        let output = wire::success(&f.s, c, 1, &"already encoded", None)?;
        job.cancel();
        Ok(output)
    })
    .unwrap();
    assert_error(&last(&f.client), "cancelled", "query cancelled");
    search(&f.s, &f.client, 2, "n0", &mut queue);
    let task = queue.pop_front().unwrap();
    let deadline = lock(&f.client.state)
        .active
        .iter()
        .find(|a| a.id == 2)
        .unwrap()
        .deadline;
    complete(&f.s, &task, |c| {
        let out = wire::success(&f.s, c, 2, &"already encoded", None)?;
        while now() < deadline {
            thread::yield_now();
        }
        Ok(out)
    })
    .unwrap();
    assert_error(&last(&f.client), "cancelled", "deadline");
}
#[test]
fn stalled_socket_preserves_output_credit_and_other_client_and_producer_progress() {
    let mut f = fixture(
        Limits {
            output_bytes_per_client: 262_144,
            ..Limits::default()
        },
        1,
    );
    let (other, _other_peer) = client(&f.s, 2);
    let mut c = lock(&f.client.state);
    let fill = [0; 4096];
    let mut filled = 0;
    loop {
        match (&f.client.socket).write(&fill) {
            Ok(n) => filled += n,
            Err(e) if e.kind() == io::ErrorKind::WouldBlock => break,
            Err(e) => panic!("{e}"),
        }
    }
    assert!(filled > 0);
    let baseline = f.s.catalog.budget().available_bytes();
    let out = wire::success(&f.s, &*c, 1, &"x".repeat(150_000), None).unwrap();
    let charged = out.bytes.len();
    publish(&mut c, out).unwrap();
    assert_eq!(baseline - f.s.catalog.budget().available_bytes(), charged);
    let mut queue = VecDeque::new();
    drop(c);
    let mut state = lock(&f.s.state);
    state.clients.push(Arc::clone(&f.client));
    let productive = progress_clients(&f.s, &mut state, false);
    assert!(
        !productive,
        "queued output cannot make a backpressured pass productive"
    );
    let state = wait_after_pass(&f.s, state, productive).expect("backpressure must wait");
    drop(state);
    let c = lock(&f.client.state);
    assert_eq!(c.output_bytes, charged);
    assert_eq!(c.output[0].written, 0);
    let Err(e) = wire::success(&f.s, &*c, 2, &"x".repeat(150_000), None) else {
        panic!("output budget must refuse second response")
    };
    assert_eq!(e.kind, ErrorKind::ResourceExhausted);
    assert!(e.message.contains("output byte"));
    drop(c);
    search(&f.s, &other, 1, "n0", &mut queue);
    execute(&f.s, &queue.pop_front().unwrap());
    assert_eq!(last(&other)["result"]["data"][0]["name"], "n0");
    assert_eq!(
        f.publisher.try_publish(
            &f.db,
            f.s.session,
            1,
            super::super::PublicationKind::Accepted
        ),
        super::super::PublishOutcome::Queued
    );
    let before = f.s.catalog.budget().available_bytes();
    let mut c = lock(&f.client.state);
    disconnect(&f.s, &f.client, &mut c);
    assert_eq!(c.output_bytes, 0);
    assert!(c.output.is_empty());
    assert!(f.s.catalog.budget().available_bytes() >= before + charged);
}

#[test]
fn fragmented_stream_header_and_payload_complete_one_real_query_and_eof_is_isolated() {
    let mut f = fixture(Limits::default(), 1);
    let lease = lock(&f.client.state).leases[0];
    let payload = serde_json::to_vec(&json!({"jsonrpc":"2.0","id":"1","method":"search_query","params":{"lease":lease.id,"key":lease.key,"text":"n0","limit":1,"cursor":null}})).unwrap();
    let header = FrameHeader {
        kind: FrameKind::Json,
        request_id: 1,
        payload_bytes: payload.len(),
    }
    .encode(&f.s.limits)
    .unwrap();
    let mut bytes = header.to_vec();
    bytes.extend_from_slice(&payload);
    let mut queue = VecDeque::new();
    let mut c = lock(&f.client.state);
    f.peer.write_all(&bytes[..7]).unwrap();
    assert!(progress(&f.s, &f.client, &mut c, &mut queue).unwrap());
    assert_eq!(c.input.have, 7);
    assert_eq!(c.input.read, 0);
    assert!(c.input.credit.is_none());
    assert!(queue.is_empty());
    assert!(!progress(&f.s, &f.client, &mut c, &mut queue).unwrap());
    let half = HEADER_BYTES + payload.len() / 2;
    f.peer.write_all(&bytes[7..half]).unwrap();
    assert!(progress(&f.s, &f.client, &mut c, &mut queue).unwrap());
    assert_eq!(c.input.have, HEADER_BYTES);
    assert_eq!(c.input.read, payload.len() / 2);
    assert!(c.input.credit.is_some());
    assert!(queue.is_empty());
    assert!(!progress(&f.s, &f.client, &mut c, &mut queue).unwrap());
    f.peer.write_all(&bytes[half..]).unwrap();
    assert!(progress(&f.s, &f.client, &mut c, &mut queue).unwrap());
    assert_eq!(queue.len(), 1);
    assert_eq!(c.input.have, 0);
    drop(c);
    execute(&f.s, &queue.pop_front().unwrap());
    let response = last(&f.client);
    assert_eq!(response["id"], "1");
    assert_eq!(response["result"]["data"][0]["name"], "n0");
    let mut c = lock(&f.client.state);
    f.peer.write_all(&header).unwrap();
    f.peer.write_all(&payload[..3]).unwrap();
    progress(&f.s, &f.client, &mut c, &mut queue).unwrap();
    assert_eq!(c.input.read, 3);
    f.peer.shutdown(Shutdown::Write).unwrap();
    let e = progress(&f.s, &f.client, &mut c, &mut queue).unwrap_err();
    assert_eq!(e.kind, ErrorKind::Parse);
    assert!(e.message.contains("truncated frame"));
    assert!(queue.is_empty());
}

#[test]
fn contended_input_credit_retries_same_header_and_connection_completes_query() {
    let mut f = fixture(Limits::default(), 1);
    let lease = lock(&f.client.state).leases[0];
    let payload = serde_json::to_vec(&json!({"jsonrpc":"2.0","id":"1","method":"search_query","params":{"lease":lease.id,"key":lease.key,"text":"n0","limit":1,"cursor":null}})).unwrap();
    let header = FrameHeader {
        kind: FrameKind::Json,
        request_id: 1,
        payload_bytes: payload.len(),
    }
    .encode(&f.s.limits)
    .unwrap();
    f.peer.write_all(&header).unwrap();
    f.peer.write_all(&payload).unwrap();
    let mut queue = VecDeque::new();
    let mut c = lock(&f.client.state);
    let mut interfering = None;
    assert!(
        progress_with_reserve(&f.s, &f.client, &mut c, &mut queue, |budget, bytes| {
            budget.try_reserve_with(bytes, || interfering = Some(budget.reserve(1).unwrap()))
        })
        .unwrap()
    );
    assert!(interfering.is_some());
    assert_eq!(c.input.have, HEADER_BYTES);
    assert!(c.input.boundary.is_some());
    assert!(c.input.credit.is_none());
    assert_eq!(c.input.payload.capacity(), 0);
    assert!(!c.closed);
    drop(interfering);
    assert!(progress(&f.s, &f.client, &mut c, &mut queue).unwrap());
    assert_eq!(queue.len(), 1);
    drop(c);
    execute(&f.s, &queue.pop_front().unwrap());
    let response = last(&f.client);
    assert_eq!(response["id"], "1");
    assert_eq!(response["result"]["data"][0]["name"], "n0");
    let next = serde_json::to_vec(&json!({"jsonrpc":"2.0","id":"2","method":"search_query","params":{"lease":lease.id,"key":lease.key,"text":"n0","limit":1,"cursor":null}})).unwrap();
    let header = FrameHeader {
        kind: FrameKind::Json,
        request_id: 2,
        payload_bytes: next.len(),
    }
    .encode(&f.s.limits)
    .unwrap();
    f.peer.write_all(&header).unwrap();
    f.peer.write_all(&next).unwrap();
    let mut c = lock(&f.client.state);
    assert!(progress(&f.s, &f.client, &mut c, &mut queue).unwrap());
    assert!(!c.closed);
    drop(c);
    execute(&f.s, &queue.pop_front().unwrap());
    let response = last(&f.client);
    assert_eq!(response["id"], "2");
    assert_eq!(response["result"]["data"][0]["name"], "n0");
}

#[test]
fn insufficient_input_credit_remains_explicit_and_allocates_no_payload() {
    let mut f = fixture(Limits::default(), 1);
    let payload = b"{}";
    let header = FrameHeader {
        kind: FrameKind::Json,
        request_id: 1,
        payload_bytes: payload.len(),
    }
    .encode(&f.s.limits)
    .unwrap();
    f.peer.write_all(&header).unwrap();
    f.peer.write_all(payload).unwrap();
    let budget = f.s.catalog.budget();
    let held = budget.reserve(budget.available_bytes()).unwrap();
    let mut c = lock(&f.client.state);
    let mut queue = VecDeque::new();
    let error = progress(&f.s, &f.client, &mut c, &mut queue).unwrap_err();
    assert_eq!(
        (error.kind, error.message.as_str()),
        (ErrorKind::ResourceExhausted, "view byte budget exhausted")
    );
    assert!(c.input.credit.is_none());
    assert_eq!(c.input.payload.capacity(), 0);
    assert!(queue.is_empty());
    drop(held);
}

#[test]
fn positive_partial_write_retains_credit_until_the_final_byte_and_resumes_exactly() {
    let mut f = fixture(
        Limits {
            json_bytes: 8_388_608,
            ..Limits::default()
        },
        1,
    );
    f.peer.set_nonblocking(true).unwrap();
    let mut c = lock(&f.client.state);
    let padding = [0; 4096];
    let mut filled = 0usize;
    loop {
        match (&f.client.socket).write(&padding) {
            Ok(n) => filled = filled.checked_add(n).unwrap(),
            Err(e) if e.kind() == io::ErrorKind::WouldBlock => break,
            Err(e) => panic!("{e}"),
        }
    }
    // The encoded response exceeds this socket's observed capacity. Even if a
    // short final filler write leaves room, another 8 KiB exceeds that remainder.
    let body = filled.checked_add(8192).unwrap();
    assert!(body + 256 < usize::try_from(f.s.limits.json_bytes).unwrap());
    let baseline = f.s.catalog.budget().available_bytes();
    let out = wire::success(&f.s, &*c, 1, &"x".repeat(body), None).unwrap();
    let expected = out.bytes.clone();
    let charged = out.bytes.len();
    publish(&mut c, out).unwrap();
    let mut queue = VecDeque::new();
    assert!(!progress(&f.s, &f.client, &mut c, &mut queue).unwrap());
    let mut read = [0; 4096];
    let mut discarded = 0usize;
    while c.output[0].written == 0 {
        let n = f.peer.read(&mut read).unwrap();
        assert!(n > 0);
        discarded += n;
        assert!(discarded <= filled);
        let before = c.output[0].written;
        let advanced = progress(&f.s, &f.client, &mut c, &mut queue).unwrap();
        assert_eq!(advanced, c.output[0].written > before);
    }
    assert!(c.output[0].written > 0);
    assert!(c.output[0].written < charged);
    assert_eq!(c.output_bytes, charged);
    assert_eq!(baseline - f.s.catalog.budget().available_bytes(), charged);
    let mut remaining_filler = filled - discarded;
    let mut received = Vec::new();
    for _ in 0..=filled + charged {
        match f.peer.read(&mut read) {
            Ok(n) => {
                assert!(n > 0);
                let skip = remaining_filler.min(n);
                remaining_filler -= skip;
                received.extend_from_slice(&read[skip..n]);
            }
            Err(e) if e.kind() == io::ErrorKind::WouldBlock => {}
            Err(e) => panic!("{e}"),
        }
        let before = c.output[0].written;
        let advanced = progress(&f.s, &f.client, &mut c, &mut queue).unwrap();
        assert_eq!(
            advanced,
            c.output.front().is_none_or(|out| out.written > before)
        );
        if c.output.is_empty() {
            break;
        }
    }
    assert!(c.output.is_empty());
    assert_eq!(c.output_bytes, 0);
    assert_eq!(f.s.catalog.budget().available_bytes(), baseline);
    loop {
        match f.peer.read(&mut read) {
            Ok(n) => {
                assert!(n > 0);
                let skip = remaining_filler.min(n);
                remaining_filler -= skip;
                received.extend_from_slice(&read[skip..n]);
            }
            Err(e) if e.kind() == io::ErrorKind::WouldBlock => break,
            Err(e) => panic!("{e}"),
        }
    }
    assert_eq!(remaining_filler, 0);
    assert_eq!(received, expected);
}

#[test]
fn productive_scheduler_handoff_releases_the_shared_lock() {
    let f = fixture(Limits::default(), 0);
    let state = lock(&f.s.state);
    let next = wait_after_pass(&f.s, state, true);
    assert!(
        next.is_none(),
        "productive pass must continue without a wait"
    );
    assert!(
        f.s.state.try_lock().is_ok(),
        "immediate pass must release shared state"
    );
}

#[test]
fn idle_scheduler_handoff_keeps_the_condition_variable_wait_path() {
    let mut f = fixture(Limits::default(), 0);
    let idle_poll = Duration::from_millis(f.s.limits.query_soft_deadline_ms);
    Arc::get_mut(&mut f.s).unwrap().config.poll_interval = idle_poll;
    let shared = Arc::clone(&f.s);
    let acquired = Arc::new(AtomicBool::new(false));
    let worker_acquired = Arc::clone(&acquired);
    let (entered, ready) = std::sync::mpsc::sync_channel(0);
    let state = lock(&f.s.state);
    let worker = thread::Builder::new()
        .spawn(move || {
            entered.send(()).unwrap();
            let state = lock(&shared.state);
            worker_acquired.store(true, Ordering::Release);
            drop(state);
            external_changed(&shared);
        })
        .unwrap();
    ready.recv_timeout(Duration::from_secs(60)).unwrap();
    let mut next = Some(state);
    // Permit spurious wakes. A missing wait retains the lock through this finite
    // step bound, then releases it before joining and reporting the failure.
    for _ in 0..1024 {
        next = wait_after_pass(&f.s, next.take().unwrap(), false);
        if next.is_none() || acquired.load(Ordering::Acquire) {
            break;
        }
    }
    let waited = next.is_some();
    let acquired_during_wait = acquired.load(Ordering::Acquire);
    let returned_guard = matches!(f.s.state.try_lock(), Err(TryLockError::WouldBlock));
    drop(next);
    worker.join().unwrap();
    assert!(waited, "idle pass must use the wait path");
    assert!(returned_guard, "idle wait must return the reacquired guard");
    assert!(
        acquired_during_wait,
        "idle wait must let another owner acquire shared state"
    );
}

#[test]
fn productive_client_quantum_writes_one_frame_before_the_other_client() {
    let mut f = fixture(Limits::default(), 0);
    let (other, mut peer) = client(&f.s, 2);
    for client in [&f.client, &other] {
        let mut c = lock(&client.state);
        result(&f.s, &mut c, 1, &"first").unwrap();
        result(&f.s, &mut c, 2, &"second").unwrap();
    }
    let mut state = lock(&f.s.state);
    state
        .clients
        .extend([Arc::clone(&f.client), Arc::clone(&other)]);
    assert!(progress_clients(&f.s, &mut state, false));
    for client in [&f.client, &other] {
        let c = lock(&client.state);
        assert_eq!(c.output.len(), 1, "one output write per client quantum");
        assert_eq!(c.output[0].id, 2);
        assert_eq!(c.output[0].written, 0);
    }
    for stream in [&mut f.peer, &mut peer] {
        let reply = stream_reply(stream).unwrap();
        assert_eq!(reply["id"], "1");
        assert_eq!(reply["result"], "first");
    }
    let mut filled = 0;
    {
        for padding in [&[0u8; 4096][..], &[0u8; 1][..]] {
            loop {
                match (&other.socket).write(padding) {
                    Ok(n) => filled += n,
                    Err(e) if e.kind() == io::ErrorKind::WouldBlock => break,
                    Err(e) => panic!("{e}"),
                }
            }
        }
    }
    assert!(filled > 0);
    assert!(progress_clients(&f.s, &mut state, false));
    assert!(lock(&f.client.state).output.is_empty());
    assert_eq!(lock(&other.state).output.len(), 1);
    assert_eq!(lock(&other.state).output[0].written, 0);
    assert!(!progress_clients(&f.s, &mut state, false));
    let mut drain = vec![0; filled];
    peer.read_exact(&mut drain).unwrap();
    assert!(drain.iter().all(|byte| *byte == 0));
    assert!(progress_clients(&f.s, &mut state, false));
    assert!(lock(&other.state).output.is_empty());
    assert_eq!(stream_reply(&mut peer).unwrap()["result"], "second");
    assert_eq!(stream_reply(&mut f.peer).unwrap()["result"], "second");
}

#[test]
fn readiness_reports_real_out_after_a_blocked_socket_is_drained() {
    use rustix::event::PollFlags;
    let mut f = fixture(
        Limits {
            json_bytes: 8_388_608,
            ..Limits::default()
        },
        0,
    );
    let mut filled = 0;
    for bytes in [&[0u8; 4096][..], &[0u8; 1][..]] {
        loop {
            match (&f.client.socket).write(bytes) {
                Ok(n) => {
                    assert!(n > 0);
                    filled += n;
                }
                Err(e) if e.kind() == io::ErrorKind::WouldBlock => break,
                Err(e) => panic!("{e}"),
            }
        }
    }
    let expected = {
        let mut c = lock(&f.client.state);
        let out = wire::success(&f.s, &*c, 1, &"x".repeat(filled + 8192), None).unwrap();
        let bytes = out.bytes.clone();
        publish(&mut c, out).unwrap();
        bytes
    };
    let mut state = lock(&f.s.state);
    state.clients.push(Arc::clone(&f.client));
    assert!(!progress_clients(&f.s, &mut state, false));
    assert_eq!(lock(&f.client.state).output[0].written, 0);
    f.s.wake.notify().unwrap();
    let entries = readiness::snapshot(&f.s, &state).unwrap();
    assert_eq!(entries.len(), 1);
    assert_eq!(
        entries.capacity(),
        usize::try_from(f.s.limits.connections).unwrap()
    );
    assert!(readiness::scratch_bytes(entries.capacity()).unwrap() > 0);
    drop(state);
    let mut drain = vec![0; filled];
    f.peer.read_exact(&mut drain).unwrap();
    let events = readiness::wait(&f.s, &entries).unwrap();
    assert!(
        events.contains(PollFlags::OUT),
        "kernel must report newly writable output: {events:?}"
    );
    drop(entries);
    let mut state = lock(&f.s.state);
    assert!(progress_clients(&f.s, &mut state, false));
    drop(state);
    let mut received = [0; 8192];
    let count = f.peer.read(&mut received).unwrap();
    assert!(count > 0);
    assert_eq!(&received[..count], &expected[..count]);
}

#[test]
fn readiness_interests_omit_empty_output_and_contended_clients_then_retry() {
    use rustix::event::PollFlags;
    let mut f = fixture(Limits::default(), 0);
    let (other, mut peer) = client(&f.s, 2);
    let mut state = lock(&f.s.state);
    state
        .clients
        .extend([Arc::clone(&f.client), Arc::clone(&other)]);
    let held = lock(&f.client.state);
    f.peer.write_all(&[1]).unwrap();
    let entries = readiness::snapshot(&f.s, &state).unwrap();
    assert_eq!(entries.len(), 1);
    assert!(Arc::ptr_eq(&entries[0].client, &other));
    assert_eq!(entries[0].interests, PollFlags::IN);
    drop(held);
    drop(state);
    assert!(
        readiness::wait(&f.s, &entries).unwrap().is_empty(),
        "omitted client uses bounded timeout"
    );
    peer.write_all(&[2]).unwrap();
    let events = readiness::wait_with(&f.s, &entries, |fds, timeout| {
        assert!(f.s.state.try_lock().is_ok());
        assert!(other.state.try_lock().is_ok());
        rustix::event::poll(fds, Some(timeout))
    })
    .unwrap();
    assert_eq!(events, PollFlags::IN);
    drop(entries);
    let mut state = lock(&f.s.state);
    let entries = readiness::snapshot(&f.s, &state).unwrap();
    assert_eq!(entries.len(), 2);
    drop(entries);
    assert!(progress_clients(&f.s, &mut state, false));
    assert_eq!(lock(&f.client.state).input.have, 1);
    assert_eq!(lock(&other.state).input.have, 1);
}

#[test]
fn readiness_attachment_and_shutdown_are_visible_on_both_sides_of_the_cut() {
    use rustix::event::PollFlags;
    let f = fixture(Limits::default(), 0);
    f.s.catalog.allocate_client().unwrap();
    let server = ReadOnlyServer {
        shared: Arc::clone(&f.s),
        threads: Mutex::new(vec![]),
    };
    let (socket, _peer) = UnixStream::pair().unwrap();
    server.attach(socket).unwrap();
    let state = lock(&f.s.state);
    let entries = readiness::snapshot(&f.s, &state).unwrap();
    assert_eq!(entries.len(), 1, "attachment before cut is in the snapshot");
    drop(state);
    let (socket, _second_peer) = UnixStream::pair().unwrap();
    server.attach(socket).unwrap();
    assert!(
        readiness::wait(&f.s, &entries)
            .unwrap()
            .contains(PollFlags::IN),
        "attachment after cut leaves a wake"
    );
    drop(entries);
    let state = lock(&f.s.state);
    let entries = readiness::snapshot(&f.s, &state).unwrap();
    assert_eq!(entries.len(), 2);
    drop(state);
    let events = readiness::wait_with(&f.s, &entries, |fds, timeout| {
        request_shutdown(&f.s);
        rustix::event::poll(fds, Some(timeout))
    })
    .unwrap();
    assert!(
        events.contains(PollFlags::IN),
        "shutdown during poll wakes its descriptor"
    );
    drop(entries);
    let mut state = lock(&f.s.state);
    let entries = readiness::snapshot(&f.s, &state).unwrap();
    let called = std::cell::Cell::new(false);
    assert!(
        readiness::wait_with(&f.s, &entries, |_, _| {
            called.set(true);
            Ok(0)
        })
        .unwrap()
        .is_empty()
    );
    assert!(
        !called.get(),
        "consumed shutdown is handled without polling"
    );
    drop(entries);
    assert!(!progress_clients(&f.s, &mut state, true));
    assert!(state.clients.is_empty());
}

#[test]
fn readiness_publication_after_snapshot_cut_cannot_be_drained_away() {
    use rustix::event::PollFlags;
    let f = fixture(Limits::default(), 1);
    let mut queue = VecDeque::new();
    search(&f.s, &f.client, 1, "n0", &mut queue);
    let task = queue.pop_front().unwrap();
    let mut state = lock(&f.s.state);
    state.clients.push(Arc::clone(&f.client));
    let entries = readiness::snapshot_with(&f.s, &state, || {
        complete(&f.s, &task, |c| wire::success(&f.s, c, 1, &"done", None)).unwrap();
    })
    .unwrap();
    assert_eq!(entries[0].interests, PollFlags::IN);
    drop(state);
    assert_eq!(readiness::wait(&f.s, &entries).unwrap(), PollFlags::IN);
    drop(entries);
    let state = lock(&f.s.state);
    let entries = readiness::snapshot(&f.s, &state).unwrap();
    assert!(entries[0].interests.contains(PollFlags::OUT));
    drop(state);
    assert!(
        readiness::wait(&f.s, &entries)
            .unwrap()
            .contains(PollFlags::OUT)
    );
}

#[test]
fn readiness_async_cancel_validation_and_terminal_close_notify_after_the_cut() {
    use rustix::event::PollFlags;
    for cancelled in [true, false] {
        let f = fixture(Limits::default(), 1);
        let mut queue = VecDeque::new();
        search(&f.s, &f.client, 1, "n0", &mut queue);
        let task = queue.pop_front().unwrap();
        let mut state = lock(&f.s.state);
        state.clients.push(Arc::clone(&f.client));
        let entries = readiness::snapshot(&f.s, &state).unwrap();
        drop(state);
        if cancelled {
            lock(&f.client.state).active[0].job.cancel();
        } else {
            lock(&f.client.state).leases.clear();
        }
        assert!(prepare_query(&f.s, &task).is_none());
        assert_eq!(readiness::wait(&f.s, &entries).unwrap(), PollFlags::IN);
        assert_error(
            &last(&f.client),
            if cancelled {
                "cancelled"
            } else {
                "lease_expired"
            },
            if cancelled {
                "view query cancelled"
            } else {
                "connection lease expired"
            },
        );
    }
    let f = fixture(Limits::default(), 1);
    let mut queue = VecDeque::new();
    search(&f.s, &f.client, 1, "n0", &mut queue);
    let task = queue.pop_front().unwrap();
    let job = lock(&f.client.state).active[0].job.clone();
    let mut state = lock(&f.s.state);
    state.clients.push(Arc::clone(&f.client));
    let entries = readiness::snapshot(&f.s, &state).unwrap();
    drop(state);
    lock(&f.client.state)
        .output_budget
        .closed
        .store(true, Ordering::Release);
    run_query(&f.s, &task, &job);
    assert!(lock(&f.client.state).closed);
    assert_eq!(readiness::wait(&f.s, &entries).unwrap(), PollFlags::IN);
    drop(entries);
    assert!(!progress_clients(&f.s, &mut lock(&f.s.state), false));
    assert!(job.is_cancelled());
    assert!(!f.s.readiness_failed.load(Ordering::Acquire));
}

#[test]
fn readiness_interruptions_and_error_flags_have_bounded_explicit_results() {
    use rustix::event::{PollFd, PollFlags};
    for kind in [io::ErrorKind::Interrupted, io::ErrorKind::WouldBlock] {
        let calls = std::cell::Cell::new(0);
        assert_eq!(
            readiness::write_once(|| {
                calls.set(calls.get() + 1);
                Err(io::Error::from(kind))
            }),
            Ok(())
        );
        assert_eq!(calls.get(), 1);
        assert_eq!(readiness::read_once(|| Err(io::Error::from(kind))), Ok(()));
    }
    for result in [Ok(0), Err(io::Error::from(io::ErrorKind::BrokenPipe))] {
        assert_eq!(readiness::write_once(|| result), Err(()));
    }
    assert_eq!(readiness::read_once(|| Ok(0)), Err(()));
    assert_eq!(
        readiness::read_once(|| Err(io::Error::from(io::ErrorKind::BrokenPipe))),
        Err(())
    );
    let f = fixture(Limits::default(), 0);
    let state = lock(&f.s.state);
    let entries = readiness::snapshot(&f.s, &state).unwrap();
    drop(state);
    let calls = std::cell::Cell::new(0);
    assert!(
        readiness::wait_with(&f.s, &entries, |_, _| {
            calls.set(calls.get() + 1);
            Err(rustix::io::Errno::INTR)
        })
        .unwrap()
        .is_empty()
    );
    assert_eq!(calls.get(), 1, "poll interruption returns to a full scan");
    assert!(readiness::wait_with(&f.s, &entries, |_, _| Err(rustix::io::Errno::IO)).is_err());
    let descriptors = [PollFd::new(&f.s.wake.reader, PollFlags::IN)];
    assert!(readiness::polled(&descriptors, Err(rustix::io::Errno::IO)).is_err());
    assert!(readiness::bad_events(PollFlags::NVAL, false));
    assert!(readiness::bad_events(PollFlags::HUP, true));
    assert!(readiness::bad_events(PollFlags::ERR, true));
    assert!(!readiness::bad_events(
        PollFlags::HUP | PollFlags::ERR,
        false
    ));
}

#[test]
fn readiness_worker_notifications_do_not_self_wake_and_shutdown_writes_once() {
    let f = fixture(Limits::default(), 0);
    for _ in 0..3 {
        notify_workers(&f.s);
    }
    let mut byte = [0];
    assert_eq!(
        (&f.s.wake.reader).read(&mut byte).unwrap_err().kind(),
        io::ErrorKind::WouldBlock
    );
    {
        let mut c = lock(&f.client.state);
        result(&f.s, &mut c, 1, &"synchronous").unwrap();
    }
    assert_eq!(
        (&f.s.wake.reader).read(&mut byte).unwrap_err().kind(),
        io::ErrorKind::WouldBlock
    );
    request_shutdown(&f.s);
    assert_eq!((&f.s.wake.reader).read(&mut byte).unwrap(), 1);
    request_shutdown(&f.s);
    assert_eq!(
        (&f.s.wake.reader).read(&mut byte).unwrap_err().kind(),
        io::ErrorKind::WouldBlock
    );
}

#[test]
fn readiness_partial_startup_cleanup_wakes_a_started_poll_before_join() {
    use rustix::event::PollFlags;
    let mut f = fixture(Limits::default(), 0);
    let interval = Duration::from_millis(f.s.limits.query_soft_deadline_ms);
    Arc::get_mut(&mut f.s).unwrap().config.poll_interval = interval;
    let shared = Arc::clone(&f.s);
    let observed = Arc::new(AtomicBool::new(false));
    let worker_observed = Arc::clone(&observed);
    let (entered, ready) = std::sync::mpsc::sync_channel(0);
    let handle = thread::Builder::new()
        .spawn(move || {
            let state = lock(&shared.state);
            let entries = readiness::snapshot(&shared, &state).unwrap();
            drop(state);
            let events = readiness::wait_with(&shared, &entries, |fds, timeout| {
                entered.send(()).unwrap();
                rustix::event::poll(fds, Some(timeout))
            })
            .unwrap();
            worker_observed.store(events.contains(PollFlags::IN), Ordering::Release);
        })
        .unwrap();
    ready.recv_timeout(Duration::from_secs(60)).unwrap();
    stop_started_threads(&f.s, vec![handle]);
    assert!(observed.load(Ordering::Acquire));
    assert!(f.s.closed.load(Ordering::Acquire));
}

#[test]
fn readiness_fatal_wake_cleanup_and_join_priorities_are_explicit() {
    let f = fixture(Limits::default(), 1);
    let mut queue = VecDeque::new();
    search(&f.s, &f.client, 1, "n0", &mut queue);
    let job = lock(&f.client.state).active[0].job.clone();
    lock(&f.s.state).clients.push(Arc::clone(&f.client));
    f.s.wake.writer.shutdown(Shutdown::Write).unwrap();
    let shared = Arc::clone(&f.s);
    let handle = thread::Builder::new()
        .spawn(move || scheduler(&shared))
        .unwrap();
    handle.join().unwrap();
    assert!(f.s.readiness_failed.load(Ordering::Acquire));
    assert!(f.s.closed.load(Ordering::Acquire));
    assert!(lock(&f.s.state).clients.is_empty());
    assert!(job.is_cancelled());
    let server = ReadOnlyServer {
        shared: Arc::clone(&f.s),
        threads: Mutex::new(vec![]),
    };
    let failure = server.join().unwrap_err();
    assert_eq!(failure.kind, ErrorKind::Unavailable);
    assert_eq!(failure.message, "view readiness failed");
    let panic = thread::Builder::new()
        .spawn(|| panic!("controlled server thread failure"))
        .unwrap();
    lock(&server.threads).push(panic);
    let failure = server.join().unwrap_err();
    assert_eq!(failure.kind, ErrorKind::Internal);
    assert_eq!(failure.message, "view server thread failed");
    let f = fixture(Limits::default(), 0);
    f.s.wake.writer.shutdown(Shutdown::Write).unwrap();
    external_changed(&f.s);
    assert!(f.s.readiness_failed.load(Ordering::Acquire));
    assert!(f.s.closed.load(Ordering::Acquire));
}

#[test]
fn readiness_scratch_and_final_snapshot_owner_are_fully_charged() {
    use rustix::event::PollFd;
    for connections in [1, 2, 8] {
        let f = fixture(
            Limits {
                connections,
                ..Limits::default()
            },
            0,
        );
        lock(&f.s.state).clients.push(Arc::clone(&f.client));
        drop(lock(&f.client.state));
        let ((capacity, descriptor_count), measured) = sc_alloc_probe::measure_peak(|| {
            let entries = {
                let state = lock(&f.s.state);
                readiness::snapshot(&f.s, &state).unwrap()
            };
            let mut descriptor_count = 0;
            readiness::wait_with(&f.s, &entries, |fds, _| {
                descriptor_count = fds.len();
                Ok(0)
            })
            .unwrap();
            (entries.capacity(), descriptor_count)
        });
        assert!(measured.valid, "{measured:?}");
        assert_eq!(measured.live_bytes, 0);
        assert_eq!(capacity, usize::try_from(connections).unwrap());
        assert_eq!(descriptor_count, 2);
        assert_eq!(
            measured.peak_bytes,
            readiness::scratch_bytes(capacity).unwrap()
        );
        println!(
            "connections={connections} entry={} pollfd={} bytes={} peak={} live={}",
            std::mem::size_of::<readiness::SnapshotEntry>(),
            std::mem::size_of::<PollFd<'static>>(),
            readiness::scratch_bytes(capacity).unwrap(),
            measured.peak_bytes,
            measured.live_bytes
        );
    }
    let f = fixture(Limits::default(), 0);
    let baseline = f.s.catalog.budget().available_bytes();
    let (client, _peer) = client(&f.s, 2);
    let retained = f.s.catalog.budget().available_bytes();
    let worker_owner = Arc::clone(&client);
    let mut state = lock(&f.s.state);
    state.clients.push(Arc::clone(&client));
    let entries = readiness::snapshot(&f.s, &state).unwrap();
    lock(&client.state).closed = true;
    assert!(!progress_clients(&f.s, &mut state, false));
    drop(state);
    drop(client);
    assert_eq!(f.s.catalog.budget().available_bytes(), retained);
    drop(entries);
    assert_eq!(f.s.catalog.budget().available_bytes(), retained);
    drop(worker_owner);
    assert_eq!(f.s.catalog.budget().available_bytes(), baseline);
}

#[test]
fn readiness_capacity_failure_uses_nonpolling_cleanup_and_static_join_error() {
    let mut f = fixture(Limits::default(), 0);
    Arc::get_mut(&mut f.s).unwrap().limits.connections = u64::MAX;
    let state = lock(&f.s.state);
    let returned = wait_after_pass(&f.s, state, false).unwrap();
    drop(returned);
    assert!(f.s.readiness_failed.load(Ordering::Acquire));
    assert!(f.s.closed.load(Ordering::Acquire));
    let server = ReadOnlyServer {
        shared: Arc::clone(&f.s),
        threads: Mutex::new(vec![]),
    };
    let failure = server.join().unwrap_err();
    assert_eq!(failure.kind, ErrorKind::Unavailable);
    assert_eq!(failure.message, "view readiness failed");
    let layout = readiness::scratch_bytes(usize::MAX).unwrap_err();
    assert_eq!(layout.kind, ErrorKind::ResourceExhausted);
    assert_eq!(layout.message, "view wait descriptor count overflow");
}

#[test]
fn readiness_saturated_wake_keeps_durable_output_and_backlog_finishes() {
    use rustix::event::PollFlags;
    let f = fixture(Limits::default(), 0);
    let mut written = 0usize;
    for bytes in [&[1u8; 8192][..], &[1u8; 1][..]] {
        loop {
            match (&f.s.wake.writer).write(bytes) {
                Ok(n) => {
                    assert!(n > 0);
                    written += n;
                }
                Err(e) if e.kind() == io::ErrorKind::WouldBlock => break,
                Err(e) => panic!("{e}"),
            }
        }
    }
    assert!(written > 0);
    {
        let mut c = lock(&f.client.state);
        result(&f.s, &mut c, 1, &"saturated").unwrap();
    }
    external_changed(&f.s);
    assert!(!f.s.readiness_failed.load(Ordering::Acquire));
    let mut state = lock(&f.s.state);
    state.clients.push(Arc::clone(&f.client));
    let entries = readiness::snapshot(&f.s, &state).unwrap();
    assert!(entries[0].interests.contains(PollFlags::OUT));
    drop(entries);
    lock(&f.client.state).closed = true;
    assert!(!progress_clients(&f.s, &mut state, false));
    for _ in 0..=written.div_ceil(8192) {
        drop(readiness::snapshot(&f.s, &state).unwrap());
    }
    let entries = readiness::snapshot(&f.s, &state).unwrap();
    drop(state);
    assert!(
        readiness::wait(&f.s, &entries).unwrap().is_empty(),
        "consumed external wake backlog must not spin"
    );
}

#[test]
fn readiness_startup_admits_each_scratch_cell_and_refuses_before_backing() {
    use rustix::event::PollFd;
    let mut charges = [0; 2];
    for (position, connections) in [1, 2].into_iter().enumerate() {
        let limits = Limits {
            connections,
            ..Limits::default()
        };
        let (catalog, _publisher) = ViewCatalog::new(
            &limits,
            super::super::ViewConfig {
                handoff_slots: 2,
                anchors: 4,
                poll_interval: Duration::from_millis(1),
            },
            Arc::new(super::super::SystemClock::default()),
        )
        .unwrap();
        let catalog = Arc::new(catalog);
        let before = catalog.budget().available_bytes();
        let config = ServerConfig {
            poll_interval: Duration::from_millis(1),
            cancel_requests: 1,
        };
        let server = ReadOnlyServer::new(
            Arc::clone(&catalog),
            SessionId([9; 16]),
            limits.clone(),
            config,
        )
        .unwrap();
        charges[position] = before - catalog.budget().available_bytes();
        server.join().unwrap();
        drop(server);
        assert_eq!(catalog.budget().available_bytes(), before);
        let held = catalog
            .budget()
            .reserve(before - (charges[position] - 1))
            .unwrap();
        let ((kind, message_matches), measured) = sc_alloc_probe::measure_peak(|| {
            let failure = match ReadOnlyServer::new(
                Arc::clone(&catalog),
                SessionId([9; 16]),
                limits.clone(),
                config,
            ) {
                Err(failure) => failure,
                Ok(server) => {
                    server.join().unwrap();
                    panic!("unadmitted server started");
                }
            };
            (
                failure.kind,
                failure.message == "view byte budget exhausted",
            )
        });
        assert_eq!(kind, ErrorKind::ResourceExhausted);
        assert!(message_matches);
        assert!(measured.valid, "{measured:?}");
        assert_eq!(measured.live_bytes, 0);
        assert_eq!(
            measured.peak_bytes,
            "view byte budget exhausted".len(),
            "only the fixed error message allocates before admission"
        );
        drop(held);
    }
    let lease_bytes = sc_db::accounting::fresh_vec_layout::<Lease>(1)
        .unwrap()
        .size();
    assert_eq!(
        charges[1] - charges[0],
        std::mem::size_of::<Arc<Client>>()
            + lease_bytes
            + std::mem::size_of::<readiness::SnapshotEntry>()
            + std::mem::size_of::<PollFd<'static>>()
    );
}

#[test]
fn tile_encoder_peak_fits_reserved_scratch_at_growth_boundaries() {
    use sc_view::{
        request::LayerKind,
        tile::{RecordValue, Tile, TileRecord, encode_tile_checked},
    };
    // One beyond a power of two exercises simultaneous old/new vector backing.
    let count = 4097usize;
    let pool = vec![0; 2 * count];
    let key = ViewKey {
        session: SessionId([0; 16]),
        design: 1,
        generation: 0,
        epoch: 0,
        revision: 0,
    };
    let tile = Tile {
        key,
        tile_id: 1,
        lod: 3,
        records: vec![
            TileRecord {
                layer: LayerKind::Labels,
                object: None,
                coordinates: [0, 0, 1, 1],
                value: RecordValue::Label(0)
            };
            count
        ],
        label_pool: pool,
    };
    let encoded = 64 + 32 * count + tile.label_pool.len();
    let reservation = wire::tile_scratch(count, tile.label_pool.len(), encoded).unwrap();
    let ((), measurement) = sc_alloc_probe::measure_peak(|| {
        let bytes = encode_tile_checked(&tile, &Limits::default(), || Ok(())).unwrap();
        assert_eq!(bytes.len(), encoded);
        drop(bytes);
    });
    assert!(measurement.valid, "{measurement:?}");
    assert_eq!(measurement.live_bytes, 0);
    assert!(
        measurement.peak_bytes <= reservation,
        "peak {} exceeds scratch {reservation}",
        measurement.peak_bytes
    );
    println!(
        "records={count} labels={count} encoded={encoded} record_layout={} peak={} scratch={reservation}",
        std::mem::size_of::<TileRecord>(),
        measurement.peak_bytes
    );
}

struct Scheduler {
    shared: Arc<Shared>,
    thread: Option<std::thread::JoinHandle<()>>,
}
impl Drop for Scheduler {
    fn drop(&mut self) {
        self.shared.closed.store(true, Ordering::Release);
        self.shared.changed.notify_all();
        if let Some(thread) = self.thread.take() {
            thread.join().unwrap();
        }
    }
}
fn serving(f: &Fixture) -> Scheduler {
    lock(&f.s.state).clients.push(Arc::clone(&f.client));
    f.peer
        .set_read_timeout(Some(Duration::from_secs(60)))
        .unwrap();
    let s = Arc::clone(&f.s);
    let thread = std::thread::Builder::new()
        .name("test-view-stream".into())
        .spawn(move || scheduler(&s))
        .unwrap();
    Scheduler {
        shared: Arc::clone(&f.s),
        thread: Some(thread),
    }
}
fn stream_send(stream: &mut UnixStream, id: u64, method: &str, params: &Value) {
    let payload = serde_json::to_vec(
        &json!({"jsonrpc":"2.0","id":id.to_string(),"method":method,"params":params}),
    )
    .unwrap();
    let header = FrameHeader {
        kind: FrameKind::Json,
        request_id: id,
        payload_bytes: payload.len(),
    }
    .encode(&Limits::default())
    .unwrap();
    stream.write_all(&header).unwrap();
    stream.write_all(&payload).unwrap();
}
fn stream_reply(stream: &mut UnixStream) -> io::Result<Value> {
    let mut header = [0; HEADER_BYTES];
    stream.read_exact(&mut header)?;
    let decoded = FrameHeader::decode(&header, &Limits::default()).map_err(io::Error::other)?;
    let mut payload = vec![0; decoded.payload_bytes];
    stream.read_exact(&mut payload)?;
    serde_json::from_slice(&payload).map_err(io::Error::other)
}
fn stream_query(f: &mut Fixture, id: u64) {
    let lease = lock(&f.client.state).leases[0];
    stream_send(
        &mut f.peer,
        id,
        "search_query",
        &json!({"lease":lease.id,"key":lease.key,"text":"n0","limit":1,"cursor":null}),
    );
}
fn take_stream_task(s: &Shared) -> Task {
    let end = now() + Duration::from_secs(60);
    let mut state = lock(&s.state);
    loop {
        if let Some(task) = state.queue.pop_front() {
            return task;
        }
        let remaining = end.saturating_duration_since(now());
        assert!(!remaining.is_zero(), "stream query must be admitted");
        state = s.changed.wait_timeout(state, remaining).unwrap().0;
    }
}
#[test]
fn socket_cancel_is_admitted_when_all_ordinary_request_slots_are_occupied() {
    let mut f = fixture(
        Limits {
            requests_per_client: 1,
            ..Limits::default()
        },
        1,
    );
    let _scheduler = serving(&f);
    stream_query(&mut f, 1);
    let task = take_stream_task(&f.s);
    let job = lock(&f.client.state).active[0].job.clone();
    stream_send(&mut f.peer, 2, "cancel_query", &json!({"request":1}));
    let reply = stream_reply(&mut f.peer).unwrap();
    assert_eq!(reply["id"], "2");
    assert_eq!(
        reply["result"], true,
        "cancel must use bounded control admission at saturation"
    );
    assert!(job.is_cancelled());
    execute(&f.s, &task);
    let reply = stream_reply(&mut f.peer).unwrap();
    assert_eq!(reply["id"], "1");
    assert_error(&reply, "cancelled", "query cancelled");
}

struct Gated<'a, T> {
    data: &'a T,
    entered: &'a std::sync::mpsc::SyncSender<()>,
    release: &'a std::sync::mpsc::Receiver<()>,
    calls: &'a std::sync::atomic::AtomicUsize,
    gate_on: usize,
}
impl<T: serde::Serialize> serde::Serialize for Gated<'_, T> {
    fn serialize<S: serde::Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        if self.calls.fetch_add(1, Ordering::AcqRel) == self.gate_on {
            self.entered.send(()).map_err(serde::ser::Error::custom)?;
            self.release
                .recv_timeout(Duration::from_secs(60))
                .map_err(serde::ser::Error::custom)?;
        }
        self.data.serialize(serializer)
    }
}
#[test]
#[allow(
    clippy::disallowed_methods,
    reason = "joined foreign encoding thread is synchronized with real socket cancellation"
)]
fn socket_cancellation_enters_while_real_query_result_encoding_is_gated() {
    let mut f = fixture(Limits::default(), 1);
    let _scheduler = serving(&f);
    stream_query(&mut f, 1);
    let task = take_stream_task(&f.s);
    let job = prepare_query(&f.s, &task).unwrap();
    let Query::Search(query) = &task.query else {
        panic!("search")
    };
    let data = super::super::search::query(&f.s.catalog, query, &f.s.limits, &job).unwrap();
    let (entered_tx, entered_rx) = std::sync::mpsc::sync_channel(0);
    let (release_tx, release_rx) = std::sync::mpsc::sync_channel(0);
    let calls = std::sync::atomic::AtomicUsize::new(0);
    std::thread::scope(|scope| {
        let s = &f.s;
        let task = &task;
        let worker_job = &job;
        let calls = &calls;
        let data = &*data;
        let encoder = scope.spawn(move || {
            complete(s, task, |c| {
                wire::success(
                    s,
                    c,
                    1,
                    &Gated {
                        data,
                        entered: &entered_tx,
                        release: &release_rx,
                        calls,
                        gate_on: 1,
                    },
                    Some(worker_job),
                )
            })
        });
        entered_rx.recv_timeout(Duration::from_secs(60)).unwrap();
        {
            let c = lock(&f.client.state);
            let retained = c.output_budget.retained();
            assert!(
                retained > 0,
                "gated second pass must own its admitted output"
            );
            let normal = usize::try_from(f.s.limits.output_bytes_per_client).unwrap()
                - output::control_bytes(&f.s.limits, f.s.config.cancel_requests).unwrap();
            let Err(capacity_error) = c.output_budget.claim(&f.s, normal - retained + 1, false)
            else {
                panic!("encoding ownership must count against concurrent output")
            };
            assert_eq!(capacity_error.kind, ErrorKind::ResourceExhausted);
        }
        stream_send(&mut f.peer, 2, "cancel_query", &json!({"request":1}));
        let acknowledgement = stream_reply(&mut f.peer);
        release_tx.send(()).unwrap();
        encoder.join().unwrap().unwrap();
        let acknowledgement = acknowledgement
            .expect("cancel acknowledgement must arrive while encoding remains gated");
        assert_eq!(acknowledgement["id"], "2");
        assert_eq!(acknowledgement["result"], true);
        assert!(job.is_cancelled());
    });
    let reply = stream_reply(&mut f.peer).unwrap();
    assert_eq!(reply["id"], "1");
    assert_error(&reply, "cancelled", "query cancelled");
}
#[test]
#[allow(
    clippy::disallowed_methods,
    reason = "joined foreign encoder is gated across its explicit monotonic deadline"
)]
fn json_encoding_checks_clock_cooperatively_before_a_second_serialization_pass() {
    let mut f = fixture(Limits::default(), 1);
    let _scheduler = serving(&f);
    stream_query(&mut f, 1);
    let task = take_stream_task(&f.s);
    let job = prepare_query(&f.s, &task).unwrap();
    let deadline = lock(&f.client.state).active[0].deadline;
    let Query::Search(q) = &task.query else {
        panic!("search")
    };
    let data = super::super::search::query(&f.s.catalog, q, &f.s.limits, &job).unwrap();
    let (entered_tx, entered_rx) = std::sync::mpsc::sync_channel(0);
    let (release_tx, release_rx) = std::sync::mpsc::sync_channel(0);
    let calls = std::sync::atomic::AtomicUsize::new(0);
    std::thread::scope(|scope| {
        let s = &f.s;
        let task = &task;
        let worker_job = &job;
        let calls = &calls;
        let data = &*data;
        let encoder = scope.spawn(move || {
            complete(s, task, |c| {
                wire::success(
                    s,
                    c,
                    1,
                    &Gated {
                        data,
                        entered: &entered_tx,
                        release: &release_rx,
                        calls,
                        gate_on: 0,
                    },
                    Some(worker_job),
                )
            })
        });
        entered_rx.recv_timeout(Duration::from_secs(60)).unwrap();
        // Keep the timer scheduler out of this connection. Only the encoder's
        // direct clock check may cancel the job before this guard is released.
        let connection = lock(&f.client.state);
        assert!(!job.is_cancelled());
        while now() < deadline {
            std::thread::yield_now();
        }
        release_tx.send(()).unwrap();
        let bound = now() + Duration::from_secs(60);
        while !job.is_cancelled() && now() < bound {
            std::thread::yield_now();
        }
        let encoder_observed_deadline = job.is_cancelled();
        drop(connection);
        encoder.join().unwrap().unwrap();
        assert!(
            encoder_observed_deadline,
            "JSON encoder must observe its clock without the timer scheduler"
        );
    });
    let reply = stream_reply(&mut f.peer).unwrap();
    assert_eq!(reply["id"], "1");
    assert_error(&reply, "cancelled", "deadline");
    assert_eq!(
        calls.load(Ordering::Acquire),
        1,
        "clock check must stop counting before a second encoding pass"
    );
}

#[test]
fn prepaid_failure_outputs_cover_all_normal_entries_and_refund_with_last_output() {
    let f = fixture(Limits::default(), 1);
    let baseline = f.s.catalog.budget().available_bytes();
    let (client, _peer) = client(&f.s, 2);
    let after_client = f.s.catalog.budget().available_bytes();
    assert!(after_client < baseline);
    let mut c = lock(&client.state);
    let weak_budget = Arc::downgrade(&c.output_budget);
    let shared = f.s.catalog.budget();
    let held = shared.reserve(shared.available_bytes()).unwrap();
    let message = "\0".repeat(usize::try_from(f.s.limits.string_bytes).unwrap());
    let mut outputs = Vec::new();
    for id in 1..=f.s.limits.requests_per_client + 1 {
        let output =
            wire::failure(&f.s, &*c, id, error(ErrorKind::Cancelled, &message), None).unwrap();
        let payload: Value = serde_json::from_slice(&output.bytes[HEADER_BYTES..]).unwrap();
        assert_eq!(payload["error"]["data"]["kind"], "cancelled");
        assert_eq!(payload["error"]["message"].as_str().unwrap(), message);
        outputs.push(output);
    }
    let Err(error) = wire::failure(&f.s, &*c, 99, error(ErrorKind::Cancelled, "full"), None) else {
        panic!("normal output entries must be bounded")
    };
    assert_eq!(
        (error.kind, error.message.as_str()),
        (ErrorKind::ResourceExhausted, "output entry limit reached")
    );
    disconnect(&f.s, &client, &mut c);
    drop(c);
    drop(client);
    drop(held);
    assert!(
        weak_budget.upgrade().is_some(),
        "held outputs must retain prepaid credit"
    );
    assert!(shared.available_bytes() < baseline);
    drop(outputs);
    assert!(weak_budget.upgrade().is_none());
    assert_eq!(shared.available_bytes(), baseline);
}

#[test]
fn exhausted_search_delivers_prepaid_failure_without_closing_connection() {
    let f = fixture(Limits::default(), 1);
    let mut queue = VecDeque::new();
    search(&f.s, &f.client, 1, "n0", &mut queue);
    let shared = f.s.catalog.budget();
    let held = shared.reserve(shared.available_bytes()).unwrap();
    execute(&f.s, &queue.pop_front().unwrap());
    let response = last(&f.client);
    assert_eq!(response["id"], "1");
    assert_error(&response, "resource_exhausted", "budget");
    assert!(!lock(&f.client.state).closed);
    drop(held);
}

#[test]
fn cancelled_query_terminal_survives_exhausted_shared_credit() {
    let f = fixture(Limits::default(), 1);
    let mut queue = VecDeque::new();
    search(&f.s, &f.client, 1, "n0", &mut queue);
    lock(&f.client.state)
        .active
        .iter()
        .find(|active| active.id == 1)
        .unwrap()
        .job
        .cancel();
    let shared = f.s.catalog.budget();
    let held = shared.reserve(shared.available_bytes()).unwrap();
    execute(&f.s, &queue.pop_front().unwrap());
    let response = last(&f.client);
    assert_eq!(response["id"], "1");
    assert_error(&response, "cancelled", "cancelled");
    assert!(!lock(&f.client.state).closed);
    drop(held);
}

#[test]
fn cancelled_terminal_uses_no_new_shared_credit_during_a_claim() {
    let f = fixture(Limits::default(), 1);
    let mut queue = VecDeque::new();
    search(&f.s, &f.client, 1, "n0", &mut queue);
    lock(&f.client.state)
        .active
        .iter()
        .find(|active| active.id == 1)
        .unwrap()
        .job
        .cancel();
    let task = queue.pop_front().unwrap();
    let shared = f.s.catalog.budget();
    let outer = shared.try_reserve_with(1, || execute(&f.s, &task)).unwrap();
    assert!(
        outer.is_some(),
        "terminal must not change the shared counter during another claim"
    );
    let response = last(&f.client);
    assert_error(&response, "cancelled", "cancelled");
    assert!(!lock(&f.client.state).closed);
}

#[test]
fn failure_allowance_overflow_and_startup_refusal_return_credit() {
    let f = fixture(Limits::default(), 1);
    let overflow = Limits {
        requests_per_client: u64::MAX,
        ..Limits::default()
    };
    let error = output::failure_allowance(&overflow).unwrap_err();
    assert_eq!(
        (error.kind, error.message.as_str()),
        (ErrorKind::ResourceExhausted, "output entry count overflow")
    );
    let shared = f.s.catalog.budget();
    let control = output::control_bytes(&f.s.limits, f.s.config.cancel_requests).unwrap();
    let (_, failure) = output::failure_allowance(&f.s.limits).unwrap();
    let held = shared
        .reserve(shared.available_bytes() - control - failure + 1)
        .unwrap();
    let before = shared.available_bytes();
    let Err(error) = output::Budget::new(&f.s) else {
        panic!("connection must refuse when failure allowance cannot fit")
    };
    assert_eq!(
        (error.kind, error.message.as_str()),
        (ErrorKind::ResourceExhausted, "view byte budget exhausted")
    );
    assert_eq!(
        shared.available_bytes(),
        before,
        "control reservation must roll back"
    );
    drop(held);
}

#[test]
fn control_allowance_and_unpublished_output_ownership_share_one_client_cap() {
    let f = fixture(Limits::default(), 1);
    let c = lock(&f.client.state);
    let budget = Arc::clone(&c.output_budget);
    let baseline = f.s.catalog.budget().available_bytes();
    let normal = wire::success(&f.s, &*c, 7, &"normal output", None).unwrap();
    let ordinary_bytes = normal.bytes.len();
    assert_eq!(budget.retained(), ordinary_bytes);
    assert_eq!(
        baseline - f.s.catalog.budget().available_bytes(),
        ordinary_bytes
    );
    drop(c);
    let mut queue = VecDeque::new();
    dispatch_json(
        &f.s,
        &f.client,
        1,
        "cancel_query",
        &json!({"request":999}),
        &mut queue,
    );
    let c = lock(&f.client.state);
    let control_bytes = c.output[0].bytes.len();
    assert_eq!(budget.retained(), ordinary_bytes + control_bytes);
    assert!(budget.retained() as u64 <= f.s.limits.output_bytes_per_client);
    // Control encoding uses credit prepaid before either output existed. Ordinary
    // unpublished output continues to own its independent global reservation.
    assert_eq!(
        baseline - f.s.catalog.budget().available_bytes(),
        ordinary_bytes
    );
    drop(normal);
    assert_eq!(budget.retained(), control_bytes);
    assert_eq!(f.s.catalog.budget().available_bytes(), baseline);
    drop(c);
    let mut c = lock(&f.client.state);
    disconnect(&f.s, &f.client, &mut c);
    assert_eq!(budget.retained(), 0);
    let Err(e) = budget.claim(&f.s, 1, false) else {
        panic!("disconnected output must refuse admission")
    };
    assert_eq!(e.kind, ErrorKind::Unavailable);
}
