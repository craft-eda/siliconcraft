//! Analyses across the steps of a flow: the store moves from one step to the next, the values
//! the next step names are synced at the end of their step and charged to the meter, and the
//! step reports what the manager did.
#![allow(clippy::unwrap_used, reason = "test code")]

use crate::common;

use std::sync::{Arc, Mutex};

use common::{build, flow_of, meta, opts, registry_with};
use sc_api::command::{Command, CommandMeta};
use sc_api::diag::Diagnostic;
use sc_api::event::{Event, EventBody, Metric, StepStatus};
use sc_app::flow::Flow;
use sc_app::session::{RunReport, Session};
use sc_app::sink::{MemorySink, Sink};
use sc_core::id::Epoch;
use sc_db::Db;
use sc_kernel::{Analysis, Ctx, Env, Refresh, Rollback};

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
        let mut an = sc_kernel::take(&mut ctx.env);
        let r = an
            .lease::<Cache>(&ctx.db, &mut ctx.env, (), ())
            .map(|l| an.give_back(&ctx.db, l));
        let r = r.and_then(|()| ctx.env.job.charge(10));
        sc_kernel::put_back(&mut ctx.env, an, r)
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
        use sc_api::command::Registry as _;
        r.add(Box::new(Use));
        r.add(Box::new(Bump));
        r.add(Box::new(Idle));
    });
    Session::new(reg, build(), &sc_worker::Workers::default()).unwrap()
}

fn flow(steps: &[(&str, &str, &str)]) -> Flow {
    let reg = registry_with(|r| {
        use sc_api::command::Registry as _;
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

/// A resumed run (the input of the step loaded from the store, a database of its own) stops
/// where the straight run stops: what the analyses charge is on the meter, never on the budget.
#[test]
fn a_resumed_run_stops_where_a_straight_run_stops() {
    let steps = [
        ("a", "t.use", ""),
        ("b", "t.use", "knobs = { \"run.work_budget\" = 9 }"),
    ];
    let straight = {
        let (r, s) = run(&steps);
        assert!(!r.ok);
        s
    };
    let resumed = {
        let mut sess = session();
        let f = flow(&steps[..1]);
        let ok = sess.run_flow(&f, &opts(), &mut []).unwrap();
        assert!(ok.ok);
        let sink = Shared::default();
        let two = flow(&steps);
        let from_b = sc_app::prepare::RunOptions {
            from: Some("b".into()),
            ..opts()
        };
        let r = sess
            .run_flow(&two, &from_b, &mut [Box::new(sink.clone())])
            .unwrap();
        assert!(!r.ok);
        sink
    };
    let stop = |s: &Shared| {
        let d = s
            .diagnostics("b")
            .into_iter()
            .find(|d| d.code().as_str() == "KRN0002")
            .unwrap();
        (d.code().as_str().to_owned(), d.message.clone(), d.payload)
    };
    let (a, b) = (stop(&straight), stop(&resumed));
    assert_eq!((&a.0, &a.1), (&b.0, &b.1));
    // The straight run reused the value; the resumed run built it. Only the meter says so.
    assert!(a.2.is_null(), "{}", a.2);
    assert_eq!(b.2["meter"]["units"], 7);
    // A failed step keeps nothing and reports nothing of its analyses.
    assert_eq!(counts(&straight, "b"), [-1.0; 5]);
}

/// Every analysis a command names is one that exists: a name that is not the `NAME` of an
/// analysis would never keep a value, and nothing else would say so.
#[test]
fn the_analyses_the_commands_name_exist() {
    let reg = sc_app::Registry::standard(&build())
        .unwrap()
        .finish()
        .unwrap();
    let known = ["step_timers"];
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
    assert_eq!(<sc_timing::StepTimers as Analysis>::NAME, known[0]);
}
