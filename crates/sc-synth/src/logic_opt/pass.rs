//! `logic_opt` as a pass of the runner on a [`BitSubject`].
//!
//! [`LogicOpt`] reads the knobs `logic_opt.*`, `synth.dont_use` and `worker` from the
//! environment, cuts each module into jobs, runs them and splices the answers that are smaller
//! ([`logic_opt_live`]). The job scheduling, the window planner, the result cache and the
//! charge of the jobs to the budget are those of the function and stay inside the pass: the
//! pass is the one caller. The runner verifies the result (with the self-check on) and records the
//! size metrics; it does not charge the size of the subject, because the pass charges each window
//! itself (`PassMeta::charges_own_work`) and the job is charged once.
//!
//! No answer of the engine is compared with its job here: sign-off is `synth.check` and the
//! external checker, so the check of the pass is [`CheckKind::Exempt`]. What follows the pass in
//! the stage of the same name (the notes of the pruned marks, the datapath regions that lost a
//! boundary signal, the commit) edits the design and is the body of the stage.
//!
//! Cost: the jobs run in parallel inside [`logic_opt_live`] and are spliced in job order, so the
//! result is the same at any thread count. The pass holds the Bit IR once, edited in place; the
//! runner keeps one clone of the input for the restore.

use sc_api::diag::Diagnostic;
use sc_api::fact::Fact;
use sc_api::knob::Knobs as _;
use sc_kernel::{Env, TaskKey, fail_in};
use sc_pass::{CheckKind, IrKind, Pass, PassMeta};
use sc_worker::WorkerEnv;

use super::{Engine, LogicOptOpts, OptReport, RunEnv, WindowSettings, logic_opt_live};
use crate::codes::SYN0207;
use crate::dce::BitSubject;
use crate::knobs::LogicOptKnobs;
use crate::matchlib::{DontUse, MatchLib};

/// The logic optimisation of the Bit IR.
#[derive(Debug, Default)]
pub struct LogicOpt {
    /// What the last run did: the jobs, their counts and the notes of the jobs, for the stage
    /// to report and emit. `None` before a run and after a failed one.
    pub report: Option<OptReport>,
    /// True when the last run planned windows (`logic_opt.windows`, or a module that holds a
    /// copy of the stage `lower`), so the counts of the planner are in the report.
    pub windowed: bool,
}

impl LogicOpt {
    /// The description of the pass. The check is exempt: the answers of the engine are not
    /// compared with their jobs here.
    pub const META: PassMeta = PassMeta::new(
        "logic_opt",
        "Optimise the Bit IR with the native engine, job by job",
        IrKind::Bit,
    )
    .with_parts(&[Fact::Bit, Fact::Library], &[Fact::Bit])
    .charging_own_work()
    .with_knobs(&[
        "logic_opt",
        "worker",
        "synth.dont_use",
        "synth.self_check_patterns",
        "run.self_check",
    ])
    .with_codes(&[
        "SYN0201", "SYN0202", "SYN0203", "SYN0206", "SYN0207", "SYN0208", "SYN0209", "SYN0210",
        "SYN0211", "SYN0212", "SYN0214", "SYN0215", "SYN0223", "SYN0224", "SYN0301", "SYN0303", "WRK0001",
        "WRK0003",
    ])
    .with_phases(&["optimise"])
    .with_facts(&[Fact::Bit], &[], &[Fact::Netlist])
    .with_check(CheckKind::Exempt {
        reason: "the answers of the engine are not compared with their jobs here; sign-off is `synth.check` and the external checker",
    });
}

impl Pass<BitSubject> for LogicOpt {
    type Evidence = ();

    fn meta(&self) -> PassMeta {
        Self::META
    }

    fn run(&mut self, subject: &mut BitSubject, env: &mut Env) -> Result<(), Diagnostic> {
        self.report = None;
        self.windowed = false;
        let knobs = LogicOptKnobs::from_values(&env.knobs)?;
        let dont_use = match DontUse::from_knobs(&env.knobs) {
            Ok(d) => d,
            Err(diags) => return Err(fail_in(env, diags, "reading synth.dont_use")),
        };
        env.job.check()?;
        let Some(libs) = subject.libs.clone() else {
            return Err(Diagnostic::new(
                SYN0207,
                "the design holds no library set: run `lib.load` first",
            ));
        };
        let lib = match MatchLib::new(&libs, &dont_use) {
            Ok(l) => l,
            Err(diags) => return Err(fail_in(env, diags, "reading the usable library")),
        };
        let opts = LogicOptOpts {
            recipes: u32::try_from(knobs.recipes).unwrap_or(0),
            accept_gain: knobs.accept_gain,
            region_cuts: knobs.region_cuts,
            keep_mux: knobs.keep_mux,
            conflicts: u64::try_from(knobs.conflicts).unwrap_or(1),
            seed: env.rng(TaskKey(0)).next_u64(),
            reuse: knobs.reuse,
            engine: Engine::from_name(&knobs.engine).unwrap_or(Engine::Native),
        };
        // A module that received a copy of the stage `lower` (it has a scope tree: the top with
        // every instance copied into it, or a parent content with the instances of the
        // boundaries still in it) is one big job, so the window planner cuts it whatever
        // `logic_opt.windows` says: a job that is refused would keep its logic with nothing to
        // cut it into pieces. Its instances are outputs and inputs of its jobs.
        let any_copied = subject
            .ir
            .modules()
            .into_iter()
            .any(|m| subject.ir.scope_tree(m).is_some());
        let windows = (knobs.windows || any_copied).then(|| WindowSettings {
            cost: f64::from(i32::try_from(knobs.window_cost).unwrap_or(i32::MAX)),
            rounds: u32::try_from(knobs.rounds).unwrap_or(1),
            round_gain: knobs.round_gain,
            round: 0,
            seed: opts.seed,
            whole_first: true,
            copied_only: !knobs.windows,
        });
        let optimise = env.live.phase("optimise");
        let result = {
            let worker = match opts.engine {
                Engine::Native => None,
                Engine::Worker => Some(WorkerEnv::of(env)?),
            };
            let renv = RunEnv {
                job: &env.job,
                worker,
            };
            logic_opt_live(
                &mut subject.ir,
                renv,
                &lib,
                &opts,
                windows.as_ref(),
                &|d, n| env.live.progress(d, n),
                &env.live,
            )
        };
        let report = match result {
            Ok(r) => r,
            Err(diags) => return Err(fail_in(env, diags, "optimising the logic")),
        };
        drop(optimise);
        self.windowed = windows.is_some();
        self.report = Some(report);
        Ok(())
    }
}
