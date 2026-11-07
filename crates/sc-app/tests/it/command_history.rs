//! Whole-command actions preserve journal identity, facts and accepted branch ownership.
#![allow(clippy::unwrap_used, clippy::expect_used, reason = "test code")]
use super::common;
use common::{build, opts};
use sc_api::command::{Command, CommandKind, CommandMeta, Registry as _, Stability};
use sc_api::diag::Diagnostic;
use sc_api::fact::Fact;
use sc_app::flow::Step;
use sc_app::session::{
    InteractiveAdmissionError, InteractiveDisposition, Session, SessionHistoryPolicy,
};
use sc_app::view::metadata::FrozenMetadataPolicy;
use sc_app::view::{SystemClock, ViewCatalog, ViewConfig};
use sc_kernel::Ctx;
use sc_view::limits::Limits;
use std::sync::Arc;
use std::time::Duration;

struct Mutation;
impl Command<Ctx> for Mutation {
    type Params = common::NoParams;
    type Output = ();
    fn meta(&self) -> CommandMeta {
        CommandMeta::new(
            "h.mutation",
            "Commit two groups.",
            CommandKind::Mutation,
            Stability::Experimental,
            &[],
            &[],
        )
        .with_undoable(true)
        .with_stub_help()
    }
    fn run(&self, ctx: &mut Ctx, _: Self::Params) -> Result<(), Diagnostic> {
        for label in ["first", "second"] {
            let mut tx = ctx.db.begin();
            tx.add_module(label);
            let _ = tx.commit(label);
        }
        Ok(())
    }
}
struct FactOnly;
impl Command<Ctx> for FactOnly {
    type Params = common::NoParams;
    type Output = ();
    fn meta(&self) -> CommandMeta {
        CommandMeta::new(
            "h.fact",
            "Provide a fact.",
            CommandKind::Mutation,
            Stability::Experimental,
            &[],
            &[],
        )
        .with_facts(&[], &[Fact::Constraints], &[])
        .with_undoable(true)
        .with_stub_help()
    }
    fn run(&self, _: &mut Ctx, _: Self::Params) -> Result<(), Diagnostic> {
        Ok(())
    }
}
struct Query;
impl Command<Ctx> for Query {
    type Params = common::NoParams;
    type Output = ();
    fn meta(&self) -> CommandMeta {
        CommandMeta::new(
            "h.query",
            "Read state.",
            CommandKind::Query,
            Stability::Experimental,
            &[],
            &[],
        )
        .with_stub_help()
    }
    fn run(&self, _: &mut Ctx, _: Self::Params) -> Result<(), Diagnostic> {
        Ok(())
    }
}
fn fixture_store(store: Option<Box<dyn sc_app::store::StepStore>>) -> (Session, ViewCatalog) {
    let registry = common::registry_with(|r| {
        r.add(Box::new(Mutation));
        r.add(Box::new(FactOnly));
        r.add(Box::new(Query));
    });
    let limits = Limits::default();
    let (catalog, publisher) = ViewCatalog::new_with_metadata(
        &limits,
        ViewConfig {
            handoff_slots: 4,
            anchors: 4,
            poll_interval: Duration::from_millis(1),
        },
        Arc::new(SystemClock::default()),
        FrozenMetadataPolicy::from_limits(&limits, 100_000).unwrap(),
        None,
    )
    .unwrap();
    let mut session = Session::new(registry, build(), &opts().workers)
        .unwrap()
        .with_views(publisher)
        .unwrap();
    if let Some(store) = store {
        session.replace_store(store).unwrap();
    }
    session
        .enable_interactive(SessionHistoryPolicy::new(32, 1_048_576).unwrap())
        .unwrap();
    (session, catalog)
}
fn fixture() -> (Session, ViewCatalog) {
    fixture_store(None)
}
fn step(path: &str, command: &str) -> Step {
    sc_app::flow::Flow::parse(
        &format!("[[step]]\npath = '{path}'\ncommand = '{command}'\n"),
        "test",
        &common::registry_with(|r| {
            r.add(Box::new(Mutation));
            r.add(Box::new(FactOnly));
            r.add(Box::new(Query));
        }),
    )
    .unwrap()
    .steps
    .remove(0)
}
fn run(session: &mut Session, path: &str, command: &str) {
    let result = session
        .run_interactive(
            session.canonical_command_key().unwrap(),
            step(path, command),
            &opts(),
            &mut [],
        )
        .unwrap();
    assert_eq!(
        result.disposition,
        InteractiveDisposition::Accepted,
        "{:?}",
        result.diagnostics
    );
}
fn active_sequences(session: &Session) -> Vec<u64> {
    session
        .interactive_history()
        .unwrap()
        .active_records()
        .map(|r| r.sequence)
        .collect()
}
fn undo(session: &mut Session) {
    let result = session
        .undo_interactive(session.command_state_key().unwrap())
        .unwrap();
    assert_eq!(
        result.disposition,
        InteractiveDisposition::Accepted,
        "{:?}",
        result.diagnostics
    );
    assert!(result.output.is_none());
    assert_eq!(result.metrics.len(), 0);
}
fn redo(session: &mut Session) {
    let result = session
        .redo_interactive(session.command_state_key().unwrap())
        .unwrap();
    assert_eq!(
        result.disposition,
        InteractiveDisposition::Accepted,
        "{:?}",
        result.diagnostics
    );
}
#[test]
fn two_mutations_query_undo_twice_redo_twice() {
    let (mut session, catalog) = fixture();
    run(&mut session, "a", "h.mutation");
    run(&mut session, "qa", "h.query");
    run(&mut session, "b", "h.mutation");
    run(&mut session, "qb", "h.query");
    let original = session
        .db()
        .history_state()
        .groups
        .iter()
        .map(|g| (g.label.clone(), g.epoch))
        .collect::<Vec<_>>();
    let epoch = session.db().command_revision().1;
    undo(&mut session);
    assert_eq!(session.db().snapshot().design.modules.len(), 2);
    assert_eq!(session.db().history_state().applied, 2);
    catalog.synchronize();
    let lease = catalog.acquire_latest(sc_app::view::ClientId(1)).unwrap();
    assert_eq!(lease.key, session.canonical_command_key().unwrap());
    undo(&mut session);
    assert_eq!(session.db().snapshot().design.modules.len(), 0);
    redo(&mut session);
    redo(&mut session);
    assert_eq!(session.db().snapshot().design.modules.len(), 4);
    assert_eq!(session.db().history_state().applied, 4);
    assert_eq!(
        session
            .db()
            .history_state()
            .groups
            .iter()
            .map(|g| (g.label.clone(), g.epoch))
            .collect::<Vec<_>>(),
        original
    );
    assert!(session.db().changes_since(epoch).is_some());
}
#[test]
fn fact_only_action_has_no_fake_epoch_and_stale_token_refuses() {
    let (mut session, _) = fixture();
    let old = session.command_state_key().unwrap();
    run(&mut session, "fact", "h.fact");
    let current = session.command_state_key().unwrap();
    assert_eq!(old.view, current.view);
    assert_eq!(current.revision, old.revision + 1);
    assert!(matches!(
        session.undo_interactive(old),
        Err(InteractiveAdmissionError::StaleCommandState)
    ));
    let mut wrong = current;
    wrong.view.epoch += 1;
    assert!(matches!(
        session.undo_interactive(wrong),
        Err(InteractiveAdmissionError::StaleView)
    ));
    undo(&mut session);
    assert!(
        !session
            .accepted_facts()
            .unwrap()
            .contains(Fact::Constraints)
    );
    redo(&mut session);
    assert!(
        session
            .accepted_facts()
            .unwrap()
            .contains(Fact::Constraints)
    );
    assert_eq!(session.db().command_revision().1.0, 0);
    assert!(session.db().history_state().groups.is_empty());
}
#[test]
fn query_after_undo_preserves_redo_and_original_branch() {
    use sc_app::session::ReplayDisposition::{Abandoned, Applied, Undone};
    let (mut session, _) = fixture();
    for (p, c) in [
        ("a", "h.mutation"),
        ("qa", "h.query"),
        ("b", "h.mutation"),
        ("qb", "h.query"),
    ] {
        run(&mut session, p, c);
    }
    let bytes = session
        .interactive_history()
        .unwrap()
        .records()
        .iter()
        .map(|r| r.encoded_replay().to_vec())
        .collect::<Vec<_>>();
    assert_eq!(active_sequences(&session), [1, 2, 3, 4]);
    undo(&mut session);
    assert_eq!(active_sequences(&session), [1, 2]);
    run(&mut session, "qc", "h.query");
    assert_eq!(active_sequences(&session), [1, 2, 5]);
    assert_eq!(
        session.interactive_history().unwrap().records()[4].parent,
        Some(2)
    );
    undo(&mut session);
    assert_eq!(session.db().history_state().applied, 0);
    assert_eq!(active_sequences(&session), [] as [u64; 0]);
    redo(&mut session);
    assert_eq!(active_sequences(&session), [1, 2, 5]);
    redo(&mut session);
    assert_eq!(active_sequences(&session), [1, 2, 3, 4]);
    assert_eq!(session.db().history_state().applied, 4);
    let records = session.interactive_history().unwrap().records();
    assert_eq!(
        records.iter().map(|r| r.disposition).collect::<Vec<_>>(),
        [Applied, Applied, Applied, Applied, Abandoned]
    );
    for (record, original) in records.iter().zip(bytes) {
        assert_eq!(record.encoded_replay(), original);
    }
    assert!(!records.iter().any(|r| r.disposition == Undone));
    assert_eq!(
        session
            .interactive_history()
            .unwrap()
            .active_records()
            .map(|r| r.sequence)
            .collect::<Vec<_>>(),
        [1, 2, 3, 4]
    );
}
#[test]
fn accepted_no_group_rebranch_discards_both_redos() {
    let (mut session, _) = fixture();
    run(&mut session, "a", "h.mutation");
    undo(&mut session);
    run(&mut session, "fact", "h.fact");
    assert!(session.db().history_state().groups.is_empty());
    undo(&mut session);
    redo(&mut session);
    let error = session
        .redo_interactive(session.command_state_key().unwrap())
        .unwrap_err();
    let InteractiveAdmissionError::Diagnostic(d) = error else {
        panic!("diagnostic required")
    };
    assert_eq!(d.code().as_str(), "APP1117");
    assert!(d.message.contains("no command"));
    assert_eq!(session.db().snapshot().design.modules.len(), 0);
}

#[derive(Default)]
#[allow(
    clippy::struct_excessive_bools,
    reason = "independent save/panic/cleanup fault switches and observed store destruction"
)]
struct Faults {
    command_save: bool,
    dropped: bool,
    save: bool,
    panic: bool,
    cleanup: bool,
    calls: usize,
    last_path: String,
}
struct FaultStore {
    inner: sc_app::store::CheckpointStore,
    faults: Arc<std::sync::Mutex<Faults>>,
}
impl Drop for FaultStore {
    fn drop(&mut self) {
        self.faults.lock().unwrap().dropped = true;
    }
}
impl sc_app::store::StepStore for FaultStore {
    fn supports_recovery_baselines(&self) -> bool {
        true
    }
    fn owns_recovery_baseline(
        &self,
        p: &sc_app::flow::StepPath,
        h: sc_db::checkpoint::CheckpointHash,
    ) -> bool {
        self.inner.owns_recovery_baseline(p, h)
    }
    fn save(
        &mut self,
        p: &sc_app::flow::StepPath,
        h: sc_db::checkpoint::CheckpointHash,
        f: sc_api::fact::FactSet,
        db: &sc_db::Db,
    ) -> Result<(), Diagnostic> {
        if self.faults.lock().unwrap().command_save {
            return Err(Diagnostic::new(
                sc_io::IO0002,
                "injected ordinary save failure",
            ));
        }
        self.inner.save(p, h, f, db)
    }
    fn load(
        &self,
        p: &sc_app::flow::StepPath,
        h: sc_db::checkpoint::CheckpointHash,
    ) -> Result<sc_app::store::Loaded, Diagnostic> {
        self.inner.load(p, h)
    }
    fn alias(
        &mut self,
        p: &sc_app::flow::StepPath,
        h: sc_db::checkpoint::CheckpointHash,
        i: &sc_app::flow::StepPath,
        ih: sc_db::checkpoint::CheckpointHash,
    ) -> Result<bool, Diagnostic> {
        self.inner.alias(p, h, i, ih)
    }
    fn save_recovery_baseline(
        &mut self,
        p: &sc_app::flow::StepPath,
        h: sc_db::checkpoint::CheckpointHash,
        f: sc_api::fact::FactSet,
        db: &sc_db::Db,
    ) -> Result<(), Diagnostic> {
        let (fail, panic) = {
            let mut faults = self.faults.lock().unwrap();
            faults.calls += 1;
            faults.last_path = p.as_str().into();
            (faults.save, faults.panic)
        };
        self.inner.save_recovery_baseline(p, h, f, db)?;
        assert!(!panic, "injected action save panic");
        if fail {
            return Err(Diagnostic::new(
                sc_io::IO0002,
                "injected action baseline failure",
            ));
        }
        Ok(())
    }
    fn discard_recovery_baseline(
        &mut self,
        p: &sc_app::flow::StepPath,
        h: sc_db::checkpoint::CheckpointHash,
    ) -> Result<(), Diagnostic> {
        if self.faults.lock().unwrap().cleanup {
            return Err(Diagnostic::new(sc_io::IO0002, "injected cleanup failure"));
        }
        self.inner.discard_recovery_baseline(p, h)
    }
}
fn persistent_fixture() -> (
    Session,
    ViewCatalog,
    tempfile::TempDir,
    Arc<std::sync::Mutex<Faults>>,
) {
    let dir = tempfile::tempdir().unwrap();
    let run = sc_app::rundir::RunDir::create(&dir.path().join("run")).unwrap();
    let faults = Arc::new(std::sync::Mutex::new(Faults::default()));
    let inner = sc_app::store::CheckpointStore::new(&run, None, &build(), &opts().workers, false);
    let (session, catalog) = fixture_store(Some(Box::new(FaultStore {
        inner,
        faults: Arc::clone(&faults),
    })));
    (session, catalog, dir, faults)
}
fn journal(session: &Session) -> (Vec<(String, u64)>, usize) {
    let state = session.db().history_state();
    (
        state
            .groups
            .iter()
            .map(|g| (g.label.clone(), g.epoch.0))
            .collect(),
        state.applied,
    )
}
#[test]
fn save_failure_after_moves_restores_full_action_state() {
    for panic in [false, true] {
        let (mut session, _catalog, _dir, faults) = persistent_fixture();
        run(&mut session, "a", "h.mutation");
        run(&mut session, "b", "h.mutation");
        undo(&mut session);
        let original = journal(&session);
        let token = session.command_state_key().unwrap();
        let facts = session.accepted_facts();
        let records = session
            .interactive_history()
            .unwrap()
            .records()
            .iter()
            .map(|r| (r.parent, r.disposition, r.encoded_replay().to_vec()))
            .collect::<Vec<_>>();
        {
            let mut f = faults.lock().unwrap();
            f.save = !panic;
            f.panic = panic;
        }
        let result = session.redo_interactive(token).unwrap();
        assert_eq!(result.disposition, InteractiveDisposition::Rejected);
        assert_eq!(
            result.recovery,
            sc_app::session::InteractiveRecovery::Restored
        );
        assert_eq!(
            result.diagnostics[0].code().as_str(),
            if panic { "KRN0004" } else { "IO0002" }
        );
        assert!(result.diagnostics[0].message.contains(if panic {
            "injected action save panic"
        } else {
            "injected action baseline failure"
        }));
        assert_eq!(journal(&session), original);
        assert_eq!(session.accepted_facts(), facts);
        assert_eq!(
            session.command_state_key().unwrap().revision,
            token.revision
        );
        assert_eq!(
            session
                .interactive_history()
                .unwrap()
                .records()
                .iter()
                .map(|r| (r.parent, r.disposition, r.encoded_replay().to_vec()))
                .collect::<Vec<_>>(),
            records
        );
        {
            let mut f = faults.lock().unwrap();
            f.save = false;
            f.panic = false;
        }
        redo(&mut session);
        assert_eq!(session.db().snapshot().design.modules.len(), 4);
    }
}
#[test]
fn candidate_cleanup_failure_blocks_new_identity_and_foreign_conflict_keeps_bytes() {
    let (mut session, _catalog, dir, faults) = persistent_fixture();
    run(&mut session, "a", "h.mutation");
    faults.lock().unwrap().save = true;
    let result = session
        .undo_interactive(session.command_state_key().unwrap())
        .unwrap();
    assert_eq!(result.disposition, InteractiveDisposition::Rejected);
    let calls = faults.lock().unwrap().calls;
    {
        let mut f = faults.lock().unwrap();
        f.save = false;
        f.cleanup = true;
    }
    let error = session
        .undo_interactive(session.command_state_key().unwrap())
        .unwrap_err();
    let InteractiveAdmissionError::Diagnostic(d) = error else {
        panic!("diagnostic required")
    };
    assert_eq!(d.code().as_str(), "IO0002");
    assert!(d.message.contains("cleanup failure"));
    assert_eq!(faults.lock().unwrap().calls, calls);
    assert_eq!(session.db().history_state().applied, 2);
    faults.lock().unwrap().cleanup = false;
    undo(&mut session);
    let before = journal(&session);
    // Failed r1, recovery r2, successful action r3. The next candidate is r4.
    let foreign = dir.path().join("run/checkpoints/session_recovery.r4.sckpt");
    std::fs::write(&foreign, b"foreign owner").unwrap();
    let result = session
        .redo_interactive(session.command_state_key().unwrap())
        .unwrap();
    assert_eq!(result.disposition, InteractiveDisposition::Rejected);
    assert_eq!(result.diagnostics[0].code().as_str(), "APP1102");
    assert_eq!(std::fs::read(&foreign).unwrap(), b"foreign owner");
    assert_eq!(journal(&session), before);
}
#[test]
fn persistent_close_keeps_accepted_action_baseline_and_bounded_owners() {
    let (mut session, catalog, dir, faults) = persistent_fixture();
    run(&mut session, "a", "h.mutation");
    run(&mut session, "q", "h.query");
    let original = session
        .interactive_history()
        .unwrap()
        .records()
        .iter()
        .map(|r| r.encoded_replay().to_vec())
        .collect::<Vec<_>>();
    let retained = session.interactive_retained_bytes().unwrap();
    for _ in 0..20 {
        undo(&mut session);
        redo(&mut session);
    }
    assert_eq!(session.interactive_history().unwrap().records().len(), 2);
    assert_eq!(
        session
            .interactive_history()
            .unwrap()
            .records()
            .iter()
            .map(|r| r.encoded_replay().to_vec())
            .collect::<Vec<_>>(),
        original
    );
    let current_path = faults.lock().unwrap().last_path.clone();
    assert_eq!(
        session.interactive_retained_bytes().unwrap(),
        retained + current_path.len() - 1
    );
    println!(
        "action_cycles=20 records=2 retained_before={} retained_after={} current_path_bytes={}",
        retained,
        session.interactive_retained_bytes().unwrap(),
        current_path.len()
    );
    let checkpoints = dir.path().join("run/checkpoints");
    let mut baselines = std::fs::read_dir(&checkpoints)
        .unwrap()
        .map(|p| p.unwrap().path())
        .filter(|p| {
            p.file_name()
                .unwrap()
                .to_string_lossy()
                .starts_with("session_recovery.")
        })
        .collect::<Vec<_>>();
    baselines.sort();
    assert!(baselines.len() <= 2, "{baselines:?}");
    let files = std::fs::read_dir(&checkpoints)
        .unwrap()
        .map(|p| {
            let path = p.unwrap().path();
            let bytes = std::fs::read(&path).unwrap();
            (path, bytes)
        })
        .collect::<Vec<_>>();
    assert!(checkpoints.join("a.sckpt").is_file());
    assert!(checkpoints.join("q.alias").is_file());
    drop(session);
    assert!(faults.lock().unwrap().dropped);
    drop(catalog);
    for (path, bytes) in files {
        assert_eq!(std::fs::read(path).unwrap(), bytes);
    }
}
#[test]
fn actual_state_seed_after_undo_preserves_allocator_reservations() {
    let (mut session, _catalog, dir, _faults) = persistent_fixture();
    run(&mut session, "a", "h.mutation");
    let hwm = session.db().high_water();
    undo(&mut session);
    assert_eq!(session.db().high_water(), hwm);
    let baseline = dir.path().join("run/checkpoints/session_recovery.r1.sckpt");
    let reader = sc_db::checkpoint::Reader::open_copy(&baseline, dir.path()).unwrap();
    let db = sc_db::Db::from_checkpoint(&reader, &sc_db::SectionRegistry::core()).unwrap();
    assert_eq!(
        reader.hash(),
        sc_db::checkpoint::state_seed(session.db(), session.accepted_facts().unwrap()).unwrap()
    );
    assert_ne!(
        reader.hash(),
        session.interactive_history().unwrap().records()[0].before_hash
    );
    assert_ne!(
        reader.hash(),
        session.interactive_history().unwrap().records()[0].after_hash
    );
    assert_eq!(db.high_water(), session.db().high_water());
    assert_eq!(db.name_count(), session.db().name_count());
    assert_eq!(
        sc_db::checkpoint::state_seed(&db, session.accepted_facts().unwrap()).unwrap(),
        sc_db::checkpoint::state_seed(session.db(), session.accepted_facts().unwrap()).unwrap()
    );
    run(&mut session, "b", "h.mutation");
    assert_eq!(session.db().high_water().modules, hwm.modules + 2);
    assert_eq!(session.db().snapshot().design.modules.len(), 4);
}

#[derive(serde::Deserialize, schemars::JsonSchema)]
struct GeometryParams {
    /// The owned test library.
    library: String,
}
struct GeometrySetup;
impl Command<Ctx> for GeometrySetup {
    type Params = GeometryParams;
    type Output = ();
    fn meta(&self) -> CommandMeta {
        CommandMeta::new(
            "h.geometry",
            "Load a tiny physical fixture.",
            CommandKind::Mutation,
            Stability::Experimental,
            &[],
            &["library"],
        )
        .with_facts(
            &[],
            &[
                Fact::Library,
                Fact::Netlist,
                Fact::Constraints,
                Fact::Floorplan,
                Fact::Placed,
            ],
            &[],
        )
        .with_stub_help()
    }
    fn run(&self, ctx: &mut Ctx, p: Self::Params) -> Result<(), Diagnostic> {
        let libs = sc_db::LibSet::load("unit", &[p.library])
            .map_err(|e| Diagnostic::new(sc_io::IO0002, e.to_string()))?;
        let mut tx = ctx.db.begin();
        tx.set_libs(libs)?;
        let top = tx.add_module("top");
        tx.set_top(Some(top))?;
        let inst = tx.add_inst(
            "u",
            top,
            sc_db::tables::MasterRef::LibCell(sc_core::id::LibCellId::new(0)),
        )?;
        tx.place(
            inst,
            sc_core::geom::Point { x: 5, y: 5 },
            sc_core::geom::Orient::N,
            sc_db::tables::PlaceStatus::Placed,
        )?;
        tx.set_die(Some(sc_core::geom::Rect::new(
            sc_core::geom::Point { x: 0, y: 0 },
            sc_core::geom::Point { x: 100, y: 100 },
        )))?;
        let _ = tx.commit("geometry fixture");
        Ok(())
    }
}
struct Move;
impl Command<Ctx> for Move {
    type Params = common::NoParams;
    type Output = ();
    fn meta(&self) -> CommandMeta {
        CommandMeta::new(
            "h.move",
            "Move the fixture instance.",
            CommandKind::Mutation,
            Stability::Experimental,
            &[],
            &[],
        )
        .with_undoable(true)
        .with_facts(&[Fact::Placed], &[], &[Fact::Parasitics])
        .with_stub_help()
    }
    fn run(&self, ctx: &mut Ctx, _: Self::Params) -> Result<(), Diagnostic> {
        let x = ctx.db.snapshot().design.insts.x.get(0) + 10;
        let mut tx = ctx.db.begin();
        tx.place(
            sc_core::id::InstId::new(0),
            sc_core::geom::Point { x, y: 5 },
            sc_core::geom::Orient::N,
            sc_db::tables::PlaceStatus::Placed,
        )?;
        let _ = tx.commit("move fixture");
        Ok(())
    }
}
fn tiny_library(path: &std::path::Path) {
    use sc_db::library::{
        DelayKind, Footprint, Library, Master, MasterClass, Meta, Symmetry, Thresholds,
    };
    let library = Library {
        name: "fixture".into(),
        dbu_per_micron: 1000,
        manufacturing_grid: 1,
        delay: DelayKind::Unit { delay_ps: 1.0 },
        ref_slew: None,
        inputs: vec![],
        layers: vec![],
        sites: vec![],
        masters: vec![Master {
            name: "block".into(),
            class: MasterClass::Block,
            size: sc_core::geom::Point { x: 1, y: 1 },
            site: None,
            symmetry: Symmetry::default(),
            area_um2: None,
            dont_use: false,
            special: vec![],
            has_liberty: false,
            liberty_footprint: None,
            estimated: false,
            buses: vec![],
            pins: vec![],
            obstructions: vec![],
            seq: None,
            arcs: vec![],
            family: None,
            footprint: sc_core::id::FootprintId::new(0),
        }],
        families: vec![],
        route: sc_db::library::route::RouteRules {
            vias: vec![],
            via_rules: vec![],
            layers: vec![],
            ..Default::default()
        },
        footprints: vec![Footprint {
            members: vec![sc_core::id::LibCellId::new(0)],
        }],
        thresholds: Thresholds::default(),
        design_rules: sc_db::library::DesignRules::default(),
        source_units: None,
    };
    let bytes = sc_db::library::encode(
        &library,
        [0; 32],
        &Meta {
            tool_version: "test".into(),
            input_paths: vec![],
        },
    )
    .unwrap();
    std::fs::write(path, bytes).unwrap();
}
#[test]
#[allow(
    clippy::too_many_lines,
    reason = "one real command history follows geometry hooks, timing, export and both action directions"
)]
fn ordinary_timing_exports_and_mutating_hooks_are_whole_commands() {
    use sc_app::session::ActionClass;
    let dir = tempfile::tempdir().unwrap();
    let library = dir.path().join("fixture.sclib");
    tiny_library(&library);
    let mut registry = sc_app::Registry::standard(&build()).unwrap();
    registry.add(Box::new(GeometrySetup));
    registry.add(Box::new(Move));
    registry.add(Box::new(Query));
    let registry = Arc::new(registry.finish().unwrap());
    let limits = Limits::default();
    let (catalog, publisher) = ViewCatalog::new_with_metadata(
        &limits,
        ViewConfig {
            handoff_slots: 8,
            anchors: 8,
            poll_interval: Duration::from_millis(1),
        },
        Arc::new(SystemClock::default()),
        FrozenMetadataPolicy::from_limits(&limits, 100_000).unwrap(),
        None,
    )
    .unwrap();
    let mut session = Session::new(Arc::clone(&registry), build(), &opts().workers)
        .unwrap()
        .with_views(publisher)
        .unwrap();
    session
        .enable_interactive(SessionHistoryPolicy::new(8, 1_048_576).unwrap())
        .unwrap();
    let run_step = |session: &mut Session,
                    path: &str,
                    command: &str,
                    params: serde_json::Value,
                    hook: bool| {
        let mut step = Step {
            path: sc_app::flow::StepPath::parse(path).unwrap(),
            command: command.into(),
            params,
            knobs: toml::Table::new(),
            enabled: true,
            input: None,
            pre: vec![],
            post: vec![],
        };
        if hook {
            step.post.push(sc_app::flow::Hook::Command {
                command: "h.move".into(),
                params: serde_json::Map::new(),
            });
        }
        let result = session
            .run_interactive(
                session.canonical_command_key().unwrap(),
                step,
                &opts(),
                &mut [],
            )
            .unwrap();
        assert_eq!(
            result.disposition,
            InteractiveDisposition::Accepted,
            "{:?}",
            result.diagnostics
        );
    };
    run_step(
        &mut session,
        "setup",
        "h.geometry",
        serde_json::json!({"library":library}),
        false,
    );
    run_step(&mut session, "a", "h.move", serde_json::json!({}), true);
    let facts = session.accepted_facts();
    let timing = registry.command("timing.paths").unwrap().meta();
    assert_eq!(timing.kind, CommandKind::Query);
    run_step(
        &mut session,
        "timing",
        "timing.paths",
        serde_json::json!({"check":"setup","count":1}),
        false,
    );
    let out = dir.path().join("export.def");
    run_step(
        &mut session,
        "export",
        "io.write_def",
        serde_json::json!({"out":out,"def_version":"5.8"}),
        false,
    );
    let bytes = std::fs::read(&out).unwrap();
    assert_eq!(session.accepted_facts(), facts);
    assert_eq!(
        session.interactive_history().unwrap().records()[2].action,
        ActionClass::TransparentQuery
    );
    assert_eq!(
        session.interactive_history().unwrap().records()[3].action,
        ActionClass::TransparentQuery
    );
    run_step(&mut session, "b", "h.move", serde_json::json!({}), true);
    assert_eq!(*session.db().snapshot().design.insts.x.get(0), 45);
    assert_eq!(session.db().history_state().applied, 5);
    let epoch = session.db().command_revision().1;
    undo(&mut session);
    assert_eq!(*session.db().snapshot().design.insts.x.get(0), 25);
    undo(&mut session);
    assert_eq!(*session.db().snapshot().design.insts.x.get(0), 5);
    assert_eq!(session.db().history_state().applied, 1);
    redo(&mut session);
    redo(&mut session);
    assert_eq!(*session.db().snapshot().design.insts.x.get(0), 45);
    assert_eq!(session.db().high_water().insts, 1);
    assert_eq!(
        session.db().changes_since(epoch).unwrap().insts,
        [sc_core::id::InstId::new(0)]
    );
    assert_eq!(std::fs::read(out).unwrap(), bytes);
    let spef = registry.command("timing.write_spef").unwrap().meta();
    assert_eq!(spef.kind, CommandKind::Mutation);
    assert!(!spef.undoable);
    assert!(spef.provides.contains(&Fact::Parasitics));
    catalog.synchronize();
    assert_eq!(
        catalog
            .acquire_latest(sc_app::view::ClientId(1))
            .unwrap()
            .key,
        session.canonical_command_key().unwrap()
    );
}

#[test]
fn rejected_no_group_rebranch_preserves_both_redos() {
    let (mut session, _catalog, _dir, faults) = persistent_fixture();
    run(&mut session, "a", "h.mutation");
    undo(&mut session);
    let before = journal(&session);
    let facts = session.accepted_facts();
    let revision = session.command_state_key().unwrap().revision;
    faults.lock().unwrap().command_save = true;
    let result = session
        .run_interactive(
            session.canonical_command_key().unwrap(),
            step("rejected", "h.fact"),
            &opts(),
            &mut [],
        )
        .unwrap();
    assert_eq!(result.disposition, InteractiveDisposition::Rejected);
    assert_eq!(result.diagnostics[0].code().as_str(), "IO0002");
    assert!(
        result.diagnostics[0]
            .message
            .contains("ordinary save failure")
    );
    assert_eq!(journal(&session), before);
    assert_eq!(session.accepted_facts(), facts);
    assert_eq!(session.command_state_key().unwrap().revision, revision);
    assert_eq!(
        session.interactive_history().unwrap().records()[0].disposition,
        sc_app::session::ReplayDisposition::Undone
    );
    faults.lock().unwrap().command_save = false;
    redo(&mut session);
    assert_eq!(session.db().snapshot().design.modules.len(), 2);
}
#[cfg(unix)]
#[test]
fn prepublication_candidate_owner_does_not_delete_later_foreign_file() {
    use std::os::unix::fs::PermissionsExt as _;
    let (mut session, _catalog, dir, _faults) = persistent_fixture();
    run(&mut session, "a", "h.mutation");
    let checkpoints = dir.path().join("run/checkpoints");
    let original = std::fs::metadata(&checkpoints).unwrap().permissions();
    std::fs::set_permissions(&checkpoints, std::fs::Permissions::from_mode(0o500)).unwrap();
    let result = session
        .undo_interactive(session.command_state_key().unwrap())
        .unwrap();
    std::fs::set_permissions(&checkpoints, original).unwrap();
    assert_eq!(result.disposition, InteractiveDisposition::Rejected);
    assert_eq!(
        result.recovery,
        sc_app::session::InteractiveRecovery::Restored
    );
    assert_eq!(result.diagnostics[0].code().as_str(), "DB0101");
    assert!(result.diagnostics[0].message.contains("Permission denied"));
    let foreign = checkpoints.join("session_recovery.r1.sckpt");
    std::fs::write(&foreign, b"foreign after pending owner").unwrap();
    undo(&mut session);
    assert_eq!(
        std::fs::read(&foreign).unwrap(),
        b"foreign after pending owner"
    );
    assert_eq!(session.db().history_state().applied, 0);
}

fn ordinary_query(session: &mut Session, path: &str) {
    let flow = sc_app::flow::Flow {
        knobs: toml::Table::new(),
        steps: vec![step(path, "h.query")],
    };
    let report = session.run_flow(&flow, &opts(), &mut []).unwrap();
    assert!(report.ok, "{:?}", report.steps);
}
fn recovery_files(dir: &std::path::Path) -> Vec<std::path::PathBuf> {
    let mut paths = std::fs::read_dir(dir.join("run/checkpoints"))
        .unwrap()
        .map(|p| p.unwrap().path())
        .filter(|p| {
            p.file_name()
                .unwrap()
                .to_string_lossy()
                .starts_with("session_recovery.")
        })
        .collect::<Vec<_>>();
    paths.sort();
    paths
}
#[test]
fn ordinary_acquire_after_action_overlap_does_not_orphan_cleanup() {
    let (mut session, _catalog, dir, _faults) = persistent_fixture();
    for n in 0..3 {
        run(&mut session, &format!("a{n}"), "h.mutation");
        undo(&mut session);
        redo(&mut session);
        assert_eq!(recovery_files(dir.path()).len(), 2);
        ordinary_query(&mut session, &format!("ordinary{n}"));
        run(&mut session, &format!("q{n}"), "h.query");
        assert_eq!(
            recovery_files(dir.path()),
            [] as [std::path::PathBuf; 0],
            "both superseded unreferenced owners must drain"
        );
    }
}
#[test]
fn ordinary_acquire_preserves_failed_candidate_and_cleanup_across_repeated_reset() {
    let (mut session, _catalog, dir, faults) = persistent_fixture();
    run(&mut session, "a", "h.mutation");
    undo(&mut session);
    faults.lock().unwrap().save = true;
    let result = session
        .redo_interactive(session.command_state_key().unwrap())
        .unwrap();
    assert_eq!(result.disposition, InteractiveDisposition::Rejected);
    assert_eq!(result.diagnostics[0].code().as_str(), "IO0002");
    assert_eq!(recovery_files(dir.path()).len(), 2);
    {
        let mut f = faults.lock().unwrap();
        f.save = false;
        f.cleanup = true;
    }
    ordinary_query(&mut session, "ordinary1");
    ordinary_query(&mut session, "ordinary2");
    let files = recovery_files(dir.path());
    let token = session.command_state_key().unwrap();
    let error = session
        .run_interactive(token.view, step("blocked", "h.query"), &opts(), &mut [])
        .unwrap_err();
    let d = error.diagnostic().unwrap();
    assert_eq!(d.code().as_str(), "IO0002");
    assert!(d.message.contains("cleanup failure"));
    assert_eq!(session.command_state_key(), Some(token));
    assert_eq!(recovery_files(dir.path()), files);
    let foreign = dir
        .path()
        .join("run/checkpoints/session_recovery.r50.sckpt");
    std::fs::write(&foreign, b"foreign").unwrap();
    faults.lock().unwrap().cleanup = false;
    run(&mut session, "q", "h.query");
    assert_eq!(
        recovery_files(dir.path()).as_slice(),
        std::slice::from_ref(&foreign)
    );
    assert_eq!(std::fs::read(foreign).unwrap(), b"foreign");
}
