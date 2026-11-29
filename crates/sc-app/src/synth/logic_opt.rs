//! `synth.logic_opt`: technology-independent optimisation of the Bit IR by the `abc` worker.
//!
//! The command cuts each module into jobs, sends each to the pinned `abc` worker, checks every
//! answer against its job and splices the ones that are equal and smaller. It builds the new
//! Bit IR on a copy and opens its transaction only at the end, so a failure of any step leaves
//! the design as it was.

use std::sync::Arc;

use sc_api::command::{Command, CommandKind, CommandMeta, Example, Stability};
use sc_api::diag::{Diagnostic, Severity};
use sc_api::knob::Knobs;
use sc_bit::{BIT, BitIr};
use sc_check::CheckKnobs;
use sc_kernel::{Ctx, TaskKey};
use sc_synth::codes::{SYN0001, SYN0206, SYN0207};
use sc_synth::logic_opt::AnswerCheck;
use sc_synth::{
    DontUse, Engine, LogicOptKnobs, LogicOptOpts, MatchLib, WindowSettings, logic_opt_live,
};
use sc_worker::WorkerEnv;
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

use super::rtl::contract;
use crate::builtin::fail;

pub(super) fn add(reg: &mut dyn sc_api::command::Registry<sc_kernel::Ctx>) {
    reg.add(Box::new(LogicOptCmd));
}

/// The parameters of `synth.logic_opt`: none. The knobs `logic_opt`, `check` and
/// `worker` steer it.
#[derive(Debug, Default, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct LogicOptParams {}

/// The output of `synth.logic_opt`. The gates are counted on the AIGs of the jobs, where an
/// XOR is found again by its shape and counted as one XOR.
#[derive(Debug, Serialize, JsonSchema)]
pub struct LogicOptimisation {
    /// The number of jobs.
    pub jobs: u32,
    /// The jobs whose answer was not shown different from the job and was smaller, and was
    /// spliced in.
    pub accepted: u32,
    /// The jobs whose answer is not smaller by `logic_opt.accept_gain`; they keep their logic and the answer is not checked.
    pub below_gain: u32,
    /// The jobs whose answer was refused: not valid, or, when it reaches the gain, a difference.
    pub refused: u32,
    /// Of the accepted jobs, those whose answer is proved equal (`logic_opt.check` `prove`).
    pub checked_proved: u32,
    /// Of the accepted jobs, those whose answer the proof left open (`logic_opt.check` `prove`);
    /// each has a warning (`SYN0216`).
    pub checked_unproved: u32,
    /// Of the accepted jobs, those whose answer was checked by simulation only
    /// (`logic_opt.check` `simulate`).
    pub checked_simulated: u32,
    /// Of the accepted jobs, those whose answer was not checked (`logic_opt.check` `off`).
    pub checked_unchecked: u32,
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

struct LogicOptCmd;

/// Emits the errors of a verifier report and gives `SYN0001` when there are any.
fn refuse(ctx: &mut Ctx, diags: Vec<Diagnostic>) -> Result<(), Diagnostic> {
    let bad: Vec<Diagnostic> = diags
        .into_iter()
        .filter(|d| d.severity() == Severity::Error)
        .collect();
    if bad.is_empty() {
        return Ok(());
    }
    let n = bad.len();
    for d in bad {
        ctx.env.emit(d);
    }
    Err(Diagnostic::new(
        SYN0001,
        format!("the result of pass synth.logic_opt fails the verifier with {n} errors"),
    ))
}

fn record(ctx: &mut Ctx, out: &LogicOptimisation) {
    for (name, v) in [
        ("jobs", out.jobs),
        ("accepted", out.accepted),
        ("below_gain", out.below_gain),
        ("refused", out.refused),
        ("checked_proved", out.checked_proved),
        ("checked_unproved", out.checked_unproved),
        ("checked_simulated", out.checked_simulated),
        ("checked_unchecked", out.checked_unchecked),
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
            "Optimise the Bit IR with the ABC worker",
            CommandKind::Mutation,
            Stability::Experimental,
            &["logic_opt", "check", "worker", "synth.dont_use", "hier"],
            &[],
        )
        .with_description(
            "Optimises the logic between the cut points of the Bit IR. Each module is cut into jobs: with `logic_opt.region_cuts` on, one job for the nodes of each datapath region and one for the rest, otherwise one job. A job is the AND and XOR nodes between its input and output literals; flops, latches, clock gates, cells and instances are never changed.\n\n\
            With `logic_opt.engine` `native` the same script runs in process on the ports of `sc-logic`, without `&dc2` (note `SYN0224`); the rest of this text is about the worker, and the windows, the check and the fallbacks are the same for both. Each job goes to the pinned `abc` worker as an AIGER file, and the worker runs `strash; balance; rewrite; refactor; balance; rewrite; rewrite -z; balance; refactor -z; rewrite -z; balance; resub -K 6 -N 2`. With `logic_opt.recipes` 2 (the default) it then runs `&get -n; &fraig -x -C <logic_opt.conflicts>; &dc2; &put` in the same run (SAT sweeping, with at most `logic_opt.conflicts` conflicts at a node, then heavy rewriting of the AIG), after writing the result of the current script to a second file. With `logic_opt.recipes` 1 only the current script runs. The answer is read as hostile input. It must be valid AIGER with as many inputs and outputs as the job (`SYN0203`). An answer whose estimated area is not smaller by at least `logic_opt.accept_gain`, as a share of the area before, is dropped and the job keeps its logic (`SYN0202`); it is not checked. Any other answer is checked as `logic_opt.check` says. With `simulate`, the default, every output is compared on `check.sim_words` words of 64 random patterns and no solver is called; with `prove` the check also runs the sweep and the proof within `logic_opt.conflicts` conflicts a call and stops at the first output left open; with `off` the shape is the only check. A difference refuses the answer in every mode but `off` (`SYN0204`, with a counterexample that is replayed). An output that is not proved never refuses an answer: with `prove` the job takes it with the warning `SYN0216`, and the step counts the jobs checked by proof, by simulation, unproved and not checked. Both answers are priced and the cheaper one that reaches the gain is checked first; a refused answer of the whole script is replaced by the result of the current script alone when that is accepted (with `logic_opt.recipes` 1, or when no answer is accepted, the job keeps its logic, `SYN0211` and `SYN0212` report a problem of the intermediate file or a refusal of its answer); the run goes on, the step reports the refused answers, the jobs that fell back and the AND gates kept and lost, and each refusal is a warning. The self-check is a check of our own work; sign-off is the external checker.\n\n\
            An answer that is accepted is spliced in. The estimate prices each AND at the smallest usable 2-input AND cell in any phase and each XOR at the smallest usable XOR or XNOR cell; an XOR is found in the answer by its shape of three ANDs. A job that the worker cannot run is `SYN0201`, and then the design is as it was. Jobs run in parallel and are spliced in job order, so the result is the same at any thread count.\n\n\
            The command needs the pinned `abc` worker (`SC_WORKERS`).",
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
command = "rtl.read"
params = { sources = ["crates/sc-app/help/data/sel_reg.sv"], compilation_unit = "single" }

[[step]]
path = "elaborate"
command = "synth.elaborate"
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
            "SYN0001", "SYN0201", "SYN0202", "SYN0203", "SYN0204", "SYN0206",
            "SYN0207", "SYN0208", "SYN0209", "SYN0210", "SYN0211", "SYN0212", "SYN0214", "SYN0215", "SYN0216", "SYN0223", "SYN0224", "SYN0301", "SYN0303", "WRK0001", "WRK0003",
        ])
        .with_undoable(true)
        .with_cancellable(true)
        .with_phases(&["optimise", "verify"])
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
        let check = CheckKnobs::from_values(&ctx.env.knobs)?;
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
            check: AnswerCheck::from_name(&knobs.check).unwrap_or(AnswerCheck::Simulate),
            sim_words: u32::try_from(check.sim_words).unwrap_or(u32::MAX),
            conflicts: u64::try_from(knobs.conflicts).unwrap_or(1),
            seed: ctx.env.rng(TaskKey(0)).next_u64(),
            reuse: knobs.reuse,
            engine: Engine::from_name(&knobs.engine).unwrap_or(Engine::Worker),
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
            let wenv = WorkerEnv::of(&ctx.env)?;
            logic_opt_live(
                &mut work,
                &wenv,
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
        let _verify = ctx.env.live.phase("verify");
        let verified = sc_bit::verify_with(&work, &design.dp_regions, design.libs.as_deref());
        refuse(ctx, verified.diags)?;
        let refusals = report.refusals();
        let checks = report.checks();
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
            checked_proved: checks.proved,
            checked_unproved: checks.unproved,
            checked_simulated: checks.simulated,
            checked_unchecked: checks.unchecked,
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
