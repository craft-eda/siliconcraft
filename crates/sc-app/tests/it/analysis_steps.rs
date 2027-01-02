//! Analyses across the steps of a flow: the store moves from one step to the next, the values
//! the next step names are synced at the end of their step and charged to the meter, and the
//! step reports what the manager did.
#![allow(clippy::unwrap_used, reason = "test code")]

use crate::common;

use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};

use common::{build, flow_of, meta, opts, registry_with};
use craft_api::command::{Command, CommandMeta};
use craft_api::diag::Diagnostic;
use craft_api::event::{Event, EventBody, Metric, StepStatus};
use craft_core::id::Epoch;
use craft_db::Db;
use craft_kernel::{Analysis, Ctx, Env, Refresh, Rollback};
use sc_app::flow::Flow;
use sc_app::session::{CancelHandle, RunReport, Session};
use sc_app::sink::{MemorySink, Sink};

/// What the sync of `Cache` does besides its work, for the tests of a sync that fails or is
/// cancelled. The sync runs on a pool thread, so the faults are process-wide; the tests run one
/// to a process (`cargo nextest`) and a test sets only its own.
static FAIL_SYNC: AtomicBool = AtomicBool::new(false);
static CANCEL_IN_SYNC: Mutex<Option<CancelHandle>> = Mutex::new(None);

/// A derived value of the design that charges the meter for what it builds and syncs.
#[derive(Debug)]
struct Cache {
    at: Epoch,
}

impl Rollback for Cache {}

impl Analysis for Cache {
    const NAME: &'static str = "cache";
    const CROSSES_STEPS: bool = true;
    type Scope = ();
    type Knobs = ();

    fn build(db: &Db, env: &mut Env, (): &(), (): &()) -> Result<Cache, Diagnostic> {
        env.job.meter(Self::NAME).charge(7)?;
        Ok(Cache {
            at: db.snapshot().epoch,
        })
    }

    fn epoch(&self) -> Epoch {
        self.at
    }

    fn bytes(&self) -> u64 {
        16
    }

    fn sync(&mut self, db: &Db, env: &mut Env) -> Result<Refresh, Diagnostic> {
        if db.changes_since(self.at).is_none() {
            return Ok(Refresh::Rebuild);
        }
        if FAIL_SYNC.load(Ordering::SeqCst) {
            return Err(Diagnostic::new(
                craft_kernel::codes::POOL,
                "the sync failed",
            ));
        }
        if let Some(h) = CANCEL_IN_SYNC.lock().unwrap().as_ref() {
            h.request();
        }
        env.job.meter(Self::NAME).charge(3)?;
        self.at = db.snapshot().epoch;
        Ok(Refresh::Synced)
    }
}

#[derive(serde::Deserialize, schemars::JsonSchema)]
pub struct NoParams {}

/// Leases the cache, gives it back and charges 10 units to the step.
struct Use;

impl Command<Ctx> for Use {
    type Params = NoParams;
    type Output = ();

    fn meta(&self) -> CommandMeta {
        meta("t.use", &[], &[], &[], &[]).with_analyses(&["cache"])
    }

    fn run(&self, ctx: &mut Ctx, _: NoParams) -> Result<(), Diagnostic> {
        let mut an = craft_kernel::take(&mut ctx.env);
        let r = an
            .lease::<Cache>(&ctx.db, &mut ctx.env, (), ())
            .map(|l| an.give_back(&ctx.db, l));
        let r = r.and_then(|()| ctx.env.job.charge(10));
        craft_kernel::put_back(&mut ctx.env, an, r)
    }
}

/// Edits the design, and names the cache so it stays for the step after.
struct Bump;

impl Command<Ctx> for Bump {
    type Params = NoParams;
    type Output = ();

    fn meta(&self) -> CommandMeta {
        meta("t.bump", &[], &[], &[], &[]).with_analyses(&["cache"])
    }

    fn run(&self, ctx: &mut Ctx, _: NoParams) -> Result<(), Diagnostic> {
        let n = ctx.db.snapshot().design.modules.len();
        let mut t = ctx.db.begin();
        t.add_module(&format!("m{n}"));
        let _ = t.commit("bump");
        Ok(())
    }
}

/// Does nothing and names no analysis.
struct Idle;

impl Command<Ctx> for Idle {
    type Params = NoParams;
    type Output = ();

    fn meta(&self) -> CommandMeta {
        meta("t.idle", &[], &[], &[], &[])
    }

    fn run(&self, _: &mut Ctx, _: NoParams) -> Result<(), Diagnostic> {
        Ok(())
    }
}

#[derive(Clone, Default)]
struct Shared(Arc<Mutex<MemorySink>>);

impl Sink for Shared {
    fn events(&mut self, e: &[Event]) -> Result<(), Diagnostic> {
        self.0.lock().unwrap().events(e)
    }

    fn metrics(&mut self, m: &[Metric]) -> Result<(), Diagnostic> {
        self.0.lock().unwrap().metrics(m)
    }
}

impl Shared {
    /// The value of the metric `name` of `step`; `None` when the step did not report it.
    fn metric(&self, step: &str, name: &str) -> Option<f64> {
        let m = self.0.lock().unwrap();
        m.metrics
            .iter()
            .find(|m| m.step == step && m.name == name)
            .map(|m| m.value)
    }

    fn diagnostics(&self, step: &str) -> Vec<Diagnostic> {
        let m = self.0.lock().unwrap();
        m.events
            .iter()
            .filter(|e| e.step == step)
            .filter_map(|e| match &e.body {
                EventBody::Diagnostic { diagnostic, .. } => Some((**diagnostic).clone()),
                _ => None,
            })
            .collect()
    }
}

fn session() -> Session {
    let reg = registry_with(|r| {
        use craft_api::command::Registry as _;
        r.add(Box::new(Use));
        r.add(Box::new(Bump));
        r.add(Box::new(Idle));
    });
    Session::new(reg, build(), &craft_worker::Workers::default()).unwrap()
}

fn flow(steps: &[(&str, &str, &str)]) -> Flow {
    let reg = registry_with(|r| {
        use craft_api::command::Registry as _;
        r.add(Box::new(Use));
        r.add(Box::new(Bump));
        r.add(Box::new(Idle));
    });
    Flow::parse(&flow_of(steps), "f.toml", &reg).unwrap()
}

fn run(steps: &[(&str, &str, &str)]) -> (RunReport, Shared) {
    let sink = Shared::default();
    let r = session()
        .run_flow(&flow(steps), &opts(), &mut [Box::new(sink.clone())])
        .unwrap();
    (r, sink)
}

fn counts(s: &Shared, step: &str) -> [f64; 5] {
    ["work", "builds", "syncs", "reused", "bytes"].map(|w| {
        s.metric(step, &format!("analysis.cache.{w}"))
            .unwrap_or(-1.0)
    })
}

#[test]
fn a_value_the_next_step_names_is_built_once_and_reused_in_it() {
    let (r, s) = run(&[("a", "t.use", ""), ("b", "t.use", ""), ("c", "t.idle", "")]);
    assert!(r.ok, "{r:?}");
    // Built in the first step, kept for the second, which names it; the third names nothing.
    assert_eq!(counts(&s, "a"), [7.0, 1.0, 0.0, 0.0, 16.0]);
    assert_eq!(counts(&s, "b"), [0.0, 0.0, 0.0, 1.0, -1.0]);
    // The last two steps hold none (nothing names it after `b`), and report nothing.
    assert_eq!(counts(&s, "c"), [-1.0; 5]);
}

#[test]
fn a_value_that_no_next_step_names_is_dropped_and_built_again() {
    let (r, s) = run(&[("a", "t.use", ""), ("b", "t.idle", ""), ("c", "t.use", "")]);
    assert!(r.ok, "{r:?}");
    assert_eq!(counts(&s, "a")[1], 1.0);
    assert_eq!(counts(&s, "c")[..4], [7.0, 1.0, 0.0, 0.0]);
}

#[test]
fn a_value_is_synced_before_the_step_that_reads_it_and_charged_to_its_meter() {
    let (r, s) = run(&[("a", "t.use", ""), ("b", "t.bump", ""), ("c", "t.use", "")]);
    assert!(r.ok, "{r:?}");
    // `b` edits the design and pays nothing for the value: it stays as it is.
    assert_eq!(counts(&s, "b"), [0.0, 0.0, 0.0, 0.0, 16.0]);
    // `c` reads it: before the step starts the value is synced, three units on the meter of `c`,
    // and the request finds it at the epoch.
    assert_eq!(counts(&s, "c")[..4], [3.0, 0.0, 1.0, 1.0]);
}

#[test]
fn the_meter_is_not_the_budget_of_the_step_and_a_stop_reads_both() {
    // The step charges 10 units; the 7 of the build and the 3 of a sync are on the meter.
    let budget = |n: u32| format!("knobs = {{ \"run.work_budget\" = {n} }}");
    let (r, s) = run(&[("a", "t.use", &budget(10))]);
    assert!(r.ok, "{r:?}");
    assert_eq!(counts(&s, "a")[0], 7.0);
    let (r, s) = run(&[("a", "t.use", &budget(9))]);
    assert!(!r.ok);
    assert_eq!(
        r.steps.iter().map(|x| x.1).collect::<Vec<_>>(),
        [StepStatus::Failed]
    );
    let stop = s
        .diagnostics("a")
        .into_iter()
        .find(|d| d.code().as_str() == "KRN0002")
        .unwrap();
    assert_eq!(
        stop.payload,
        serde_json::json!({"meter": {"units": 7, "analyses": {"cache": 7}}})
    );
}

/// The run of `steps` straight, and the run of its first step followed by a run from the second
/// (the input of the step loaded from the store, a database of its own): the report and the sink
/// of the second step in each.
fn straight_and_resumed(steps: &[(&str, &str, &str)]) -> [(bool, Shared); 2] {
    let (r, straight) = run(steps);
    let mut sess = session();
    let first = sess.run_flow(&flow(&steps[..1]), &opts(), &mut []).unwrap();
    assert!(first.ok);
    let sink = Shared::default();
    let from_b = sc_app::prepare::RunOptions {
        from: Some("b".into()),
        ..opts()
    };
    let resumed = sess
        .run_flow(&flow(steps), &from_b, &mut [Box::new(sink.clone())])
        .unwrap();
    [(r.ok, straight), (resumed.ok, sink)]
}

/// A resumed run stops where the straight run stops, and runs where it runs: what the analyses
/// charge is on the meter, never on the budget. The straight run reuses the value of the first
/// step (no work), the resumed run builds it (7 units on the meter) before the same command
/// charges 10. Under a budget of 12 the command fits in both, and a meter that was charged to the
/// budget would stop the resumed run only (7 + 10 > 12); under a budget of 9 both stop at the
/// charge of the command.
#[test]
fn a_resumed_run_stops_where_a_straight_run_stops() {
    let budget = |n: u32| format!("knobs = {{ \"run.work_budget\" = {n} }}");
    let fits = budget(12);
    let [straight, resumed] = straight_and_resumed(&[("a", "t.use", ""), ("b", "t.use", &fits)]);
    assert!(straight.0 && resumed.0);
    // The same counts of the step, but the work: the meter says which run built the value.
    assert_eq!(counts(&straight.1, "b")[..4], [0.0, 0.0, 0.0, 1.0]);
    assert_eq!(counts(&resumed.1, "b")[..4], [7.0, 1.0, 0.0, 0.0]);
    assert_eq!(
        straight.1.diagnostics("b").len(),
        resumed.1.diagnostics("b").len()
    );

    let tight = budget(9);
    let [straight, resumed] = straight_and_resumed(&[("a", "t.use", ""), ("b", "t.use", &tight)]);
    assert!(!straight.0 && !resumed.0);
    let stop = |s: &Shared| {
        let d = s
            .diagnostics("b")
            .into_iter()
            .find(|d| d.code().as_str() == "KRN0002")
            .unwrap();
        (d.code().as_str().to_owned(), d.message.clone(), d.payload)
    };
    let (a, b) = (stop(&straight.1), stop(&resumed.1));
    assert_eq!((&a.0, &a.1), (&b.0, &b.1));
    // Only the meter in the payload tells the two apart: the straight run reused the value.
    assert!(a.2.is_null(), "{}", a.2);
    assert_eq!(b.2["meter"]["units"], 7);
    // A failed step keeps nothing and reports nothing of its analyses.
    assert_eq!(counts(&straight.1, "b"), [-1.0; 5]);
}

/// A value whose sync fails before the step that reads it is dropped with the note `KRN0012`
/// on that step, and the step builds a new one and goes on.
#[test]
fn a_failed_sync_before_a_step_gives_a_note_and_a_rebuild() {
    FAIL_SYNC.store(true, Ordering::SeqCst);
    let (r, s) = run(&[("a", "t.use", ""), ("b", "t.bump", ""), ("c", "t.use", "")]);
    FAIL_SYNC.store(false, Ordering::SeqCst);
    assert!(r.ok, "{r:?}");
    let notes: Vec<_> = s
        .diagnostics("c")
        .into_iter()
        .filter(|d| d.code().as_str() == "KRN0012")
        .collect();
    assert_eq!(notes.len(), 1, "{notes:?}");
    assert!(notes[0].message.contains("cache"), "{}", notes[0].message);
    assert!(notes[0].message.contains("KRN0005"), "{}", notes[0].message);
    // The value was built again: no sync reached it, and the rebuild is on the meter.
    assert_eq!(counts(&s, "c")[..3], [7.0, 1.0, 0.0]);
    assert!(s.diagnostics("a").is_empty() && s.diagnostics("b").is_empty());
}

/// A cancel during the sync before a step stops the sync and the step, and raises no note: the
/// sync runs on a job that the cancel handle reaches.
#[test]
fn a_cancel_during_the_sync_before_a_step_stops_it() {
    let handle = CancelHandle::default();
    *CANCEL_IN_SYNC.lock().unwrap() = Some(handle.clone());
    let sink = Shared::default();
    let r = session()
        .with_cancel(handle.clone())
        .run_flow(
            &flow(&[("a", "t.use", ""), ("b", "t.bump", ""), ("c", "t.use", "")]),
            &opts(),
            &mut [Box::new(sink.clone())],
        )
        .unwrap();
    *CANCEL_IN_SYNC.lock().unwrap() = None;
    assert!(handle.requested());
    assert!(!r.ok);
    let c = sink.diagnostics("c");
    assert!(c.iter().any(|d| d.code().as_str() == "KRN0003"), "{c:?}");
    assert!(c.iter().all(|d| d.code().as_str() != "KRN0012"), "{c:?}");
}

/// Every analysis a command names is one that exists: a name that is not the `NAME` of an
/// analysis would never keep a value, and nothing else would say so.
#[test]
fn the_analyses_the_commands_name_exist() {
    let reg = sc_app::Registry::standard(&build())
        .unwrap()
        .finish()
        .unwrap();
    let known = ["timing"];
    let mut named = std::collections::BTreeSet::new();
    for c in reg.commands() {
        for n in c.meta().analyses {
            assert!(
                known.contains(n),
                "{} names the unknown analysis {n}",
                c.meta().id
            );
            named.insert(*n);
        }
    }
    assert_eq!(named.len(), known.len());
    assert_eq!(<sc_timing::Timing as Analysis>::NAME, known[0]);
}
