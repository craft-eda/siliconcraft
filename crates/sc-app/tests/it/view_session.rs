//! Accepted Session publications own their exact step metadata.
#![allow(clippy::unwrap_used, clippy::expect_used, reason = "test code")]

use super::common;

use std::sync::Arc;
use std::time::Duration;

use common::{build, flow_of, opts, registry};
use sc_api::command::{Command, CommandKind, CommandMeta, Registry as _, Stability};
use sc_api::diag::Diagnostic;
use sc_api::event::{Event, EventBody, Metric};
use sc_app::flow::Flow;
use sc_app::session::Session;
use sc_app::sink::{MemorySink, Sink};
use sc_app::view::metadata::{FrozenMetadataPolicy, FrozenMetadataRef};
use sc_app::view::timing_config::ResolvedTimingConfig;
use sc_app::view::{ClientId, PublicationKind, SystemClock, ViewCatalog, ViewConfig};
use sc_app::view::{Lease, PublishedView};
use sc_kernel::Ctx;
use sc_view::limits::Limits;
use std::sync::Mutex;

struct Query;
impl Command<Ctx> for Query {
    type Params = common::NoParams;
    type Output = u32;
    fn meta(&self) -> CommandMeta {
        CommandMeta::new(
            "v.query",
            "Count instances.",
            CommandKind::Query,
            Stability::Experimental,
            &[],
            &[],
        )
        .with_stub_help()
    }
    fn run(&self, ctx: &mut Ctx, _: Self::Params) -> Result<u32, Diagnostic> {
        Ok(ctx.db.snapshot().design.insts.len())
    }
}
struct Swap;
impl Command<Ctx> for Swap {
    type Params = common::NoParams;
    type Output = ();
    fn meta(&self) -> CommandMeta {
        CommandMeta::new(
            "v.swap",
            "Replace the source.",
            CommandKind::Mutation,
            Stability::Experimental,
            &[],
            &[],
        )
        .with_stub_help()
    }
    fn run(&self, ctx: &mut Ctx, _: Self::Params) -> Result<(), Diagnostic> {
        ctx.db = sc_db::Db::new();
        Ok(())
    }
}

struct Compact;
impl Command<Ctx> for Compact {
    type Params = common::NoParams;
    type Output = ();
    fn meta(&self) -> CommandMeta {
        CommandMeta::new(
            "v.compact",
            "Compact the database.",
            CommandKind::Mutation,
            Stability::Experimental,
            &[],
            &[],
        )
        .with_stub_help()
    }
    fn run(&self, ctx: &mut Ctx, _: Self::Params) -> Result<(), Diagnostic> {
        let _ = ctx.db.compact()?;
        Ok(())
    }
}
struct CommitError;
impl Command<Ctx> for CommitError {
    type Params = common::NoParams;
    type Output = ();
    fn meta(&self) -> CommandMeta {
        CommandMeta::new(
            "v.error",
            "Commit then fail.",
            CommandKind::Mutation,
            Stability::Experimental,
            &[],
            &[],
        )
        .with_stub_help()
    }
    fn run(&self, ctx: &mut Ctx, _: Self::Params) -> Result<(), Diagnostic> {
        let mut txn = ctx.db.begin();
        txn.add_module("failed");
        let _ = txn.commit("failed");
        Err(Diagnostic::new(sc_io::IO0002, "committed then failed"))
    }
}
struct Work;
impl Command<Ctx> for Work {
    type Params = common::NoParams;
    type Output = u64;
    fn meta(&self) -> CommandMeta {
        CommandMeta::new(
            "v.work",
            "Charge exact work.",
            CommandKind::Mutation,
            Stability::Experimental,
            &[],
            &[],
        )
        .with_stub_help()
    }
    fn run(&self, ctx: &mut Ctx, _: Self::Params) -> Result<u64, Diagnostic> {
        ctx.env.job.charge(10)?;
        Ok(ctx.env.job.progress().done)
    }
}

type Held = Arc<Mutex<Vec<(Lease, Arc<PublishedView>)>>>;
struct Observe {
    catalog: Arc<ViewCatalog>,
    held: Held,
}
impl Sink for Observe {
    fn events(&mut self, events: &[Event]) -> Result<(), Diagnostic> {
        if events
            .iter()
            .any(|event| matches!(event.body, EventBody::StepEnd { .. }))
        {
            self.catalog.synchronize();
            let mut held = self.held.lock().unwrap();
            let lease = self
                .catalog
                .acquire_latest(ClientId(held.len() as u64 + 1))
                .unwrap();
            let view = self.catalog.get(lease.id, lease.key).unwrap();
            held.push((lease, view));
        }
        Ok(())
    }
    fn metrics(&mut self, _: &[Metric]) -> Result<(), Diagnostic> {
        Ok(())
    }
    fn finish(&mut self) -> Result<(), Diagnostic> {
        Ok(())
    }
}

fn timing() -> ResolvedTimingConfig {
    ResolvedTimingConfig::parse(br#"{"timing.grain":4,"timing.delay_calc":"estimate","timing.pd_degree":11,"timing.pd_alpha":0.45,"timing.net_model":"ceff","timing.ceff_iterations":8,"timing.wire":"none","timing.paths_per_endpoint":1,"timing.latch_iterations":16,"timing.exc_states":65536,"timing.check_full":false,"timing.gain_target":4.0,"timing.level_spare":0.125,"timing.overflow_rebuild":0.01,"timing.cone_limit":10000,"timing.preset_clear_arcs":false,"timing.clocks":"sdc","wire.signal_layer_range":[],"wire.clock_layer_range":[],"wire.signal_r_kohm_per_um":-1.0,"wire.signal_c_ff_per_um":-1.0,"wire.clock_r_kohm_per_um":-1.0,"wire.clock_c_ff_per_um":-1.0,"kernel.backend.sta":"cpu"}"#).unwrap()
}

fn setup() -> (Session, ViewCatalog) {
    setup_with(registry())
}
fn setup_with(reg: Arc<sc_app::Registry>) -> (Session, ViewCatalog) {
    let limits = Limits::default();
    let config = ViewConfig {
        handoff_slots: 4,
        anchors: 8,
        poll_interval: Duration::from_millis(1),
    };
    let policy = FrozenMetadataPolicy::from_limits(&limits, 100_000).unwrap();
    let (catalog, publisher) = ViewCatalog::new_with_metadata(
        &limits,
        config,
        Arc::new(SystemClock::default()),
        policy,
        Some(&timing()),
    )
    .unwrap();
    let session = Session::new(reg, build(), &sc_worker::Workers::default())
        .unwrap()
        .with_views(publisher)
        .unwrap();
    catalog.synchronize();
    (session, catalog)
}

#[test]
fn accepted_grow_owns_exact_history_and_configuration() {
    let (mut session, catalog) = setup();
    let f = Flow::parse(
        &flow_of(&[("a", "t.grow", "params = { n = 3 }")]),
        "f.toml",
        &registry(),
    )
    .unwrap();
    assert!(session.run_flow(&f, &opts(), &mut []).unwrap().ok);
    catalog.synchronize();
    let lease = catalog.acquire_latest(ClientId(1)).unwrap();
    let view = catalog.get(lease.id, lease.key).unwrap();
    assert_eq!(lease.key.session, session.view_session().unwrap());
    assert_eq!(
        (
            lease.key.design,
            lease.key.generation,
            lease.key.epoch,
            lease.key.revision
        ),
        (2, 0, 1, 0)
    );
    assert_eq!(view.kind(), PublicationKind::Accepted);
    let FrozenMetadataRef::Captured {
        history,
        configuration,
    } = view.metadata()
    else {
        panic!("Session metadata absent")
    };
    assert_eq!(history.len(), 1);
    assert_eq!(history.applied(), 1);
    let entry = history.entry(0).unwrap();
    assert_eq!(
        (entry.label, entry.epoch.0, entry.applied),
        ("grow", 1, true)
    );
    assert_eq!(configuration.unwrap().digest, timing().digest());
    assert_eq!(session.db().snapshot().design.insts.len(), 3);
    let properties = sc_app::view::properties::query(
        &catalog,
        &sc_view::request::PropertiesQuery {
            lease: lease.id,
            key: lease.key,
            object: sc_view::ObjectId {
                kind: sc_view::ObjectKind::Instance,
                raw: 2,
            },
            limit: 3,
            cursor: None,
        },
        &Limits::default(),
        &sc_kernel::Job::new(None),
    )
    .unwrap();
    assert_eq!(
        properties.data.properties[0],
        sc_view::response::Property::Name("a_2".into())
    );
}

#[test]
fn two_clients_with_the_same_key_retain_different_exact_step_histories() {
    let reg = common::registry_with(|r| r.add(Box::new(Query)));
    let (mut session, catalog) = setup_with(reg.clone());
    let catalog = Arc::new(catalog);
    let held = Held::default();
    let f = Flow::parse(
        &flow_of(&[("a", "t.grow", "params = { n = 3 }"), ("q", "v.query", "")]),
        "f.toml",
        &reg,
    )
    .unwrap();
    assert!(
        session
            .run_flow(
                &f,
                &opts(),
                &mut [Box::new(Observe {
                    catalog: catalog.clone(),
                    held: held.clone()
                })]
            )
            .unwrap()
            .ok
    );
    let held = held.lock().unwrap();
    assert_eq!(held.len(), 2);
    assert_eq!(held[0].0.key, held[1].0.key);
    assert_eq!((held[0].0.key.design, held[0].0.key.revision), (2, 0));
    for (index, expected) in [(0, 1), (1, 0)] {
        let (lease, _) = &held[index];
        let view = catalog.get(lease.id, lease.key).unwrap();
        let FrozenMetadataRef::Captured { history, .. } = view.metadata() else {
            panic!("metadata absent")
        };
        assert_eq!((history.len(), history.applied()), (expected, expected));
        let page = sc_app::view::history::query(
            &catalog,
            &sc_view::request::HistoryQuery {
                lease: lease.id,
                key: lease.key,
                limit: 2,
                cursor: None,
            },
            &Limits::default(),
            &sc_kernel::Job::new(None),
        )
        .unwrap();
        let want = if index == 0 {
            vec![sc_view::response::HistoryEntry {
                label: "grow".into(),
                epoch: 1,
                applied: true,
            }]
        } else {
            vec![]
        };
        assert_eq!(page.data, want);
        assert!(!page.truncated && page.next.is_none());
        if index == 0 {
            let entry = history.entry(0).unwrap();
            assert_eq!(
                (entry.label, entry.epoch.0, entry.applied),
                ("grow", 1, true)
            );
        }
    }
}

#[test]
fn design_identity_is_session_local_and_detects_equal_epoch_command_replacement() {
    for _ in 0..17 {
        let _unrelated = sc_db::Db::new();
    }
    let reg = common::registry_with(|r| {
        r.add(Box::new(Query));
        r.add(Box::new(Swap));
    });
    let (mut session, catalog) = setup_with(reg.clone());
    let catalog = Arc::new(catalog);
    let bootstrap = catalog.acquire_latest(ClientId(50)).unwrap();
    assert_eq!(bootstrap.key.design, 1);
    let held = Held::default();
    let f = Flow::parse(
        &flow_of(&[
            ("a", "v.query", ""),
            ("q", "v.query", ""),
            ("s", "v.swap", ""),
            ("branch", "v.query", "after = \"a\""),
        ]),
        "f.toml",
        &reg,
    )
    .unwrap();
    assert!(
        session
            .run_flow(
                &f,
                &opts(),
                &mut [Box::new(Observe {
                    catalog: catalog.clone(),
                    held: held.clone()
                })]
            )
            .unwrap()
            .ok
    );
    let held = held.lock().unwrap();
    assert_eq!(
        held.iter()
            .map(|(lease, _)| (
                lease.key.design,
                lease.key.generation,
                lease.key.epoch,
                lease.key.revision
            ))
            .collect::<Vec<_>>(),
        [(2, 0, 0, 0), (2, 0, 0, 0), (3, 0, 0, 0), (4, 0, 0, 0)]
    );
    assert_eq!(
        catalog.get(bootstrap.id, bootstrap.key).unwrap_err().kind,
        sc_view::error::ErrorKind::LeaseExpired
    );
    assert_eq!(
        catalog.get(held[0].0.id, held[0].0.key).unwrap_err().kind,
        sc_view::error::ErrorKind::LeaseExpired
    );
    assert!(catalog.get(held[3].0.id, held[3].0.key).is_ok());
}

#[test]
fn publication_does_not_change_engine_events_metrics_outputs_or_final_state() {
    // MemorySink's records can be shared after a Session run through a small forwarding sink.
    #[derive(Clone, Default)]
    struct Shared(Arc<Mutex<MemorySink>>);
    impl Sink for Shared {
        fn events(&mut self, e: &[Event]) -> Result<(), Diagnostic> {
            self.0.lock().unwrap().events(e)
        }
        fn metrics(&mut self, m: &[Metric]) -> Result<(), Diagnostic> {
            self.0.lock().unwrap().metrics(m)
        }
        fn finish(&mut self) -> Result<(), Diagnostic> {
            Ok(())
        }
    }
    let f = Flow::parse(
        &flow_of(&[
            ("a", "t.grow", "params = { n = 3 }"),
            ("b", "t.shuffle", "params = { iters = 2 }"),
        ]),
        "f.toml",
        &registry(),
    )
    .unwrap();
    let mut plain = Session::new(registry(), build(), &sc_worker::Workers::default()).unwrap();
    let (mut viewed, _catalog) = setup();
    let a = Shared::default();
    let b = Shared::default();
    let first = plain
        .run_flow(&f, &opts(), &mut [Box::new(a.clone())])
        .unwrap();
    let second = viewed
        .run_flow(&f, &opts(), &mut [Box::new(b.clone())])
        .unwrap();
    assert_eq!(first, second);
    let a = a.0.lock().unwrap();
    let b = b.0.lock().unwrap();
    assert_eq!(a.events, b.events);
    assert_eq!(a.metrics, b.metrics);
    assert_eq!(plain.db().snapshot().epoch, viewed.db().snapshot().epoch);
    assert!(
        plain
            .db()
            .snapshot()
            .design
            .content_eq(&viewed.db().snapshot().design)
    );
    assert_eq!(
        plain.db().history_state().applied,
        viewed.db().history_state().applied
    );
}

#[test]
fn execute_with_views_preserves_checkpoint_facts_outputs_and_exact_work() {
    let reg = common::registry_with(|r| r.add(Box::new(Work)));
    let text = flow_of(&[
        ("a", "t.grow", "params = { n = 3 }"),
        ("b", "t.shuffle", "params = { iters = 2 }"),
        ("c", "v.work", "knobs = { \"run.work_budget\" = 10 }"),
    ]);
    let root = tempfile::tempdir().unwrap();
    let invoke = |name: &str| sc_app::run::Invocation {
        flow: Flow::parse(&text, "f.toml", &reg).unwrap(),
        opts: opts(),
        run_dir: Some(root.path().join(name)),
        input_run: None,
        sarif: None,
        notes: Vec::new(),
    };
    let plain = sc_app::run::execute(reg.clone(), invoke("plain")).unwrap();
    let limits = Limits::default();
    let (catalog, publisher) = ViewCatalog::new_with_metadata(
        &limits,
        ViewConfig {
            handoff_slots: 4,
            anchors: 8,
            poll_interval: Duration::from_millis(1),
        },
        Arc::new(SystemClock::default()),
        FrozenMetadataPolicy::from_limits(&limits, 100_000).unwrap(),
        Some(&timing()),
    )
    .unwrap();
    let viewed_invocation = invoke("viewed");
    let viewed = sc_app::run::execute_with_views(reg, viewed_invocation, publisher).unwrap();
    assert_eq!(plain, viewed);
    assert_eq!(
        viewed.outputs.last().unwrap(),
        &("c".into(), serde_json::json!(10))
    );
    for path in [
        "config.lock",
        "config.local",
        "events.jsonl",
        "checkpoints/a.sckpt",
        "checkpoints/b.sckpt",
        "checkpoints/c.sckpt",
    ] {
        assert!(
            std::fs::read(root.path().join("plain").join(path)).unwrap()
                == std::fs::read(root.path().join("viewed").join(path)).unwrap(),
            "{path} differs"
        );
    }
    #[cfg(feature = "parquet")]
    assert_eq!(
        std::fs::read(root.path().join("plain/metrics.parquet")).unwrap(),
        std::fs::read(root.path().join("viewed/metrics.parquet")).unwrap()
    );
    catalog.synchronize();
    assert_eq!(
        catalog.acquire_latest(ClientId(1)).unwrap_err().kind,
        sc_view::error::ErrorKind::Unavailable
    );
}

#[derive(Clone, Default)]
struct FailureProbe {
    fail_load: Arc<std::sync::atomic::AtomicBool>,
    fail_save: Arc<std::sync::atomic::AtomicBool>,
    fail_alias: Arc<std::sync::atomic::AtomicBool>,
    alter_facts: Arc<std::sync::atomic::AtomicBool>,
    saves: Arc<Mutex<Vec<(String, sc_api::fact::FactSet)>>>,
    boundaries: Arc<Mutex<Vec<(String, PublicationKind, u64)>>>,
}
struct BoundaryStore {
    inner: sc_app::store::CheckpointStore,
    catalog: Arc<ViewCatalog>,
    probe: FailureProbe,
}
impl BoundaryStore {
    fn observe(&self, boundary: &str) {
        self.catalog.synchronize();
        let lease = self.catalog.acquire_latest(ClientId(90)).unwrap();
        let view = self.catalog.get(lease.id, lease.key).unwrap();
        self.probe
            .boundaries
            .lock()
            .unwrap()
            .push((boundary.into(), view.kind(), lease.key.epoch));
        self.catalog.release(lease.id).unwrap();
    }
}
impl sc_app::store::StepStore for BoundaryStore {
    fn save(
        &mut self,
        step: &sc_app::flow::StepPath,
        hash: sc_db::checkpoint::CheckpointHash,
        facts: sc_api::fact::FactSet,
        db: &sc_db::Db,
    ) -> Result<(), Diagnostic> {
        self.observe(&format!("save {}", step.as_str()));
        if step.as_str() == "b"
            && self
                .probe
                .fail_save
                .load(std::sync::atomic::Ordering::SeqCst)
        {
            return Err(Diagnostic::new(sc_io::IO0002, "disk full"));
        }
        self.probe
            .saves
            .lock()
            .unwrap()
            .push((step.as_str().into(), facts));
        self.inner.save(step, hash, facts, db)
    }
    fn load(
        &self,
        step: &sc_app::flow::StepPath,
        hash: sc_db::checkpoint::CheckpointHash,
    ) -> Result<sc_app::store::Loaded, Diagnostic> {
        self.observe(&format!("load {}", step.as_str()));
        if self
            .probe
            .fail_load
            .load(std::sync::atomic::Ordering::SeqCst)
        {
            return Err(Diagnostic::new(sc_io::IO0002, "cannot read"));
        }
        let mut loaded = self.inner.load(step, hash)?;
        if self
            .probe
            .alter_facts
            .load(std::sync::atomic::Ordering::SeqCst)
        {
            loaded.facts = sc_api::fact::FactSet::new();
        }
        Ok(loaded)
    }
    fn alias(
        &mut self,
        step: &sc_app::flow::StepPath,
        hash: sc_db::checkpoint::CheckpointHash,
        input: &sc_app::flow::StepPath,
        input_hash: sc_db::checkpoint::CheckpointHash,
    ) -> Result<bool, Diagnostic> {
        self.observe(&format!("alias {}", step.as_str()));
        if self
            .probe
            .fail_alias
            .load(std::sync::atomic::Ordering::SeqCst)
        {
            return Err(Diagnostic::new(sc_io::IO0002, "alias full"));
        }
        self.inner.alias(step, hash, input, input_hash)
    }
}
#[derive(Clone)]
struct CaptureA {
    catalog: Arc<ViewCatalog>,
    held: Held,
    events: Arc<Mutex<Vec<Event>>>,
}
impl Sink for CaptureA {
    fn events(&mut self, events: &[Event]) -> Result<(), Diagnostic> {
        self.events.lock().unwrap().extend_from_slice(events);
        if events
            .iter()
            .any(|event| event.step == "a" && matches!(event.body, EventBody::StepEnd { .. }))
        {
            self.catalog.synchronize();
            let lease = self.catalog.acquire_latest(ClientId(1)).unwrap();
            let view = self.catalog.get(lease.id, lease.key).unwrap();
            self.held.lock().unwrap().push((lease, view));
        }
        Ok(())
    }
    fn metrics(&mut self, _: &[Metric]) -> Result<(), Diagnostic> {
        Ok(())
    }
    fn finish(&mut self) -> Result<(), Diagnostic> {
        Ok(())
    }
}
fn failure_case(
    command: &str,
    extra: &str,
    save: bool,
    alias: bool,
    load: bool,
) -> (
    Session,
    Arc<ViewCatalog>,
    FailureProbe,
    CaptureA,
    sc_app::session::RunReport,
) {
    let reg = common::registry_with(|r| {
        r.add(Box::new(Query));
        r.add(Box::new(CommitError));
    });
    let (session, catalog) = setup_with(reg.clone());
    let catalog = Arc::new(catalog);
    let probe = FailureProbe::default();
    probe
        .fail_save
        .store(save, std::sync::atomic::Ordering::SeqCst);
    probe
        .fail_alias
        .store(alias, std::sync::atomic::Ordering::SeqCst);
    probe
        .fail_load
        .store(load, std::sync::atomic::Ordering::SeqCst);
    let store = BoundaryStore {
        inner: sc_app::store::CheckpointStore::temp(&build(), &sc_worker::Workers::default())
            .unwrap(),
        catalog: catalog.clone(),
        probe: probe.clone(),
    };
    let mut session = session;
    session.replace_store(Box::new(store)).unwrap();
    let sink = CaptureA {
        catalog: catalog.clone(),
        held: Held::default(),
        events: Arc::default(),
    };
    let f = Flow::parse(
        &flow_of(&[("a", "t.grow", "params = { n = 3 }"), ("b", command, extra)]),
        "f.toml",
        &reg,
    )
    .unwrap();
    let report = session
        .run_flow(&f, &opts(), &mut [Box::new(sink.clone())])
        .unwrap();
    catalog.synchronize();
    (session, catalog, probe, sink, report)
}

#[test]
fn command_policy_save_and_alias_failure_publish_only_restored_state_after_reload() {
    for (command, extra, save, alias, code, detail) in [
        (
            "v.error",
            "",
            false,
            false,
            "IO0002",
            "committed then failed",
        ),
        ("t.panic", "", false, false, "KRN0004", "boom"),
        (
            "t.warn",
            "knobs = { diag.policy = { TST0001 = \"deny\" } }",
            false,
            false,
            "TST0001",
            "careful",
        ),
        (
            "t.grow",
            "params = { n = 2 }",
            true,
            false,
            "IO0002",
            "disk full",
        ),
        ("v.query", "", false, true, "IO0002", "alias full"),
    ] {
        let (session, catalog, probe, sink, report) =
            failure_case(command, extra, save, alias, false);
        assert!(!report.ok);
        assert!(report.outputs.iter().all(|(step, _)| step != "b"));
        let events = sink.events.lock().unwrap();
        let diags = events
            .iter()
            .filter_map(|event| {
                if let EventBody::Diagnostic { diagnostic, .. } = &event.body {
                    Some(diagnostic)
                } else {
                    None
                }
            })
            .collect::<Vec<_>>();
        assert!(
            diags.iter().any(|diag| diag.code().as_str() == code
                && diag.message.contains(detail)
                && diag.step.as_deref() == Some("b")),
            "{diags:?}"
        );
        assert_eq!(session.db().snapshot().design.insts.len(), 3);
        let lease = catalog.acquire_latest(ClientId(2)).unwrap();
        let view = catalog.get(lease.id, lease.key).unwrap();
        assert_eq!(
            (lease.key.design, lease.key.epoch, view.kind()),
            (3, 0, PublicationKind::Restored)
        );
        let FrozenMetadataRef::Captured { history, .. } = view.metadata() else {
            panic!("metadata absent")
        };
        assert!(history.is_empty());
        assert_eq!(history.applied(), 0);
        let held = sink.held.lock().unwrap();
        assert_eq!(
            catalog.get(held[0].0.id, held[0].0.key).unwrap_err().kind,
            sc_view::error::ErrorKind::LeaseExpired
        );
        let FrozenMetadataRef::Captured { history, .. } = held[0].1.metadata() else {
            panic!("metadata absent")
        };
        assert_eq!(history.entry(0).unwrap().label, "grow");
        assert_eq!(
            *probe.saves.lock().unwrap(),
            [(
                "a".into(),
                [sc_api::fact::Fact::Netlist].into_iter().collect()
            )]
        );
        let boundaries = probe.boundaries.lock().unwrap();
        assert_eq!(
            boundaries[0],
            ("save a".into(), PublicationKind::InputReset, 0)
        );
        assert_eq!(
            boundaries.last().unwrap(),
            &("load a".into(), PublicationKind::InputReset, 1)
        );
        assert!(
            boundaries
                .iter()
                .skip(1)
                .all(|(_, kind, epoch)| *kind == PublicationKind::InputReset && *epoch == 1),
            "{boundaries:?}"
        );
    }
}

#[test]
fn generation_change_keeps_design_identity_and_freezes_empty_compacted_history() {
    let reg = common::registry_with(|r| r.add(Box::new(Compact)));
    let (mut session, catalog) = setup_with(reg.clone());
    let catalog = Arc::new(catalog);
    let held = Held::default();
    let f = Flow::parse(
        &flow_of(&[
            ("a", "t.grow", "params = { n = 3 }"),
            ("c", "v.compact", ""),
        ]),
        "f.toml",
        &reg,
    )
    .unwrap();
    assert!(
        session
            .run_flow(
                &f,
                &opts(),
                &mut [Box::new(Observe {
                    catalog: catalog.clone(),
                    held: held.clone()
                })]
            )
            .unwrap()
            .ok
    );
    let held = held.lock().unwrap();
    assert_eq!(
        (
            held[0].0.key.design,
            held[0].0.key.generation,
            held[0].0.key.epoch
        ),
        (2, 0, 1)
    );
    assert_eq!(
        (
            held[1].0.key.design,
            held[1].0.key.generation,
            held[1].0.key.epoch
        ),
        (2, 1, 2)
    );
    assert!(catalog.get(held[0].0.id, held[0].0.key).is_ok());
    let FrozenMetadataRef::Captured { history, .. } = held[1].1.metadata() else {
        panic!("metadata absent")
    };
    assert!(history.is_empty());
    assert_eq!(session.db().snapshot().design.insts.len(), 3);
}

#[test]
fn input_load_and_fact_rejection_preserve_the_preceding_eligible_publication() {
    for facts in [false, true] {
        let (mut session, catalog, probe, _sink, report) =
            failure_case("v.query", "", false, false, false);
        assert!(report.ok);
        let lease = catalog.acquire_latest(ClientId(2)).unwrap();
        let status = session.view_status();
        let source = session.db().source_identity();
        probe
            .fail_load
            .store(!facts, std::sync::atomic::Ordering::SeqCst);
        probe
            .alter_facts
            .store(facts, std::sync::atomic::Ordering::SeqCst);
        let reg = common::registry_with(|r| r.add(Box::new(Query)));
        let f = Flow::parse(
            &flow_of(&[("a", "t.grow", "params = { n = 3 }"), ("b", "v.query", "")]),
            "f.toml",
            &reg,
        )
        .unwrap();
        let error = session
            .run_flow(
                &f,
                &sc_app::prepare::RunOptions {
                    from: Some("b".into()),
                    ..opts()
                },
                &mut [],
            )
            .unwrap_err();
        assert_eq!(
            error.code().as_str(),
            if facts { "APP0704" } else { "IO0002" }
        );
        assert!(if facts {
            error.message.contains("facts") && error.message.contains("`a`")
        } else {
            error.message == "cannot read"
        });
        assert_eq!(session.view_status(), status);
        assert!(source.same_db(&session.db().source_identity()));
        assert_eq!(session.db().snapshot().design.insts.len(), 3);
        assert!(catalog.get(lease.id, lease.key).is_ok());
        let current = catalog.acquire_latest(ClientId(3)).unwrap();
        assert_eq!(current.key, lease.key);
    }
}

#[test]
fn sink_failure_after_saved_acceptance_does_not_fabricate_restore() {
    struct FailSink;
    impl Sink for FailSink {
        fn events(&mut self, _: &[Event]) -> Result<(), Diagnostic> {
            Err(Diagnostic::new(sc_io::IO0002, "sink failed"))
        }
        fn metrics(&mut self, _: &[Metric]) -> Result<(), Diagnostic> {
            Ok(())
        }
        fn finish(&mut self) -> Result<(), Diagnostic> {
            Ok(())
        }
    }
    let (mut session, catalog) = setup();
    let f = Flow::parse(
        &flow_of(&[("a", "t.grow", "params = { n = 3 }")]),
        "f.toml",
        &registry(),
    )
    .unwrap();
    let error = session
        .run_flow(&f, &opts(), &mut [Box::new(FailSink)])
        .unwrap_err();
    assert_eq!(error.code(), sc_io::IO0002);
    assert_eq!(error.message, "sink failed");
    catalog.synchronize();
    let lease = catalog.acquire_latest(ClientId(1)).unwrap();
    let view = catalog.get(lease.id, lease.key).unwrap();
    assert_eq!(
        (lease.key.design, lease.key.epoch, view.kind()),
        (2, 1, PublicationKind::Accepted)
    );
    assert_eq!(session.db().snapshot().design.insts.len(), 3);
    let FrozenMetadataRef::Captured { history, .. } = view.metadata() else {
        panic!("metadata absent")
    };
    assert_eq!(history.entry(0).unwrap().label, "grow");
}

#[test]
fn restore_failure_preserves_accepted_lease_and_refuses_dirty_retry_until_valid_acquire() {
    use sc_app::session::SessionViewStatus;
    let (mut session, catalog, probe, sink, report) =
        failure_case("t.panic", "", false, false, true);
    assert!(!report.ok);
    assert_eq!(session.db().snapshot().design.insts.len(), 4);
    assert_eq!(session.view_status(), SessionViewStatus::Ineligible);
    assert_eq!(session.retry_views(), SessionViewStatus::Ineligible);
    assert_eq!(
        catalog.acquire_latest(ClientId(2)).unwrap_err().kind,
        sc_view::error::ErrorKind::Unavailable
    );
    let held = sink.held.lock().unwrap();
    let lease = held[0].0;
    let view = catalog.get(lease.id, lease.key).unwrap();
    let FrozenMetadataRef::Captured { history, .. } = view.metadata() else {
        panic!("metadata absent")
    };
    assert_eq!(
        (
            history.len(),
            history.applied(),
            history.entry(0).unwrap().label,
            history.entry(0).unwrap().epoch.0
        ),
        (1, 1, "grow", 1)
    );
    let events = sink.events.lock().unwrap();
    let diags = events
        .iter()
        .filter_map(|event| match &event.body {
            EventBody::Diagnostic { diagnostic, .. } if event.step == "b" => Some(diagnostic),
            _ => None,
        })
        .collect::<Vec<_>>();
    assert_eq!(
        diags
            .iter()
            .map(|diag| diag.code().as_str())
            .collect::<Vec<_>>(),
        ["KRN0004", "IO0002"]
    );
    assert!(diags[0].message.contains("boom"));
    assert_eq!(diags[1].message, "cannot read");
    probe
        .fail_load
        .store(false, std::sync::atomic::Ordering::SeqCst);
    // A fresh root acquire restores eligibility. The failed state was never offered.
    let f = Flow::parse(
        &flow_of(&[("fresh", "t.grow", "params = { n = 1 }")]),
        "f.toml",
        &registry(),
    )
    .unwrap();
    assert!(session.run_flow(&f, &opts(), &mut []).unwrap().ok);
    catalog.synchronize();
    let next = catalog.acquire_latest(ClientId(3)).unwrap();
    assert_eq!((next.key.design, next.key.epoch), (3, 1));
    assert_eq!(
        catalog.get(lease.id, lease.key).unwrap_err().kind,
        sc_view::error::ErrorKind::LeaseExpired
    );
}

#[test]
fn eligible_retry_recovers_after_worker_reclaims_the_only_metadata_buffer() {
    use sc_app::session::SessionViewStatus;
    use sc_app::view::{MetadataRefusal, PublishOutcome};
    let limits = Limits::default();
    let (catalog, publisher) = ViewCatalog::new_with_metadata(
        &limits,
        ViewConfig {
            handoff_slots: 1,
            anchors: 1,
            poll_interval: Duration::from_millis(1),
        },
        Arc::new(SystemClock::default()),
        FrozenMetadataPolicy::from_limits(&limits, 100_000).unwrap(),
        Some(&timing()),
    )
    .unwrap();
    let mut session = Session::new(registry(), build(), &sc_worker::Workers::default())
        .unwrap()
        .with_views(publisher)
        .unwrap();
    catalog.synchronize();
    let first = catalog.acquire_latest(ClientId(1)).unwrap();
    let held = catalog.get(first.id, first.key).unwrap();
    let weak = Arc::downgrade(&held);
    let f = Flow::parse(
        &flow_of(&[("a", "t.grow", "params = { n = 3 }")]),
        "f.toml",
        &registry(),
    )
    .unwrap();
    assert!(session.run_flow(&f, &opts(), &mut []).unwrap().ok);
    assert_eq!(
        session.view_status(),
        SessionViewStatus::Publication(PublishOutcome::MetadataRefused(MetadataRefusal::Capacity))
    );
    assert!(
        catalog.get(first.id, first.key).is_ok(),
        "new-source pool refusal must preserve the catalog lease"
    );
    catalog.release(first.id).unwrap();
    catalog.synchronize();
    let epoch = session.db().snapshot().epoch;
    let before = catalog.budget().available_bytes();
    drop(held);
    catalog.synchronize();
    assert_eq!(
        catalog.budget().available_bytes(),
        before,
        "external Weak must pin full view and metadata charge"
    );
    assert_eq!(
        session.retry_views(),
        SessionViewStatus::Publication(PublishOutcome::MetadataRefused(MetadataRefusal::Capacity))
    );
    drop(weak);
    catalog.synchronize();
    assert!(catalog.budget().available_bytes() > before);
    assert_eq!(
        session.retry_views(),
        SessionViewStatus::Publication(PublishOutcome::Queued)
    );
    catalog.synchronize();
    let second = catalog.acquire_latest(ClientId(2)).unwrap();
    let view = catalog.get(second.id, second.key).unwrap();
    assert_eq!(
        (second.key.design, second.key.epoch, view.kind()),
        (2, 1, PublicationKind::Accepted)
    );
    assert_eq!(session.db().snapshot().epoch, epoch);
    assert_eq!(session.db().history_state().groups[0].label, "grow");
    let FrozenMetadataRef::Captured { history, .. } = view.metadata() else {
        panic!("metadata absent")
    };
    assert_eq!(
        (
            history.len(),
            history.applied(),
            history.entry(0).unwrap().label
        ),
        (1, 1, "grow")
    );
}

#[test]
fn explicit_end_and_drop_invalidate_latest_and_leases_without_waiting_for_holders() {
    for explicit in [true, false] {
        let (mut session, catalog) = setup();
        let lease = catalog.acquire_latest(ClientId(1)).unwrap();
        let held = catalog.get(lease.id, lease.key).unwrap();
        if explicit {
            session.end_views();
            assert_eq!(
                session.retry_views(),
                sc_app::session::SessionViewStatus::Ended
            );
        }
        drop(session);
        assert_eq!(
            catalog.get(lease.id, lease.key).unwrap_err().kind,
            sc_view::error::ErrorKind::LeaseExpired
        );
        assert_eq!(
            catalog.acquire_latest(ClientId(2)).unwrap_err().kind,
            sc_view::error::ErrorKind::Unavailable
        );
        let FrozenMetadataRef::Captured { history, .. } = held.metadata() else {
            panic!("metadata absent")
        };
        assert!(history.is_empty());
        drop(held);
        catalog.synchronize();
        assert_eq!(
            catalog.acquire_latest(ClientId(2)).unwrap_err().kind,
            sc_view::error::ErrorKind::Unavailable
        );
    }
}

#[test]
fn metadata_free_publisher_is_rejected_on_attachment() {
    let (_, publisher) = ViewCatalog::new(
        &Limits::default(),
        ViewConfig {
            handoff_slots: 1,
            anchors: 2,
            poll_interval: Duration::from_millis(1),
        },
        Arc::new(SystemClock::default()),
    )
    .unwrap();
    let error = Session::new(registry(), build(), &sc_worker::Workers::default())
        .unwrap()
        .with_views(publisher)
        .unwrap_err();
    assert_eq!(error.code(), sc_app::codes::VIEW_PARAMS);
    assert!(error.message.contains("metadata"));
}

#[test]
fn refused_first_publication_still_disqualifies_session_attachment() {
    let limits = Limits {
        page_server_max: 1,
        page_client_request: 1,
        string_bytes: 4,
        ..Limits::default()
    };
    let (catalog, mut publisher) = ViewCatalog::new_with_metadata(
        &limits,
        ViewConfig {
            handoff_slots: 1,
            anchors: 2,
            poll_interval: Duration::from_millis(1),
        },
        Arc::new(SystemClock::default()),
        FrozenMetadataPolicy::from_limits(&limits, 100_000).unwrap(),
        None,
    )
    .unwrap();
    let mut db = sc_db::Db::new();
    db.configure_view_accounting(100_000);
    let _ = db.begin().commit("a");
    let _ = db.begin().commit("b");
    assert_eq!(
        publisher.try_publish_metadata(
            &db,
            sc_view::SessionId([8; 16]),
            1,
            PublicationKind::Accepted
        ),
        sc_app::view::PublishOutcome::MetadataRefused(sc_app::view::MetadataRefusal::Entries)
    );
    assert_eq!(
        catalog.acquire_latest(ClientId(1)).unwrap_err().kind,
        sc_view::error::ErrorKind::Unavailable
    );
    let error = Session::new(registry(), build(), &sc_worker::Workers::default())
        .unwrap()
        .with_views(publisher)
        .unwrap_err();
    assert_eq!(error.code(), sc_app::codes::VIEW_PARAMS);
    assert!(error.message.contains("fresh"));
}

#[test]
fn complete_history_limits_refuse_without_capture_or_engine_change() {
    use sc_app::view::{MetadataRefusal, PublishOutcome};
    let limits = Limits {
        page_server_max: 1,
        page_client_request: 1,
        string_bytes: 4,
        ..Limits::default()
    };
    let policy = FrozenMetadataPolicy::from_limits(&limits, 100_000).unwrap();
    assert_eq!(
        (policy.entries(), policy.label_bytes(), policy.total_bytes()),
        (1, 4, 4)
    );
    let (catalog, mut publisher) = ViewCatalog::new_with_metadata(
        &limits,
        ViewConfig {
            handoff_slots: 1,
            anchors: 2,
            poll_interval: Duration::from_millis(1),
        },
        Arc::new(SystemClock::default()),
        policy,
        None,
    )
    .unwrap();
    let mut db = sc_db::Db::new();
    db.configure_view_accounting(100_000);
    let _ = db.begin().commit("éé");
    let session = sc_view::SessionId([7; 16]);
    assert_eq!(
        publisher.try_publish_metadata(&db, session, 1, PublicationKind::Accepted),
        PublishOutcome::Queued
    );
    catalog.synchronize();
    let first = catalog.acquire_latest(ClientId(1)).unwrap();
    let held = catalog.get(first.id, first.key).unwrap();
    let FrozenMetadataRef::Captured {
        history,
        configuration,
    } = held.metadata()
    else {
        panic!("metadata absent")
    };
    assert_eq!(history.entry(0).unwrap().label, "éé");
    assert!(configuration.is_none());
    let _ = db.begin().commit("two");
    let snapshot = db.capture_view();
    let refs = Arc::strong_count(&snapshot);
    assert_eq!(
        publisher.try_publish_metadata(&db, session, 1, PublicationKind::Accepted),
        PublishOutcome::MetadataRefused(MetadataRefusal::Entries)
    );
    assert_eq!(Arc::strong_count(&snapshot), refs);
    assert_eq!(db.history_state().groups.len(), 2);
    assert_eq!(history.entry(0).unwrap().label, "éé");
    db.start_step();
    let _ = db.begin().commit("ééx");
    assert_eq!(
        publisher.try_publish_metadata(&db, session, 1, PublicationKind::Accepted),
        PublishOutcome::MetadataRefused(MetadataRefusal::LabelBytes)
    );
    assert_eq!(db.history_state().groups[0].label, "ééx");
}
