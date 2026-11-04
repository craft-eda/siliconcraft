//! Real socket commands share one persistent Session and independent query workers.
#![cfg(unix)]
#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::disallowed_methods,
    reason = "bounded service fixtures"
)]
#[path = "it/common/mod.rs"]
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
struct FactOnly(bool);
impl Command<Ctx> for FactOnly {
    type Params = common::NoParams;
    type Output = ();
    fn meta(&self) -> CommandMeta {
        CommandMeta::new(
            if self.0 { "c.fact" } else { "c.barrier" },
            "Provide a fact without a transaction.",
            CommandKind::Mutation,
            Stability::Experimental,
            &[],
            &[],
        )
        .with_undoable(self.0)
        .with_facts(&[], &[sc_api::fact::Fact::Constraints], &[])
        .with_stub_help()
    }
    fn run(&self, _: &mut Ctx, _: Self::Params) -> Result<(), Diagnostic> {
        Ok(())
    }
}
struct FactConsumer;
impl Command<Ctx> for FactConsumer {
    type Params = common::NoParams;
    type Output = ();
    fn meta(&self) -> CommandMeta {
        CommandMeta::new(
            "c.consumer",
            "Require the accepted fact.",
            CommandKind::Query,
            Stability::Experimental,
            &[],
            &[],
        )
        .with_facts(&[sc_api::fact::Fact::Constraints], &[], &[])
        .with_stub_help()
    }
    fn run(&self, _: &mut Ctx, _: Self::Params) -> Result<(), Diagnostic> {
        Ok(())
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
        json!({"version":{"major":1,"minor":10}}),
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
        Self::try_mode(json_bytes, extra_schema_bytes, lease_per_client, true)
    }
    fn try_mode(
        json_bytes: Option<u64>,
        extra_schema_bytes: usize,
        lease_per_client: u64,
        live: bool,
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
            registry.add(Box::new(FactOnly(true)));
            registry.add(Box::new(FactOnly(false)));
            registry.add(Box::new(FactConsumer));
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
            live.then(|| directory.path().join("work")).as_deref(),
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
        json!({"lease":leases[0]["lease"],"key":key,"rect":{"lo":{"x":0,"y":0},"hi":{"x":100,"y":100}},"lod":2,"min_area":0,"bounds":"clipped","layers":["die"],"max_records":8}),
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
        assert_eq!(terminal["command_state"], status["command_state"]);
        assert_eq!(terminal["command_state"]["view"], terminal["key"]);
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
        let deadline = Instant::now() + Duration::from_secs(10);
        loop {
            send(&mut observer, id, "session_status", json!({}));
            let status = reply(&mut observer, id);
            if status["result"]["activity"] == "idle" {
                assert_ne!(status["result"]["readiness"], "invalid_current");
                break;
            }
            assert_eq!(status["result"]["activity"], "busy", "{status}");
            assert!(
                Instant::now() < deadline,
                "command did not finish after release (disconnect={disconnect}): {status}"
            );
            id += 1;
            std::thread::yield_now();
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

#[test]
fn live_whole_command_undo_and_redo_use_the_serialized_writer() {
    let fixture = Fixture::new(None);
    fixture.gate.release();
    let (mut socket, key) = attach(&fixture.run());
    send(
        &mut socket,
        2,
        "command_request",
        json!({"expected":key,"registry_id":"c.held","params":{"reject":false,"bytes":0},"knob_overrides":{}}),
    );
    assert_eq!(reply(&mut socket, 2)["result"]["outcome"], "accepted");
    send(&mut socket, 3, "session_status", json!({}));
    let status = reply(&mut socket, 3)["result"].clone();
    send(
        &mut socket,
        4,
        "undo",
        json!({"expected":status["command_state"]}),
    );
    let undone = reply(&mut socket, 4);
    assert_eq!(undone["result"]["outcome"], "accepted", "{undone}");
    send(
        &mut socket,
        5,
        "redo",
        json!({"expected":undone["result"]["command_state"]}),
    );
    let redone = reply(&mut socket, 5);
    assert_eq!(redone["result"]["outcome"], "accepted", "{redone}");
    assert_eq!(
        fixture.gate.state.lock().unwrap().2,
        1,
        "actions must not rerun commands"
    );
    drop(socket);
    fixture.server.join().unwrap();
}

#[test]
fn actions_use_exact_same_key_revision_and_trusted_facts() {
    let fixture = Fixture::new(None);
    let (mut socket, key) = attach(&fixture.run());
    send(&mut socket, 2, "session_status", json!({}));
    let initial = reply(&mut socket, 2)["result"].clone();
    assert_eq!(initial["capabilities"]["undo"], true);
    assert_eq!(initial["capabilities"]["redo"], true);
    send(
        &mut socket,
        3,
        "undo",
        json!({"expected":initial["command_state"]}),
    );
    let empty = reply(&mut socket, 3);
    assert_eq!(empty["result"]["outcome"], "rejected");
    assert_eq!(
        empty["result"]["report"]["data"]["diagnostics"][0]["code"],
        "APP1116"
    );
    send(
        &mut socket,
        4,
        "command_request",
        json!({"expected":key,"registry_id":"c.fact","params":{},"knob_overrides":{}}),
    );
    let accepted = reply(&mut socket, 4)["result"].clone();
    assert_eq!(accepted["outcome"], "accepted");
    assert_eq!(accepted["key"], key);
    assert_eq!(accepted["command_state"]["revision"], 1);
    send(
        &mut socket,
        5,
        "undo",
        json!({"expected":initial["command_state"]}),
    );
    let stale = reply(&mut socket, 5);
    assert_eq!(stale["error"]["code"], -32009);
    assert_eq!(stale["error"]["data"]["kind"], "stale_command_state");
    let error: sc_view::error::ViewError =
        serde_json::from_value(stale["error"]["data"].clone()).unwrap();
    assert_eq!(
        sc_app::view::service_diagnostic(&error).code().as_str(),
        "APP1123"
    );
    let mut wrong = initial["command_state"].clone();
    wrong["view"]["epoch"] = json!(9);
    send(&mut socket, 6, "undo", json!({"expected":wrong}));
    assert_eq!(reply(&mut socket, 6)["error"]["code"], -32002);
    send(
        &mut socket,
        7,
        "undo",
        json!({"expected":accepted["command_state"]}),
    );
    let undone = reply(&mut socket, 7)["result"].clone();
    assert_eq!(undone["outcome"], "accepted");
    assert_eq!(undone["key"], key);
    assert_eq!(undone["command_state"]["revision"], 2);
    send(
        &mut socket,
        8,
        "command_request",
        json!({"expected":key,"registry_id":"c.consumer","params":{},"knob_overrides":{}}),
    );
    let missing = reply(&mut socket, 8)["result"].clone();
    assert_eq!(missing["outcome"], "rejected");
    assert_eq!(
        missing["report"]["data"]["diagnostics"][0]["code"],
        "APP0701"
    );
    assert!(
        missing["report"]["data"]["diagnostics"][0]["message"]
            .as_str()
            .unwrap()
            .contains("requires fact `constraints`")
    );
    assert_eq!(missing["command_state"], undone["command_state"]);
    send(
        &mut socket,
        9,
        "redo",
        json!({"expected":undone["command_state"]}),
    );
    let redone = reply(&mut socket, 9)["result"].clone();
    assert_eq!(redone["outcome"], "accepted");
    assert_eq!(redone["command_state"]["revision"], 3);
    drop(socket);
    fixture.server.join().unwrap();
}
#[test]
fn non_undoable_action_returns_precise_rejected_terminal_without_losing_authority() {
    let fixture = Fixture::new(None);
    let (mut socket, key) = attach(&fixture.run());
    send(
        &mut socket,
        2,
        "command_request",
        json!({"expected":key,"registry_id":"c.barrier","params":{},"knob_overrides":{}}),
    );
    let accepted = reply(&mut socket, 2)["result"].clone();
    assert_eq!(accepted["outcome"], "accepted");
    send(
        &mut socket,
        3,
        "undo",
        json!({"expected":accepted["command_state"]}),
    );
    let refused = reply(&mut socket, 3)["result"].clone();
    assert_eq!(refused["outcome"], "rejected");
    assert_eq!(refused["command_state"], accepted["command_state"]);
    assert_eq!(
        refused["report"]["data"]["diagnostics"][0]["code"],
        "APP1118"
    );
    assert!(
        refused["report"]["data"]["diagnostics"][0]["message"]
            .as_str()
            .unwrap()
            .contains("mutation participant lacks undo certification")
    );
    drop(socket);
    fixture.server.join().unwrap();
}

#[test]
fn running_command_rejects_actions_busy_and_checkpoint_rejects_readonly() {
    let fixture = Fixture::new(None);
    let (mut command, key) = attach(&fixture.run());
    let (mut observer, _) = attach(&fixture.run());
    send(&mut observer, 2, "session_status", json!({}));
    let token = reply(&mut observer, 2)["result"]["command_state"].clone();
    send(
        &mut command,
        2,
        "command_request",
        json!({"expected":key,"registry_id":"c.held","params":{"reject":false,"bytes":0},"knob_overrides":{}}),
    );
    fixture.gate.entered();
    for (id, method) in [(3, "undo"), (4, "redo")] {
        send(&mut observer, id, method, json!({"expected":token}));
        assert_eq!(reply(&mut observer, id)["error"]["code"], -32007);
    }
    fixture.gate.release();
    assert_eq!(
        reply(&mut command, 2)["result"]["command_state"]["revision"],
        1
    );
    send(&mut observer, 5, "session_status", json!({}));
    assert_eq!(
        reply(&mut observer, 5)["result"]["command_state"]["revision"],
        1
    );
    drop(command);
    drop(observer);
    fixture.server.join().unwrap();
    let fixture = Fixture::try_mode(None, 0, 1, false).unwrap();
    let (mut socket, _) = attach(&fixture.run());
    send(&mut socket, 2, "session_status", json!({}));
    let status = reply(&mut socket, 2)["result"].clone();
    assert_eq!(status["capabilities"]["history"], true);
    assert_eq!(status["capabilities"]["undo"], false);
    for (id, method) in [(3, "undo"), (4, "redo")] {
        send(
            &mut socket,
            id,
            method,
            json!({"expected":status["command_state"]}),
        );
        assert_eq!(reply(&mut socket, id)["error"]["code"], -32006);
    }
    assert!(!fixture.directory.path().join("work").exists());
    drop(socket);
    fixture.server.join().unwrap();
}

#[test]
fn protocol_16_peer_is_explicitly_rejected_by_17_service() {
    let fixture = Fixture::new(None);
    let mut socket = UnixStream::connect(fixture.run().join("session.sock")).unwrap();
    send(
        &mut socket,
        1,
        "hello",
        json!({"version":{"major":1,"minor":6}}),
    );
    let old = reply(&mut socket, 1);
    assert_eq!(old["error"]["code"], -32001);
    assert!(
        old["error"]["message"]
            .as_str()
            .unwrap()
            .contains("expected 1.10")
    );
    drop(socket);
    fixture.server.join().unwrap();
}
struct ScopedClientShutdown(Option<sc_view::client::ClientShutdown>);
impl Drop for ScopedClientShutdown {
    fn drop(&mut self) {
        if let Some(shutdown) = self.0.take() {
            let _ = shutdown.finish();
        }
    }
}
fn client_reply(
    client: &mut sc_view::client::Client,
    id: sc_view::RequestId,
) -> Result<sc_view::client::ViewReply, sc_view::client::ClientError> {
    let until = Instant::now() + Duration::from_secs(20);
    loop {
        for event in client.poll() {
            match event {
                sc_view::client::ClientEvent::Response { request, reply } if request == id => {
                    return reply;
                }
                sc_view::client::ClientEvent::Disconnected(error) => panic!("{error:?}"),
                sc_view::client::ClientEvent::Response { .. } => (),
            }
        }
        assert!(Instant::now() < until, "typed client reply timeout");
        std::thread::sleep(Duration::from_millis(1));
    }
}
#[test]
#[ignore = "requires explicit SC_ACTION_CHECKPOINT and matching SC_ACTION_SC protocol 1.9 companion"]
#[allow(
    clippy::too_many_lines,
    reason = "one real companion witness spans command, action, two leases, display replacement and shutdown"
)]
fn typed_action_client_preserves_display_and_correlates_terminal_authority() {
    use sc_view::{
        client::{Client, LocalTarget, ViewReply},
        request::{AcquireLatest, CommandRequest, HistoryQuery, Redo, Request, Undo},
    };
    let directory = tempfile::tempdir().unwrap();
    let checkpoint = std::path::PathBuf::from(
        std::env::var_os("SC_ACTION_CHECKPOINT").expect("explicit source checkpoint"),
    );
    let input = std::fs::read(&checkpoint).unwrap();
    let checkpoint_facts = |path: &std::path::Path| {
        sc_db::checkpoint::Reader::open_copy(path, directory.path())
            .unwrap()
            .facts()
    };
    let source_facts = checkpoint_facts(&checkpoint);
    let run = directory.path().join("discovery");
    std::fs::create_dir(&run).unwrap();
    std::fs::set_permissions(&run, std::fs::Permissions::from_mode(0o700)).unwrap();
    let (config, _) = ServeConfig::resolve(
        sc_view::limits::LimitConfig {
            lease_per_client: Some(2),
            ..Default::default()
        },
        Some(1),
        Some(1),
    )
    .unwrap();
    let registry = Arc::new(sc_app::Registry::standard(&common::build()).unwrap());
    let (server, _) = serve_commands(
        &checkpoint,
        &run,
        config,
        registry,
        common::opts(),
        Some(&directory.path().join("work")),
        None,
    )
    .unwrap();
    let limits = Limits {
        lease_per_client: 2,
        ..Limits::default()
    };
    let mut client = Client::connect_local(
        LocalTarget {
            executable: std::env::var_os("SC_ACTION_SC")
                .expect("matching companion")
                .into(),
            run,
        },
        limits,
    )
    .unwrap();
    let mut shutdown = ScopedClientShutdown(client.take_shutdown());
    let ViewReply::Hello(hello) = client_reply(&mut client, sc_view::RequestId(1)).unwrap() else {
        panic!("hello family")
    };
    assert_eq!(hello.version.minor, 7);
    let initial = hello.status.command_state.unwrap();
    let id = client
        .submit(&Request::CommandRequest(CommandRequest {
            expected: initial.view,
            registry_id: "place.legalize".into(),
            params: json!({"scope":"all"}),
            knob_overrides: std::collections::BTreeMap::default(),
        }))
        .unwrap();
    let ViewReply::Command(accepted) = client_reply(&mut client, id).unwrap() else {
        panic!("command family")
    };
    let accepted_token = accepted.command_state.unwrap();
    let sc_view::response::CommandReportAvailability::Available {
        data: accepted_report,
    } = accepted.decode_report().unwrap()
    else {
        panic!("standard legalization report")
    };
    let accepted_facts = checkpoint_facts(
        &directory
            .path()
            .join("work/checkpoints/session_command.c1.sckpt"),
    );
    assert_eq!(accepted_token.revision, initial.revision + 1);
    let id = client
        .submit(&Request::AcquireLatest(AcquireLatest {}))
        .unwrap();
    let ViewReply::Lease(a) = client_reply(&mut client, id).unwrap() else {
        panic!("lease family")
    };
    let _old = client.begin_view((*a).clone());
    let id = client
        .submit(&Request::AcquireLatest(AcquireLatest {}))
        .unwrap();
    let ViewReply::Lease(b) = client_reply(&mut client, id).unwrap() else {
        panic!("second lease family")
    };
    let action = client
        .submit(&Request::Undo(Undo {
            expected: accepted_token,
        }))
        .unwrap();
    let display = client.begin_view((*b).clone());
    let ViewReply::Command(undone) = client_reply(&mut client, action).unwrap() else {
        panic!("action terminal survived display change")
    };
    assert_eq!(undone.outcome, sc_view::response::CommandOutcome::Accepted);
    assert_eq!(
        undone.command_state.unwrap().revision,
        accepted_token.revision + 1
    );
    let undone_facts = checkpoint_facts(
        &directory
            .path()
            .join("work/checkpoints/session_recovery.r1.sckpt"),
    );
    assert_eq!(undone_facts, source_facts);
    assert_ne!(undone.key, Some(display.key));
    assert!(client.view_is_valid(&display));
    let request = Request::HistoryQuery(HistoryQuery {
        lease: display.lease,
        key: display.key,
        limit: 1,
        cursor: None,
    });
    let id = client.submit_view(&display, &request).unwrap();
    let ViewReply::History(history) = client_reply(&mut client, id).unwrap() else {
        panic!("frozen history family")
    };
    assert_eq!(history.key, display.key);
    assert!(history.data[0].applied);
    assert!(!history.truncated);
    assert_eq!(history.data.len(), 1);
    let id = client
        .submit(&Request::Undo(Undo {
            expected: accepted_token,
        }))
        .unwrap();
    let error = client_reply(&mut client, id).unwrap_err();
    assert_eq!(error.kind, sc_view::error::ErrorKind::StaleView);
    let id = client
        .submit(&Request::Redo(Redo {
            expected: undone.command_state.unwrap(),
        }))
        .unwrap();
    let ViewReply::Command(redone) = client_reply(&mut client, id).unwrap() else {
        panic!("redo family")
    };
    assert_eq!(redone.outcome, sc_view::response::CommandOutcome::Accepted);
    let redone_facts = checkpoint_facts(
        &directory
            .path()
            .join("work/checkpoints/session_recovery.r2.sckpt"),
    );
    assert_eq!(redone_facts, accepted_facts);
    eprintln!(
        "standard place.legalize output={} journal_groups={} label={:?} original_group_epoch={} epochs={},{},{},{} revisions={},{},{},{} facts_before={:?} facts_command={:?} facts_undo={:?} facts_redo={:?}",
        accepted_report.output,
        history.data.len(),
        history.data[0].label,
        history.data[0].epoch,
        initial.view.epoch,
        accepted_token.view.epoch,
        undone.key.unwrap().epoch,
        redone.key.unwrap().epoch,
        initial.revision,
        accepted_token.revision,
        undone.command_state.unwrap().revision,
        redone.command_state.unwrap().revision,
        source_facts,
        accepted_facts,
        undone_facts,
        redone_facts
    );

    assert_eq!(
        redone.command_state.unwrap().revision,
        undone.command_state.unwrap().revision + 1
    );
    assert!(client.view_is_valid(&display));
    let mut same_view_stale = redone.command_state.unwrap();
    same_view_stale.revision -= 1;
    let id = client
        .submit(&Request::Undo(Undo {
            expected: same_view_stale,
        }))
        .unwrap();
    assert_eq!(
        client_reply(&mut client, id).unwrap_err().kind,
        sc_view::error::ErrorKind::StaleCommandState
    );
    drop(client);
    shutdown.0.take().unwrap().finish().unwrap();
    server.join().unwrap();
    assert_eq!(std::fs::read(&checkpoint).unwrap(), input);
}
