//! Real socket commands share one persistent Session and independent query workers.
#![cfg(unix)]
#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::disallowed_methods,
    reason = "bounded service fixtures"
)]
mod common;
use sc_api::{
    command::{Command, CommandKind, CommandMeta, Registry as _, Stability},
    diag::Diagnostic,
};
use sc_app::{
    BuildId,
    view::serving::{ServeConfig, serve_commands},
};
use sc_kernel::Ctx;
use sc_view::{
    frame::{Frame, FrameHeader, FrameKind, HEADER_BYTES, encode_frame},
    limits::Limits,
};
use serde_json::{Value, json};
use std::{
    io::{Read, Write},
    os::unix::{fs::PermissionsExt, net::UnixStream},
    sync::{
        Arc, Condvar, Mutex,
        atomic::{AtomicUsize, Ordering},
    },
    time::{Duration, Instant},
};
#[global_allocator]
static ALLOC: sc_alloc_probe::Counting = sc_alloc_probe::Counting::new();

#[derive(Default)]
struct Gate {
    state: Mutex<(bool, bool, usize)>,
    changed: Condvar,
}
impl Gate {
    fn entered(&self) {
        let deadline = Instant::now() + Duration::from_secs(10);
        let mut state = self.state.lock().unwrap();
        while !state.0 {
            assert!(Instant::now() < deadline, "command entry timeout");
            state = self
                .changed
                .wait_timeout(state, Duration::from_millis(10))
                .unwrap()
                .0;
        }
    }
    fn release(&self) {
        self.state.lock().unwrap().1 = true;
        self.changed.notify_all();
    }
}
struct Held(Arc<Gate>);
struct CountedHeld {
    inner: Held,
    schemas: Arc<AtomicUsize>,
    extra_schema_bytes: usize,
}
impl sc_api::command::ErasedCommand<Ctx> for CountedHeld {
    fn meta(&self) -> CommandMeta {
        sc_api::command::ErasedCommand::meta(&self.inner)
    }
    fn params_schema(&self) -> Value {
        self.schemas.fetch_add(1, Ordering::Relaxed);
        let mut schema = sc_api::command::ErasedCommand::params_schema(&self.inner);
        if self.extra_schema_bytes != 0 {
            schema["description"] = Value::String("s".repeat(self.extra_schema_bytes));
        }
        schema
    }
    fn output_schema(&self) -> Value {
        self.schemas.fetch_add(1, Ordering::Relaxed);
        sc_api::command::ErasedCommand::output_schema(&self.inner)
    }
    fn validate_json(&self, params: &Value) -> Result<(), Diagnostic> {
        sc_api::command::ErasedCommand::validate_json(&self.inner, params)
    }
    fn run_json(&self, ctx: &mut Ctx, params: Value) -> Result<Value, Diagnostic> {
        sc_api::command::ErasedCommand::run_json(&self.inner, ctx, params)
    }
}
#[derive(serde::Deserialize, schemars::JsonSchema)]
struct HeldParams {
    /// Whether to reject after changing the design.
    reject: bool,
    /// Complete result bytes, including cases larger than delivery admission.
    bytes: usize,
}
impl Command<Ctx> for Held {
    type Params = HeldParams;
    type Output = String;
    fn meta(&self) -> CommandMeta {
        CommandMeta::new(
            "c.held",
            "Hold a real command.",
            CommandKind::Mutation,
            Stability::Experimental,
            &[],
            &[],
        )
        .with_cancellable(true)
        .with_undoable(true)
        .with_stub_help()
    }
    fn run(&self, ctx: &mut Ctx, params: HeldParams) -> Result<String, Diagnostic> {
        let mut state = self.0.state.lock().unwrap();
        state.0 = true;
        state.2 += 1;
        self.0.changed.notify_all();
        while !state.1 {
            state = self.0.changed.wait(state).unwrap();
        }
        drop(state);
        ctx.env.job.check()?;
        ctx.env.events.metric(None, "held.zero", -0.0);
        for iter in 0..u32::try_from(params.bytes).unwrap() {
            ctx.env
                .events
                .metric(Some(iter), "held.\"\\\n雪", f64::from(iter));
        }
        let mut txn = ctx.db.begin();
        txn.add_module("command_module");
        let _ = txn.commit("held mutation");
        if params.reject {
            return Err(Diagnostic::new(
                sc_api::diag::API0001,
                "deliberate command rejection",
            ));
        }
        Ok("x".repeat(params.bytes))
    }
}
fn send(socket: &mut UnixStream, id: u64, method: &str, params: Value) {
    let payload = serde_json::to_vec(
        &json!({"jsonrpc":"2.0","id":id.to_string(),"method":method,"params":params}),
    )
    .unwrap();
    drop(params);
    socket
        .write_all(
            &encode_frame(
                &Frame {
                    kind: FrameKind::Json,
                    request_id: id,
                    payload,
                },
                &Limits::default(),
            )
            .unwrap(),
        )
        .unwrap();
}
fn reply(socket: &mut UnixStream, id: u64) -> Value {
    let mut header = [0; HEADER_BYTES];
    socket.read_exact(&mut header).unwrap();
    let header = FrameHeader::decode(&header, &Limits::default()).unwrap();
    assert_eq!(header.request_id, id);
    let mut bytes = vec![0; header.payload_bytes];
    socket.read_exact(&mut bytes).unwrap();
    serde_json::from_slice(&bytes).unwrap()
}
fn decoded_reply(
    socket: &mut UnixStream,
    decoder: &mut sc_view::client::ResponseDecoder,
    id: u64,
) -> sc_view::client::ViewReply {
    let mut header = [0; HEADER_BYTES];
    socket.read_exact(&mut header).unwrap();
    let parsed = FrameHeader::decode(&header, &Limits::default()).unwrap();
    assert_eq!(parsed.request_id, id);
    assert_eq!(&header[4..8], &[1, 0, 0, 0]);
    let mut wire = header.to_vec();
    wire.resize(HEADER_BYTES + parsed.payload_bytes, 0);
    socket.read_exact(&mut wire[HEADER_BYTES..]).unwrap();
    let mut responses = decoder.feed(&wire).unwrap();
    assert_eq!(responses.len(), 1);
    let (request, response) = responses.pop().unwrap();
    assert_eq!(request, sc_view::RequestId(id));
    response.unwrap()
}
fn attach(run: &std::path::Path) -> (UnixStream, Value) {
    let mut socket = UnixStream::connect(run.join("session.sock")).unwrap();
    socket
        .set_read_timeout(Some(Duration::from_secs(10)))
        .unwrap();
    send(
        &mut socket,
        1,
        "hello",
        json!({"version":{"major":1,"minor":4}}),
    );
    let hello = reply(&mut socket, 1);
    assert_eq!(hello["result"]["status"]["readiness"], "ready");
    (socket, hello["result"]["status"]["key"].clone())
}
struct Fixture {
    server: sc_app::view::serving::CheckpointServer,
    directory: tempfile::TempDir,
    gate: Arc<Gate>,
    schemas: Arc<AtomicUsize>,
}
impl Fixture {
    fn run(&self) -> std::path::PathBuf {
        self.directory.path().join("discovery")
    }
    fn new(json_bytes: Option<u64>) -> Self {
        Self::try_new(json_bytes).unwrap()
    }
    fn try_new(json_bytes: Option<u64>) -> Result<Self, sc_app::view::serving::ServeError> {
        Self::try_schema(json_bytes, 0)
    }
    fn try_schema(
        json_bytes: Option<u64>,
        extra_schema_bytes: usize,
    ) -> Result<Self, sc_app::view::serving::ServeError> {
        Self::try_policy(json_bytes, extra_schema_bytes, 1)
    }
    fn try_policy(
        json_bytes: Option<u64>,
        extra_schema_bytes: usize,
        lease_per_client: u64,
    ) -> Result<Self, sc_app::view::serving::ServeError> {
        let directory = tempfile::Builder::new()
            .prefix("scc-")
            .tempdir_in("/tmp")
            .unwrap();
        let run = directory.path().join("discovery");
        std::fs::create_dir(&run).unwrap();
        std::fs::set_permissions(&run, std::fs::Permissions::from_mode(0o700)).unwrap();
        let checkpoint = directory.path().join("input.sckpt");
        let build: BuildId = common::build();
        let mut db = sc_db::Db::new();
        if lease_per_client == 2 {
            let mut tx = db.begin();
            let top = tx.add_module("transport_top");
            let unit = tx.add_module("transport_unit");
            tx.add_inst("transport_instance", top, sc_db::MasterRef::Module(unit))
                .unwrap();
            tx.set_top(Some(top)).unwrap();
            tx.set_die(Some(sc_core::geom::Rect::new(
                sc_core::geom::Point { x: 10, y: 20 },
                sc_core::geom::Point { x: 70, y: 90 },
            )))
            .unwrap();
            let _ = tx.commit("transport fixture");
        }
        sc_db::checkpoint::write(
            &db,
            sc_db::checkpoint::CheckpointHash::root(b"command"),
            &sc_app::store::tool_version(&build, &sc_worker::Workers::default()),
            sc_api::fact::FactSet::new(),
            &checkpoint,
        )
        .unwrap();
        let gate = Arc::new(Gate::default());
        let schemas = Arc::new(AtomicUsize::new(0));
        let registry = common::registry_with(|registry| {
            registry.add(Box::new(CountedHeld {
                inner: Held(Arc::clone(&gate)),
                schemas: Arc::clone(&schemas),
                extra_schema_bytes,
            }));
        });
        let (config, _) = ServeConfig::resolve(
            sc_view::limits::LimitConfig {
                json_bytes,
                lease_per_client: Some(lease_per_client),
                ..Default::default()
            },
            Some(1),
            Some(1),
        )
        .unwrap();
        let (server, notes) = serve_commands(
            &checkpoint,
            &run,
            config,
            registry,
            common::opts(),
            Some(&directory.path().join("work")),
            None,
        )?;
        assert!(
            notes
                .iter()
                .any(|diagnostic| diagnostic.code().as_str() == "APP1107"
                    && diagnostic.message.contains("200 accepted commands"))
        );
        Ok(Self {
            server,
            directory,
            gate,
            schemas,
        })
    }
}
#[test]
fn actual_service_worker_pin_mismatch_warns_or_refuses_before_readiness() {
    let dir = tempfile::Builder::new()
        .prefix("scw-")
        .tempdir_in("/tmp")
        .unwrap();
    let workers = |version: &str| {
        let path = dir.path().join(format!("workers-{version}.json"));
        std::fs::write(&path, serde_json::to_vec(&json!({"format":1,"workers":{"sat":{"path":"/opt/sat","version":version,"blake3":"cd".repeat(32)}}})).unwrap()).unwrap();
        sc_worker::Workers::from_manifest(&path).unwrap()
    };
    let build = common::build();
    let original = sc_app::store::tool_version(&build, &workers("1"));
    let current = sc_app::store::tool_version(&build, &workers("2"));
    assert_ne!(original, current);
    let checkpoint = dir.path().join("input.sckpt");
    sc_db::checkpoint::write(
        &sc_db::Db::new(),
        sc_db::checkpoint::CheckpointHash::root(b"pins"),
        &original,
        sc_api::fact::FactSet::new(),
        &checkpoint,
    )
    .unwrap();
    let input = std::fs::read(&checkpoint).unwrap();
    for hermetic in [false, true] {
        let run = dir.path().join(if hermetic { "strict" } else { "normal" });
        std::fs::create_dir(&run).unwrap();
        std::fs::set_permissions(&run, std::fs::Permissions::from_mode(0o700)).unwrap();
        let mut opts = common::opts();
        opts.workers = workers("2");
        opts.hermetic = hermetic;
        let (config, _) =
            ServeConfig::resolve(sc_view::limits::LimitConfig::default(), Some(1), Some(1))
                .unwrap();
        let result = serve_commands(
            &checkpoint,
            &run,
            config,
            common::registry(),
            opts,
            None,
            Some(200),
        );
        let message = format!(
            "the checkpoint for step `session_input.initial` was written by `{original}`, this run is `{current}`"
        );
        if hermetic {
            let error = result.err().unwrap();
            let sc_app::view::serving::ServeError::Diagnostic(error) = error else {
                panic!("expected loader diagnostic")
            };
            assert_eq!(error.code().as_str(), "APP0605");
            assert_eq!(error.message, message);
            assert!(!run.join("session.sock").exists());
            assert!(!run.join("session.json").exists());
        } else {
            let (server, notes) = result.unwrap();
            let note = notes
                .iter()
                .find(|note| note.code().as_str() == "APP0603")
                .unwrap();
            assert_eq!(note.message, message);
            let (socket, key) = attach(&run);
            assert!(
                key.is_object(),
                "successful checked bootstrap has legitimate readiness"
            );
            drop(socket);
            server.join().unwrap();
        }
        assert_eq!(std::fs::read(&checkpoint).unwrap(), input);
    }
}
#[test]
#[allow(
    clippy::too_many_lines,
    reason = "one source-to-terminal witness covers read-only acceptance, recovery and source immutability"
)]
fn source_place_check_metrics_reach_raw_terminal_with_actual_authority() {
    use sc_api::{
        fact::{Fact, FactSet},
        knob::Knobs,
    };
    use sc_libbuild::{LibFitKnobs, LibSyntheticKnobs};
    use sc_view::{
        client::{ResponseDecoder, ViewReply},
        request::{CommandRequest, Hello, Request, Version},
        response::{CommandOutcome, CommandRecovery, CommandReportAvailability},
    };
    let directory = tempfile::tempdir().unwrap();
    let build = common::build();
    let registry = Arc::new(sc_app::Registry::standard(&build).unwrap());
    let mut ctx = Ctx::new(sc_db::Db::new());
    for def in LibFitKnobs::defs()
        .into_iter()
        .chain(LibSyntheticKnobs::defs())
    {
        ctx.env.knobs.insert(def.name, def.default);
    }
    let source = sc_io::testdata::bookshelf_tiny();
    let path = |extension: &str| source.join(format!("tiny.{extension}"));
    registry
        .command("io.read_bookshelf")
        .unwrap()
        .run_json(
            &mut ctx,
            json!({
                "nodes":path("nodes"), "nets":path("nets"), "pl":path("pl"), "scl":path("scl"),
                "wts":path("wts"), "sclib":directory.path().join("tiny.sclib")
            }),
        )
        .unwrap();
    let checkpoint = directory.path().join("input.sckpt");
    sc_db::checkpoint::write(
        &ctx.db,
        sc_db::checkpoint::CheckpointHash::root(b"metrics"),
        &sc_app::store::tool_version(&build, &sc_worker::Workers::default()),
        FactSet::from_iter([Fact::Library, Fact::Netlist, Fact::Floorplan, Fact::Placed]),
        &checkpoint,
    )
    .unwrap();
    let input = std::fs::read(&checkpoint).unwrap();
    let run = directory.path().join("discovery");
    std::fs::create_dir(&run).unwrap();
    std::fs::set_permissions(&run, std::fs::Permissions::from_mode(0o700)).unwrap();
    let (config, _) =
        ServeConfig::resolve(sc_view::limits::LimitConfig::default(), Some(1), Some(1)).unwrap();
    // No Work directory: this is the actual DesignReadOnly command path.
    let (server, _) = serve_commands(
        &checkpoint,
        &run,
        config,
        registry,
        common::opts(),
        None,
        Some(200),
    )
    .unwrap();
    let mut socket = UnixStream::connect(run.join("session.sock")).unwrap();
    socket
        .set_read_timeout(Some(Duration::from_secs(10)))
        .unwrap();
    let mut decoder = ResponseDecoder::new(Limits::default()).unwrap();
    decoder
        .expect(
            sc_view::RequestId(1),
            &Request::Hello(Hello {
                version: Version::CURRENT,
            }),
        )
        .unwrap();
    send(&mut socket, 1, "hello", json!({"version":Version::CURRENT}));
    let ViewReply::Hello(hello) = decoded_reply(&mut socket, &mut decoder, 1) else {
        panic!("expected hello")
    };
    let key = hello.status.key.unwrap();
    drop(hello);
    for (id, require, outcome, code, message) in [
        (
            2,
            "report",
            CommandOutcome::Accepted,
            "PLC0107",
            "placement not legal yet: orientation 1",
        ),
        (
            3,
            "legal",
            CommandOutcome::Rejected,
            "PLC0105",
            "orientation: 1 found; first: a5 is FS, the row at y 2 is N",
        ),
    ] {
        decoder
            .expect(
                sc_view::RequestId(id),
                &Request::CommandRequest(CommandRequest {
                    expected: key,
                    registry_id: "place.check".into(),
                    params: json!({"require":require}),
                    knob_overrides: std::collections::BTreeMap::default(),
                }),
            )
            .unwrap();
        send(
            &mut socket,
            id,
            "command_request",
            json!({"expected":key,"registry_id":"place.check","params":{"require":require},"knob_overrides":{}}),
        );
        let ViewReply::Command(response) = decoded_reply(&mut socket, &mut decoder, id) else {
            panic!("expected command")
        };
        assert_eq!(response.outcome, outcome);
        assert_eq!(
            response.recovery,
            if require == "legal" {
                CommandRecovery::Restored
            } else {
                CommandRecovery::NotNeeded
            }
        );
        let expected_key = if require == "legal" {
            sc_view::ViewKey {
                epoch: key.epoch + 1,
                ..key
            }
        } else {
            key
        };
        assert_eq!(response.key, Some(expected_key));
        assert_eq!(
            response.readiness,
            if require == "legal" {
                sc_view::response::Readiness::RecoveryBaselinePending
            } else {
                sc_view::response::Readiness::Ready
            }
        );
        let CommandReportAvailability::Available { data } = response.decode_report().unwrap()
        else {
            panic!("expected complete report")
        };
        // Source pin coordinates give per-net HPWL 10+4+4+4+6+10+4+11=53 DBU.
        // tiny.scl has north rows; only a5 is FS. No other violations occur.
        let step = format!("session_command.c{}", id - 1);
        let expected = [
            ("place.hpwl.dbu", 53.0), ("place.hpwl.um", 53.0),
            ("place.violations.fixed_moved", 0.0), ("place.violations.outside_rows", 0.0),
            ("place.violations.off_grid", 0.0), ("place.violations.overlap", 0.0),
            ("place.violations.orientation", 1.0), ("place.violations.truncated", 0.0),
        ].into_iter().enumerate().map(|(seq,(name,value))| json!({"step":step,"seq":seq,"iter":null,"name":name,"value":value})).collect::<Vec<_>>();
        assert_eq!(
            serde_json::to_value(&data.metrics).unwrap(),
            json!(expected)
        );
        assert_eq!(
            serde_json::from_str::<Value>(response.raw_metrics().unwrap()).unwrap(),
            json!(expected)
        );
        assert_eq!(data.diagnostics[0].code().as_str(), code);
        assert_eq!(data.diagnostics[0].message, message);
        if require == "report" {
            assert_eq!(data.output["hpwl_dbu"], 53.0);
        } else {
            assert_eq!(data.output, Value::Null);
        }
    }
    assert_eq!(std::fs::read(&checkpoint).unwrap(), input);
    drop(socket);
    server.join().unwrap();
}
#[test]
fn insufficient_fixed_receipt_refuses_service_startup() {
    let error = Fixture::try_new(Some(1)).err().unwrap();
    let sc_app::view::serving::ServeError::View(error) = error else {
        panic!("expected service capacity refusal")
    };
    assert_eq!(error.kind, sc_view::error::ErrorKind::InvalidParams);
    assert!(error.message.contains("command terminal receipt requires"));
    let receipt: u64 = error
        .message
        .split_whitespace()
        .nth(4)
        .unwrap()
        .parse()
        .unwrap();
    let error = Fixture::try_new(Some(receipt - 1)).err().unwrap();
    assert!(
        error
            .to_string()
            .contains(&format!("requires {receipt} JSON bytes"))
    );
}
#[test]
fn held_command_is_busy_globally_and_queries_remain_independent() {
    let fixture = Fixture::new(None);
    let (mut first, key) = attach(&fixture.run());
    let (mut second, _) = attach(&fixture.run());
    send(&mut second, 2, "acquire_latest", json!({}));
    let lease = reply(&mut second, 2)["result"].clone();
    send(
        &mut first,
        2,
        "command_request",
        json!({"expected":key,"registry_id":"c.held","params":{"reject":false,"bytes":4},"knob_overrides":{}}),
    );
    fixture.gate.entered();
    send(
        &mut second,
        3,
        "command_request",
        json!({"expected":key,"registry_id":"c.held","params":{"reject":false,"bytes":4},"knob_overrides":{}}),
    );
    let busy = reply(&mut second, 3);
    assert_eq!(busy["error"]["data"]["kind"], "busy");
    send(&mut second, 4, "session_status", json!({}));
    let status = reply(&mut second, 4);
    assert_eq!(status["result"]["activity"], "busy");
    assert_eq!(status["result"]["key"], key);
    send(
        &mut second,
        5,
        "hierarchy_query",
        json!({"lease":lease["lease"],"key":lease["key"],"parent":null,"limit":4,"cursor":null}),
    );
    let query = reply(&mut second, 5);
    assert_eq!(query["error"]["data"]["kind"], "unavailable");
    assert!(query["error"]["message"].as_str().unwrap().contains("top"));
    send(&mut first, 3, "cancel_query", json!({"request":2}));
    let cancelled = reply(&mut first, 3);
    assert_eq!(cancelled["result"], false, "{cancelled}");
    fixture.gate.release();
    let accepted = reply(&mut first, 2);
    assert_eq!(accepted["result"]["outcome"], "accepted", "{accepted}");
    assert_eq!(accepted["result"]["recovery"], "not_needed");
    assert_eq!(accepted["result"]["report"]["data"]["output"], "xxxx");
    assert_eq!(
        accepted["result"]["report"]["data"]["metrics"],
        json!([
            {"step":"session_command.c1","seq":0,"iter":null,"name":"held.zero","value":0.0},
            {"step":"session_command.c1","seq":1,"iter":0,"name":"held.\"\\\n雪","value":0.0},
            {"step":"session_command.c1","seq":2,"iter":1,"name":"held.\"\\\n雪","value":1.0},
            {"step":"session_command.c1","seq":3,"iter":2,"name":"held.\"\\\n雪","value":2.0},
            {"step":"session_command.c1","seq":4,"iter":3,"name":"held.\"\\\n雪","value":3.0}
        ])
    );
    assert_eq!(fixture.gate.state.lock().unwrap().2, 1);
    drop(first);
    drop(second);
    fixture.server.join().unwrap();
}
#[test]
fn two_owned_socket_leases_keep_real_geometry_and_held_command_delivery_independent() {
    let fixture = Fixture::try_policy(None, 0, 2).unwrap();
    let (mut socket, key) = attach(&fixture.run());
    let mut leases = Vec::new();
    for id in [2, 3] {
        send(&mut socket, id, "acquire_latest", json!({}));
        let response = reply(&mut socket, id);
        assert!(response["error"].is_null(), "{response}");
        assert_eq!(response["result"]["key"], key);
        leases.push(response["result"].clone());
    }
    assert_ne!(leases[0]["lease"], leases[1]["lease"]);
    send(
        &mut socket,
        4,
        "command_request",
        json!({"expected":key,"registry_id":"c.held","params":{"reject":false,"bytes":4},"knob_overrides":{}}),
    );
    fixture.gate.entered();
    send(
        &mut socket,
        5,
        "tile_query",
        json!({"lease":leases[0]["lease"],"key":key,"rect":{"lo":{"x":0,"y":0},"hi":{"x":100,"y":100}},"lod":2,"layers":["die"],"max_records":8}),
    );
    let metadata = reply(&mut socket, 5);
    assert_eq!(metadata["result"]["key"], key);
    let mut header = [0; HEADER_BYTES];
    socket.read_exact(&mut header).unwrap();
    let header = FrameHeader::decode(&header, &Limits::default()).unwrap();
    assert_eq!(header.kind, FrameKind::Tile);
    assert_eq!(header.request_id, 5);
    let mut bytes = vec![0; header.payload_bytes];
    socket.read_exact(&mut bytes).unwrap();
    let tile = sc_view::tile::decode_tile(&bytes, &Limits::default()).unwrap();
    assert_eq!(serde_json::to_value(tile.key).unwrap(), key);
    assert_eq!(tile.records[0].coordinates, [10, 20, 70, 90]);
    send(
        &mut socket,
        6,
        "release_lease",
        json!({"lease":leases[0]["lease"],"key":key}),
    );
    assert!(reply(&mut socket, 6)["error"].is_null());
    send(
        &mut socket,
        7,
        "properties_query",
        json!({"lease":leases[1]["lease"],"key":key,"object":{"kind":"instance","raw":0},"limit":8,"cursor":null}),
    );
    let properties = reply(&mut socket, 7);
    assert_eq!(properties["result"]["key"], key);
    assert_eq!(
        properties["result"]["data"]["properties"][0],
        json!({"property":"name","value":"transport_instance"})
    );
    send(&mut socket, 8, "session_status", json!({}));
    assert_eq!(reply(&mut socket, 8)["result"]["activity"], "busy");
    send(
        &mut socket,
        9,
        "registry_describe",
        json!({"session":key["session"],"registry_id":"c.held"}),
    );
    assert_eq!(reply(&mut socket, 9)["result"]["registry_id"], "c.held");
    fixture.gate.release();
    let terminal = reply(&mut socket, 4);
    assert_eq!(terminal["result"]["outcome"], "accepted");
    assert_eq!(terminal["result"]["report"]["data"]["output"], "xxxx");
    send(
        &mut socket,
        10,
        "renew_lease",
        json!({"lease":leases[1]["lease"],"key":key}),
    );
    assert!(reply(&mut socket, 10)["error"].is_null());
    drop(socket);
    fixture.server.join().unwrap();
}
#[test]
fn accepted_oversized_report_keeps_truthful_prepaid_receipt() {
    let fixture = Fixture::new(Some(2048));
    let (mut socket, key) = attach(&fixture.run());
    fixture.gate.release();
    send(
        &mut socket,
        2,
        "command_request",
        json!({"expected":key,"registry_id":"c.held","params":{"reject":false,"bytes":10_000},"knob_overrides":{}}),
    );
    let accepted = reply(&mut socket, 2);
    assert_eq!(accepted["result"]["outcome"], "accepted", "{accepted}");
    assert_eq!(accepted["result"]["recovery"], "not_needed");
    assert_eq!(
        accepted["result"]["report"],
        json!({"availability":"unavailable","reason":"resource_exhausted"})
    );
    assert_ne!(accepted["result"]["key"], key);
    assert!(
        fixture
            .directory
            .path()
            .join("work/checkpoints/session_command.c1.sckpt")
            .is_file()
    );
    drop(socket);
    fixture.server.join().unwrap();
}
#[test]
fn oversized_final_metrics_preserve_accepted_or_recovered_authority() {
    for reject in [false, true] {
        let fixture = Fixture::new(Some(2048));
        let (mut socket, key) = attach(&fixture.run());
        fixture.gate.release();
        send(
            &mut socket,
            2,
            "command_request",
            json!({"expected":key,"registry_id":"c.held","params":{"reject":reject,"bytes":128},"knob_overrides":{}}),
        );
        let terminal = reply(&mut socket, 2)["result"].clone();
        assert_eq!(
            terminal["outcome"],
            if reject { "rejected" } else { "accepted" }
        );
        assert_eq!(
            terminal["recovery"],
            if reject { "restored" } else { "not_needed" }
        );
        assert_eq!(
            terminal["readiness"],
            if reject {
                "recovery_baseline_pending"
            } else {
                "ready"
            }
        );
        // Output alone is only 130 encoded bytes. The 129 real metric rows
        // overflow the unchanged 2048-byte admitted terminal backing.
        assert_eq!(
            terminal["report"],
            json!({"availability":"unavailable","reason":"resource_exhausted"})
        );
        send(&mut socket, 3, "session_status", json!({}));
        let status = reply(&mut socket, 3)["result"].clone();
        assert_eq!(terminal["key"], status["key"]);
        assert_eq!(terminal["readiness"], status["readiness"]);
        assert_eq!(
            fixture
                .directory
                .path()
                .join("work/checkpoints/session_command.c1.sckpt")
                .is_file(),
            !reject
        );
        drop(socket);
        fixture.server.join().unwrap();
    }
}
#[test]
fn cancel_command_requests_engine_recovery_and_disconnect_keeps_real_status() {
    for disconnect in [false, true] {
        let fixture = Fixture::new(None);
        let (mut socket, key) = attach(&fixture.run());
        let (mut observer, _) = attach(&fixture.run());
        send(
            &mut socket,
            2,
            "command_request",
            json!({"expected":key,"registry_id":"c.held","params":{"reject":false,"bytes":4},"knob_overrides":{}}),
        );
        fixture.gate.entered();
        if disconnect {
            socket.shutdown(std::net::Shutdown::Both).unwrap();
        } else {
            send(&mut socket, 3, "cancel_command", json!({"request":2}));
            assert_eq!(reply(&mut socket, 3)["result"]["state"], "requested");
        }
        // A status observation waits for scheduler progress, independently of held engine work.
        send(&mut observer, 2, "session_status", json!({}));
        assert_eq!(reply(&mut observer, 2)["result"]["activity"], "busy");
        fixture.gate.release();
        if !disconnect {
            let terminal = reply(&mut socket, 2);
            assert_eq!(terminal["result"]["outcome"], "rejected", "{terminal}");
            assert_eq!(terminal["result"]["recovery"], "restored");
            assert_eq!(terminal["result"]["report"]["data"]["metrics"], json!([]));
            assert_eq!(
                terminal["result"]["report"]["data"]["diagnostics"][0]["code"],
                "KRN0003"
            );
        }
        drop(socket);
        let mut id = 3;
        loop {
            send(&mut observer, id, "session_status", json!({}));
            let status = reply(&mut observer, id);
            if status["result"]["activity"] == "idle" {
                assert_ne!(status["result"]["readiness"], "invalid_current");
                break;
            }
            id += 1;
            assert!(id < 100, "command did not finish after release");
        }
        assert!(
            !fixture
                .directory
                .path()
                .join("work/checkpoints/session_command.c1.sckpt")
                .exists()
        );
        drop(observer);
        fixture.server.join().unwrap();
    }
}
#[test]
fn registered_diagnostics_and_registry_schemas_are_complete() {
    let fixture = Fixture::new(None);
    let (mut socket, key) = attach(&fixture.run());
    fixture.gate.release();
    let session = key["session"].clone();
    send(
        &mut socket,
        2,
        "registry_list",
        json!({"session":session,"limit":1024,"cursor":null}),
    );
    let listed = reply(&mut socket, 2);
    assert!(
        listed["result"]["commands"]
            .as_array()
            .unwrap()
            .iter()
            .any(|row| row["registry_id"] == "c.held" && row["cancellable"] == true)
    );
    send(
        &mut socket,
        3,
        "registry_describe",
        json!({"session":session,"registry_id":"c.held"}),
    );
    let described = reply(&mut socket, 3);
    assert_eq!(
        described["result"]["params_schema"],
        sc_api::command::ErasedCommand::params_schema(&Held(Arc::clone(&fixture.gate)))
    );
    assert_eq!(
        described["result"]["output_schema"],
        sc_api::command::ErasedCommand::output_schema(&Held(Arc::clone(&fixture.gate)))
    );
    assert_eq!(
        described["result"]["params_schema"]["required"],
        json!(["reject", "bytes"])
    );
    assert_eq!(described["result"]["metadata"]["kind"], "mutation");
    send(
        &mut socket,
        4,
        "command_request",
        json!({"expected":key,"registry_id":"c.held","params":{"bytes":0},"knob_overrides":{}}),
    );
    let rejected = reply(&mut socket, 4);
    assert_eq!(rejected["result"]["outcome"], "rejected");
    assert_eq!(rejected["result"]["recovery"], "not_needed");
    assert_eq!(
        rejected["result"]["report"]["data"]["diagnostics"][0]["code"],
        "API0001"
    );
    assert!(
        rejected["result"]["report"]["data"]["diagnostics"][0]["message"]
            .as_str()
            .unwrap()
            .contains("reject")
    );
    assert_eq!(fixture.gate.state.lock().unwrap().2, 0);
    assert_eq!(rejected["result"]["report"]["data"]["metrics"], json!([]));
    send(
        &mut socket,
        5,
        "command_request",
        json!({"expected":key,"registry_id":"c.held","params":{"reject":false,"bytes":0},"knob_overrides":[]}),
    );
    let malformed = reply(&mut socket, 5);
    assert_eq!(malformed["error"]["data"]["kind"], "invalid_params");
    assert!(
        malformed["error"]["message"]
            .as_str()
            .unwrap()
            .contains("knob_overrides must be an object")
    );
    assert_eq!(fixture.gate.state.lock().unwrap().2, 0);
    drop(socket);
    fixture.server.join().unwrap();
}

#[test]
fn runtime_descriptor_request_allocates_only_bounded_wire_backing() {
    let fixture = Fixture::try_schema(None, 512_000).unwrap();
    let after_bootstrap = fixture.schemas.load(Ordering::Relaxed);
    let (mut socket, key) = attach(&fixture.run());
    let request = serde_json::to_vec(&json!({"jsonrpc":"2.0","id":"2","method":"registry_describe","params":{"session":key["session"],"registry_id":"c.held"}})).unwrap();
    let request = encode_frame(
        &Frame {
            kind: FrameKind::Json,
            request_id: 2,
            payload: request,
        },
        &Limits::default(),
    )
    .unwrap();
    // Count all threads after trusted bootstrap. Do not parse a caller-owned schema tree.
    ALLOC.reset();
    socket.write_all(&request).unwrap();
    let mut header = [0; HEADER_BYTES];
    socket.read_exact(&mut header).unwrap();
    let header = FrameHeader::decode(&header, &Limits::default()).unwrap();
    assert_eq!(header.request_id, 2);
    let mut payload = vec![0; header.payload_bytes];
    socket.read_exact(&mut payload).unwrap();
    let total = ALLOC.total();
    let largest = ALLOC.largest();
    assert!(payload.starts_with(b"{\"jsonrpc\":\"2.0\",\"id\":\"2\",\"result\":"));
    assert!(payload.len() > 512_000);
    assert_eq!(fixture.schemas.load(Ordering::Relaxed), after_bootstrap);
    assert!(
        total < 2 * payload.len() + 65_536,
        "runtime descriptor allocated extra schema backing: total={total}, payload={}",
        payload.len()
    );
    assert!(
        largest <= payload.len() + HEADER_BYTES,
        "unexpected runtime allocation {largest}"
    );
    eprintln!(
        "runtime descriptor input={}, all-thread requested total={total}, largest={largest}; bootstrap excluded, server output plus caller receive included",
        payload.len()
    );
    drop(payload);
    drop(socket);
    fixture.server.join().unwrap();
}
#[test]
fn schema_generators_never_run_after_bootstrap_across_reconnect_and_busy() {
    let fixture = Fixture::new(None);
    let after_bootstrap = fixture.schemas.load(Ordering::Relaxed);
    assert!(after_bootstrap >= 2);
    let (mut held, key) = attach(&fixture.run());
    send(
        &mut held,
        2,
        "command_request",
        json!({"expected":key,"registry_id":"c.held","params":{"reject":false,"bytes":0},"knob_overrides":{}}),
    );
    fixture.gate.entered();
    for _ in 0..2 {
        let (mut socket, _) = attach(&fixture.run());
        send(
            &mut socket,
            2,
            "registry_list",
            json!({"session":key["session"],"limit":1024,"cursor":null}),
        );
        let rows = reply(&mut socket, 2)["result"]["commands"]
            .as_array()
            .unwrap()
            .clone();
        for (index, row) in rows.iter().enumerate() {
            let id = index as u64 + 3;
            send(
                &mut socket,
                id,
                "registry_describe",
                json!({"session":key["session"],"registry_id":row["registry_id"]}),
            );
            let description = reply(&mut socket, id);
            assert_eq!(
                description["result"]["registry_id"], row["registry_id"],
                "{description}"
            );
        }
        drop(socket);
    }
    assert_eq!(fixture.schemas.load(Ordering::Relaxed), after_bootstrap);
    fixture.gate.release();
    assert_eq!(reply(&mut held, 2)["result"]["outcome"], "accepted");
    drop(held);
    fixture.server.join().unwrap();
}

#[test]
fn oversized_schema_is_a_fixed_exhausted_entry_without_regeneration() {
    let fixture = Fixture::try_schema(Some(2048), 10_000).unwrap();
    let after_bootstrap = fixture.schemas.load(Ordering::Relaxed);
    let (mut socket, key) = attach(&fixture.run());
    for id in 2..5 {
        send(
            &mut socket,
            id,
            "registry_describe",
            json!({"session":key["session"],"registry_id":"c.held"}),
        );
        let refused = reply(&mut socket, id);
        assert_eq!(refused["error"]["data"]["kind"], "resource_exhausted");
        assert!(
            refused["error"]["message"]
                .as_str()
                .unwrap()
                .contains("at bootstrap")
        );
        assert!(refused.get("result").is_none());
    }
    assert_eq!(fixture.schemas.load(Ordering::Relaxed), after_bootstrap);
    drop(socket);
    fixture.server.join().unwrap();
}
