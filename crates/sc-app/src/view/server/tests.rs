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
        state: Mutex::new(State {
            clients: vec![],
            queue: VecDeque::new(),
            next_client: 3,
        }),
        changed: Condvar::new(),
        closed: AtomicBool::new(false),
        catalog: Arc::new(catalog),
        session,
        limits,
        config: ServerConfig {
            poll_interval: Duration::from_millis(1),
        },
        _credit: credit,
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
            state: Mutex::new(Connection {
                socket,
                input: Input::new(),
                hello: true,
                last_id: 0,
                lease: Some(lease),
                active: Vec::with_capacity(usize::try_from(s.limits.requests_per_client).unwrap()),
                output: VecDeque::with_capacity(
                    usize::try_from(s.limits.requests_per_client).unwrap() + 1,
                ),
                output_bytes: 0,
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
    let credit = s.catalog.budget().reserve(bytes.len() * 8 + 4096).unwrap();
    dispatch(s, client, &mut lock(&client.state), queue, &req, credit).unwrap();
}
fn search(s: &Shared, client: &Arc<Client>, id: u64, text: &str, queue: &mut VecDeque<Task>) {
    let lease = lock(&client.state).lease.unwrap();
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
    let credit =
        f.s.catalog
            .budget()
            .reserve(bytes.len() * 8 + 4096)
            .unwrap();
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
        let bound = now() + Duration::from_secs(5);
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
        dispatch(&f.s, &f.client, &mut c, &mut queue, &cancel, credit).unwrap();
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
    complete(&f.s, &task, |c| {
        let out = wire::success(&f.s, c, 2, &"already encoded", None)?;
        while now() < c.active.iter().find(|a| a.id == 2).unwrap().deadline {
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
            output_bytes_per_client: 4096,
            ..Limits::default()
        },
        1,
    );
    let (other, _other_peer) = client(&f.s, 2);
    let mut c = lock(&f.client.state);
    let fill = [0; 4096];
    let mut filled = 0;
    loop {
        match c.socket.write(&fill) {
            Ok(n) => filled += n,
            Err(e) if e.kind() == io::ErrorKind::WouldBlock => break,
            Err(e) => panic!("{e}"),
        }
    }
    assert!(filled > 0);
    let baseline = f.s.catalog.budget().available_bytes();
    let out = wire::success(&f.s, &c, 1, &"x".repeat(3000), None).unwrap();
    let charged = out.bytes.len();
    publish(&mut c, out).unwrap();
    assert_eq!(baseline - f.s.catalog.budget().available_bytes(), charged);
    let mut queue = VecDeque::new();
    progress(&f.s, &f.client, &mut c, &mut queue).unwrap();
    assert_eq!(c.output_bytes, charged);
    assert_eq!(c.output[0].written, 0);
    let Err(e) = wire::success(&f.s, &c, 2, &"x".repeat(3000), None) else {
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
    let lease = lock(&f.client.state).lease.unwrap();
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
    progress(&f.s, &f.client, &mut c, &mut queue).unwrap();
    assert_eq!(c.input.have, 7);
    assert_eq!(c.input.read, 0);
    assert!(c.input.credit.is_none());
    assert!(queue.is_empty());
    let half = HEADER_BYTES + payload.len() / 2;
    f.peer.write_all(&bytes[7..half]).unwrap();
    progress(&f.s, &f.client, &mut c, &mut queue).unwrap();
    assert_eq!(c.input.have, HEADER_BYTES);
    assert_eq!(c.input.read, payload.len() / 2);
    assert!(c.input.credit.is_some());
    assert!(queue.is_empty());
    f.peer.write_all(&bytes[half..]).unwrap();
    progress(&f.s, &f.client, &mut c, &mut queue).unwrap();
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
        match c.socket.write(&padding) {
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
    let out = wire::success(&f.s, &c, 1, &"x".repeat(body), None).unwrap();
    let expected = out.bytes.clone();
    let charged = out.bytes.len();
    publish(&mut c, out).unwrap();
    let mut queue = VecDeque::new();
    let mut read = [0; 4096];
    let mut discarded = 0usize;
    while c.output[0].written == 0 {
        let n = f.peer.read(&mut read).unwrap();
        assert!(n > 0);
        discarded += n;
        assert!(discarded <= filled);
        progress(&f.s, &f.client, &mut c, &mut queue).unwrap();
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
        progress(&f.s, &f.client, &mut c, &mut queue).unwrap();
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
