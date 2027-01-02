//! The session and the flow runner.
#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::assert_is_empty,
    reason = "test code"
)]

use crate::common;

use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};

use common::{build, flow_of, main_flow, opts, registry};
use craft_api::diag::{Diagnostic, Severity};
use craft_api::event::{Event, EventBody, Metric, StepStatus};
use craft_api::fact::{Fact, FactSet};
use craft_db::Db;
use craft_db::checkpoint::CheckpointHash;
use sc_app::flow::{Flow, StepPath};
use sc_app::prepare::prepare;
use sc_app::session::{RunReport, Session};
use sc_app::sink::{MemorySink, Sink};
use sc_app::store::{CheckpointStore, Loaded, StepStore};

/// A sink that shares its records, so the test can read them after the run.
#[derive(Clone, Default)]
struct Shared(Arc<Mutex<MemorySink>>, Arc<AtomicUsize>);

impl Sink for Shared {
    fn events(&mut self, e: &[Event]) -> Result<(), Diagnostic> {
        self.0.lock().unwrap().events(e)
    }

    fn metrics(&mut self, m: &[Metric]) -> Result<(), Diagnostic> {
        self.0.lock().unwrap().metrics(m)
    }

    fn finish(&mut self) -> Result<(), Diagnostic> {
        self.1.fetch_add(1, Ordering::SeqCst);
        Ok(())
    }
}

impl Shared {
    fn events(&self) -> Vec<Event> {
        self.0.lock().unwrap().events.clone()
    }

    fn finished(&self) -> usize {
        self.1.load(Ordering::SeqCst)
    }

    fn metrics(&self) -> Vec<Metric> {
        self.0.lock().unwrap().metrics.clone()
    }
}

/// A store that counts loads, records saves and can alter the facts of what it loads.
struct Spy {
    inner: CheckpointStore,
    loads: Arc<AtomicUsize>,
    saved: Arc<Mutex<Vec<(String, FactSet)>>>,
    alter: Arc<AtomicBool>,
    fail_load: Arc<AtomicBool>,
    fail_save: Arc<Mutex<Option<String>>>,
}

#[derive(Clone)]
struct Probe {
    fail_load: Arc<AtomicBool>,
    fail_save: Arc<Mutex<Option<String>>>,
    loads: Arc<AtomicUsize>,
    saved: Arc<Mutex<Vec<(String, FactSet)>>>,
    alter: Arc<AtomicBool>,
}

fn spy() -> (Box<dyn StepStore>, Probe) {
    let probe = Probe {
        fail_load: Arc::default(),
        fail_save: Arc::default(),
        loads: Arc::default(),
        saved: Arc::default(),
        alter: Arc::default(),
    };
    let store = Spy {
        inner: CheckpointStore::temp(&build(), &craft_worker::Workers::default()).unwrap(),
        loads: probe.loads.clone(),
        saved: probe.saved.clone(),
        alter: probe.alter.clone(),
        fail_load: probe.fail_load.clone(),
        fail_save: probe.fail_save.clone(),
    };
    (Box::new(store), probe)
}

impl StepStore for Spy {
    fn save(
        &mut self,
        step: &StepPath,
        hash: CheckpointHash,
        facts: FactSet,
        db: &Db,
    ) -> Result<(), Diagnostic> {
        if self.fail_save.lock().unwrap().as_deref() == Some(step.as_str()) {
            return Err(Diagnostic::new(craft_format::IO0002, "disk full"));
        }
        self.saved
            .lock()
            .unwrap()
            .push((step.as_str().to_owned(), facts));
        self.inner.save(step, hash, facts, db)
    }

    fn load(&self, step: &StepPath, hash: CheckpointHash) -> Result<Loaded, Diagnostic> {
        self.loads.fetch_add(1, Ordering::SeqCst);
        if self.fail_load.load(Ordering::SeqCst) {
            return Err(Diagnostic::new(craft_format::IO0002, "cannot read"));
        }
        let mut l = self.inner.load(step, hash)?;
        if self.alter.load(Ordering::SeqCst) {
            l.facts = FactSet::new();
        }
        Ok(l)
    }
}

fn flow(text: &str) -> Flow {
    Flow::parse(text, "f.toml", &registry()).unwrap()
}

fn session() -> Session {
    Session::new(registry(), build(), &craft_worker::Workers::default()).unwrap()
}

/// Runs `text` in a fresh session and returns the report, events and metrics.
fn run(text: &str) -> (Session, RunReport, Shared) {
    let mut s = session();
    let sink = Shared::default();
    let r = s
        .run_flow(&flow(text), &opts(), &mut [Box::new(sink.clone())])
        .unwrap();
    (s, r, sink)
}

fn insts(s: &Session) -> u32 {
    s.db().snapshot().design.insts.len()
}

fn statuses(r: &RunReport) -> Vec<(&str, StepStatus)> {
    r.steps.iter().map(|(p, s)| (p.as_str(), *s)).collect()
}

fn diag_events(events: &[Event]) -> Vec<&Diagnostic> {
    events
        .iter()
        .filter_map(|e| match &e.body {
            EventBody::Diagnostic { diagnostic, .. } => Some(&**diagnostic),
            _ => None,
        })
        .collect()
}

#[test]
fn session_events_thread_invariant() {
    let mut first: Option<(Vec<Event>, Vec<Metric>)> = None;
    for threads in [1, 8, 16, 16] {
        let (_, r, sink) = run(&main_flow(&format!("\"run.threads\" = {threads}")));
        assert!(r.ok, "{:?}", r.steps);
        let got = (sink.events(), sink.metrics());
        match &first {
            None => first = Some(got),
            Some(want) => assert!(*want == got, "events differ at {threads} threads"),
        }
    }
    let (events, _) = first.unwrap();
    // The notes of `grow` are in task order, although the tasks finish in any order.
    let tasks: Vec<_> = events
        .iter()
        .filter(|e| e.step == "grow")
        .filter_map(|e| match &e.body {
            EventBody::Diagnostic { task, .. } => *task,
            _ => None,
        })
        .collect();
    assert_eq!(tasks.len(), 70_000);
    assert!(tasks.windows(2).all(|w| w[0] < w[1]));
}

#[test]
fn rng_differs_per_iteration() {
    let (_, _, sink) = run(&main_flow(""));
    let spreads: Vec<f64> = sink
        .metrics()
        .iter()
        .filter(|m| m.step == "shuffle" && m.name == "spread")
        .map(|m| m.value)
        .collect();
    assert_eq!(spreads.len(), 3);
    for (a, b) in [(0, 1), (0, 2), (1, 2)] {
        assert!(spreads[a].to_bits() != spreads[b].to_bits(), "{spreads:?}");
    }
}

#[test]
fn step_epochs_are_relative_to_the_step() {
    let (_, _, sink) = run(&main_flow(""));
    let epochs: Vec<u64> = sink
        .events()
        .iter()
        .filter(|e| e.step == "shuffle")
        .filter_map(|e| match &e.body {
            EventBody::Diagnostic { diagnostic, .. } => diagnostic.epoch.map(|e| e.0),
            _ => None,
        })
        .collect();
    assert_eq!(epochs, [1, 2, 3]);
}

#[test]
fn resume_loads_input_once() {
    let (store, probe) = spy();
    let mut s = session();
    s.replace_store(store).unwrap();
    let f = flow(&main_flow(""));
    let r = s.run_flow(&f, &opts(), &mut []).unwrap();
    assert!(r.ok);
    probe.loads.store(0, Ordering::SeqCst);
    let from_tail = sc_app::prepare::RunOptions {
        from: Some("tail".into()),
        ..opts()
    };
    let r = s.run_flow(&f, &from_tail, &mut []).unwrap();
    assert!(r.ok);
    assert_eq!(statuses(&r), [("tail", StepStatus::Ok)]);
    assert_eq!(probe.loads.load(Ordering::SeqCst), 1);
}

#[test]
fn panic_fails_step() {
    let text = flow_of(&[
        ("a", "t.grow", "params = { n = 3 }"),
        ("b", "t.panic", ""),
        ("c", "t.grow", "params = { n = 3 }"),
    ]);
    let mut s = session();
    let sink = Shared::default();
    let r = s
        .run_flow(&flow(&text), &opts(), &mut [Box::new(sink.clone())])
        .unwrap();
    assert!(!r.ok);
    assert_eq!(
        statuses(&r),
        [("a", StepStatus::Ok), ("b", StepStatus::Failed)]
    );
    let events = sink.events();
    assert!(
        diag_events(&events)
            .iter()
            .any(|d| d.code().as_str() == "KRN0004" && d.step.as_deref() == Some("b"))
    );
    assert!(events.iter().all(|e| e.step != "c"));
    // The panic committed an instance, but the database is at the input of `b`.
    assert_eq!(insts(&s), 3);
    assert_eq!(s.db().high_water().insts, 3);
    assert_eq!(s.db().high_water().modules, 1);
}

#[test]
fn policy_applies() {
    let deny = flow_of(&[(
        "w",
        "t.warn",
        "knobs = { diag.policy = { TST0001 = \"deny\" } }",
    )]);
    let (_, r, sink) = run(&deny);
    assert!(!r.ok);
    assert_eq!(statuses(&r), [("w", StepStatus::Failed)]);
    let events = sink.events();
    let diags = diag_events(&events);
    assert_eq!(diags.len(), 1);
    assert_eq!(diags[0].severity(), Severity::Error);
    assert_eq!(diags[0].step.as_deref(), Some("w"));

    let allow = flow_of(&[(
        "w",
        "t.warn",
        "knobs = { diag.policy = { TST0001 = \"allow\" } }",
    )]);
    let (_, r, sink) = run(&allow);
    assert!(r.ok);
    assert_eq!(statuses(&r), [("w", StepStatus::Ok)]);
    assert!(diag_events(&sink.events()).is_empty());

    let (_, r, sink) = run(&flow_of(&[("w", "t.warn", "")]));
    assert!(r.ok);
    assert_eq!(diag_events(&sink.events()).len(), 1);
}

#[test]
fn disabled_step_passes_input() {
    let text = flow_of(&[
        ("a", "t.grow", "params = { n = 3 }"),
        ("off", "t.grow", "enabled = false\nparams = { n = 5 }"),
        ("c", "t.shuffle", "params = { iters = 1 }"),
    ]);
    let (s, r, sink) = run(&text);
    assert!(r.ok);
    assert_eq!(
        statuses(&r),
        [
            ("a", StepStatus::Ok),
            ("off", StepStatus::Disabled),
            ("c", StepStatus::Ok)
        ]
    );
    assert_eq!(insts(&s), 3);
    let off: Vec<_> = sink
        .events()
        .into_iter()
        .filter(|e| e.step == "off")
        .collect();
    assert_eq!(off.len(), 2);
    assert!(matches!(off[0].body, EventBody::StepBegin { .. }));
    assert!(matches!(
        off[1].body,
        EventBody::StepEnd {
            status: StepStatus::Disabled,
            ..
        }
    ));
    assert!(r.outputs.iter().all(|(p, _)| p != "off"));
}

#[test]
fn checkpoint_records_contract_facts() {
    let (store, probe) = spy();
    let mut s = session();
    s.replace_store(store).unwrap();
    let text = flow_of(&[
        ("a", "t.grow", "params = { n = 3 }"),
        ("b", "t.shuffle", "params = { iters = 1 }"),
    ]);
    assert!(s.run_flow(&flow(&text), &opts(), &mut []).unwrap().ok);
    let netlist: FactSet = [Fact::Netlist].into_iter().collect();
    let both: FactSet = [Fact::Netlist, Fact::Placed].into_iter().collect();
    let saved = probe.saved.lock().unwrap().clone();
    assert_eq!(saved, [("a".to_owned(), netlist), ("b".to_owned(), both)]);
}

#[test]
fn fact_mismatch_is_a_bug() {
    let (store, probe) = spy();
    probe.alter.store(true, Ordering::SeqCst);
    let mut s = session();
    s.replace_store(store).unwrap();
    let sink = Shared::default();
    // `side` starts from the checkpoint of `grow`, which the store reports with other facts.
    let r = s
        .run_flow(
            &flow(&main_flow("")),
            &opts(),
            &mut [Box::new(sink.clone())],
        )
        .unwrap();
    assert!(!r.ok);
    assert_eq!(
        statuses(&r),
        [
            ("grow", StepStatus::Ok),
            ("shuffle", StepStatus::Ok),
            ("side", StepStatus::Failed)
        ]
    );
    let events = sink.events();
    let diags = diag_events(&events);
    assert!(
        diags
            .iter()
            .any(|d| d.code().as_str() == "APP0703" && d.step.as_deref() == Some("side"))
    );
}

#[test]
fn session_resume_checks_facts() {
    let (store, probe) = spy();
    let mut s = session();
    s.replace_store(store).unwrap();
    let f = flow(&main_flow(""));
    assert!(s.run_flow(&f, &opts(), &mut []).unwrap().ok);
    probe.alter.store(true, Ordering::SeqCst);
    let from_tail = sc_app::prepare::RunOptions {
        from: Some("tail".into()),
        ..opts()
    };
    let sink = Shared::default();
    let e = s
        .run_flow(&f, &from_tail, &mut [Box::new(sink.clone())])
        .unwrap_err();
    assert_eq!(e.code().as_str(), "APP0704");
    assert!(sink.events().is_empty());
    assert_eq!(sink.finished(), 1);
}

#[test]
fn finish_runs_on_every_return_path() {
    let mut s = session();
    let sink = Shared::default();
    let bad_from = sc_app::prepare::RunOptions {
        from: Some("nope".into()),
        ..opts()
    };
    let f = flow(&main_flow(""));
    let e = s
        .run_flow(&f, &bad_from, &mut [Box::new(sink.clone())])
        .unwrap_err();
    assert_eq!(e.code().as_str(), "APP0107");
    assert_eq!(sink.finished(), 1);
    // The store has no input for `tail`.
    let from_tail = sc_app::prepare::RunOptions {
        from: Some("tail".into()),
        ..opts()
    };
    let e = s
        .run_flow(&f, &from_tail, &mut [Box::new(sink.clone())])
        .unwrap_err();
    assert_eq!(e.code().as_str(), "APP0601");
    assert_eq!(sink.finished(), 2);
    assert!(
        s.run_flow(&f, &opts(), &mut [Box::new(sink.clone())])
            .unwrap()
            .ok
    );
    assert_eq!(sink.finished(), 3);
}

/// A loaded input for `run_prepared`.
fn loaded(facts: FactSet) -> Loaded {
    Loaded {
        db: Db::new(),
        facts,
        notes: Vec::new(),
    }
}

#[test]
fn run_prepared_checks_start() {
    let f = flow(&main_flow(""));
    let from_tail = sc_app::prepare::RunOptions {
        from: Some("tail".into()),
        ..opts()
    };
    let p = prepare(&registry(), &f, &from_tail).unwrap();
    let mut s = session();
    let sink = Shared::default();
    let e = s
        .run_prepared(
            &f,
            &p,
            &from_tail,
            Some(loaded(FactSet::new())),
            &mut [Box::new(sink.clone())],
        )
        .unwrap_err();
    assert_eq!(e.code().as_str(), "APP0704");
    assert!(sink.events().is_empty());
    assert_eq!(sink.finished(), 1);
    // The root step has no input, so a start input is a mistake.
    let p = prepare(&registry(), &f, &opts()).unwrap();
    let e = s
        .run_prepared(&f, &p, &opts(), Some(loaded(FactSet::new())), &mut [])
        .unwrap_err();
    assert_eq!(e.code().as_str(), "APP0706");
    assert_eq!(e.step.as_deref(), Some("grow"));
}

#[test]
fn restore_failure_keeps_the_failed_state() {
    let (store, probe) = spy();
    let mut s = session();
    s.replace_store(store).unwrap();
    probe.fail_load.store(true, Ordering::SeqCst);
    let text = flow_of(&[("a", "t.grow", "params = { n = 3 }"), ("b", "t.panic", "")]);
    let sink = Shared::default();
    let r = s
        .run_flow(&flow(&text), &opts(), &mut [Box::new(sink.clone())])
        .unwrap();
    assert!(!r.ok);
    assert_eq!(
        statuses(&r),
        [("a", StepStatus::Ok), ("b", StepStatus::Failed)]
    );
    let events: Vec<_> = sink
        .events()
        .into_iter()
        .filter(|e| e.step == "b")
        .collect();
    let codes: Vec<_> = diag_events(&events)
        .iter()
        .map(|d| d.code().as_str().to_owned())
        .collect();
    assert_eq!(codes, ["KRN0004", "IO0002"]);
    // The input could not be loaded again, so the database holds what `b` committed.
    assert_eq!(insts(&s), 4);
}

#[test]
fn save_failure_fails_the_step_and_restores() {
    let (store, probe) = spy();
    let mut s = session();
    s.replace_store(store).unwrap();
    *probe.fail_save.lock().unwrap() = Some("b".into());
    let text = flow_of(&[
        ("a", "t.grow", "params = { n = 3 }"),
        ("b", "t.grow", "params = { n = 2 }"),
    ]);
    let sink = Shared::default();
    let r = s
        .run_flow(&flow(&text), &opts(), &mut [Box::new(sink.clone())])
        .unwrap();
    assert!(!r.ok);
    assert_eq!(
        statuses(&r),
        [("a", StepStatus::Ok), ("b", StepStatus::Failed)]
    );
    let events = sink.events();
    assert!(
        diag_events(&events)
            .iter()
            .any(|d| d.message == "disk full")
    );
    assert_eq!(insts(&s), 3);
    assert!(r.outputs.iter().all(|(p, _)| p != "b"));
}

#[test]
fn step_level_run_knobs_apply() {
    let base = |extra: &str| {
        flow_of(&[
            ("a", "t.grow", "params = { n = 3 }"),
            (
                "b",
                "t.shuffle",
                &format!("params = {{ iters = 1 }}\n{extra}"),
            ),
            ("c", "t.charge", ""),
        ])
    };
    let spread = |text: &str| {
        let (_, _, sink) = run(text);
        sink.metrics()
            .iter()
            .find(|m| m.name == "spread")
            .unwrap()
            .value
            .to_bits()
    };
    assert_ne!(
        spread(&base("")),
        spread(&base("knobs = { \"run.seed\" = 9 }"))
    );
    // A step-level budget limits that step only.
    let text = flow_of(&[
        ("a", "t.charge", "knobs = { \"run.work_budget\" = 5 }"),
        ("b", "t.charge", ""),
    ]);
    let (_, r, _) = run(&text);
    assert_eq!(statuses(&r), [("a", StepStatus::Failed)]);
    let text = flow_of(&[
        ("a", "t.charge", ""),
        ("b", "t.charge", "knobs = { \"run.work_budget\" = 5 }"),
    ]);
    let (_, r, _) = run(&text);
    assert_eq!(
        statuses(&r),
        [("a", StepStatus::Ok), ("b", StepStatus::Failed)]
    );
}

#[test]
fn work_budget_zero_is_unlimited() {
    let text = |budget: u32| {
        format!(
            "[knobs]\n\"run.work_budget\" = {budget}\n{}",
            flow_of(&[("c", "t.charge", "")])
        )
    };
    let (_, r, sink) = run(&text(5));
    assert!(!r.ok);
    let events = sink.events();
    assert!(
        diag_events(&events)
            .iter()
            .any(|d| d.code().as_str() == "KRN0002")
    );
    let (_, r, _) = run(&text(0));
    assert!(r.ok);
    let (_, r, _) = run(&text(10));
    assert!(r.ok);
}

/// A worker set with one pinned worker `sat`.
fn pinned(dir: &std::path::Path) -> craft_worker::Workers {
    let manifest = dir.join("workers.json");
    let text = serde_json::json!({
        "format": 1,
        "workers": {"sat": {"path": "/opt/sat", "version": "3", "blake3": "ab".repeat(32)}}
    });
    std::fs::write(&manifest, text.to_string()).unwrap();
    craft_worker::Workers::from_manifest(&manifest).unwrap()
}

#[test]
fn step_env_has_workers_and_scratch() {
    let tmp = tempfile::tempdir().unwrap();
    let workers = pinned(tmp.path());
    let work = tmp.path().join("work");
    // A folder that an earlier run left behind.
    std::fs::create_dir_all(work.join("b")).unwrap();
    std::fs::write(work.join("b/marker"), b"old").unwrap();
    let text = flow_of(&[("a", "t.env", ""), ("b", "t.env", "")]);
    let mut sess = Session::new(registry(), build(), &workers)
        .unwrap()
        .with_work_dir(work.clone());
    let seen = |r: &RunReport, i: usize| r.outputs[i].1.clone();
    let rep = sess.run_flow(&flow(&text), &opts(), &mut []).unwrap();
    assert!(rep.ok);
    let (first, second) = (seen(&rep, 0), seen(&rep, 1));
    assert_eq!(first["scratch"], work.join("a").display().to_string());
    assert_eq!(second["scratch"], work.join("b").display().to_string());
    assert_eq!(first["identity"]["sat"], workers.identity()["sat"]);
    assert!(
        first["identity"]["sat"]
            .as_str()
            .unwrap()
            .starts_with("3 blake3:abab")
    );
    // The stale marker of `b` was removed before the step ran.
    assert_eq!(first["stale"], false);
    assert_eq!(second["stale"], false);
    // A step that succeeded has its folder removed.
    assert!(!work.join("a").exists());
    assert!(!work.join("b").exists());
    // A second run in the same session starts from empty folders again.
    let r2 = sess.run_flow(&flow(&text), &opts(), &mut []).unwrap();
    assert_eq!(seen(&r2, 0)["stale"], false);
    assert_eq!(seen(&r2, 1)["stale"], false);
}

#[test]
fn default_scratch_is_a_session_temp_folder() {
    let mut s = session();
    let r = s
        .run_flow(&flow(&flow_of(&[("a", "t.env", "")])), &opts(), &mut [])
        .unwrap();
    let dir = std::path::PathBuf::from(r.outputs[0].1["scratch"].as_str().unwrap());
    assert!(dir.is_absolute());
    assert!(dir.ends_with("a"));
    // The folder of a step that succeeded is removed, and so is the temporary root.
    assert!(!dir.exists());
    drop(s);
    assert!(!dir.parent().unwrap().exists());
}

#[test]
fn scratch_failure_fails_the_step() {
    let t = tempfile::tempdir().unwrap();
    // The work folder is a file, so a step folder cannot be created in it.
    let work = t.path().join("work");
    std::fs::write(&work, b"x").unwrap();
    let mut s = session().with_work_dir(work);
    let sink = Shared::default();
    let r = s
        .run_flow(
            &flow(&flow_of(&[("a", "t.env", "")])),
            &opts(),
            &mut [Box::new(sink.clone())],
        )
        .unwrap();
    assert_eq!(statuses(&r), [("a", StepStatus::Failed)]);
    let events = sink.events();
    let d = diag_events(&events)
        .into_iter()
        .find(|d| d.code().as_str() == "IO0002")
        .expect("IO0002");
    assert!(d.message.contains("scratch folder `a`"), "{}", d.message);
    assert!(
        !d.message.contains(t.path().to_str().unwrap()),
        "{}",
        d.message
    );
}

#[test]
fn failed_step_keeps_its_scratch_folder() {
    let tmp = tempfile::tempdir().unwrap();
    let work = tmp.path().join("work");
    let text = flow_of(&[("a", "t.env", ""), ("b", "t.env", ""), ("c", "t.panic", "")]);
    let mut sess = session().with_work_dir(work.clone());
    let rep = sess.run_flow(&flow(&text), &opts(), &mut []).unwrap();
    assert_eq!(
        statuses(&rep),
        [
            ("a", StepStatus::Ok),
            ("b", StepStatus::Ok),
            ("c", StepStatus::Failed)
        ]
    );
    assert!(!work.join("a").exists());
    assert!(!work.join("b").exists());
    assert!(work.join("c").is_dir());
}
