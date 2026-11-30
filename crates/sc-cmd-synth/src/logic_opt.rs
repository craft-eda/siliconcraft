//! `synth.logic_opt`: technology-independent optimisation of the Bit IR by the native engine.
//!
//! The command cuts each module into jobs, runs each in process and splices the ones that are
//! smaller. It builds the new Bit IR on a copy and opens its transaction only at the end, so a
//! failure of any step leaves the design as it was. Equivalence is decided by `synth.check`
//! and the external checker.

use std::sync::Arc;

use sc_api::command::{Command, CommandKind, CommandMeta, Example, Stability};
use sc_api::diag::Diagnostic;
use sc_api::knob::Knobs;
use sc_bit::{BIT, BitIr};
use sc_kernel::{Ctx, TaskKey};
use sc_synth::codes::{SYN0206, SYN0207};
use sc_synth::{
    DontUse, Engine, LogicOptKnobs, LogicOptOpts, MatchLib, RunEnv, WindowSettings, logic_opt_live,
};
use sc_worker::WorkerEnv;
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

use super::rtl::contract;
use sc_kernel::fail;

pub(super) fn add(reg: &mut dyn sc_api::command::Registry<sc_kernel::Ctx>) {
    reg.add(Box::new(LogicOptCmd));
}

/// The parameters of `synth.logic_opt`: none. The knobs `logic_opt`, `check` and
/// `worker` steer it.
#[derive(Debug, Default, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub(crate) struct LogicOptParams {}

/// The output of `synth.logic_opt`. The gates are counted on the AIGs of the jobs, where an
/// XOR is found again by its shape and counted as one XOR.
#[derive(Debug, Serialize, JsonSchema)]
pub(crate) struct LogicOptimisation {
    /// The number of jobs.
    pub jobs: u32,
    /// The jobs whose answer was not shown different from the job and was smaller, and was
    /// spliced in.
    pub accepted: u32,
    /// The jobs whose answer is not smaller by `logic_opt.accept_gain`; they keep their logic and the answer is not checked.
    pub below_gain: u32,
    /// The jobs whose answer was refused: not valid, or, when it reaches the gain, a difference.
    pub refused: u32,
    /// The jobs whose answer of the whole script (`logic_opt.recipes`) was refused, whether or
    /// not they fell back; each has a warning (`SYN0203` or `SYN0204`).
    pub answers_refused: u32,
    /// Of those, the jobs that took the result of the current script alone.
    pub fell_back: u32,
    /// The jobs that took the result of the current script alone on price: the answer of the
    /// whole script was priced higher, or was below the gain.
    pub first_won: u32,
    /// The AND gates that the jobs with a refused answer end with.
    pub ands_kept: u32,
    /// The AND gates that the refused answers had fewer than the jobs ended with, over the jobs
    /// whose answer was valid AIGER: what a proof would have saved.
    pub ands_lost: u32,
    /// The ANDs of the AIGs of all jobs before, an XOR counted as three ANDs.
    pub aig_ands_before: u32,
    /// The ANDs of the AIGs of all jobs after.
    pub aig_ands_after: u32,
    /// The AND gates of all jobs before, an XOR shape not counted.
    pub and_before: u32,
    /// The XOR gates of all jobs before.
    pub xor_before: u32,
    /// The AND gates of all jobs after.
    pub and_after: u32,
    /// The XOR gates of all jobs after.
    pub xor_after: u32,
    /// The estimated area of all jobs before, in square microns.
    pub area_before_um2: f64,
    /// The estimated area of all jobs after, in square microns.
    pub area_after_um2: f64,
}

pub(crate) struct LogicOptCmd;

fn record(ctx: &mut Ctx, out: &LogicOptimisation) {
    for (name, v) in [
        ("jobs", out.jobs),
        ("accepted", out.accepted),
        ("below_gain", out.below_gain),
        ("refused", out.refused),
        ("answers_refused", out.answers_refused),
        ("fell_back", out.fell_back),
        ("first_won", out.first_won),
        ("ands_kept", out.ands_kept),
        ("ands_lost", out.ands_lost),
        ("aig_ands_before", out.aig_ands_before),
        ("aig_ands_after", out.aig_ands_after),
        ("and_before", out.and_before),
        ("xor_before", out.xor_before),
        ("and_after", out.and_after),
        ("xor_after", out.xor_after),
    ] {
        ctx.env
            .events
            .metric(None, &format!("synth.logic_opt.{name}"), f64::from(v));
    }
    for (name, v) in [
        ("area_before_um2", out.area_before_um2),
        ("area_after_um2", out.area_after_um2),
    ] {
        ctx.env
            .events
            .metric(None, &format!("synth.logic_opt.{name}"), v);
    }
}

fn n32(n: usize) -> u32 {
    u32::try_from(n).unwrap_or(u32::MAX)
}

impl Command<Ctx> for LogicOptCmd {
    type Params = LogicOptParams;
    type Output = LogicOptimisation;

    fn meta(&self) -> CommandMeta {
        CommandMeta::new(
            "synth.logic_opt",
            "Optimise the Bit IR with the native engine",
            CommandKind::Mutation,
            Stability::Experimental,
            &["logic_opt", "worker", "synth.dont_use", "hier"],
            &[],
        )
        .with_description(
            "Optimises the logic between the cut points of the Bit IR. Each module is cut into jobs: with `logic_opt.region_cuts` on, one job for the nodes of each datapath region and one for the rest, otherwise one job. A job is the AND and XOR nodes between its input and output literals; flops, latches, clock gates, cells and instances are never changed.\n\n\
            Each job runs in process on the ports of ABC of `sc-logic` (`logic_opt.engine` `native`, the default): `strash; balance; rewrite; refactor; balance; rewrite; rewrite -z; balance; refactor -z; rewrite -z; balance; resub -K 6 -N 2`. With `logic_opt.recipes` 2 (the default) it then runs `&fraig -x -C <logic_opt.conflicts>; &dc2` (SAT sweeping, with at most `logic_opt.conflicts` conflicts at a node, then heavy rewriting of the AIG), after keeping the result of the current script. With `logic_opt.recipes` 1 only the current script runs. An answer whose estimated area is not smaller by at least `logic_opt.accept_gain`, as a share of the area before, is dropped and the job keeps its logic (`SYN0202`). The answer of a job is not compared with it here; `synth.check` and the external checker decide equivalence.\n\n\
            The estimate prices each AND at the smallest usable 2-input AND cell in any phase and each XOR at the smallest usable XOR or XNOR cell; an XOR is found in the answer by its shape of three ANDs. A job that the engine cannot run is an error (`SYN0223`), and then the design is as it was. Jobs run in parallel and are spliced in job order, so the result is the same at any thread count.\n\n\
            With `logic_opt.engine` `worker` the script runs in the pinned `abc` worker (`SC_WORKERS`), the ABC oracle of the parity tests; it is for development.",
        )
        .with_examples(const { &[
            Example::flow(
                "Lower a register behind a select and optimise it",
                r#"[[step]]
path = "load"
command = "lib.load"
params = { corner = "tt", sclib = ["out/help/hd.sclib"] }

[[step]]
path = "rtl"
command = "read"
params = { sources = ["crates/sc-app/help/data/sel_reg.sv"], compilation_unit = "single" }

[[step]]
path = "elaborate"
command = "elaborate"
params = { top = ["sel_reg"] }

[[step]]
path = "lower"
command = "synth.lower"

[[step]]
path = "opt"
command = "synth.logic_opt"
"#,
            ).with_worker(),
        ]})
        .with_see_also(&["synth.lower", "lib.load"])
        .with_diagnostics(&[
            "SYN0201", "SYN0202", "SYN0203", "SYN0206",
            "SYN0207", "SYN0208", "SYN0209", "SYN0210", "SYN0211", "SYN0212", "SYN0214", "SYN0215", "SYN0223", "SYN0301", "SYN0303", "WRK0001", "WRK0003",
        ])
        .with_undoable(true)
        .with_cancellable(true)
        .with_phases(&["optimise"])
        .with_progress(&[("optimise", "jobs")])
        .with_summary(&["synth.logic_opt.aig_ands_after", "synth.logic_opt.area_after_um2"])
        .with_facts(
            contract("synth.logic_opt").requires,
            contract("synth.logic_opt").provides,
            contract("synth.logic_opt").invalidates,
        )
    }

    #[allow(clippy::too_many_lines, reason = "read the knobs, run, verify, record")]
    fn run(&self, ctx: &mut Ctx, _: LogicOptParams) -> Result<LogicOptimisation, Diagnostic> {
        let knobs = LogicOptKnobs::from_values(&ctx.env.knobs)?;
        let dont_use = match DontUse::from_knobs(&ctx.env.knobs) {
            Ok(d) => d,
            Err(diags) => return Err(fail(ctx, diags, "reading synth.dont_use")),
        };
        ctx.env.job.check()?;
        let snap = ctx.db.snapshot();
        let design = &snap.design;
        let Some(bit) = design.ext::<BitIr>(&BIT) else {
            return Err(Diagnostic::new(
                SYN0206,
                "the design holds no Bit IR: run `synth.lower` first",
            ));
        };
        let Some(libs) = design.libs.as_deref() else {
            return Err(Diagnostic::new(
                SYN0207,
                "the design holds no library set: run `lib.load` first",
            ));
        };
        let lib = match MatchLib::new(libs, &dont_use) {
            Ok(l) => l,
            Err(diags) => return Err(fail(ctx, diags, "reading the usable library")),
        };
        let opts = LogicOptOpts {
            recipes: u32::try_from(knobs.recipes).unwrap_or(0),
            accept_gain: knobs.accept_gain,
            region_cuts: knobs.region_cuts,
            keep_mux: knobs.keep_mux,
            conflicts: u64::try_from(knobs.conflicts).unwrap_or(1),
            seed: ctx.env.rng(TaskKey(0)).next_u64(),
            reuse: knobs.reuse,
            engine: Engine::from_name(&knobs.engine).unwrap_or(Engine::Native),
        };
        // A module that received a copy of `synth.lower` (it has a scope tree: the top with
        // every instance copied into it, or a parent content with the instances of the
        // boundaries still in it) is one big job, so the window planner cuts it whatever
        // `logic_opt.windows` says: a job that is refused would keep its logic with nothing to
        // cut it into pieces. Its instances are outputs and inputs of its jobs.
        let any_copied = bit
            .modules()
            .into_iter()
            .any(|m| bit.scope_tree(m).is_some());
        let windows = (knobs.windows || any_copied).then(|| WindowSettings {
            cost: f64::from(i32::try_from(knobs.window_cost).unwrap_or(i32::MAX)),
            rounds: u32::try_from(knobs.rounds).unwrap_or(1),
            round_gain: knobs.round_gain,
            round: 0,
            seed: opts.seed,
            whole_first: true,
            copied_only: !knobs.windows,
        });
        let optimise = ctx.env.live.phase("optimise");
        let mut work = bit.clone();
        let result = {
            let worker = match opts.engine {
                Engine::Native => None,
                Engine::Worker => Some(WorkerEnv::of(&ctx.env)?),
            };
            let renv = RunEnv {
                job: &ctx.env.job,
                worker,
            };
            logic_opt_live(
                &mut work,
                renv,
                &lib,
                &opts,
                windows.as_ref(),
                &|d, n| ctx.env.live.progress(d, n),
                &ctx.env.live,
            )
        };
        let report = match result {
            Ok(r) => r,
            Err(diags) => return Err(fail(ctx, diags, "optimising the logic")),
        };
        drop(optimise);
        let refusals = report.refusals();
        let out = LogicOptimisation {
            answers_refused: refusals.refused,
            fell_back: refusals.fell_back,
            first_won: refusals.first_won,
            ands_kept: u32::try_from(refusals.ands_kept).unwrap_or(u32::MAX),
            ands_lost: u32::try_from(refusals.ands_lost).unwrap_or(u32::MAX),
            jobs: n32(report.jobs.len()),
            accepted: n32(report.count(sc_synth::JobStatus::Accepted)),
            below_gain: n32(report.count(sc_synth::JobStatus::BelowGain)),
            refused: n32(report.count(sc_synth::JobStatus::Refused)),
            aig_ands_before: report.before.aig_ands,
            aig_ands_after: report.after.aig_ands,
            and_before: report.before.ands,
            xor_before: report.before.xors,
            and_after: report.after.ands,
            xor_after: report.after.xors,
            area_before_um2: report.area_before,
            area_after_um2: report.area_after,
        };
        record(ctx, &out);
        if windows.is_some() {
            let p = report.plan;
            for (name, v) in [
                ("rounds", report.rounds),
                ("window_rounds", report.window_rounds),
                ("whole_refused", report.whole_refused),
                ("regions", p.regions),
                ("windows", p.windows),
                ("cut_nets", p.cut_nets),
                ("merged_windows", p.merged),
                ("split_windows", p.split),
                ("contracted_seams", p.contracted),
                ("seams_left", p.seams_left),
                ("bisections", p.bisections),
            ] {
                ctx.env
                    .events
                    .metric(None, &format!("synth.logic_opt.{name}"), f64::from(v));
            }
        }
        let r = report.reuse;
        for (name, v) in [
            ("cache_windows", r.windows),
            ("cache_keys", r.keys),
            ("cache_hits", r.hits),
            ("worker_runs", r.runs),
            ("cache_collisions", r.collisions),
        ] {
            ctx.env
                .events
                .metric(None, &format!("synth.logic_opt.{name}"), f64::from(v));
        }
        for d in report.diags {
            ctx.env.emit(d);
        }
        let mut t = ctx.db.begin();
        for n in super::marks::prune_notes(&mut work) {
            ctx.env.emit(n);
        }
        let work = Arc::new(work);
        if let Err(e) = t.set_extension(work.clone() as Arc<dyn sc_db::Extension>) {
            drop(t);
            return Err(Diagnostic::from(e));
        }
        // A region that lost a boundary signal ends here, with its note.
        match super::marks::dissolve_lost(&mut t, &work) {
            Ok(notes) => {
                for n in notes {
                    ctx.env.emit(n);
                }
            }
            Err(e) => {
                drop(t);
                return Err(e);
            }
        }
        let _ = t.commit("synth.logic_opt");
        Ok(out)
    }
}
