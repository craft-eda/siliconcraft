//! The command context: the database plus the environment of a step.

use std::collections::BTreeMap;
use std::path::PathBuf;
use std::sync::Arc;

use craft_api::diag::{Diagnostic, Severity};
use craft_api::event::EventBuf;
use craft_api::knob::{KnobValue, KnobValues};
use craft_api::live::Live;
use craft_api::pipeline::PipelinePlan;
use craft_db::Db;

use crate::TaskKey;
use crate::analysis::Analyses;
use crate::backend::{Backend, select_backend};
use crate::job::Job;
use crate::provided::Provided;
use crate::rng::Rng;

/// The state a command runs with: the database and an environment.
///
/// The fields are separate so a command can hold a `Txn` (a borrow of `db`) and still
/// use `env`.
#[derive(Debug)]
pub struct Ctx {
    /// The database.
    pub db: Db,
    /// Knobs, job, step path, seed and event buffer.
    pub env: Env,
}

/// The parts of a [`Ctx`] that a loop of a pass needs, borrowed: a pass that holds the database
/// and the environment from different owners (a trial fork and the environment of the step)
/// builds one without a [`Ctx`].
#[derive(Debug)]
pub struct Cx<'a> {
    /// The database.
    pub db: &'a mut Db,
    /// Knobs, job, step path, seed and event buffer.
    pub env: &'a mut Env,
}

impl Ctx {
    /// The borrowed parts of this context.
    pub fn cx(&mut self) -> Cx<'_> {
        Cx {
            db: &mut self.db,
            env: &mut self.env,
        }
    }

    /// A context over `db` with a default environment.
    #[must_use]
    pub fn new(db: Db) -> Ctx {
        Ctx {
            db,
            env: Env::default(),
        }
    }
}

/// Emits every diagnostic but the first error and returns that error as the failure of the
/// command. The runner records the returned error once, so it is not also emitted. Without an
/// error, everything is emitted and the failure is the internal error `APP0801`, which names
/// `what`.
pub fn fail(ctx: &mut Ctx, diags: Vec<Diagnostic>, what: &str) -> Diagnostic {
    fail_in(&mut ctx.env, diags, what)
}

/// [`fail`] for code that holds the environment and not the context (a pass).
pub fn fail_in(env: &mut Env, diags: Vec<Diagnostic>, what: &str) -> Diagnostic {
    let (failure, rest) = split_failure(diags, what);
    for d in rest {
        env.emit(d);
    }
    failure
}

/// The failure of a list of diagnostics, as [`fail`] reads it, and the diagnostics to emit
/// besides it, in order. For code that cannot emit (the check of a pass holds the environment
/// by reference) and hands the rest to its caller.
#[must_use]
pub fn split_failure(diags: Vec<Diagnostic>, what: &str) -> (Diagnostic, Vec<Diagnostic>) {
    let first = diags.iter().position(|d| d.severity() == Severity::Error);
    let mut failure = None;
    let mut rest = Vec::new();
    for (i, d) in diags.into_iter().enumerate() {
        if Some(i) == first {
            failure = Some(d);
        } else {
            rest.push(d);
        }
    }
    let failure = failure.unwrap_or_else(|| {
        Diagnostic::new(
            crate::codes::SILENT_FAILURE,
            format!("{what} failed without an error diagnostic"),
        )
    });
    (failure, rest)
}

/// The bounds of a query command run by the viewer server.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct QueryLimits {
    /// The most rows (paths) one request may ask for.
    pub max_page: usize,
    /// The most rows one request may walk to find the ones it filters for.
    pub max_scan: usize,
    /// The longest name in an answer, in bytes; longer text is cut.
    pub max_text: usize,
    /// The most other pins listed for one net of an instance.
    pub max_nearest: usize,
    /// The most rectangles in one answer of net geometry.
    pub max_shapes: usize,
    /// The most rows a `design.find` may visit.
    pub max_work: u64,
}

/// The environment of a command.
#[derive(Debug, Default)]
pub struct Env {
    /// The job: budget, cancellation and progress.
    pub job: Job,
    /// The resolved knob values.
    pub knobs: KnobValues,
    /// The step path.
    pub step: String,
    /// The name that the random streams are keyed on in place of the step path
    /// ([`Env::rng`]): set by a command whose result must not depend on the label of its step.
    pub stream: Option<String>,
    /// The passes of the `pipeline` key of the step, checked; `None` for a step that runs the
    /// default pipeline of its command.
    pub pipeline: Option<Arc<PipelinePlan>>,
    /// The knob values handed to passes with options ([`Env::pass_knobs_at`]), which record the
    /// options that were read.
    pub pass_knobs: Vec<(String, KnobValues)>,
    /// The run seed.
    pub seed: u64,
    /// True in `--hermetic` mode.
    pub hermetic: bool,
    /// Diagnostics and metrics of the step.
    pub events: EventBuf,
    /// The live handle of the step: phases and step begin go to a listener. Returns nothing
    /// a pass can read.
    pub live: Live,
    /// The backend that ran, by kernel name.
    pub backends: BTreeMap<String, String>,
    /// The values the host puts in, by type (typed: [`crate::provided`]): the pinned
    /// `craft_worker::Workers` of a session, and on a served view the timer model, the results of
    /// the served jobs by key (`drc:all`, for example; a command served on a job reads its result
    /// from here, a session has none), the net index, the name index and the hierarchy state.
    pub provided: Provided,
    /// The command runs on a served view (the viewer server sets it): a result of a job that is
    /// not provided is not ready, rather than made for the call.
    pub served_view: bool,
    /// The bounds the viewer server puts on a query command: the command refuses a request above
    /// them. A session leaves it `None`, so the command line has none.
    pub query_limits: Option<QueryLimits>,
    /// The derived views of the database that the step keeps (typed: [`crate::analysis`]). They
    /// live for the step: the environment of the next step starts with none.
    pub analyses: Analyses,
    /// The step's folder for worker job directories. It exists while the step runs.
    pub scratch: Option<PathBuf>,
}

impl Env {
    /// The passes the command runs in this step: those of the step's pipeline, or `default` in
    /// order with no options.
    #[must_use]
    pub fn pipeline_plan(&self, default: &[&str]) -> PipelinePlan {
        match &self.pipeline {
            Some(p) => (**p).clone(),
            None => PipelinePlan::of_names(default),
        }
    }

    /// The passes the command runs in this step: those of the step's pipeline, or `default`
    /// (whose entries may carry options).
    #[must_use]
    pub fn pipeline_plan_or(&self, default: PipelinePlan) -> PipelinePlan {
        match &self.pipeline {
            Some(p) => (**p).clone(),
            None => default,
        }
    }

    /// The knob values the pass at position `i` of `plan` reads, and its occurrence (0 for the
    /// first entry of its name, `PipelinePlan::occurrence`): the step's values, under the options
    /// of that entry (the plan is the step's pipeline or the default one of the command). The
    /// default options of the entry are the lowest layer: a value of the flow, the step or
    /// `--set` wins over one, and one is not given. Options bind by position: a pass named twice
    /// reads its own. The caller hands the occurrence to `run_pass_at` and
    /// `Live::phase_nth`; nothing of it stays in the environment. An option that the pass does
    /// not read is found by [`Env::unread_option`] at the end of the step.
    pub fn pass_knobs_at(&mut self, plan: &PipelinePlan, i: usize) -> (KnobValues, u32) {
        let values = plan.values_at(i, &self.knobs);
        if let Some(p) = plan.passes.get(i) {
            self.pass_knobs.push((p.name.clone(), values.clone()));
        }
        (values, plan.occurrence(i))
    }

    /// [`Env::pass_knobs_at`] for the first entry that names `pass`, for a pass that is not
    /// repeatable. A plan without the pass gives the step's values.
    pub fn pass_knobs_of(&mut self, plan: &PipelinePlan, pass: &str) -> KnobValues {
        debug_assert!(
            plan.passes.iter().filter(|p| p.name == pass).count() <= 1,
            "pass `{pass}` is named more than once: read each occurrence with `pass_knobs_at`"
        );
        match plan.position(pass) {
            Some(i) => self.pass_knobs_at(plan, i).0,
            None => self.knobs.clone(),
        }
    }

    /// The first option of a pass in the pipeline that its pass did not read: the pass and the
    /// knob name.
    #[must_use]
    pub fn unread_option(&self) -> Option<(String, String)> {
        self.pass_knobs
            .iter()
            .find_map(|(p, v)| v.unread().into_iter().next().map(|k| (p.clone(), k)))
    }

    /// The random stream of `task` in this step: keyed on [`Env::stream`] when the command set
    /// it, else on the step path, so two steps draw different numbers.
    ///
    /// The same task key gives the same stream on every call. An iterative engine must
    /// put the iteration into the `TaskKey`, or every iteration draws the same numbers.
    #[must_use]
    pub fn rng(&self, task: TaskKey) -> Rng {
        Rng::new(
            self.seed,
            self.stream.as_deref().unwrap_or(&self.step),
            task,
        )
    }

    /// Records a diagnostic that belongs to no task.
    pub fn emit(&mut self, d: Diagnostic) {
        self.events.diag(None, d);
    }

    /// Picks the backend for `kernel` from the knob `kernel.backend.<kernel>`, emits the
    /// fallback warning if any, and records the backend that will run in `backends`.
    ///
    /// # Errors
    ///
    /// `API0003` when the knob is missing or not a string. Either the engine did not
    /// register `backend_knob(kernel)`, or `kernel.backend.<kernel>` is not among the
    /// knobs the command declares. `KRN0001` and `KRN0008` as in [`select_backend`].
    pub fn backend(&mut self, kernel: &str, available: &[Backend]) -> Result<Backend, Diagnostic> {
        let name = format!("kernel.backend.{kernel}");
        let Some(KnobValue::Str(requested)) = self.knobs.get(&name) else {
            return Err(Diagnostic::new(
                craft_api::diag::API0003,
                format!("knob `{name}` is missing or not a string"),
            ));
        };
        let (backend, warning) = select_backend(kernel, requested, available, self.hermetic)?;
        if let Some(w) = warning {
            self.emit(w);
        }
        self.backends
            .insert(kernel.to_owned(), backend.as_str().to_owned());
        Ok(backend)
    }
}

#[cfg(test)]
mod tests {
    use craft_api::diag::Code;

    use super::*;

    fn assert_send<T: Send>() {}

    #[test]
    fn ctx_is_send() {
        assert_send::<Ctx>();
    }

    #[test]
    fn ctx_rng_uses_step_and_seed() {
        let mut a = Ctx::new(Db::new());
        let mut b = Ctx::new(Db::new());
        a.env.step = "place".into();
        b.env.step = "route".into();
        let (x, y) = (
            a.env.rng(TaskKey(1)).next_u64(),
            b.env.rng(TaskKey(1)).next_u64(),
        );
        assert_ne!(x, y);
        b.env.step = "place".into();
        assert_eq!(x, b.env.rng(TaskKey(1)).next_u64());
        b.env.seed = 9;
        assert_ne!(x, b.env.rng(TaskKey(1)).next_u64());
    }

    #[test]
    fn a_stream_name_takes_the_place_of_the_step() {
        let mut a = Ctx::new(Db::new());
        let mut b = Ctx::new(Db::new());
        a.env.step = "macros".into();
        b.env.step = "m".into();
        for c in [&mut a, &mut b] {
            c.env.stream = Some("floorplan.place_macros".into());
        }
        let x = a.env.rng(TaskKey(1)).next_u64();
        assert_eq!(x, b.env.rng(TaskKey(1)).next_u64());
        assert_ne!(x, a.env.rng(TaskKey(2)).next_u64());
        a.env.stream = None;
        assert_ne!(x, a.env.rng(TaskKey(1)).next_u64());
    }

    #[test]
    fn ctx_backend_reads_knob() {
        let mut ctx = Ctx::new(Db::new());
        ctx.env
            .knobs
            .insert("kernel.backend.demo".into(), KnobValue::Str("gpu".into()));
        let b = ctx.env.backend("demo", &[Backend::Cpu]).unwrap();
        assert_eq!(b, Backend::Cpu);
        let (diags, _) = ctx.env.events.take_sorted();
        assert_eq!(diags.len(), 1);
        assert_eq!(diags[0].2.code(), Code::warning("KRN0001"));
        assert_eq!(ctx.env.backends["demo"], "cpu");
    }

    #[test]
    fn fail_without_an_error_is_app0801() {
        let mut ctx = Ctx::new(Db::new());
        let warn = Diagnostic::new(Code::warning("KRN0001"), "w");
        let e = super::fail(&mut ctx, vec![warn.clone()], "doing x");
        assert_eq!(e.code().as_str(), "APP0801");
        assert!(e.message.contains("doing x"), "{}", e.message);
        let (events, _) = ctx.env.events.take_sorted();
        assert_eq!(events.len(), 1);
        assert_eq!(events[0].2, warn);
    }

    #[test]
    fn ctx_backend_missing_knob() {
        let mut ctx = Ctx::new(Db::new());
        let e = ctx.env.backend("demo", &[Backend::Cpu]).unwrap_err();
        assert_eq!(e.code(), craft_api::diag::API0003);
    }

    #[test]
    fn ctx_backend_hermetic_errors() {
        let mut ctx = Ctx::new(Db::new());
        ctx.env.hermetic = true;
        ctx.env
            .knobs
            .insert("kernel.backend.demo".into(), KnobValue::Str("tt".into()));
        let e = ctx.env.backend("demo", &[Backend::Cpu]).unwrap_err();
        assert_eq!(e.code(), Code::error("KRN0008"));
        assert!(ctx.env.backends.is_empty());
    }

    #[test]
    fn txn_and_env_together() {
        let mut ctx = Ctx::new(Db::new());
        ctx.env.step = "demo".into();
        let mut txn = ctx.db.begin();
        txn.add_module("top");
        ctx.env
            .emit(Diagnostic::new(Code::warning("TST0001"), "holding a txn"));
        let _ = ctx.env.rng(TaskKey(0)).next_u32();
        let _ = txn.commit("demo");
        let (diags, _) = ctx.env.events.take_sorted();
        assert_eq!(diags.len(), 1);
    }
}
