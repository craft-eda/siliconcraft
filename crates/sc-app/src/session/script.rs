//! The session side of a flow script call: one checked step on the design in memory.
//!
//! A call is a one-step flow prepared from the facts and the hash of the accepted design
//! (`prepare_seeded`), like an interactive line, and runs through
//! [`Session::run_checked_step`], so it gets the step span, the phases, the policy, the
//! contract check and the record of a flow step. It keeps no undo history. The store of a
//! script session keeps no checkpoint (see `crate::script::store`); a failed call puts the
//! design back from a command checkpoint in memory.

use std::collections::BTreeMap;

use craft_api::diag::{Diagnostic, Location, Severity};
use craft_api::event::{EventBody, StepStatus};
use craft_db::checkpoint::CheckpointHash;

use super::interactive::AcceptedSeed;
use super::{
    ExecutionAccess, Flow, RunCx, RunOptions, Session, Sink, Step, StepCx, StepOut, Value, codes,
    out_of, push_late,
};
use crate::prepare::prepare_seeded;
use crate::store::{CheckpointStore, Loaded, StepStore};

/// The run settings of a script: the thread pool, built once for the run from the global
/// knobs, since a script cannot change them between calls.
pub(crate) struct ScriptCx {
    cx: RunCx,
}

/// What one script call did.
pub(crate) struct ScriptStep {
    /// How the step ended.
    pub(crate) status: StepStatus,
    /// The output of the command, if it ran to the end.
    pub(crate) output: Option<Value>,
    /// The first error of a failed step, as recorded.
    pub(crate) error: Option<Diagnostic>,
    /// The checkpoint hash of the step.
    pub(crate) hash: CheckpointHash,
    /// The input digests of the step, for `config.lock`.
    pub(crate) inputs: Option<Value>,
    /// The first error of a sink that took the events or metrics of the step. The step ran
    /// and the session holds its result all the same.
    pub(crate) sink_error: Option<Diagnostic>,
}

/// The error of a call when the design was lost by an earlier failed call.
fn lost() -> Diagnostic {
    Diagnostic::new(
        codes::SCRIPT_RESTORE,
        "the design was lost when an earlier call failed, so the script cannot go on",
    )
}

impl Session {
    /// The run settings of a script run with the global knobs `global`.
    ///
    /// # Errors
    /// `KRN0005` for a bad `run.threads`.
    pub(crate) fn script_cx(
        global: &craft_api::knob::KnobValues,
        hermetic: bool,
    ) -> Result<ScriptCx, Diagnostic> {
        Ok(ScriptCx {
            cx: RunCx::new(global, hermetic)?,
        })
    }

    /// Runs `step` (a root step: no input, no hooks) on the accepted design and sends its
    /// events and metrics to `sinks`. The error diagnostics of the step get `at`.
    ///
    /// # Errors
    /// The errors of [`prepare_seeded`] (before the step span opens) and `APP1314` if an
    /// earlier call lost the design. The first error of a sink is in the result, since the
    /// step ran.
    pub(crate) fn run_script_step(
        &mut self,
        cx: &ScriptCx,
        step: Step,
        opts: &RunOptions,
        at: Option<&Location>,
        sinks: &mut [Box<dyn Sink>],
    ) -> Result<ScriptStep, Diagnostic> {
        let before = self.accepted.clone().ok_or_else(lost)?;
        let flow = Flow {
            knobs: toml::Table::new(),
            steps: vec![step],
        };
        let p = prepare_seeded(&self.reg, &flow, opts, before.facts, before.hash)?;
        let hash = super::hash_of(&p, &flow, 0)?;
        let inputs = p.hashes.inputs.first().cloned().flatten();
        let live = self.live_for(&flow, 0);
        let mut out = self.script_step_body(cx, &flow, &p, before, &live);
        let path = flow.steps[0].path.as_str();
        self.add_rows(&mut out.events, path);
        let mut error = None;
        for e in &mut out.events {
            if let EventBody::Diagnostic { diagnostic, .. } = &mut e.body
                && diagnostic.severity() == Severity::Error
            {
                if let Some(at) = at {
                    diagnostic.locations.push(at.clone());
                }
                if error.is_none() {
                    error = Some((**diagnostic).clone());
                }
            }
        }
        let mut first = Ok(());
        crate::sink::offer_rtl(&self.ctx.db, &out.events, sinks);
        for s in sinks.iter_mut() {
            for r in [s.events(&out.events), s.metrics(&out.metrics)] {
                if let Err(e) = r
                    && first.is_ok()
                {
                    first = Err(e);
                }
            }
        }
        // The step span closes with the last handle: the stream ends the step after the
        // record has it.
        self.end_step();
        drop(live);
        Ok(ScriptStep {
            status: out.status,
            output: out.output,
            error: if out.status == StepStatus::Failed {
                error
            } else {
                None
            },
            hash,
            inputs,
            sink_error: first.err(),
        })
    }

    /// The part of [`Session::run_script_step`] inside the step span: the settings and the
    /// scratch folder of the step, the command checkpoint, the checked step, and on a failure
    /// the design put back.
    fn script_step_body(
        &mut self,
        cx: &ScriptCx,
        flow: &Flow,
        p: &crate::prepare::Prepared,
        before: AcceptedSeed,
        live: &craft_api::live::Live,
    ) -> StepOut {
        let step = &flow.steps[0];
        let path = step.path.as_str();
        let knobs = p.res.for_step(&self.reg, flow, 0);
        let failed = |d: Diagnostic| {
            let mut diags = Vec::new();
            push_late(&mut diags, d, path);
            out_of(step, diags, Vec::new(), BTreeMap::new(), true, None)
        };
        let scx = match StepCx::new(&knobs) {
            Ok(x) => x,
            Err(d) => return failed(d),
        };
        let scratch = match self.step_scratch(path) {
            Ok(x) => x,
            Err(d) => return failed(d),
        };
        self.prepare_analyses(&cx.cx, &step.command, path, live);
        self.ctx.db.start_step();
        self.source_changed();
        let mut checkpoint = self.ctx.db.begin_command_checkpoint();
        let facts = before.facts;
        let mut result = self.run_checked_step(
            &cx.cx,
            flow,
            p,
            0,
            0,
            facts,
            Vec::new(),
            knobs,
            scx,
            &scratch,
            None,
            ExecutionAccess::ReadWrite,
            live,
        );
        if result.failed {
            result.output = None;
            match checkpoint.restore(&mut self.ctx.db) {
                Ok(_) => self.accepted = Some(before),
                Err(e) => {
                    self.accepted = None;
                    push_late(
                        &mut result.diags,
                        Diagnostic::new(
                            codes::SCRIPT_RESTORE,
                            format!("the design cannot be put back after the failed call: {e}"),
                        ),
                        path,
                    );
                }
            }
            self.source_changed();
        } else {
            checkpoint.accept();
            let _ = std::fs::remove_dir_all(&scratch);
        }
        out_of(
            step,
            result.diags,
            result.metrics,
            result.backends,
            result.failed,
            result.output,
        )
    }

    /// Writes the accepted design to `store` under `name`, with its hash and facts.
    ///
    /// # Errors
    /// `APP1314` if an earlier call lost the design, and the errors of the store.
    pub(crate) fn script_save(
        &self,
        store: &mut CheckpointStore,
        name: &crate::flow::StepPath,
    ) -> Result<CheckpointHash, Diagnostic> {
        let seed = self.accepted.as_ref().ok_or_else(lost)?;
        store.save(name, seed.hash, seed.facts, &self.ctx.db)?;
        Ok(seed.hash)
    }

    /// Replaces the design in memory with `loaded`, whose hash is `hash`.
    pub(crate) fn script_load(&mut self, loaded: Loaded, hash: CheckpointHash) {
        self.reset_recovery_input();
        self.ctx.db = loaded.db;
        self.accepted = Some(AcceptedSeed {
            facts: loaded.facts,
            hash,
            origin: None,
        });
        self.source_changed();
    }

    /// The hash of the accepted design, `None` after a lost design.
    pub(crate) fn script_hash(&self) -> Option<CheckpointHash> {
        self.accepted.as_ref().map(|s| s.hash)
    }
}
