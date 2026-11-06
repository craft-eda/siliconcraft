//! Framed stream behavior against the real published database.
#![cfg(unix)]
#![allow(
    clippy::unwrap_used,
    reason = "fixtures require successful stream operations"
)]
use sc_app::view::{
    PublicationKind, PublishOutcome, SystemClock, ViewCatalog, ViewConfig,
    server::{ReadOnlyServer, ServerConfig},
};
use sc_db::{Db, MasterRef};
use sc_view::{
    SessionId,
    frame::{Frame, FrameDecoder, FrameKind, encode_frame},
    limits::Limits,
};
use serde_json::{Value, json};
use std::{
    io::{Read, Write},
    os::unix::net::UnixStream,
    sync::Arc,
    time::Duration,
};

fn bytes(id: u64, body: &[u8]) -> Vec<u8> {
    let mut out = b"SCVW\x01\0\0\0\x01\0\0\0".to_vec();
    out.extend_from_slice(&u32::try_from(body.len()).unwrap().to_le_bytes());
    out.extend_from_slice(&id.to_le_bytes());
    out.extend_from_slice(body);
    out
}
fn send(s: &mut UnixStream, id: u64, method: &str, params: &Value) {
    s.write_all(&bytes(
        id,
        &serde_json::to_vec(
            &json!({"jsonrpc":"2.0","id":id.to_string(),"method":method,"params":params}),
        )
        .unwrap(),
    ))
    .unwrap();
}
fn frame(s: &mut UnixStream) -> Frame {
    let mut head = [0; 24];
    s.read_exact(&mut head).unwrap();
    let len = u32::from_le_bytes(head[12..16].try_into().unwrap()) as usize;
    let mut body = vec![0; len];
    s.read_exact(&mut body).unwrap();
    Frame {
        kind: if head[8] == 1 {
            FrameKind::Json
        } else {
            FrameKind::Tile
        },
        request_id: u64::from_le_bytes(head[16..24].try_into().unwrap()),
        payload: body,
    }
}
fn reply(s: &mut UnixStream, id: u64) -> Value {
    let f = frame(s);
    assert_eq!(f.request_id, id);
    assert_eq!(f.kind, FrameKind::Json);
    let v: Value = serde_json::from_slice(&f.payload).unwrap();
    assert_eq!(v["jsonrpc"], "2.0");
    if id == 0 {
        assert!(v["id"].is_null());
    } else {
        assert_eq!(v["id"], id.to_string());
    }
    v
}
fn error(v: &Value, kind: &str, code: i32, detail: &str) {
    assert_eq!(v["error"]["code"], code);
    assert_eq!(v["error"]["data"]["kind"], kind);
    assert!(
        v["error"]["message"].as_str().unwrap().contains(detail),
        "{v}"
    );
    assert_eq!(v["error"]["message"], v["error"]["data"]["message"]);
}
fn setup(
    limits: Limits,
) -> (
    ReadOnlyServer,
    Arc<ViewCatalog>,
    sc_app::view::ViewPublisher,
) {
    let mut db = Db::new();
    db.configure_view_accounting(100_000);
    let mut tx = db.begin();
    let top = tx.add_module("top");
    let unit = tx.add_module("unit");
    tx.add_inst("u0", top, MasterRef::Module(unit)).unwrap();
    tx.add_net("n0", top).unwrap();
    tx.set_top(Some(top)).unwrap();
    tx.set_die(Some(sc_core::geom::Rect::new(
        sc_core::geom::Point { x: 10, y: 20 },
        sc_core::geom::Point { x: 70, y: 90 },
    )))
    .unwrap();
    let _ = tx.commit("fixture");
    let (cat, mut publisher) = ViewCatalog::new(
        &limits,
        ViewConfig {
            handoff_slots: 2,
            anchors: 4,
            poll_interval: Duration::from_millis(1),
        },
        Arc::new(SystemClock::default()),
    )
    .unwrap();
    assert_eq!(
        publisher.try_publish(&db, SessionId([3; 16]), 1, PublicationKind::InputReset),
        PublishOutcome::Queued
    );
    cat.synchronize();
    let cat = Arc::new(cat);
    let server = ReadOnlyServer::new(
        Arc::clone(&cat),
        SessionId([3; 16]),
        limits,
        ServerConfig {
            poll_interval: Duration::from_millis(1),
            cancel_requests: 1,
        },
    )
    .unwrap();
    (server, cat, publisher)
}
fn connect(server: &ReadOnlyServer) -> UnixStream {
    let (a, b) = UnixStream::pair().unwrap();
    a.set_read_timeout(Some(Duration::from_secs(60))).unwrap();
    server.attach(b).unwrap();
    a
}
fn hello(s: &mut UnixStream) {
    send(
        s,
        1,
        "hello",
        &json!({"version":sc_view::request::Version::CURRENT}),
    );
    let v = reply(s, 1);
    assert_eq!(
        v["result"]["status"]["session"],
        "03030303030303030303030303030303"
    );
    assert_eq!(
        v["result"]["version"],
        json!(sc_view::request::Version::CURRENT)
    );
    assert_eq!(v["result"]["status"]["capabilities"]["history"], true);
    assert_eq!(v["result"]["status"]["capabilities"]["undo"], false);
    assert_eq!(v["result"]["status"]["capabilities"]["redo"], false);
}

#[test]
fn history_query_pages_exact_leased_journal() {
    use sc_app::view::metadata::FrozenMetadataPolicy;
    let limits = Limits::default();
    let mut db = Db::new();
    db.configure_view_accounting(100_000);
    let mut tx = db.begin();
    tx.add_module("a");
    assert_eq!(tx.commit("first").epoch.0, 1);
    let mut tx = db.begin();
    tx.add_module("b");
    assert_eq!(tx.commit("second").epoch.0, 2);
    db.undo().unwrap();
    let (catalog, mut publisher) = ViewCatalog::new_with_metadata(
        &limits,
        ViewConfig {
            handoff_slots: 2,
            anchors: 4,
            poll_interval: Duration::from_millis(1),
        },
        Arc::new(SystemClock::default()),
        FrozenMetadataPolicy::from_limits(&limits, 100_000).unwrap(),
        None,
    )
    .unwrap();
    assert_eq!(
        publisher.try_publish_metadata(&db, SessionId([3; 16]), 1, PublicationKind::Accepted),
        PublishOutcome::Queued
    );
    catalog.synchronize();
    let server = ReadOnlyServer::new(
        Arc::new(catalog),
        SessionId([3; 16]),
        limits,
        ServerConfig {
            poll_interval: Duration::from_millis(1),
            cancel_requests: 1,
        },
    )
    .unwrap();
    let mut s = connect(&server);
    hello(&mut s);
    send(&mut s, 2, "acquire_latest", &json!({}));
    let lease = reply(&mut s, 2)["result"].clone();
    let mut query = json!({"lease":lease["lease"],"key":lease["key"],"limit":1,"cursor":null});
    send(&mut s, 3, "history_query", &query);
    let first = reply(&mut s, 3);
    assert_eq!(
        first["result"]["data"],
        json!([{"label":"first","epoch":1,"applied":true}]),
        "{first}"
    );
    assert_eq!(first["result"]["truncated"], true);
    assert_eq!(first["result"]["next"].as_str().unwrap().len(), 129);
    query["cursor"] = first["result"]["next"].clone();
    send(&mut s, 4, "history_query", &query);
    let second = reply(&mut s, 4);
    assert_eq!(
        second["result"],
        json!({"key":lease["key"],"data":[{"label":"second","epoch":2,"applied":false}],"next":null,"truncated":false})
    );
}
#[test]
fn protocol_14_is_rejected_and_timing_requires_owned_lease() {
    let (server, _catalog, _publisher) = setup(Limits::default());
    let mut s = connect(&server);
    send(
        &mut s,
        1,
        "hello",
        &json!({"version":{"major":1,"minor":4}}),
    );
    error(
        &reply(&mut s, 1),
        "incompatible_protocol",
        -32001,
        "version 1.4 is unsupported; expected 1.10",
    );
    send(
        &mut s,
        2,
        "hello",
        &json!({"version":{"major":1,"minor":10}}),
    );
    let hello = reply(&mut s, 2);
    let key = hello["result"]["status"]["key"].clone();
    assert_eq!(
        hello["result"]["timing"],
        json!({"configuration":null,"positive_analysis":false})
    );
    send(
        &mut s,
        3,
        "timing_query",
        &json!({"lease":999,"key":key,"query":{"report":"availability"}}),
    );
    error(&reply(&mut s, 3), "lease_expired", -32003, "lease");
    send(&mut s, 4, "acquire_latest", &json!({}));
    let lease = reply(&mut s, 4)["result"]["lease"].clone();
    send(
        &mut s,
        5,
        "timing_query",
        &json!({"lease":lease,"key":key,"query":{"report":"availability"}}),
    );
    let result = reply(&mut s, 5);
    assert_eq!(
        result["result"]["data"]["reasons"],
        json!([
            "missing_constraints",
            "missing_library",
            "missing_configuration"
        ])
    );
    let mut wrong = key.clone();
    wrong["revision"] = json!(1);
    send(
        &mut s,
        6,
        "timing_query",
        &json!({"lease":lease,"key":wrong,"query":{"report":"availability"}}),
    );
    error(&reply(&mut s, 6), "stale_view", -32002, "view key");
    server.join().unwrap();
}
#[test]
fn readonly_stream_enforces_envelope_and_recovers_at_trustworthy_boundaries() {
    let (server, _cat, _publisher) = setup(Limits::default());
    let mut s = connect(&server);
    send(&mut s, 1, "acquire_latest", &json!({}));
    error(&reply(&mut s, 1), "invalid_request", -32600, "hello");
    send(
        &mut s,
        2,
        "hello",
        &json!({"version":{"major":1,"minor":10}}),
    );
    assert!(reply(&mut s, 2)["result"].is_object());
    s.write_all(&bytes(
        3,
        br#"{"jsonrpc":"2.0","id":"4","method":"acquire_latest","params":{}}"#,
    ))
    .unwrap();
    error(&reply(&mut s, 0), "invalid_request", -32600, "id");
    s.write_all(&bytes(4, b"{")).unwrap();
    error(&reply(&mut s, 0), "parse", -32700, "JSON");
    s.write_all(&bytes(5, b"[]")).unwrap();
    error(&reply(&mut s, 0), "invalid_request", -32600, "object");
    s.write_all(&bytes(
        6,
        br#"{"jsonrpc":"2.0","id":"6","method":"acquire_latest","params":{},"extra":true}"#,
    ))
    .unwrap();
    error(&reply(&mut s, 6), "invalid_request", -32600, "field");
    send(&mut s, 7, "no_such_method", &json!({}));
    error(&reply(&mut s, 7), "method_not_found", -32601, "method");
    for (id, method) in [(8, "command_request"), (9, "undo"), (10, "redo")] {
        send(&mut s, id, method, &json!({"huge":[[[[]]]]}));
        error(&reply(&mut s, id), "read_only", -32006, "read-only");
    }
    send(&mut s, 11, "timing_query", &json!({}));
    error(
        &reply(&mut s, 11),
        "invalid_params",
        -32602,
        "missing field",
    );
    send(&mut s, 11, "acquire_latest", &json!({}));
    error(&reply(&mut s, 11), "invalid_request", -32600, "increasing");
    server.shutdown();
    server.join().unwrap();
}
#[test]
fn readonly_stream_queries_real_values_and_checks_connection_owned_exact_lease() {
    let (server, _cat, _publisher) = setup(Limits::default());
    let mut a = connect(&server);
    let mut b = connect(&server);
    hello(&mut a);
    hello(&mut b);
    send(&mut a, 2, "acquire_latest", &json!({}));
    let lease = reply(&mut a, 2)["result"].clone();
    let key = lease["key"].clone();
    let id = lease["lease"].clone();
    send(
        &mut a,
        3,
        "properties_query",
        &json!({"lease":id,"key":key,"object":{"kind":"instance","raw":0},"limit":8,"cursor":null}),
    );
    let v = reply(&mut a, 3);
    assert_eq!(v["result"]["key"], key);
    assert_eq!(
        v["result"]["data"]["geometry"],
        json!({"availability":"unavailable","reason":"aggregate_unavailable"})
    );
    assert_eq!(
        v["result"]["data"]["properties"][0],
        json!({"property":"name","value":"u0"})
    );
    send(
        &mut a,
        4,
        "hierarchy_query",
        &json!({"lease":id,"key":key,"parent":null,"limit":8,"cursor":null}),
    );
    let v = reply(&mut a, 4);
    assert_eq!(v["result"]["data"][0]["name"], "top");
    send(
        &mut a,
        5,
        "search_query",
        &json!({"lease":id,"key":key,"text":"n0","limit":8,"cursor":null}),
    );
    let v = reply(&mut a, 5);
    assert_eq!(
        v["result"]["data"][0]["object"],
        json!({"kind":"net","raw":0})
    );
    send(
        &mut a,
        6,
        "net_query",
        &json!({"lease":id,"key":key,"net":{"kind":"net","raw":0},"limit":8,"cursor":null}),
    );
    assert_eq!(reply(&mut a, 6)["result"]["data"]["total_endpoints"], 0);
    for (request, method) in [(2, "renew_lease"), (3, "release_lease")] {
        send(&mut b, request, method, &json!({"lease":id,"key":key}));
        error(&reply(&mut b, request), "lease_expired", -32003, "lease");
    }
    let mut stale = key.clone();
    stale["revision"] = json!(1);
    send(&mut a, 7, "renew_lease", &json!({"lease":id,"key":stale}));
    error(&reply(&mut a, 7), "stale_view", -32002, "key");
    send(&mut a, 8, "release_lease", &json!({"lease":id,"key":key}));
    assert!(reply(&mut a, 8)["error"].is_null());
    send(
        &mut a,
        9,
        "search_query",
        &json!({"lease":id,"key":key,"text":"n0","limit":8,"cursor":null}),
    );
    error(&reply(&mut a, 9), "lease_expired", -32003, "lease");
    server.shutdown();
    server.join().unwrap();
}
#[test]
fn configured_connection_keeps_other_same_key_lease_after_targeted_release() {
    let (server, _catalog, _publisher) = setup(Limits {
        lease_per_client: 3,
        ..Limits::default()
    });
    let mut stream = connect(&server);
    hello(&mut stream);
    let mut leases = Vec::new();
    for id in 2..=4 {
        send(&mut stream, id, "acquire_latest", &json!({}));
        let response = reply(&mut stream, id);
        assert!(response["error"].is_null(), "{response}");
        leases.push(response["result"].clone());
    }
    assert_eq!(leases[0]["key"], leases[1]["key"]);
    assert_ne!(leases[0]["lease"], leases[1]["lease"]);
    send(&mut stream, 5, "acquire_latest", &json!({}));
    error(
        &reply(&mut stream, 5),
        "resource_exhausted",
        -32004,
        "lease limit",
    );
    for (id, method) in [(6, "renew_lease"), (7, "release_lease")] {
        send(
            &mut stream,
            id,
            method,
            &json!({"lease":leases[0]["lease"],"key":leases[0]["key"]}),
        );
        assert!(reply(&mut stream, id)["error"].is_null());
    }
    send(
        &mut stream,
        8,
        "release_lease",
        &json!({"lease":leases[0]["lease"],"key":leases[0]["key"]}),
    );
    error(&reply(&mut stream, 8), "lease_expired", -32003, "lease");
    for (id, lease) in (9..).zip(&leases[1..]) {
        send(
            &mut stream,
            id,
            "properties_query",
            &json!({"lease":lease["lease"],"key":lease["key"],"object":{"kind":"instance","raw":0},"limit":8,"cursor":null}),
        );
        let response = reply(&mut stream, id);
        assert_eq!(response["result"]["key"], lease["key"], "{response}");
        assert_eq!(
            response["result"]["data"]["properties"][0],
            json!({"property":"name","value":"u0"})
        );
    }
    send(&mut stream, 11, "acquire_latest", &json!({}));
    assert!(reply(&mut stream, 11)["error"].is_null());
    drop(stream);
    server.join().unwrap();
}
#[test]
fn readonly_stream_connection_admission_and_shutdown_are_bounded() {
    let limits = Limits {
        connections: 1,
        ..Limits::default()
    };
    let (server, cat, _publisher) = setup(limits);
    let mut a = connect(&server);
    hello(&mut a);
    let (_b, c) = UnixStream::pair().unwrap();
    let e = server.attach(c).unwrap_err();
    assert_eq!(e.kind, sc_view::error::ErrorKind::ResourceExhausted);
    assert!(e.message.contains("connection"));
    send(&mut a, 2, "acquire_latest", &json!({}));
    let lease = reply(&mut a, 2)["result"].clone();
    server.shutdown();
    server.join().unwrap();
    let mut byte = [0];
    assert_eq!(a.read(&mut byte).unwrap(), 0);
    let key = serde_json::from_value(lease["key"].clone()).unwrap();
    let lease = serde_json::from_value(lease["lease"].clone()).unwrap();
    assert_eq!(
        cat.get(lease, key).unwrap_err().kind,
        sc_view::error::ErrorKind::LeaseExpired
    );
}
#[test]
fn null_id_error_is_a_golden_frame_while_success_and_notification_remain_distinct() {
    let payload=br#"{"jsonrpc":"2.0","id":null,"error":{"code":-32700,"message":"invalid JSON","data":{"kind":"parse","message":"invalid JSON","session":null,"key":null,"retry":null}}}"#.to_vec();
    let f = Frame {
        kind: FrameKind::Json,
        request_id: 0,
        payload,
    };
    let encoded = encode_frame(&f, &Limits::default()).unwrap();
    assert_eq!(encoded, bytes(0, &f.payload));
    assert_eq!(
        FrameDecoder::new(&Limits::default())
            .feed(&encoded)
            .unwrap(),
        vec![f]
    );
    let f = Frame {
        kind: FrameKind::Json,
        request_id: 0,
        payload: br#"{"jsonrpc":"2.0","id":null,"result":{}}"#.to_vec(),
    };
    assert_eq!(
        encode_frame(&f, &Limits::default()).unwrap_err().kind,
        sc_view::error::ErrorKind::InvalidRequest
    );
}
#[test]
fn readonly_stream_tile_uses_canonical_codec_and_correlated_metadata() {
    let (server, _cat, _publisher) = setup(Limits::default());
    let mut s = connect(&server);
    hello(&mut s);
    send(&mut s, 2, "acquire_latest", &json!({}));
    let lease = reply(&mut s, 2)["result"].clone();
    send(
        &mut s,
        3,
        "tile_query",
        &json!({"lease":lease["lease"],"key":lease["key"],"rect":{"lo":{"x":0,"y":0},"hi":{"x":100,"y":100}},"lod":2,"min_area":0,"bounds":"clipped","layers":["die"],"max_records":8}),
    );
    let meta = reply(&mut s, 3);
    let binary = frame(&mut s);
    assert_eq!(binary.kind, FrameKind::Tile);
    assert_eq!(binary.request_id, 3);
    let tile = sc_view::tile::decode_tile(&binary.payload, &Limits::default()).unwrap();
    assert_eq!(serde_json::to_value(tile.key).unwrap(), lease["key"]);
    assert_eq!(meta["result"]["key"], lease["key"]);
    assert_eq!(meta["result"]["data"]["tile_id"], tile.tile_id);
    assert_eq!(
        tile.records,
        [sc_view::tile::TileRecord {
            layer: sc_view::request::LayerKind::Die,
            object: None,
            coordinates: [10, 20, 70, 90],
            value: sc_view::tile::RecordValue::Rectangle
        }]
    );
    server.shutdown();
    server.join().unwrap();
}
#[test]
fn readonly_stream_notifications_and_bad_headers_close_without_execution() {
    let (server, _cat, _publisher) = setup(Limits::default());
    for wire in [bytes(0,br#"{"jsonrpc":"2.0","method":"acquire_latest","params":{}}"#),b"WRONG HEADER OF 24 BYTES!".to_vec(),bytes(1,br#"{"jsonrpc":"2.0","id":"1","method":"hello","params":{"version":{"major":2,"minor":0}}}"#)] {
        let mut s=connect(&server);s.write_all(&wire).unwrap();
        if wire.starts_with(b"SCVW")&&wire[16]==1 {error(&reply(&mut s,1),"incompatible_protocol",-32001,"version");}else {let mut byte=[0];let closed=s.read(&mut byte);assert!(matches!(&closed,Ok(0))||matches!(&closed,Err(error) if error.kind()==std::io::ErrorKind::ConnectionReset),"unexpected closed stream result: {closed:?}");}
    }
    let mut s = connect(&server);
    hello(&mut s);
    send(&mut s, 2, "acquire_latest", &json!({}));
    assert!(reply(&mut s, 2)["result"].is_object());
    server.shutdown();
    server.join().unwrap();
}
#[test]
fn readonly_stream_rejects_foreign_session_and_supports_unpublished_startup() {
    let limits = Limits::default();
    let (cat, mut publisher) = ViewCatalog::new(
        &limits,
        ViewConfig {
            handoff_slots: 2,
            anchors: 4,
            poll_interval: Duration::from_millis(1),
        },
        Arc::new(SystemClock::default()),
    )
    .unwrap();
    let cat = Arc::new(cat);
    let server = ReadOnlyServer::new(
        Arc::clone(&cat),
        SessionId([3; 16]),
        limits,
        ServerConfig {
            poll_interval: Duration::from_millis(1),
            cancel_requests: 1,
        },
    )
    .unwrap();
    let mut s = connect(&server);
    send(
        &mut s,
        1,
        "hello",
        &json!({"version":{"major":1,"minor":10}}),
    );
    assert!(reply(&mut s, 1)["result"]["status"]["key"].is_null());
    let mut db = Db::new();
    db.configure_view_accounting(100_000);
    assert_eq!(
        publisher.try_publish(&db, SessionId([7; 16]), 1, PublicationKind::InputReset),
        PublishOutcome::Queued
    );
    cat.synchronize();
    send(&mut s, 2, "acquire_latest", &json!({}));
    let v = reply(&mut s, 2);
    error(&v, "stale_view", -32002, "session");
    assert!(v["error"]["data"]["key"].is_null());
    assert_eq!(
        publisher.try_publish(&db, SessionId([3; 16]), 1, PublicationKind::InputReset),
        PublishOutcome::Queued
    );
    cat.synchronize();
    send(&mut s, 3, "acquire_latest", &json!({}));
    assert_eq!(
        reply(&mut s, 3)["result"]["key"]["session"],
        "03030303030303030303030303030303"
    );
    server.shutdown();
    server.join().unwrap();
    assert_ne!(
        sc_app::view::server::fresh_session().unwrap(),
        sc_app::view::server::fresh_session().unwrap()
    );
}
#[test]
fn readonly_stream_revalidates_expired_leases_and_drops_without_joining() {
    use std::sync::atomic::{AtomicU64, Ordering};
    struct Clock(AtomicU64);
    impl sc_app::view::Clock for Clock {
        fn now(&self) -> Duration {
            Duration::from_millis(self.0.load(Ordering::Acquire))
        }
        fn retained_bytes(&self) -> Option<usize> {
            Some(0)
        }
    }
    let clock = Arc::new(Clock(AtomicU64::new(0)));
    let limits = Limits::default();
    let (cat, mut publisher) = ViewCatalog::new(
        &limits,
        ViewConfig {
            handoff_slots: 2,
            anchors: 4,
            poll_interval: Duration::from_millis(1),
        },
        clock.clone(),
    )
    .unwrap();
    let mut db = Db::new();
    db.configure_view_accounting(100_000);
    assert_eq!(
        publisher.try_publish(&db, SessionId([3; 16]), 1, PublicationKind::InputReset),
        PublishOutcome::Queued
    );
    cat.synchronize();
    let cat = Arc::new(cat);
    let server = ReadOnlyServer::new(
        Arc::clone(&cat),
        SessionId([3; 16]),
        limits,
        ServerConfig {
            poll_interval: Duration::from_millis(1),
            cancel_requests: 1,
        },
    )
    .unwrap();
    let mut s = connect(&server);
    hello(&mut s);
    send(&mut s, 2, "acquire_latest", &json!({}));
    let lease = reply(&mut s, 2)["result"].clone();
    clock.0.store(60_001, Ordering::Release);
    send(
        &mut s,
        3,
        "renew_lease",
        &json!({"lease":lease["lease"],"key":lease["key"]}),
    );
    error(&reply(&mut s, 3), "lease_expired", -32003, "lease");
    drop(server);
    let mut byte = [0];
    assert_eq!(s.read(&mut byte).unwrap(), 0);
    assert_eq!(
        publisher.try_publish(&db, SessionId([3; 16]), 1, PublicationKind::Accepted),
        PublishOutcome::Queued
    );
}
#[test]
fn readonly_server_rejects_policy_that_disagrees_with_catalog_accounting() {
    let limits = Limits::default();
    let (catalog, _publisher) = ViewCatalog::new(
        &limits,
        ViewConfig {
            handoff_slots: 2,
            anchors: 4,
            poll_interval: Duration::from_millis(1),
        },
        Arc::new(SystemClock::default()),
    )
    .unwrap();
    let catalog = Arc::new(catalog);
    for policy in [
        Limits {
            view_bytes: limits.view_bytes / 2,
            ..limits.clone()
        },
        Limits {
            lease_idle_ms: limits.lease_idle_ms + 1,
            ..limits.clone()
        },
    ] {
        let Err(e) = ReadOnlyServer::new(
            Arc::clone(&catalog),
            SessionId([3; 16]),
            policy,
            ServerConfig {
                poll_interval: Duration::from_millis(1),
                cancel_requests: 1,
            },
        ) else {
            panic!("server must share the catalog's accounting and lease policy")
        };
        assert_eq!(e.kind, sc_view::error::ErrorKind::InvalidParams);
        assert!(e.message.contains("catalog"));
    }
}

#[test]
fn oversized_method_notification_closes_silently_and_executes_nothing() {
    let (server, catalog, _publisher) = setup(Limits::default());
    let mut stream = connect(&server);
    stream
        .write_all(&bytes(
            0,
            &serde_json::to_vec(&json!({"jsonrpc":"2.0","method":"x".repeat(4097),"params":{}}))
                .unwrap(),
        ))
        .unwrap();
    let mut byte = [0];
    assert_eq!(
        stream.read(&mut byte).unwrap(),
        0,
        "valid notifications must receive no error bytes"
    );
    let mut healthy = connect(&server);
    hello(&mut healthy);
    send(&mut healthy, 2, "acquire_latest", &json!({}));
    let lease = reply(&mut healthy, 2)["result"].clone();
    let id = serde_json::from_value(lease["lease"].clone()).unwrap();
    let key = serde_json::from_value(lease["key"].clone()).unwrap();
    assert!(catalog.get(id, key).is_ok());
    server.join().unwrap();
}
#[test]
fn two_servers_share_catalog_without_aliasing_lease_owners() {
    let (first, catalog, _publisher) = setup(Limits::default());
    let second = ReadOnlyServer::new(
        Arc::clone(&catalog),
        SessionId([3; 16]),
        Limits::default(),
        ServerConfig {
            poll_interval: Duration::from_millis(1),
            cancel_requests: 1,
        },
    )
    .unwrap();
    let mut a = connect(&first);
    let mut b = connect(&second);
    hello(&mut a);
    hello(&mut b);
    send(&mut a, 2, "acquire_latest", &json!({}));
    let a_lease = reply(&mut a, 2)["result"].clone();
    send(&mut b, 2, "acquire_latest", &json!({}));
    let b_lease = reply(&mut b, 2)["result"].clone();
    assert!(
        b_lease.is_object(),
        "second server must acquire a distinct owner lease"
    );
    assert_ne!(a_lease["lease"], b_lease["lease"]);
    second.join().unwrap();
    send(
        &mut a,
        3,
        "renew_lease",
        &json!({"lease":a_lease["lease"],"key":a_lease["key"]}),
    );
    assert!(
        reply(&mut a, 3)["error"].is_null(),
        "other server disconnect must not revoke this lease"
    );
    first.join().unwrap();
}
#[test]
fn cancellation_policy_rejects_zero_slots_and_allowance_outside_output_cap() {
    let (server, catalog, _publisher) = setup(Limits::default());
    server.join().unwrap();
    let Err(zero) = ReadOnlyServer::new(
        Arc::clone(&catalog),
        SessionId([3; 16]),
        Limits::default(),
        ServerConfig {
            poll_interval: Duration::from_millis(1),
            cancel_requests: 0,
        },
    ) else {
        panic!("zero cancel capacity must fail")
    };
    assert_eq!(zero.kind, sc_view::error::ErrorKind::InvalidParams);
    assert!(zero.message.contains("cancel_requests"));
    let Err(short) = ReadOnlyServer::new(
        catalog,
        SessionId([3; 16]),
        Limits {
            output_bytes_per_client: 1000,
            ..Limits::default()
        },
        ServerConfig {
            poll_interval: Duration::from_millis(1),
            cancel_requests: 1,
        },
    ) else {
        panic!("control allowance must fit inside negotiated output cap")
    };
    assert_eq!(short.kind, sc_view::error::ErrorKind::InvalidParams);
    assert!(short.message.contains("output_bytes_per_client"));
}
