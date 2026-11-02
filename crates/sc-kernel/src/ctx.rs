//! The command context: the database plus the environment of a step.

use std::any::Any;
use std::collections::BTreeMap;
use std::path::PathBuf;
use std::sync::Arc;

use sc_api::diag::Diagnostic;
use sc_api::event::EventBuf;
use sc_api::knob::{KnobValue, KnobValues};
use sc_api::live::Live;
use sc_db::Db;

use crate::TaskKey;
use crate::backend::{Backend, select_backend};
use crate::job::Job;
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

impl Ctx {
    /// A context over `db` with a default environment.
    #[must_use]
    pub fn new(db: Db) -> Ctx {
        Ctx {
            db,
            env: Env::default(),
        }
    }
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
    /// The pinned workers. The app puts an `Arc<sc_worker::Workers>` here; this crate
    /// cannot name the type.
    pub workers: Option<Arc<dyn Any + Send + Sync>>,
    /// The step's folder for worker job directories. It exists while the step runs.
    pub scratch: Option<PathBuf>,
    /// The optional unique, pre-admitted observation producer.
    pub observations: Option<Box<dyn crate::observe::ObservationSink>>,
}

impl Env {
    /// The random stream of `task` in this step.
    ///
    /// The same task key gives the same stream on every call. An iterative engine must
    /// put the iteration into the `TaskKey`, or every iteration draws the same numbers.
    #[must_use]
    pub fn rng(&self, task: TaskKey) -> Rng {
        Rng::new(self.seed, &self.step, task)
    }

    /// Records a diagnostic that belongs to no task.
    pub fn emit(&mut self, d: Diagnostic) {
        let mut code = [0u8; 8];
        let source = d.code().as_str();
        let len = source.len();
        if len > code.len() {
            self.events.diag(None, d);
            return;
        }
        code[..len].copy_from_slice(source.as_bytes());
        let declared = d.severity();
        let token = self.events.diag_with_token(None, d);
        if let Some(sink) = &mut self.observations {
            let _ = sink.try_offer(crate::observe::ObservationRef::DiagnosticPreview(
                crate::observe::DiagnosticPreview {
                    token,
                    code: std::str::from_utf8(&code[..len]).unwrap_or(""),
                    declared,
                },
            ));
        }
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
                sc_api::diag::API0003,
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
    use sc_api::diag::Code;

    use super::*;

    fn assert_send<T: Send>() {}

    #[test]
    fn ctx_is_send() {
        assert_send::<Ctx>();
    }

    #[test]
    fn observation_env_stays_send_sync() {
        fn assert_both<T: Send + Sync>() {}
        assert_both::<Env>();
        let env = Env::default();
        let _: &Option<Box<dyn crate::observe::ObservationSink>> = &env.observations;
        let result = crate::try_map(&[0u64, 1], |_, key| {
            Ok::<_, Diagnostic>(env.rng(TaskKey(*key)).next_u64())
        });
        assert!(result.is_ok());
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
    fn ctx_backend_missing_knob() {
        let mut ctx = Ctx::new(Db::new());
        let e = ctx.env.backend("demo", &[Backend::Cpu]).unwrap_err();
        assert_eq!(e.code(), sc_api::diag::API0003);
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
