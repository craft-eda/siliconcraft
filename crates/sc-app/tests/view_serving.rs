//! Checkpoint serving and discovery use actual files and framed streams.
#![cfg(unix)]
#![allow(clippy::unwrap_used, reason = "test fixtures")]
use sc_app::view::{
    discovery::{Discovery, discover},
    serving::{ServeConfig, serve_checkpoint},
};
use sc_view::{SessionId, error::ErrorKind, request::Version};
use std::os::unix::fs::{PermissionsExt, symlink};
#[global_allocator]
static ALLOC: sc_alloc_probe::Counting = sc_alloc_probe::Counting::new();

#[test]
fn protocol_error_kinds_keep_distinct_registered_codes_and_full_payloads() {
    for (kind, code) in [
        (ErrorKind::Parse, "APP1201"),
        (ErrorKind::InvalidRequest, "APP1202"),
        (ErrorKind::MethodNotFound, "APP1203"),
        (ErrorKind::InvalidParams, "APP1204"),
        (ErrorKind::IncompatibleProtocol, "APP1205"),
        (ErrorKind::StaleView, "APP1206"),
        (ErrorKind::LeaseExpired, "APP1207"),
        (ErrorKind::ResourceExhausted, "APP1208"),
        (ErrorKind::Cancelled, "APP1209"),
        (ErrorKind::ReadOnly, "APP1210"),
        (ErrorKind::Busy, "APP1211"),
        (ErrorKind::Unavailable, "APP1212"),
        (ErrorKind::Internal, "APP1013"),
    ] {
        let mut error = sc_view::error::ViewError::new(kind, "exact detail");
        error.session = Some(SessionId([7; 16]));
        let expected = serde_json::to_value(&error).unwrap();
        let diagnostic = sc_app::view::serving::service_diagnostic(&error);
        assert_eq!(diagnostic.code().as_str(), code);
        assert_eq!(diagnostic.message, "exact detail");
        assert_eq!(diagnostic.payload["code"], kind.code());
        assert_eq!(diagnostic.payload["error"], expected);
    }
}

#[test]
fn proxy_large_advertised_frame_with_early_eof_does_not_allocate_the_count() {
    use std::{io::Write, net::Shutdown, os::unix::net::UnixStream};
    let dir = tempfile::tempdir().unwrap();
    let source = dir.path().join("source.sckpt");
    checkpoint(&source);
    let server = serve_checkpoint(&source, dir.path(), config()).unwrap();
    let (mut input, source) = UnixStream::pair().unwrap();
    let header = sc_view::frame::FrameHeader {
        kind: sc_view::frame::FrameKind::Json,
        request_id: 1,
        payload_bytes: 1_048_576,
    }
    .encode(&sc_view::limits::Limits::default())
    .unwrap();
    input.write_all(&header).unwrap();
    input.shutdown(Shutdown::Write).unwrap();
    let ((), measurement) = sc_alloc_probe::measure_peak(|| {
        let error = sc_app::view::serving::rpc_proxy(dir.path(), source, Vec::new()).unwrap_err();
        assert_eq!(error.kind, ErrorKind::Unavailable);
        assert_eq!(error.message, "truncated relay frame at EOF");
    });
    assert!(measurement.valid, "{measurement:?}");
    assert!(measurement.peak_bytes < 65_536, "{measurement:?}");
    server.join().unwrap();
}

fn config() -> ServeConfig {
    ServeConfig {
        limits: sc_view::limits::Limits::default(),
        publication: sc_app::view::ViewConfig {
            handoff_slots: 2,
            anchors: 4,
            poll_interval: std::time::Duration::from_millis(1),
        },
        server: sc_app::view::server::ServerConfig {
            poll_interval: std::time::Duration::from_millis(1),
            cancel_requests: 1,
        },
        accounting_work: 100_000,
        timing: None,
    }
}

fn checkpoint(path: &std::path::Path) {
    let mut db = sc_db::Db::new();
    let mut tx = db.begin();
    let top = tx.add_module("checkpoint_top");
    tx.add_net("actual_net", top).unwrap();
    tx.set_top(Some(top)).unwrap();
    let bounds = sc_core::geom::Rect::new(
        sc_core::geom::Point { x: 10, y: 20 },
        sc_core::geom::Point { x: 70, y: 90 },
    );
    tx.set_die(Some(bounds)).unwrap();
    tx.add_blockage(sc_db::BlockageKind::Placement, bounds, 0.0, None)
        .unwrap();
    let mut word = sc_word::WordIr::new();
    word.add_module("registered_word").unwrap();
    tx.set_extension(std::sync::Arc::new(word)).unwrap();
    let _ = tx.commit("fixture");
    sc_db::checkpoint::write(
        &db,
        sc_db::checkpoint::CheckpointHash::root(b"fixture"),
        "fixture",
        sc_api::fact::FactSet::default(),
        path,
    )
    .unwrap();
}

#[test]
fn corrupt_registered_extension_retains_checkpoint_diagnostic_details() {
    let dir = tempfile::tempdir().unwrap();
    let source = dir.path().join("source.sckpt");
    checkpoint(&source);
    let copied = tempfile::tempdir().unwrap();
    let reader = sc_db::checkpoint::Reader::open_copy(&source, copied.path()).unwrap();
    let section = reader
        .manifest()
        .sections
        .iter()
        .find(|section| section.name.starts_with("word.") && section.rows > 0)
        .unwrap();
    let name = section.name.clone();
    let offset = usize::try_from(section.offset).unwrap();
    let mut bytes = std::fs::read(&source).unwrap();
    bytes[offset] ^= 1;
    std::fs::write(&source, bytes).unwrap();
    let sc_app::view::serving::ServeError::Diagnostic(diagnostic) =
        serve_checkpoint(&source, dir.path(), config())
            .err()
            .unwrap()
    else {
        panic!("registered checkpoint diagnostic required")
    };
    assert_eq!(diagnostic.code().as_str(), "DB0105");
    assert!(diagnostic.message.contains(&name), "{}", diagnostic.message);
    assert!(diagnostic.message.contains("chunk 0"));
    assert!(!dir.path().join("session.json").exists());
}

#[test]
fn unknown_extension_retains_registered_unknown_section_error() {
    use sc_db::{
        ExtReader, Extension, ExtensionDef,
        checkpoint::{CheckpointError, ElemKind, RawSection, SectionDoc},
    };
    use std::sync::Arc;
    #[derive(Debug)]
    struct Foreign;
    static DEF: ExtensionDef = ExtensionDef {
        name: "foreign",
        about: "Unknown extension fixture.",
        sections: &[SectionDoc {
            name: "foreign.bytes",
            kind: ElemKind::U8,
            doc: "One byte.",
        }],
        load: |_: &ExtReader<'_>| {
            Err(CheckpointError::Malformed {
                what: "fixture loader must not run".into(),
            })
        },
    };
    impl Extension for Foreign {
        fn def(&self) -> &'static ExtensionDef {
            &DEF
        }
        fn sections(&self) -> Result<Vec<RawSection<'_>>, CheckpointError> {
            Ok(vec![RawSection {
                name: "foreign.bytes",
                kind: ElemKind::U8,
                rows: 1,
                chunk: Box::new(|_| vec![42]),
            }])
        }
        fn content_eq(&self, _: &dyn Extension) -> bool {
            false
        }
        fn retag(
            &self,
            _: sc_core::id::DpRegionId,
            _: Option<sc_core::id::DpRegionId>,
        ) -> Option<Arc<dyn Extension>> {
            None
        }
        fn dp_region_modules(&self, _: sc_core::id::DpRegionId) -> Vec<u32> {
            Vec::new()
        }
        fn dp_region_tag_end(&self) -> u32 {
            0
        }
    }
    let dir = tempfile::tempdir().unwrap();
    let source = dir.path().join("foreign.sckpt");
    let mut db = sc_db::Db::new();
    let mut tx = db.begin();
    tx.set_extension(Arc::new(Foreign)).unwrap();
    let _ = tx.commit("fixture");
    sc_db::checkpoint::write(
        &db,
        sc_db::checkpoint::CheckpointHash::root(b"foreign"),
        "fixture",
        sc_api::fact::FactSet::default(),
        &source,
    )
    .unwrap();
    let sc_app::view::serving::ServeError::Diagnostic(diagnostic) =
        serve_checkpoint(&source, dir.path(), config())
            .err()
            .unwrap()
    else {
        panic!("registered checkpoint diagnostic required")
    };
    assert_eq!(diagnostic.code().as_str(), "DB0108");
    assert!(diagnostic.message.contains("foreign.bytes"));
    assert!(diagnostic.message.contains("no registered owner"));
}

fn request(
    stream: &mut std::os::unix::net::UnixStream,
    id: u64,
    method: &str,
    params: serde_json::Value,
) -> serde_json::Value {
    use sc_view::frame::{Frame, FrameHeader, FrameKind, encode_frame};
    use std::io::{Read, Write};
    let limits = sc_view::limits::Limits::default();
    stream
        .set_read_timeout(Some(std::time::Duration::from_secs(5)))
        .unwrap();
    let mut body = serde_json::json!({"jsonrpc":"2.0", "id":id.to_string(), "method":method});
    body["params"] = params;
    let payload = serde_json::to_vec(&body).unwrap();
    stream
        .write_all(
            &encode_frame(
                &Frame {
                    kind: FrameKind::Json,
                    request_id: id,
                    payload,
                },
                &limits,
            )
            .unwrap(),
        )
        .unwrap();
    let mut header = [0; 24];
    stream.read_exact(&mut header).unwrap();
    let header = FrameHeader::decode(&header, &limits).unwrap();
    assert_eq!(header.request_id, id);
    let mut body = vec![0; header.payload_bytes];
    stream.read_exact(&mut body).unwrap();
    serde_json::from_slice(&body).unwrap()
}

#[test]
fn served_checkpoint_keeps_real_source_identity_and_read_only_errors() {
    use serde_json::json;
    use std::io::Read;
    let dir = tempfile::tempdir().unwrap();
    let source = dir.path().join("source.sckpt");
    checkpoint(&source);
    let server = serve_checkpoint(&source, dir.path(), config()).unwrap();
    let mut stream =
        std::os::unix::net::UnixStream::connect(dir.path().join("session.sock")).unwrap();
    let hello = request(
        &mut stream,
        1,
        "hello",
        json!({"version":{"major":1,"minor":10}}),
    );
    assert_eq!(
        hello["result"]["status"]["session"],
        serde_json::to_value(server.session()).unwrap()
    );
    let lease = request(&mut stream, 2, "acquire_latest", json!({}));
    let page = request(
        &mut stream,
        3,
        "search_query",
        json!({"lease":lease["result"]["lease"],"key":lease["result"]["key"],"text":"actual_net","limit":10,"cursor":null}),
    );
    assert!(page["result"].is_object(), "{page}");
    assert!(page.to_string().contains("actual_net"));
    assert!(!page.to_string().contains("fixture_net"));
    let error = request(&mut stream, 4, "undo", json!({}));
    assert_eq!(error["error"]["code"], -32006);
    assert_eq!(error["error"]["data"]["kind"], "read_only");
    assert_eq!(error["error"]["message"], "server is read-only");
    let metadata = request(
        &mut stream,
        5,
        "tile_query",
        json!({"lease":lease["result"]["lease"],"key":lease["result"]["key"],"rect":{"lo":{"x":0,"y":0},"hi":{"x":100,"y":100}},"lod":3,"min_area":0,"bounds":"clipped","layers":["die","blockages"],"max_records":8}),
    );
    assert_eq!(metadata["result"]["key"], lease["result"]["key"]);
    let mut header = [0; 24];
    stream.read_exact(&mut header).unwrap();
    let header =
        sc_view::frame::FrameHeader::decode(&header, &sc_view::limits::Limits::default()).unwrap();
    assert_eq!(header.request_id, 5);
    assert_eq!(header.kind, sc_view::frame::FrameKind::Tile);
    let mut payload = vec![0; header.payload_bytes];
    stream.read_exact(&mut payload).unwrap();
    let tile = sc_view::tile::decode_tile(&payload, &sc_view::limits::Limits::default()).unwrap();
    assert_eq!(
        serde_json::to_value(tile.key).unwrap(),
        lease["result"]["key"]
    );
    assert_eq!(tile.records.len(), 2);
    assert_eq!(tile.records[0].coordinates, [10, 20, 70, 90]);
    assert_eq!(tile.records[1].coordinates, [10, 20, 70, 90]);
    assert_eq!(
        tile.records[1].object,
        Some(sc_view::ObjectId {
            kind: sc_view::ObjectKind::Blockage,
            raw: 0
        })
    );
    server.join().unwrap();
}

#[test]
fn checkpoint_server_owns_discovery_until_explicit_join_and_restarts() {
    let dir = tempfile::tempdir().unwrap();
    let source = dir.path().join("source.sckpt");
    checkpoint(&source);
    let server = serve_checkpoint(&source, dir.path(), config()).unwrap();
    let record = discover(dir.path()).unwrap();
    assert_eq!(record.session, server.session());
    for name in ["session.sock", "session.json"] {
        assert_eq!(
            std::fs::symlink_metadata(dir.path().join(name))
                .unwrap()
                .permissions()
                .mode()
                & 0o777,
            0o600
        );
    }
    let error = serve_checkpoint(&source, dir.path(), config())
        .err()
        .unwrap();
    assert!(error.to_string().contains("lock"));
    server.join().unwrap();
    assert!(!dir.path().join("session.json").exists());
    assert!(!dir.path().join("session.sock").exists());
    let restarted = serve_checkpoint(&source, dir.path(), config()).unwrap();
    assert_ne!(record.session, restarted.session());
    restarted.join().unwrap();
}

#[test]
fn failed_bind_preserves_live_socket_and_interrupted_start_can_recover() {
    let dir = tempfile::tempdir().unwrap();
    let source = dir.path().join("source.sckpt");
    checkpoint(&source);
    let socket = dir.path().join("session.sock");
    let listener = std::os::unix::net::UnixListener::bind(&socket).unwrap();
    std::fs::set_permissions(&socket, std::fs::Permissions::from_mode(0o600)).unwrap();
    let error = serve_checkpoint(&source, dir.path(), config())
        .err()
        .unwrap();
    assert!(error.to_string().contains("live socket"));
    assert!(socket.exists());
    drop(listener);
    let server = serve_checkpoint(&source, dir.path(), config()).unwrap();
    server.join().unwrap();
}

#[test]
fn discovery_session_mismatch_socket_symlink_and_long_paths_are_typed() {
    use std::io::Write;
    let dir = tempfile::tempdir().unwrap();
    let source = dir.path().join("source.sckpt");
    checkpoint(&source);
    let server = serve_checkpoint(&source, dir.path(), config()).unwrap();
    let path = dir.path().join("session.json");
    let mut record: Discovery = serde_json::from_slice(&std::fs::read(&path).unwrap()).unwrap();
    record.session = SessionId([42; 16]);
    std::fs::write(&path, serde_json::to_vec(&record).unwrap()).unwrap();
    let error = discover(dir.path()).unwrap_err();
    assert_eq!(error.kind, ErrorKind::StaleView);
    assert_eq!(error.message, "discovery session mismatch");
    let (mut client, input) = std::os::unix::net::UnixStream::pair().unwrap();
    let hello = sc_view::frame::Frame {kind:sc_view::frame::FrameKind::Json, request_id:1, payload:br#"{"jsonrpc":"2.0","id":"1","method":"hello","params":{"version":{"major":1,"minor":10}}}"#.to_vec()};
    client
        .write_all(
            &sc_view::frame::encode_frame(&hello, &sc_view::limits::Limits::default()).unwrap(),
        )
        .unwrap();
    let mut output = Vec::new();
    let error = sc_app::view::serving::rpc_proxy(dir.path(), input, &mut output).unwrap_err();
    assert_eq!(error.kind, ErrorKind::StaleView);
    assert_eq!(error.message, "discovery session mismatch");
    assert_eq!(output, Vec::<u8>::new());
    server.join().unwrap();
    symlink("missing", dir.path().join("session.sock")).unwrap();
    let error = serve_checkpoint(&source, dir.path(), config())
        .err()
        .unwrap();
    assert!(error.to_string().contains("session.sock is a symlink"));
    let nested = dir.path().join("x".repeat(120));
    std::fs::create_dir(&nested).unwrap();
    let error = serve_checkpoint(&source, &nested, config()).err().unwrap();
    assert!(error.to_string().contains("path"), "{error}");
    assert!(!nested.join("session.json").exists());
    assert!(!nested.join("session.sock").exists());
}

#[test]
fn cleanup_preserves_replaced_files_and_rejects_insecure_directories() {
    let dir = tempfile::tempdir().unwrap();
    let source = dir.path().join("source.sckpt");
    checkpoint(&source);
    let server = serve_checkpoint(&source, dir.path(), config()).unwrap();
    let record = dir.path().join("session.json");
    std::fs::remove_file(&record).unwrap();
    std::fs::write(&record, b"replacement").unwrap();
    std::fs::set_permissions(&record, std::fs::Permissions::from_mode(0o600)).unwrap();
    let socket = dir.path().join("session.sock");
    std::fs::remove_file(&socket).unwrap();
    let replacement = std::os::unix::net::UnixListener::bind(&socket).unwrap();
    std::fs::set_permissions(&socket, std::fs::Permissions::from_mode(0o600)).unwrap();
    server.join().unwrap();
    assert_eq!(std::fs::read(&record).unwrap(), b"replacement");
    assert!(std::os::unix::net::UnixStream::connect(&socket).is_ok());
    drop(replacement);
    std::fs::set_permissions(dir.path(), std::fs::Permissions::from_mode(0o777)).unwrap();
    let error = discover(dir.path()).unwrap_err();
    assert_eq!(error.kind, ErrorKind::InvalidParams);
    assert_eq!(error.message, "run directory is writable by another user");
}

#[test]
fn proxy_keeps_client_hello_id_and_exits_when_server_disconnects() {
    use serde_json::json;
    let dir = tempfile::tempdir().unwrap();
    let source = dir.path().join("source.sckpt");
    checkpoint(&source);
    let server = serve_checkpoint(&source, dir.path(), config()).unwrap();
    let (mut client, input) = std::os::unix::net::UnixStream::pair().unwrap();
    let output = input.try_clone().unwrap();
    let run = dir.path().to_owned();
    let (sent, received) = std::sync::mpsc::channel();
    let proxy = std::thread::Builder::new()
        .name("proxy-disconnect-fixture".into())
        .spawn(move || {
            sent.send(sc_app::view::serving::rpc_proxy(&run, input, output))
                .unwrap();
        })
        .unwrap();
    let hello = request(
        &mut client,
        1,
        "hello",
        json!({"version":{"major":1,"minor":10}}),
    );
    assert_eq!(
        hello["result"]["status"]["session"],
        serde_json::to_value(server.session()).unwrap()
    );
    assert!(request(&mut client, 2, "acquire_latest", json!({}))["result"].is_object());
    server.join().unwrap();
    received
        .recv_timeout(std::time::Duration::from_secs(5))
        .unwrap()
        .unwrap();
    proxy.join().unwrap();
    drop(client);
}

#[test]
fn proxy_exits_on_server_eof_while_waiting_for_first_client_frame() {
    use std::{
        io::Read,
        os::fd::{AsFd, BorrowedFd},
        os::unix::net::UnixStream,
        sync::{
            atomic::{AtomicBool, Ordering},
            mpsc,
        },
        time::Duration,
    };
    struct Observed {
        stream: UnixStream,
        entered: mpsc::Sender<()>,
        notified: AtomicBool,
    }
    impl Observed {
        fn entered(&self) {
            if !self.notified.swap(true, Ordering::SeqCst) {
                let _ = self.entered.send(());
            }
        }
    }
    impl Read for Observed {
        fn read(&mut self, bytes: &mut [u8]) -> std::io::Result<usize> {
            self.entered();
            self.stream.read(bytes)
        }
    }
    impl AsFd for Observed {
        fn as_fd(&self) -> BorrowedFd<'_> {
            self.entered();
            self.stream.as_fd()
        }
    }
    let dir = tempfile::tempdir().unwrap();
    let source = dir.path().join("source.sckpt");
    checkpoint(&source);
    let server = serve_checkpoint(&source, dir.path(), config()).unwrap();
    let (client, input) = UnixStream::pair().unwrap();
    let (entered, waiting) = mpsc::channel();
    let input = Observed {
        stream: input,
        entered,
        notified: AtomicBool::new(false),
    };
    let run = dir.path().to_owned();
    let (sent, received) = mpsc::channel();
    let proxy = std::thread::Builder::new()
        .name("proxy-handshake-eof-fixture".into())
        .spawn(move || {
            sent.send(sc_app::view::serving::rpc_proxy(&run, input, Vec::new()))
                .unwrap();
        })
        .unwrap();
    waiting.recv_timeout(Duration::from_secs(5)).unwrap();
    server.join().unwrap();
    let error = received
        .recv_timeout(Duration::from_secs(5))
        .unwrap()
        .unwrap_err();
    assert_eq!(error.kind, ErrorKind::Unavailable);
    assert_eq!(error.message, "server closed during client handshake");
    proxy.join().unwrap();
    drop(client);
}

#[test]
fn proxy_forwards_header_zero_null_id_parse_error_without_notification_rewrite() {
    use std::io::{Read, Write};
    let dir = tempfile::tempdir().unwrap();
    let source = dir.path().join("source.sckpt");
    checkpoint(&source);
    let server = serve_checkpoint(&source, dir.path(), config()).unwrap();
    let (mut client, input) = std::os::unix::net::UnixStream::pair().unwrap();
    client
        .set_read_timeout(Some(std::time::Duration::from_secs(5)))
        .unwrap();
    let output = input.try_clone().unwrap();
    let run = dir.path().to_owned();
    let proxy = std::thread::Builder::new()
        .name("proxy-recovery-fixture".into())
        .spawn(move || sc_app::view::serving::rpc_proxy(&run, input, output))
        .unwrap();
    let header = sc_view::frame::FrameHeader {
        kind: sc_view::frame::FrameKind::Json,
        request_id: 1,
        payload_bytes: 1,
    }
    .encode(&sc_view::limits::Limits::default())
    .unwrap();
    client.write_all(&header).unwrap();
    client.write_all(b"{").unwrap();
    let mut header = [0; 24];
    client.read_exact(&mut header).unwrap();
    let header =
        sc_view::frame::FrameHeader::decode(&header, &sc_view::limits::Limits::default()).unwrap();
    assert_eq!(header.request_id, 0);
    let mut body = vec![0; header.payload_bytes];
    client.read_exact(&mut body).unwrap();
    let error: serde_json::Value = serde_json::from_slice(&body).unwrap();
    assert!(error.get("id").unwrap().is_null());
    assert!(error.get("method").is_none());
    assert_eq!(error["error"]["code"], -32700);
    let hello = request(
        &mut client,
        2,
        "hello",
        serde_json::json!({"version":{"major":1,"minor":10}}),
    );
    assert_eq!(
        hello["result"]["status"]["session"],
        serde_json::to_value(server.session()).unwrap()
    );
    assert!(request(&mut client, 3, "acquire_latest", serde_json::json!({}))["result"].is_object());
    server.join().unwrap();
    proxy.join().unwrap().unwrap();
}

#[test]
fn discovery_rejects_symlinks_unknown_fields_and_stale_socket() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("session.json");
    symlink("missing", &path).unwrap();
    let error = discover(dir.path()).unwrap_err();
    assert_eq!(error.kind, ErrorKind::InvalidParams);
    assert!(error.message.contains("symlink"));
    std::fs::remove_file(&path).unwrap();
    let record = Discovery {
        schema: 1,
        protocol: Version::CURRENT,
        session: SessionId([1; 16]),
        socket: "session.sock".into(),
        pid: 1,
    };
    std::fs::write(&path, serde_json::to_vec(&record).unwrap()).unwrap();
    std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o600)).unwrap();
    let error = discover(dir.path()).unwrap_err();
    assert_eq!(error.kind, ErrorKind::Unavailable);
    assert!(error.message.contains("stale"));
    let mut value = serde_json::to_value(record).unwrap();
    value["extra"] = true.into();
    std::fs::write(&path, serde_json::to_vec(&value).unwrap()).unwrap();
    let error = discover(dir.path()).unwrap_err();
    assert_eq!(error.kind, ErrorKind::InvalidParams);
    assert!(error.message.contains("unknown field"));
}

#[test]
fn discovery_bounds_versions_socket_names_hardlinks_and_lock_symlinks() {
    let dir = tempfile::tempdir().unwrap();
    let source = dir.path().join("source.sckpt");
    checkpoint(&source);
    let server = serve_checkpoint(&source, dir.path(), config()).unwrap();
    let path = dir.path().join("session.json");
    let original = std::fs::read(&path).unwrap();
    for (field, value, expected_kind, detail) in [
        (
            "schema",
            serde_json::json!(2),
            ErrorKind::IncompatibleProtocol,
            "schema or protocol",
        ),
        (
            "protocol",
            serde_json::json!({"major":1,"minor":0}),
            ErrorKind::IncompatibleProtocol,
            "schema or protocol",
        ),
        (
            "socket",
            serde_json::json!("../foreign.sock"),
            ErrorKind::InvalidParams,
            "session.sock",
        ),
    ] {
        let mut value_record: serde_json::Value = serde_json::from_slice(&original).unwrap();
        value_record[field] = value;
        std::fs::write(&path, serde_json::to_vec(&value_record).unwrap()).unwrap();
        let error = discover(dir.path()).unwrap_err();
        assert_eq!(error.kind, expected_kind);
        assert!(error.message.contains(detail), "{error}");
    }
    std::fs::write(&path, vec![b' '; 4097]).unwrap();
    let error = discover(dir.path()).unwrap_err();
    assert_eq!(error.kind, ErrorKind::ResourceExhausted);
    assert_eq!(error.message, "discovery exceeds 4096 bytes");
    std::fs::write(&path, &original).unwrap();
    std::fs::hard_link(&path, dir.path().join("duplicate.json")).unwrap();
    let error = discover(dir.path()).unwrap_err();
    assert_eq!(error.kind, ErrorKind::InvalidParams);
    assert!(error.message.contains("singly linked"));
    std::fs::remove_file(dir.path().join("duplicate.json")).unwrap();
    std::fs::remove_file(dir.path().join("session.lock")).unwrap();
    symlink("missing", dir.path().join("session.lock")).unwrap();
    let error = discover(dir.path()).unwrap_err();
    assert_eq!(error.kind, ErrorKind::InvalidParams);
    assert_eq!(error.message, "session.lock is a symlink");
    server.join().unwrap();
}
