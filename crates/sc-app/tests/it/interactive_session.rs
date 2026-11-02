//! Persistent checked execution uses the accepted database and facts.
#![allow(clippy::unwrap_used, clippy::expect_used, reason = "test code")]

use super::common;

use common::{build, flow_of, opts};
use sc_api::command::{Command, CommandKind, CommandMeta, Registry as _, Stability};
use sc_api::diag::Diagnostic;
use sc_api::fact::FactSet;
use sc_app::flow::{Flow, Step};
use sc_app::flow::{Hook, StepPath};
use sc_app::session::{
    InteractiveAdmissionError, InteractiveDisposition, Session, SessionHistoryPolicy,
};
use sc_app::session::{RecordedBuild, ReplayEnvelope, ReplayExecution};
use sc_app::session::{UndoBarrier, UndoEvidence};
use sc_app::store::{CheckpointStore, Loaded, StepStore};
use sc_app::view::metadata::FrozenMetadataPolicy;
use sc_app::view::{SystemClock, ViewCatalog, ViewConfig};
use sc_db::{Db, checkpoint::CheckpointHash};
use sc_kernel::Ctx;
use sc_view::limits::Limits;
use std::sync::Arc;
use std::sync::Mutex;
use std::time::Duration;

struct Query;
impl Command<Ctx> for Query {
    type Params = common::NoParams;
    type Output = u32;
    fn meta(&self) -> CommandMeta {
        CommandMeta::new(
            "i.query",
            "Count modules.",
            CommandKind::Query,
            Stability::Experimental,
            &[],
            &[],
        )
        .with_stub_help()
    }
    fn run(&self, ctx: &mut Ctx, _: Self::Params) -> Result<u32, Diagnostic> {
        Ok(ctx.db.snapshot().design.modules.len())
    }
}

#[derive(serde::Deserialize, schemars::JsonSchema)]
struct WriteParams {
    /// Output file.
    path: String,
}
struct WriteQuery;
impl Command<Ctx> for WriteQuery {
    type Params = WriteParams;
    type Output = ();
    fn meta(&self) -> CommandMeta {
        CommandMeta::new(
            "i.write",
            "Write a query result.",
            CommandKind::Query,
            Stability::Experimental,
            &[],
            &[],
        )
        .with_outputs(&["path"])
        .with_stub_help()
    }
    fn run(&self, _: &mut Ctx, params: Self::Params) -> Result<(), Diagnostic> {
        std::fs::write(params.path, b"query")
            .map_err(|e| Diagnostic::new(sc_io::IO0002, e.to_string()))
    }
}

struct FactOnly;
impl Command<Ctx> for FactOnly {
    type Params = common::NoParams;
    type Output = ();
    fn meta(&self) -> CommandMeta {
        CommandMeta::new(
            "i.fact",
            "Record a fact without a transaction.",
            CommandKind::Mutation,
            Stability::Experimental,
            &[],
            &[],
        )
        .with_facts(&[], &[sc_api::fact::Fact::Constraints], &[])
        .with_stub_help()
    }
    fn run(&self, _: &mut Ctx, _: Self::Params) -> Result<(), Diagnostic> {
        Ok(())
    }
}

struct ReserveQuery;
impl Command<Ctx> for ReserveQuery {
    type Params = common::NoParams;
    type Output = u32;
    fn meta(&self) -> CommandMeta {
        CommandMeta::new(
            "i.reserve_query",
            "Reserve an allocator identity without changing tables.",
            CommandKind::Query,
            Stability::Experimental,
            &[],
            &[],
        )
        .with_stub_help()
    }
    fn run(&self, ctx: &mut Ctx, _: Self::Params) -> Result<u32, Diagnostic> {
        let mut transaction = ctx.db.begin();
        Ok(transaction.add_module("query_reserved").raw())
    }
}

#[derive(serde::Deserialize, schemars::JsonSchema)]
#[serde(rename_all = "snake_case")]
enum ActionKind {
    ReserveReject,
    ReplaceReject,
    CompactReject,
    UndoRedo,
    Undo,
    Trim,
    Cancel,
    Replace,
}
#[derive(serde::Deserialize, schemars::JsonSchema)]
struct ActionParams {
    /// The tested boundary.
    action: ActionKind,
}
struct Action;
impl Command<Ctx> for Action {
    type Params = ActionParams;
    type Output = ();
    fn meta(&self) -> CommandMeta {
        CommandMeta::new(
            "i.action",
            "Exercise command boundaries.",
            CommandKind::Mutation,
            Stability::Experimental,
            &[],
            &[],
        )
        .with_stub_help()
    }
    fn run(&self, ctx: &mut Ctx, p: Self::Params) -> Result<(), Diagnostic> {
        match p.action {
            ActionKind::ReserveReject => {
                let mut t = ctx.db.begin();
                t.add_module("reserved_by_rejection");
            }
            ActionKind::ReplaceReject => {
                ctx.db = Db::new();
                let mut t = ctx.db.begin();
                t.add_module("foreign");
                let _ = t.commit("foreign");
            }
            ActionKind::CompactReject => {
                ctx.db.compact()?;
            }
            ActionKind::UndoRedo => {
                ctx.db.undo()?;
                ctx.db.redo()?;
                return Ok(());
            }
            ActionKind::Undo => {
                ctx.db.undo()?;
                return Ok(());
            }
            ActionKind::Trim => {
                ctx.db.set_undo_limit(1);
                return Ok(());
            }
            ActionKind::Cancel => {
                ctx.env.job.check()?;
                return Ok(());
            }
            ActionKind::Replace => {
                ctx.db = Db::new();
                return Ok(());
            }
        }
        Err(Diagnostic::new(
            sc_api::diag::API0001,
            "rejected reservation",
        ))
    }
}

fn test_registry() -> Arc<sc_app::Registry> {
    common::registry_with(|r| {
        r.add(Box::new(Query));
        r.add(Box::new(Action));
        r.add(Box::new(WriteQuery));
        r.add(Box::new(FactOnly));
        r.add(Box::new(ReserveQuery));
    })
}

#[test]
fn equal_geometry_with_new_reservations_cannot_alias_the_prior_origin() {
    let temp = tempfile::tempdir().unwrap();
    let run_dir = sc_app::rundir::RunDir::create(&temp.path().join("run")).unwrap();
    let store = CheckpointStore::new(
        &run_dir,
        None,
        &build(),
        &sc_worker::Workers::default(),
        false,
    );
    let (mut session, _catalog) = setup_store(3, Box::new(store));
    run(&mut session, "a", "t.grow", "params = { n = 1 }");
    let epoch = session.db().command_revision().1;
    let result = run(&mut session, "reserve", "i.reserve_query", "");
    assert_eq!(result.output, Some(serde_json::json!(1)));
    assert_eq!(session.db().command_revision().1, epoch);
    assert_eq!(session.db().snapshot().design.modules.len(), 1);
    assert_eq!(session.db().high_water().modules, 2);
    let file = run_dir.checkpoints().join("reserve.sckpt");
    assert!(
        file.is_file(),
        "allocator reservations require a new exact checkpoint"
    );
    assert!(!run_dir.checkpoints().join("reserve.alias").exists());
    let reader = sc_db::checkpoint::Reader::open_copy(&file, temp.path()).unwrap();
    let db = Db::from_checkpoint(&reader, &sc_db::SectionRegistry::core()).unwrap();
    assert_eq!(db.high_water(), session.db().high_water());
    assert_eq!(db.name_count(), session.db().name_count());
}

#[test]
fn zero_commit_fact_changes_keep_before_and_after_facts_without_dummy_groups() {
    let (mut session, _) = setup(2);
    assert_eq!(
        run(&mut session, "fact", "i.fact", "").disposition,
        InteractiveDisposition::Accepted
    );
    assert!(session.db().history().is_empty());
    let record = &session.interactive_history().unwrap().records()[0];
    assert_eq!(record.undo, UndoEvidence::NoGroups);
    assert!(
        !record
            .before_facts
            .contains(sc_api::fact::Fact::Constraints)
    );
    assert!(record.after_facts.contains(sc_api::fact::Fact::Constraints));
    assert_eq!(
        record.disposition,
        sc_app::session::ReplayDisposition::Applied
    );
    run(&mut session, "query", "i.query", "");
    assert!(session.db().history().is_empty());
    let record = &session.interactive_history().unwrap().records()[1];
    assert_eq!(record.before_facts, record.after_facts);
    assert_eq!(record.before_origin.as_ref().unwrap().path.as_ref(), "fact");
}

fn setup(cap: usize) -> (Session, ViewCatalog) {
    setup_policy(cap, 1_048_576)
}
fn setup_policy(cap: usize, bytes: usize) -> (Session, ViewCatalog) {
    setup_config(cap, bytes, test_registry(), 4)
}
fn setup_config(
    cap: usize,
    bytes: usize,
    registry: Arc<sc_app::Registry>,
    slots: usize,
) -> (Session, ViewCatalog) {
    let (mut session, catalog) = setup_fresh(registry, slots);
    session
        .enable_interactive(SessionHistoryPolicy::new(cap, bytes).unwrap())
        .unwrap();
    (session, catalog)
}

fn setup_store(cap: usize, store: Box<dyn StepStore>) -> (Session, ViewCatalog) {
    let (mut session, catalog) = setup_fresh(test_registry(), 4);
    session.replace_store(store).unwrap();
    session
        .enable_interactive(SessionHistoryPolicy::new(cap, 1_048_576).unwrap())
        .unwrap();
    (session, catalog)
}

fn setup_fresh(registry: Arc<sc_app::Registry>, slots: usize) -> (Session, ViewCatalog) {
    setup_fresh_build(registry, slots, build())
}
fn setup_fresh_build(
    registry: Arc<sc_app::Registry>,
    slots: usize,
    constructor_build: sc_app::BuildId,
) -> (Session, ViewCatalog) {
    setup_fresh_identity(
        registry,
        slots,
        constructor_build,
        &sc_worker::Workers::default(),
    )
}
fn setup_fresh_identity(
    registry: Arc<sc_app::Registry>,
    slots: usize,
    constructor_build: sc_app::BuildId,
    workers: &sc_worker::Workers,
) -> (Session, ViewCatalog) {
    let limits = Limits::default();
    let policy = FrozenMetadataPolicy::from_limits(&limits, 100_000).unwrap();
    let (catalog, publisher) = ViewCatalog::new_with_metadata(
        &limits,
        ViewConfig {
            handoff_slots: slots,
            anchors: slots,
            poll_interval: Duration::from_millis(1),
        },
        Arc::new(SystemClock::default()),
        policy,
        None,
    )
    .unwrap();
    let session = Session::new(registry, constructor_build, workers)
        .unwrap()
        .with_views(publisher)
        .unwrap();
    catalog.synchronize();
    (session, catalog)
}

fn expected_replay(step: Step, options: &sc_app::prepare::RunOptions) -> ReplayEnvelope {
    ReplayEnvelope {
        step,
        execution: ReplayExecution {
            set: options.set.clone(),
            hermetic: options.hermetic,
            python: options.python,
            build: RecordedBuild {
                text: options.build.text.clone(),
                known: options.build.known,
            },
            identity: sc_app::config::Identity::new(&options.build, &options.workers),
        },
    }
}

#[test]
fn replay_envelope_reconstructs_ordered_overrides_output_and_checkpoint_hash() {
    let (mut original, _catalog) = setup(4);
    run(&mut original, "input", "t.grow", "params = { n = 3 }");
    let mut command = step("command", "t.shuffle", "params = { iters = 2 }");
    command.knobs = toml::from_str("'run.seed' = 3\n'diag.policy' = { TST0003 = 'deny' }").unwrap();
    let mut options = opts();
    options.hermetic = true;
    options.python = true;
    options.set = [
        "run.seed=7",
        "run.seed=11",
        "run.threads=2",
        "diag.policy={ TST0003 = 'warn' }",
    ]
    .iter()
    .map(|value| sc_app::resolve::parse_set(value).unwrap())
    .collect();
    let result = original
        .run_interactive(
            original.canonical_command_key().unwrap(),
            command.clone(),
            &options,
            &mut [],
        )
        .unwrap();
    assert_eq!(result.disposition, InteractiveDisposition::Accepted);
    assert!(
        result
            .diagnostics
            .iter()
            .any(|d| d.code().as_str() == "TST0003"
                && d.severity() == sc_api::diag::Severity::Warning)
    );
    let record = &original.interactive_history().unwrap().records()[1];
    let envelope: ReplayEnvelope = serde_json::from_slice(record.encoded_replay()).unwrap();
    assert_eq!(envelope.step, command);
    assert_eq!(envelope.execution.set, options.set);
    assert!(envelope.execution.hermetic && envelope.execution.python);
    assert_eq!(
        envelope.execution.identity,
        sc_app::config::Identity::new(&build(), &options.workers)
    );
    assert!(!envelope.step.knobs.contains_key("run.threads"));
    let mut reconstructed = opts();
    reconstructed.set = envelope.execution.set;
    reconstructed.hermetic = envelope.execution.hermetic;
    reconstructed.python = envelope.execution.python;
    reconstructed.build = sc_app::BuildId {
        text: envelope.execution.build.text,
        known: envelope.execution.build.known,
    };
    let (mut replay, _replay_catalog) = setup(4);
    run(&mut replay, "input", "t.grow", "params = { n = 3 }");
    let repeated = replay
        .run_interactive(
            replay.canonical_command_key().unwrap(),
            envelope.step,
            &reconstructed,
            &mut [],
        )
        .unwrap();
    assert_eq!(repeated.disposition, InteractiveDisposition::Accepted);
    assert_eq!(repeated.output, result.output);
    assert_eq!(repeated.metrics, result.metrics);
    assert_eq!(repeated.diagnostics, result.diagnostics);
    assert_eq!(
        replay.interactive_history().unwrap().records()[1].after_hash,
        record.after_hash
    );
    let saved = record.encoded_replay().to_vec();
    run(
        &mut original,
        "replacement",
        "i.action",
        "params = { action = 'replace' }",
    );
    assert_eq!(
        original.interactive_history().unwrap().records()[1].encoded_replay(),
        saved
    );
}

#[test]
fn replay_settings_preserve_typed_variants_and_normalize_signed_zero() {
    use sc_api::knob::KnobValue;
    let mut options = opts();
    options.set = vec![
        ("bool".into(), KnobValue::Bool(true)),
        ("integer".into(), KnobValue::Int(1)),
        ("float".into(), KnobValue::Float(1.0)),
        ("zero".into(), KnobValue::Float(-0.0)),
        ("string".into(), KnobValue::Str("choice".into())),
        (
            "map".into(),
            KnobValue::Map(std::collections::BTreeMap::from([(
                "key".into(),
                "value".into(),
            )])),
        ),
    ];
    let envelope = expected_replay(step("query", "i.query", ""), &options);
    let encoded = serde_json::to_vec(&envelope).unwrap();
    let decoded: ReplayEnvelope = serde_json::from_slice(&encoded).unwrap();
    assert!(matches!(decoded.execution.set[0].1, KnobValue::Bool(true)));
    assert!(matches!(decoded.execution.set[1].1, KnobValue::Int(1)));
    assert!(
        matches!(decoded.execution.set[2].1, KnobValue::Float(f) if f.to_bits() == 1.0_f64.to_bits())
    );
    assert!(
        matches!(decoded.execution.set[3].1, KnobValue::Float(f) if f.to_bits() == 0.0_f64.to_bits())
    );
    assert!(matches!(&decoded.execution.set[4].1, KnobValue::Str(s) if s == "choice"));
    assert!(matches!(&decoded.execution.set[5].1, KnobValue::Map(m) if m["key"] == "value"));
    options.set[2].1 = KnobValue::Float(f64::INFINITY);
    assert!(serde_json::to_vec(&expected_replay(step("query", "i.query", ""), &options)).is_err());
}

#[test]
fn replay_identity_mismatch_refuses_before_pending_baseline_or_scratch() {
    let faults = Arc::new(Mutex::new(Faults::default()));
    let (mut session, _catalog) = setup_store(
        4,
        Box::new(FaultStore {
            inner: CheckpointStore::temp(&build(), &sc_worker::Workers::default()).unwrap(),
            faults: Arc::clone(&faults),
        }),
    );
    run(&mut session, "input", "t.grow", "params = { n = 1 }");
    run(&mut session, "bad", "t.panic", "");
    let directory = tempfile::tempdir().unwrap();
    let scratch = directory.path().join("scratch");
    session = session.with_work_dir(scratch.clone());
    let key = session.canonical_command_key().unwrap();
    for wrong_known in [false, true] {
        let mut options = opts();
        if wrong_known {
            options.build.known = !options.build.known;
        } else {
            options.build.text.push_str(".other");
        }
        let error = session
            .run_interactive(key, step("refused", "i.query", ""), &options, &mut [])
            .unwrap_err();
        assert!(
            matches!(error, InteractiveAdmissionError::Diagnostic(d) if d.code().as_str() == "APP1113" && d.message.contains("Session build"))
        );
    }
    let manifest = directory.path().join("workers.json");
    std::fs::write(&manifest, serde_json::to_vec(&serde_json::json!({"format":1,"workers":{"fixture":{"path":directory.path().join("binary"),"version":"1","blake3":"00".repeat(32)}}})).unwrap()).unwrap();
    let mut options = opts();
    options.workers = sc_worker::Workers::from_manifest(&manifest).unwrap();
    assert!(
        matches!(session.run_interactive(key, step("refused", "i.query", ""), &options, &mut []), Err(InteractiveAdmissionError::Diagnostic(d)) if d.code().as_str() == "APP1114" && d.message.contains("worker identity"))
    );
    assert_eq!(faults.lock().unwrap().baselines.as_slice(), &[]);
    assert!(!scratch.exists());
    assert_eq!(session.canonical_command_key(), Some(key));
}

#[test]
fn replay_settings_maps_and_build_identity_count_toward_record_capacity() {
    use sc_api::knob::KnobValue;
    let faults = Arc::new(Mutex::new(Faults::default()));
    let (mut session, _catalog) = setup_fresh(test_registry(), 4);
    session
        .replace_store(Box::new(FaultStore {
            inner: CheckpointStore::temp(&build(), &sc_worker::Workers::default()).unwrap(),
            faults: Arc::clone(&faults),
        }))
        .unwrap();
    session
        .enable_interactive(SessionHistoryPolicy::new(2, 1000).unwrap())
        .unwrap();
    run(&mut session, "input", "t.grow", "params = { n = 1 }");
    run(&mut session, "bad", "t.panic", "");
    let directory = tempfile::tempdir().unwrap();
    let scratch = directory.path().join("scratch");
    session = session.with_work_dir(scratch.clone());
    let mut options = opts();
    options.set = vec![("run.seed".into(), KnobValue::Int(1)); 100];
    let key = session.canonical_command_key().unwrap();
    assert!(matches!(
        session.run_interactive(key, step("long", "i.query", ""), &options, &mut []),
        Err(InteractiveAdmissionError::RecordCapacity)
    ));
    assert_eq!(faults.lock().unwrap().baselines.as_slice(), &[]);
    assert!(!scratch.exists());
    options.set = vec![(
        "diag.policy".into(),
        KnobValue::Map(
            sc_app::codes::registered()
                .into_iter()
                .flat_map(|table| table.codes.iter().flat_map(|codes| codes.iter()))
                .map(|info| (info.code.as_str().into(), "warn".into()))
                .collect(),
        ),
    )];
    assert!(matches!(
        session.run_interactive(key, step("long", "i.query", ""), &options, &mut []),
        Err(InteractiveAdmissionError::RecordCapacity)
    ));
    let mut long_build = build();
    long_build.text = "long-build".repeat(300);
    let (mut session, _catalog) = setup_fresh_build(test_registry(), 4, long_build.clone());
    session
        .enable_interactive(SessionHistoryPolicy::new(2, 1000).unwrap())
        .unwrap();
    assert!(
        session.interactive_retained_bytes().unwrap()
            >= long_build.text.capacity() + std::mem::size_of::<sc_app::BuildId>()
    );
    options = opts();
    options.build = long_build;
    assert!(matches!(
        session.run_interactive(
            session.canonical_command_key().unwrap(),
            step("long", "i.query", ""),
            &options,
            &mut []
        ),
        Err(InteractiveAdmissionError::RecordCapacity)
    ));
    assert!(session.db().history().is_empty());
}

#[test]
fn replay_records_actual_worker_pins_without_host_paths() {
    let directory = tempfile::tempdir().unwrap();
    let manifest = directory.path().join("workers.json");
    let binary = directory.path().join("worker-binary");
    std::fs::write(&manifest, serde_json::to_vec(&serde_json::json!({"format":1,"workers":{"fixture":{"path":binary,"version":"1","blake3":"11".repeat(32)}}})).unwrap()).unwrap();
    let workers = sc_worker::Workers::from_manifest(&manifest).unwrap();
    let (mut session, _catalog) = setup_fresh_identity(test_registry(), 4, build(), &workers);
    session
        .enable_interactive(SessionHistoryPolicy::new(2, 4096).unwrap())
        .unwrap();
    let mut options = opts();
    options.workers = workers.clone();
    assert_eq!(
        session
            .run_interactive(
                session.canonical_command_key().unwrap(),
                step("q", "i.query", ""),
                &options,
                &mut []
            )
            .unwrap()
            .disposition,
        InteractiveDisposition::Accepted
    );
    let encoded = session.interactive_history().unwrap().records()[0].encoded_replay();
    let envelope: ReplayEnvelope = serde_json::from_slice(encoded).unwrap();
    assert_eq!(envelope.execution.identity.workers, workers.identity());
    assert_eq!(envelope.execution.identity.workers.len(), 1);
    let text = std::str::from_utf8(encoded).unwrap();
    assert!(!text.contains(binary.to_str().unwrap()));
    assert!(!text.contains(manifest.to_str().unwrap()));
}

#[test]
fn replay_counts_actual_constructor_build_capacity() {
    let text = build().text;
    let mut reserved = String::with_capacity(4096);
    reserved.push_str(&text);
    let capacity = reserved.capacity();
    let (mut session, _catalog) = setup_fresh_build(
        test_registry(),
        4,
        sc_app::BuildId {
            text: reserved,
            known: true,
        },
    );
    session
        .enable_interactive(SessionHistoryPolicy::new(2, 4096).unwrap())
        .unwrap();
    let (ordinary, _ordinary_catalog) = setup_policy(2, 4096);
    assert_eq!(
        session.interactive_retained_bytes().unwrap()
            - ordinary.interactive_retained_bytes().unwrap(),
        capacity - build().text.capacity()
    );
}

#[test]
fn normalized_record_limit_and_stale_export_refuse_before_output_access() {
    let dir = tempfile::tempdir().unwrap();
    let output = dir.path().join("stale.def");
    let standard = Arc::new(sc_app::Registry::standard(&build()).unwrap());
    let (mut session, _) = setup_config(2, 1_048_576, standard, 4);
    let mut export = step("export", "i.query", "");
    export.command = "io.write_def".into();
    export.params = serde_json::json!({"out": output, "def_version": "5.8"});
    let key = session.canonical_command_key().unwrap();
    let stale = sc_view::ViewKey {
        epoch: key.epoch + 1,
        ..key
    };
    assert!(matches!(
        session.run_interactive(stale, export, &opts(), &mut []),
        Err(InteractiveAdmissionError::StaleView)
    ));
    assert!(!output.exists());

    let owned = tempfile::Builder::new()
        .prefix(".a1b-record-")
        .tempdir_in(".")
        .unwrap();
    let relative_output = std::path::Path::new(owned.path().file_name().unwrap()).join("out");
    let mut command = step("write", "i.write", "params = { path = 'unused' }");
    command.params = serde_json::json!({"path": relative_output});
    let raw = sc_api::json::canonical_bytes(
        &serde_json::to_value(expected_replay(command.clone(), &opts())).unwrap(),
    )
    .len()
        + command.path.as_str().len();
    let (mut session, _) = setup_policy(2, raw);
    let scratch = dir.path().join("scratch");
    session = session.with_work_dir(scratch.clone());
    let key = session.canonical_command_key().unwrap();
    assert!(matches!(
        session.run_interactive(key, command.clone(), &opts(), &mut []),
        Err(InteractiveAdmissionError::RecordCapacity)
    ));
    assert!(!relative_output.exists());
    assert!(!scratch.exists());
    assert_eq!(session.canonical_command_key(), Some(key));
    command.pre.push(Hook::Command {
        command: "t.grow".into(),
        params: serde_json::from_value(serde_json::json!({"n": "bad"})).unwrap(),
    });
    assert!(
        matches!(session.run_interactive(key, command, &opts(), &mut []), Err(InteractiveAdmissionError::Diagnostic(d)) if d.code().as_str() == "API0001")
    );
}

#[test]
fn publication_refusal_and_sink_failure_preserve_saved_acceptance_and_namespace() {
    use sc_app::session::SessionViewStatus;
    use sc_app::view::{ClientId, MetadataRefusal, PublishOutcome};
    struct FailSink;
    impl sc_app::sink::Sink for FailSink {
        fn events(&mut self, _: &[sc_api::event::Event]) -> Result<(), Diagnostic> {
            Err(Diagnostic::new(sc_io::IO0002, "sink fault"))
        }
    }
    let (mut session, catalog) = setup_config(3, 1_048_576, test_registry(), 1);
    let lease = catalog.acquire_latest(ClientId(1)).unwrap();
    let held = catalog.get(lease.id, lease.key).unwrap();
    let result = session
        .run_interactive(
            session.canonical_command_key().unwrap(),
            step("replace", "i.action", "params = { action = 'replace' }"),
            &opts(),
            &mut [Box::new(FailSink)],
        )
        .unwrap();
    assert_eq!(result.disposition, InteractiveDisposition::Accepted);
    assert_eq!(result.sink_error.unwrap().message, "sink fault");
    assert_eq!(
        result.publication,
        SessionViewStatus::Publication(PublishOutcome::MetadataRefused(MetadataRefusal::Capacity))
    );
    let key = result.key.unwrap();
    assert!(key.design > lease.key.design);
    assert_eq!(session.canonical_command_key(), Some(key));
    let record = &session.interactive_history().unwrap().records()[0];
    assert_eq!(record.after_design, key.design);
    assert_eq!(record.generation, key.generation);
    assert_eq!(
        record.undo,
        UndoEvidence::Barrier(UndoBarrier::SourceChanged)
    );
    assert!(catalog.get(lease.id, lease.key).is_ok());
    catalog.release(lease.id).unwrap();
    drop(held);
    catalog.synchronize();
    assert_eq!(
        session.retry_views(),
        SessionViewStatus::Publication(PublishOutcome::Queued)
    );
    assert_eq!(session.canonical_command_key(), Some(key));
    assert_eq!(session.interactive_history().unwrap().records().len(), 1);
}

#[derive(Default)]
struct Capture {
    events: Vec<sc_api::event::Event>,
    metrics: Vec<sc_api::event::Metric>,
    finishes: usize,
}
struct CaptureSink(Arc<Mutex<Capture>>);
impl sc_app::sink::Sink for CaptureSink {
    fn events(&mut self, events: &[sc_api::event::Event]) -> Result<(), Diagnostic> {
        self.0.lock().unwrap().events.extend_from_slice(events);
        Ok(())
    }
    fn metrics(&mut self, metrics: &[sc_api::event::Metric]) -> Result<(), Diagnostic> {
        self.0.lock().unwrap().metrics.extend_from_slice(metrics);
        Ok(())
    }
    fn finish(&mut self) -> Result<(), Diagnostic> {
        self.0.lock().unwrap().finishes += 1;
        Ok(())
    }
}

#[test]
fn ordinary_and_interactive_share_exact_hook_output_events_metrics_and_work() {
    let (mut live, _) = setup(3);
    let mut command = step("a", "t.shuffle", "params = { iters = 2 }");
    command.pre.push(Hook::Command {
        command: "t.grow".into(),
        params: serde_json::from_value(serde_json::json!({"n": 3})).unwrap(),
    });
    command.post.push(Hook::Command {
        command: "t.charge".into(),
        params: serde_json::Map::new(),
    });
    let capture = Arc::new(Mutex::new(Capture::default()));
    let result = live
        .run_interactive(
            live.canonical_command_key().unwrap(),
            command.clone(),
            &opts(),
            &mut [Box::new(CaptureSink(Arc::clone(&capture)))],
        )
        .unwrap();
    let mut ordinary =
        Session::new(test_registry(), build(), &sc_worker::Workers::default()).unwrap();
    let original = Arc::new(Mutex::new(Capture::default()));
    let flow = Flow {
        knobs: toml::Table::new(),
        steps: vec![command],
    };
    let report = ordinary
        .run_flow(
            &flow,
            &opts(),
            &mut [Box::new(CaptureSink(Arc::clone(&original)))],
        )
        .unwrap();
    assert!(report.ok);
    assert_eq!(result.output, Some(report.outputs[0].1.clone()));
    assert_eq!(
        capture.lock().unwrap().events,
        original.lock().unwrap().events
    );
    assert_eq!(
        capture.lock().unwrap().metrics,
        original.lock().unwrap().metrics
    );
    assert_eq!(capture.lock().unwrap().finishes, 1);
    assert_eq!(original.lock().unwrap().finishes, 1);
    assert!(
        live.db()
            .snapshot()
            .design
            .content_eq(&ordinary.db().snapshot().design)
    );
    assert_eq!(
        live.interactive_history().unwrap().records()[0].after_hash,
        sc_app::prepare::prepare(&test_registry(), &flow, &opts())
            .unwrap()
            .hashes
            .hashes[0]
            .unwrap()
    );
}

#[test]
fn internal_undo_and_source_changes_are_barriers_without_resetting_capacity() {
    let (mut session, _) = setup(4);
    run(&mut session, "a", "t.grow", "params = { n = 2 }");
    run(&mut session, "b", "t.shuffle", "params = { iters = 1 }");
    run(
        &mut session,
        "undo",
        "i.action",
        "params = { action = 'undo' }",
    );
    let before = session.db().history_state();
    let epochs: Vec<_> = before
        .groups
        .iter()
        .map(|g| (g.epoch, g.label.clone()))
        .collect();
    let applied = before.applied;
    let rejected = run(&mut session, "panic", "t.panic", "");
    assert_eq!(rejected.disposition, InteractiveDisposition::Rejected);
    let after = session.db().history_state();
    assert_eq!(after.applied, applied);
    assert_eq!(
        after
            .groups
            .iter()
            .map(|g| (g.epoch, g.label.clone()))
            .collect::<Vec<_>>(),
        epochs
    );
    assert_eq!(
        session.interactive_history().unwrap().records()[2].undo,
        UndoEvidence::Barrier(UndoBarrier::IncompleteEpochs)
    );
    let replaced = run(
        &mut session,
        "replace",
        "i.action",
        "params = { action = 'replace' }",
    );
    assert_eq!(replaced.disposition, InteractiveDisposition::Accepted);
    let records = session.interactive_history().unwrap().records();
    assert_eq!(records.len(), 4);
    assert_eq!(
        records[3].undo,
        UndoEvidence::Barrier(UndoBarrier::SourceChanged)
    );
    session
        .enable_interactive(SessionHistoryPolicy::new(4, 1_048_576).unwrap())
        .unwrap();
    assert_eq!(
        session
            .enable_interactive(SessionHistoryPolicy::new(5, 1_048_576).unwrap())
            .unwrap_err()
            .code()
            .as_str(),
        "APP1111"
    );
    assert!(matches!(
        session.run_interactive(
            session.canonical_command_key().unwrap(),
            step("full", "i.query", ""),
            &opts(),
            &mut []
        ),
        Err(InteractiveAdmissionError::HistoryCapacity)
    ));
}

#[test]
fn replacement_and_compaction_rejection_restore_data_with_new_design_identity() {
    for action in ["replace_reject", "compact_reject"] {
        let (mut session, _) = setup(4);
        run(&mut session, "a", "t.grow", "params = { n = 2 }");
        let key = session.canonical_command_key().unwrap();
        let failed = run(
            &mut session,
            "bad",
            "i.action",
            &format!("params = {{ action = '{action}' }}"),
        );
        assert_eq!(failed.disposition, InteractiveDisposition::Rejected);
        assert!(failed.key.unwrap().design > key.design);
        assert_eq!(session.db().snapshot().design.insts.len(), 2);
        assert_eq!(session.db().history().len(), 1);
        assert_eq!(session.interactive_history().unwrap().records().len(), 1);
        assert_eq!(
            run(&mut session, "q", "i.query", "").disposition,
            InteractiveDisposition::Accepted
        );
    }
}

fn step(path: &str, command: &str, params: &str) -> Step {
    Flow::parse(
        &flow_of(&[(path, command, params)]),
        "test.toml",
        &test_registry(),
    )
    .unwrap()
    .steps
    .remove(0)
}

#[test]
fn accepted_commands_keep_live_groups_facts_and_records() {
    let (mut session, catalog) = setup(3);
    for (path, command, params) in [
        ("a", "t.grow", "params = { n = 2 }"),
        ("b", "t.shuffle", "params = { iters = 2 }"),
    ] {
        let result = session
            .run_interactive(
                session.canonical_command_key().unwrap(),
                step(path, command, params),
                &opts(),
                &mut [],
            )
            .unwrap();
        assert_eq!(result.disposition, InteractiveDisposition::Accepted);
        assert_eq!(result.key, session.canonical_command_key());
        catalog.synchronize();
    }
    assert_eq!(session.db().history().len(), 3);
    let result = session
        .run_interactive(
            session.canonical_command_key().unwrap(),
            step("q", "i.query", ""),
            &opts(),
            &mut [],
        )
        .unwrap();
    assert_eq!(result.output, Some(serde_json::json!(1)));
    assert_eq!(session.db().history().len(), 3);
    assert_eq!(
        session.interactive_history().unwrap().records()[2].undo,
        UndoEvidence::NoGroups
    );
    assert_eq!(session.interactive_history().unwrap().records().len(), 3);
    assert!(
        session
            .accepted_facts()
            .unwrap()
            .contains(sc_api::fact::Fact::Placed)
    );
}

fn run(
    session: &mut Session,
    path: &str,
    command: &str,
    params: &str,
) -> sc_app::session::InteractiveResult {
    session
        .run_interactive(
            session.canonical_command_key().unwrap(),
            step(path, command, params),
            &opts(),
            &mut [],
        )
        .unwrap()
}

#[test]
fn missing_facts_keep_registered_detail_and_no_side_effect() {
    let (mut session, _) = setup(3);
    let key = session.canonical_command_key().unwrap();
    let error = session
        .run_interactive(
            key,
            step("bad", "t.shuffle", "params = { iters = 2 }"),
            &opts(),
            &mut [],
        )
        .unwrap_err();
    let InteractiveAdmissionError::Diagnostic(d) = error else {
        panic!("lost required fact diagnostic")
    };
    assert_eq!(d.code().as_str(), "APP0701");
    assert!(d.message.contains("requires fact `netlist`"));
    assert_eq!(d.payload["fact"], "netlist");
    assert_eq!(session.canonical_command_key(), Some(key));
    assert!(session.db().history().is_empty());
}

#[test]
fn recovered_reservations_seed_real_baseline_and_next_step_hash() {
    let (mut session, catalog) = setup(8);
    run(&mut session, "a", "t.grow", "params = { n = 2 }");
    let accepted_hash = session.interactive_history().unwrap().records()[0].after_hash;
    let key = session.canonical_command_key().unwrap();
    let rejected = run(
        &mut session,
        "bad",
        "i.action",
        "params = { action = 'reserve_reject' }",
    );
    assert_eq!(rejected.disposition, InteractiveDisposition::Rejected);
    assert_eq!(rejected.diagnostics[0].message, "rejected reservation");
    assert!(rejected.key.unwrap().epoch > key.epoch);
    assert_eq!(session.db().history().len(), 1);
    assert_eq!(session.db().snapshot().design.modules.len(), 1);
    let actual =
        sc_db::checkpoint::state_seed(session.db(), session.accepted_facts().unwrap()).unwrap();
    assert_ne!(actual, accepted_hash);
    let accepted = run(&mut session, "b", "t.grow", "params = { n = 1 }");
    assert_eq!(accepted.disposition, InteractiveDisposition::Accepted);
    let records = session.interactive_history().unwrap().records();
    assert_eq!(records.len(), 2);
    assert_eq!(records[1].before_hash, actual);
    assert_eq!(
        records[1].before_origin.as_ref().unwrap().path.as_ref(),
        "session_recovery.r1"
    );
    assert!(session.db().high_water().modules >= 3);
    catalog.synchronize();
}

#[test]
fn hooks_have_exact_dense_evidence_and_policy_rejection_recovers_all_groups() {
    let (mut session, _) = setup(8);
    let mut command = step("a", "t.shuffle", "params = { iters = 2 }");
    command.pre.push(Hook::Command {
        command: "t.grow".into(),
        params: serde_json::from_value(serde_json::json!({"n": 2})).unwrap(),
    });
    command.post.push(Hook::Command {
        command: "t.grow".into(),
        params: serde_json::from_value(serde_json::json!({"n": 1})).unwrap(),
    });
    let result = session
        .run_interactive(
            session.canonical_command_key().unwrap(),
            command,
            &opts(),
            &mut [],
        )
        .unwrap();
    assert_eq!(result.disposition, InteractiveDisposition::Accepted);
    assert_eq!(session.db().history().len(), 4);
    assert_eq!(
        session.interactive_history().unwrap().records()[0].undo,
        UndoEvidence::DenseEpochSpan { entry: 0, exit: 4 }
    );
    let mut denied = step("deny", "t.grow", "params = { n = 1 }");
    denied.post.push(Hook::Command {
        command: "t.warn".into(),
        params: serde_json::Map::new(),
    });
    let mut options = opts();
    options
        .set
        .push(sc_app::resolve::parse_set("diag.policy={ TST0001 = 'deny' }").unwrap());
    let denied = session
        .run_interactive(
            session.canonical_command_key().unwrap(),
            denied,
            &options,
            &mut [],
        )
        .unwrap();
    assert_eq!(denied.disposition, InteractiveDisposition::Rejected);
    assert!(
        denied.diagnostics.iter().any(
            |d| d.code().as_str() == "TST0001" && d.severity() == sc_api::diag::Severity::Error
        )
    );
    assert_eq!(session.db().history().len(), 4);
    assert_eq!(session.db().snapshot().design.insts.len(), 3);
    assert_eq!(session.interactive_history().unwrap().records().len(), 1);
}

#[derive(Default)]
struct Faults {
    fail_save: bool,
    partial_baseline: bool,
    fail_cleanup: bool,
    baselines: Vec<(String, CheckpointHash)>,
    cleanups: usize,
}
struct FaultStore {
    inner: CheckpointStore,
    faults: Arc<Mutex<Faults>>,
}
impl StepStore for FaultStore {
    fn owns_recovery_baseline(&self, path: &StepPath, hash: CheckpointHash) -> bool {
        self.inner.owns_recovery_baseline(path, hash)
    }

    fn supports_recovery_baselines(&self) -> bool {
        true
    }
    fn save(
        &mut self,
        path: &StepPath,
        hash: CheckpointHash,
        facts: FactSet,
        db: &Db,
    ) -> Result<(), Diagnostic> {
        if self.faults.lock().unwrap().fail_save {
            return Err(Diagnostic::new(sc_io::IO0002, "save fault"));
        }
        self.inner.save(path, hash, facts, db)
    }
    fn load(&self, path: &StepPath, hash: CheckpointHash) -> Result<Loaded, Diagnostic> {
        self.inner.load(path, hash)
    }
    fn alias(
        &mut self,
        path: &StepPath,
        hash: CheckpointHash,
        input: &StepPath,
        input_hash: CheckpointHash,
    ) -> Result<bool, Diagnostic> {
        self.inner.alias(path, hash, input, input_hash)
    }
    fn save_recovery_baseline(
        &mut self,
        path: &StepPath,
        hash: CheckpointHash,
        facts: FactSet,
        db: &Db,
    ) -> Result<(), Diagnostic> {
        let mut faults = self.faults.lock().unwrap();
        faults.baselines.push((path.as_str().into(), hash));
        self.inner.save_recovery_baseline(path, hash, facts, db)?;
        if faults.partial_baseline {
            return Err(Diagnostic::new(sc_io::IO0002, "partial baseline fault"));
        }
        Ok(())
    }
    fn discard_recovery_baseline(
        &mut self,
        path: &StepPath,
        hash: CheckpointHash,
    ) -> Result<(), Diagnostic> {
        let mut faults = self.faults.lock().unwrap();
        faults.cleanups += 1;
        if faults.fail_cleanup {
            return Err(Diagnostic::new(sc_io::IO0002, "cleanup fault"));
        }
        self.inner.discard_recovery_baseline(path, hash)
    }
}

#[test]
fn partial_baseline_retry_and_cleanup_never_accumulate_unreferenced_files() {
    let dir = tempfile::tempdir().unwrap();
    let run_dir = sc_app::rundir::RunDir::create(&dir.path().join("run")).unwrap();
    let faults = Arc::new(Mutex::new(Faults::default()));
    let store = CheckpointStore::new(
        &run_dir,
        None,
        &build(),
        &sc_worker::Workers::default(),
        false,
    );
    let (mut session, _catalog) = setup_store(
        12,
        Box::new(FaultStore {
            inner: store,
            faults: Arc::clone(&faults),
        }),
    );
    run(&mut session, "a", "t.grow", "params = { n = 1 }");
    run(&mut session, "bad", "t.panic", "");
    let recovered = session.canonical_command_key().unwrap();
    faults.lock().unwrap().partial_baseline = true;
    let next = || step("next", "i.query", "");
    let error = session
        .run_interactive(recovered, next(), &opts(), &mut [])
        .unwrap_err();
    assert!(
        matches!(error, InteractiveAdmissionError::Diagnostic(d) if d.message == "partial baseline fault")
    );
    let baseline = run_dir.checkpoints().join("session_recovery.r1.sckpt");
    let first_bytes = std::fs::read(&baseline).unwrap();
    assert_eq!(session.canonical_command_key(), Some(recovered));
    assert_eq!(session.interactive_history().unwrap().records().len(), 1);
    let stale = sc_view::ViewKey {
        epoch: recovered.epoch - 1,
        ..recovered
    };
    assert!(matches!(
        session.run_interactive(stale, next(), &opts(), &mut []),
        Err(InteractiveAdmissionError::StaleView)
    ));
    assert!(
        session
            .run_interactive(
                recovered,
                step("typed", "t.grow", "params = { n = 'x' }"),
                &opts(),
                &mut []
            )
            .is_err()
    );
    assert_eq!(faults.lock().unwrap().baselines.len(), 1);
    faults.lock().unwrap().partial_baseline = false;
    // Another rejection retries the exact partial owner, then supersedes its baseline.
    run(
        &mut session,
        "bad2",
        "i.action",
        "params = { action = 'reserve_reject' }",
    );
    {
        let faults = faults.lock().unwrap();
        assert_eq!(faults.baselines[0], faults.baselines[1]);
    }
    faults.lock().unwrap().fail_cleanup = true;
    assert!(
        matches!(session.run_interactive(session.canonical_command_key().unwrap(), next(), &opts(), &mut []), Err(InteractiveAdmissionError::Diagnostic(d)) if d.message == "cleanup fault")
    );
    assert_eq!(std::fs::read(&baseline).unwrap(), first_bytes);
    assert!(
        !run_dir
            .checkpoints()
            .join("session_recovery.r2.sckpt")
            .exists()
    );
    assert_eq!(faults.lock().unwrap().baselines.len(), 2);
    faults.lock().unwrap().fail_cleanup = false;
    assert_eq!(
        run(&mut session, "q", "i.query", "").disposition,
        InteractiveDisposition::Accepted
    );
    assert!(!baseline.exists());
    let referenced = run_dir.checkpoints().join("session_recovery.r2.sckpt");
    let referenced_bytes = std::fs::read(&referenced).unwrap();
    run(
        &mut session,
        "bad3",
        "i.action",
        "params = { action = 'reserve_reject' }",
    );
    run(&mut session, "q2", "i.query", "");
    assert_eq!(std::fs::read(referenced).unwrap(), referenced_bytes);
    assert_eq!(session.interactive_history().unwrap().records().len(), 3);
}

#[test]
fn unsupported_store_refuses_before_interactive_execution_or_baseline_writes() {
    struct Unsupported;
    impl StepStore for Unsupported {
        fn save(
            &mut self,
            _: &StepPath,
            _: CheckpointHash,
            _: FactSet,
            _: &Db,
        ) -> Result<(), Diagnostic> {
            panic!("unsupported store save reached")
        }
        fn load(&self, _: &StepPath, _: CheckpointHash) -> Result<Loaded, Diagnostic> {
            panic!("unsupported store load reached")
        }
    }
    let mut session =
        Session::new(test_registry(), build(), &sc_worker::Workers::default()).unwrap();
    session.replace_store(Box::new(Unsupported)).unwrap();
    let error = session
        .enable_interactive(SessionHistoryPolicy::new(2, 1024).unwrap())
        .unwrap_err();
    assert_eq!(error.code().as_str(), "APP1101");
    assert!(error.message.contains("store does not support"));
    assert!(session.interactive_history().is_none());
    assert!(session.db().history().is_empty());
    let error = Unsupported
        .save_recovery_baseline(
            &StepPath::parse("recovery").unwrap(),
            CheckpointHash::root(b"test"),
            FactSet::new(),
            &Db::new(),
        )
        .unwrap_err();
    assert_eq!(error.code().as_str(), "APP1101");
}

#[test]
fn save_failure_restores_facts_full_redo_and_releases_the_record_reservation() {
    let faults = Arc::new(Mutex::new(Faults::default()));
    let store = CheckpointStore::temp(&build(), &sc_worker::Workers::default()).unwrap();
    let (mut session, _catalog) = setup_store(
        4,
        Box::new(FaultStore {
            inner: store,
            faults: Arc::clone(&faults),
        }),
    );
    run(&mut session, "a", "t.grow", "params = { n = 2 }");
    run(&mut session, "b", "t.shuffle", "params = { iters = 2 }");
    run(
        &mut session,
        "undo",
        "i.action",
        "params = { action = 'undo' }",
    );
    let facts = session.accepted_facts().unwrap();
    let state = session.db().history_state();
    let epochs: Vec<_> = state.groups.iter().map(|g| g.epoch).collect();
    let applied = state.applied;
    faults.lock().unwrap().fail_save = true;
    let rejected = run(&mut session, "failed", "t.grow", "params = { n = 1 }");
    assert_eq!(rejected.disposition, InteractiveDisposition::Rejected);
    assert!(
        rejected
            .diagnostics
            .iter()
            .any(|d| d.code().as_str() == "IO0002" && d.message == "save fault")
    );
    assert!(rejected.output.is_none());
    assert_eq!(session.accepted_facts(), Some(facts));
    assert_eq!(session.db().history_state().applied, applied);
    assert_eq!(
        session
            .db()
            .history_state()
            .groups
            .iter()
            .map(|g| g.epoch)
            .collect::<Vec<_>>(),
        epochs
    );
    assert_eq!(session.db().snapshot().design.insts.len(), 2);
    assert_eq!(session.interactive_history().unwrap().records().len(), 3);
    faults.lock().unwrap().fail_save = false;
    assert_eq!(
        run(&mut session, "final", "t.grow", "params = { n = 1 }").disposition,
        InteractiveDisposition::Accepted
    );
    assert_eq!(session.interactive_history().unwrap().records().len(), 4);
}

#[test]
fn cancellation_and_pruning_keep_honest_recovery_and_undo_evidence() {
    let (session, _) = setup(6);
    let cancel = sc_app::session::CancelHandle::default();
    let mut session = session.with_cancel(cancel.clone());
    run(&mut session, "a", "t.grow", "params = { n = 1 }");
    cancel.request();
    let rejected = run(
        &mut session,
        "cancel",
        "i.action",
        "params = { action = 'cancel' }",
    );
    assert_eq!(rejected.disposition, InteractiveDisposition::Rejected);
    assert!(
        rejected
            .diagnostics
            .iter()
            .any(|d| d.code().as_str() == "KRN0003")
    );
    cancel.clear();
    run(
        &mut session,
        "undo_redo",
        "i.action",
        "params = { action = 'undo_redo' }",
    );
    assert_eq!(
        session.interactive_history().unwrap().records()[1].undo,
        UndoEvidence::Barrier(UndoBarrier::IncompleteEpochs)
    );
    run(
        &mut session,
        "trim",
        "i.action",
        "params = { action = 'trim' }",
    );
    run(&mut session, "many", "t.shuffle", "params = { iters = 3 }");
    assert_eq!(session.db().history().len(), 1);
    assert_eq!(
        session.interactive_history().unwrap().records()[3].undo,
        UndoEvidence::Barrier(UndoBarrier::IncompleteEpochs)
    );
    assert_eq!(
        session.interactive_history().unwrap().records()[2].undo,
        UndoEvidence::NoGroups
    );
}

#[test]
fn recovered_allocator_state_changes_the_next_recipe_hash() {
    let (mut left, _) = setup(4);
    let (mut right, _) = setup(4);
    for session in [&mut left, &mut right] {
        run(session, "a", "t.grow", "params = { n = 1 }");
    }
    run(
        &mut left,
        "failed",
        "i.action",
        "params = { action = 'reserve_reject' }",
    );
    run(&mut right, "failed", "t.panic", "");
    assert!(
        left.db()
            .snapshot()
            .design
            .content_eq(&right.db().snapshot().design)
    );
    assert_ne!(
        sc_db::checkpoint::state_seed(left.db(), left.accepted_facts().unwrap()).unwrap(),
        sc_db::checkpoint::state_seed(right.db(), right.accepted_facts().unwrap()).unwrap()
    );
    for session in [&mut left, &mut right] {
        run(session, "next", "t.grow", "params = { n = 1 }");
    }
    assert_ne!(
        left.interactive_history().unwrap().records()[1].after_hash,
        right.interactive_history().unwrap().records()[1].after_hash
    );
}

#[test]
fn retained_history_owns_only_canonical_bytes_and_exact_path_backing() {
    let (mut session, _) = setup(2);
    let empty_bytes = session.interactive_retained_bytes().unwrap();
    run(&mut session, "a", "t.grow", "params = { n = 1 }");
    run(&mut session, "q", "i.query", "");
    let history = session.interactive_history().unwrap();
    for record in history.records() {
        let temporary: serde_json::Value = serde_json::from_slice(record.encoded_replay()).unwrap();
        assert_eq!(
            sc_api::json::canonical_bytes(&temporary),
            record.encoded_replay()
        );
    }
    let backing: usize = history
        .records()
        .iter()
        .map(|r| {
            r.encoded_replay().len()
                + r.before_origin.as_ref().map_or(0, |o| o.path.len())
                + r.after_origin.path.len()
        })
        .sum();
    assert_eq!(
        session.interactive_retained_bytes().unwrap(),
        empty_bytes + backing + 1
    );
    println!(
        "record_inline={} history_inline={} empty={} accepted={} backing={} vector_bytes={} optional_history_inline={}",
        std::mem::size_of::<sc_app::session::AcceptedRecord>(),
        std::mem::size_of::<sc_app::session::SessionHistory>(),
        empty_bytes,
        session.interactive_retained_bytes().unwrap(),
        backing,
        history.retained_bytes() - backing,
        std::mem::size_of::<Option<sc_app::session::SessionHistory>>()
    );
    let note = SessionHistoryPolicy::new(200, 1_048_576)
        .unwrap()
        .startup_note();
    assert_eq!(note.code().as_str(), "APP1107");
    assert!(
        note.message
            .contains("200 accepted commands, 1048576 retained record bytes")
    );
}

#[test]
fn save_observes_only_the_preceding_accepted_publication() {
    struct ObservedStore {
        store: CheckpointStore,
        catalog: ViewCatalog,
        seen: Arc<Mutex<Vec<sc_view::ViewKey>>>,
    }
    impl StepStore for ObservedStore {
        fn owns_recovery_baseline(&self, path: &StepPath, hash: CheckpointHash) -> bool {
            self.store.owns_recovery_baseline(path, hash)
        }
        fn save_recovery_baseline(
            &mut self,
            path: &StepPath,
            hash: CheckpointHash,
            facts: FactSet,
            db: &Db,
        ) -> Result<(), Diagnostic> {
            self.store.save_recovery_baseline(path, hash, facts, db)
        }
        fn discard_recovery_baseline(
            &mut self,
            path: &StepPath,
            hash: CheckpointHash,
        ) -> Result<(), Diagnostic> {
            self.store.discard_recovery_baseline(path, hash)
        }
        fn supports_recovery_baselines(&self) -> bool {
            true
        }
        fn save(
            &mut self,
            path: &StepPath,
            hash: CheckpointHash,
            facts: FactSet,
            db: &Db,
        ) -> Result<(), Diagnostic> {
            self.catalog.synchronize();
            let lease = self
                .catalog
                .acquire_latest(sc_app::view::ClientId(100))
                .unwrap();
            self.seen.lock().unwrap().push(lease.key);
            self.catalog.release(lease.id).unwrap();
            self.store.save(path, hash, facts, db)
        }
        fn load(&self, path: &StepPath, hash: CheckpointHash) -> Result<Loaded, Diagnostic> {
            self.store.load(path, hash)
        }
    }
    let (mut session, catalog) = setup_fresh(test_registry(), 4);
    let seen = Arc::new(Mutex::new(Vec::new()));
    session
        .replace_store(Box::new(ObservedStore {
            store: CheckpointStore::temp(&build(), &sc_worker::Workers::default()).unwrap(),
            catalog,
            seen: Arc::clone(&seen),
        }))
        .unwrap();
    session
        .enable_interactive(SessionHistoryPolicy::new(2, 1_048_576).unwrap())
        .unwrap();
    let input = session.canonical_command_key().unwrap();
    let result = run(&mut session, "a", "t.grow", "params = { n = 1 }");
    assert_eq!(result.disposition, InteractiveDisposition::Accepted);
    assert_eq!(seen.lock().unwrap().as_slice(), &[input]);
    assert_ne!(result.key, Some(input));
}

#[test]
fn explicit_ordinary_input_reset_replaces_pending_recovery_provenance() {
    let (mut session, _) = setup(4);
    run(&mut session, "a", "t.grow", "params = { n = 1 }");
    run(&mut session, "bad", "t.panic", "");
    let ordinary = Flow {
        knobs: toml::Table::new(),
        steps: vec![step("ordinary", "t.grow", "params = { n = 3 }")],
    };
    let hash = sc_app::prepare::prepare(&test_registry(), &ordinary, &opts())
        .unwrap()
        .hashes
        .hashes[0]
        .unwrap();
    assert!(session.run_flow(&ordinary, &opts(), &mut []).unwrap().ok);
    run(&mut session, "q", "i.query", "");
    let record = &session.interactive_history().unwrap().records()[1];
    assert_eq!(record.before_hash, hash);
    assert_eq!(
        record.before_origin.as_ref().unwrap().path.as_ref(),
        "ordinary"
    );
    assert_eq!(session.db().snapshot().design.insts.len(), 3);
}

fn lifecycle_store() -> (
    Session,
    ViewCatalog,
    tempfile::TempDir,
    sc_app::rundir::RunDir,
) {
    let directory = tempfile::tempdir().unwrap();
    let run_dir = sc_app::rundir::RunDir::create(&directory.path().join("run")).unwrap();
    let store = CheckpointStore::new(
        &run_dir,
        None,
        &build(),
        &sc_worker::Workers::default(),
        false,
    );
    let (session, catalog) = setup_store(8, Box::new(store));
    (session, catalog, directory, run_dir)
}

#[test]
fn store_replacement_refuses_pending_cleanup_and_preserves_original_ownership() {
    let (mut session, _catalog, _directory, run_dir) = lifecycle_store();
    run(&mut session, "a", "t.grow", "params = { n = 1 }");
    run(&mut session, "bad", "t.panic", "");
    run(
        &mut session,
        "bad2",
        "i.action",
        "params = { action = 'reserve_reject' }",
    );
    let file = run_dir.checkpoints().join("session_recovery.r1.sckpt");
    let bytes = std::fs::read(&file).unwrap();
    let key = session.canonical_command_key();
    let count = session.interactive_history().unwrap().records().len();
    let error = session
        .replace_store(Box::new(
            CheckpointStore::temp(&build(), &sc_worker::Workers::default()).unwrap(),
        ))
        .unwrap_err();
    assert_eq!(error.code().as_str(), "APP1112");
    assert!(error.message.contains("persistent Session lifetime"));
    assert_eq!(session.canonical_command_key(), key);
    assert_eq!(
        session.interactive_history().unwrap().records().len(),
        count
    );
    assert_eq!(std::fs::read(&file).unwrap(), bytes);
    assert_eq!(
        run(&mut session, "q", "i.query", "").disposition,
        InteractiveDisposition::Accepted
    );
    assert!(
        !file.exists(),
        "the original store must complete its owned cleanup"
    );
}

#[test]
fn store_replacement_refuses_even_empty_enabled_history_without_resetting_it() {
    let (mut session, _catalog) = setup(1);
    let key = session.canonical_command_key();
    assert_eq!(
        session
            .replace_store(Box::new(
                CheckpointStore::temp(&build(), &sc_worker::Workers::default()).unwrap()
            ))
            .unwrap_err()
            .code()
            .as_str(),
        "APP1112"
    );
    assert_eq!(session.canonical_command_key(), key);
    assert_eq!(
        run(&mut session, "a", "t.grow", "params = { n = 1 }").disposition,
        InteractiveDisposition::Accepted
    );
    assert!(matches!(
        session.run_interactive(
            session.canonical_command_key().unwrap(),
            step("q", "i.query", ""),
            &opts(),
            &mut []
        ),
        Err(InteractiveAdmissionError::HistoryCapacity)
    ));
}

#[test]
fn store_replacement_refuses_record_referenced_baseline_without_erasing_history() {
    let (mut session, _catalog, _directory, run_dir) = lifecycle_store();
    run(&mut session, "a", "t.grow", "params = { n = 1 }");
    run(&mut session, "bad", "t.panic", "");
    run(&mut session, "q", "i.query", "");
    let file = run_dir.checkpoints().join("session_recovery.r1.sckpt");
    let bytes = std::fs::read(&file).unwrap();
    let key = session.canonical_command_key();
    let record = &session.interactive_history().unwrap().records()[1];
    assert_eq!(
        record.before_origin.as_ref().unwrap().path.as_ref(),
        "session_recovery.r1"
    );
    let error = session
        .replace_store(Box::new(
            CheckpointStore::temp(&build(), &sc_worker::Workers::default()).unwrap(),
        ))
        .unwrap_err();
    assert_eq!(error.code().as_str(), "APP1112");
    assert_eq!(session.canonical_command_key(), key);
    assert_eq!(session.interactive_history().unwrap().records().len(), 2);
    assert_eq!(std::fs::read(&file).unwrap(), bytes);
    assert_eq!(
        run(&mut session, "q2", "i.query", "").disposition,
        InteractiveDisposition::Accepted
    );
    assert_eq!(std::fs::read(file).unwrap(), bytes);
    assert_eq!(session.interactive_history().unwrap().records().len(), 3);
}

#[test]
fn typed_and_stale_admission_have_no_epoch_or_history_effect() {
    let (mut session, _) = setup(1);
    let key = session.canonical_command_key().unwrap();
    let bad = step("bad", "t.grow", "params = { n = 'wrong' }");
    let error = session
        .run_interactive(key, bad, &opts(), &mut [])
        .unwrap_err();
    let InteractiveAdmissionError::Diagnostic(d) = error else {
        panic!("typed diagnostic lost")
    };
    assert_eq!(d.code().as_str(), "API0001");
    assert!(d.message.contains("invalid type"));
    assert_eq!(session.canonical_command_key(), Some(key));
    assert!(session.db().history().is_empty());
    assert!(session.interactive_history().unwrap().records().is_empty());
    let result = session
        .run_interactive(
            key,
            step("a", "t.grow", "params = { n = 1 }"),
            &opts(),
            &mut [],
        )
        .unwrap();
    assert_eq!(result.disposition, InteractiveDisposition::Accepted);
    assert!(matches!(
        session.run_interactive(
            key,
            step("b", "t.grow", "params = { n = 1 }"),
            &opts(),
            &mut []
        ),
        Err(InteractiveAdmissionError::StaleView)
    ));
    assert!(matches!(
        session.run_interactive(
            session.canonical_command_key().unwrap(),
            step("b", "t.grow", "params = { n = 1 }"),
            &opts(),
            &mut []
        ),
        Err(InteractiveAdmissionError::HistoryCapacity)
    ));
    assert_eq!(session.db().snapshot().design.insts.len(), 1);
}
