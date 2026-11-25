//! The technology-independent logic optimisation: jobs of a Bit IR module, run by the `abc`
//! worker, checked and spliced back.
//!
//! - [`jobs()`]: the jobs of a module, cut at cut points and at region borders.
//! - [`AbcExchange`]: the worker exchange, with the current script and the SAT sweeping script
//!   ([`RECIPE_A`], [`sat_sweep`]).
//! - [`estimate`]: the area estimate that accepts or rejects an answer.
//! - [`logic_opt`]: runs the jobs in parallel, checks each answer against its job and splices
//!   the accepted ones in job order.
//!
//! The answer of the worker is hostile input. It is read by the AIGER reader, its shape is
//! checked, and `sc_check::check_comb` compares it with the exported job, paired by input and
//! output position (`id_key` on the ports of the two scratch modules). The shape is checked
//! first and the answer is priced next: an answer whose gain is below the threshold keeps the
//! job's logic (`SYN0202`) and is not compared. An answer
//! that is wrong in shape (`SYN0203`) or differs (`SYN0204`) is refused and the run goes on; an
//! answer that the check leaves open is never refused for that (`logic_opt.check`, `SYN0216`);
//! the job keeps its logic, except that with
//! two recipes the worker also writes the result of the current script alone, and a job whose
//! answer of the whole script is refused takes that result when it passes the same price and
//! self-check ([`Done::refused`], [`OptReport::refusals`]). A worker that
//! fails to run is an error (`SYN0201`) and nothing is changed. The splices go to a copy of
//! the Bit IR, which replaces the original only when every splice succeeded.

pub mod abc;
pub mod answer;
pub mod cache;
pub mod estimate;
pub mod jobs;
pub mod keep;
pub mod window;

use std::collections::VecDeque;

use sc_api::diag::Diagnostic;
use std::collections::{HashMap, HashSet};
use std::sync::Arc;

use sc_api::live::Live;
use sc_bit::aiger::{
    Aig, Format, JobSpec, Prepared, SpliceStats, export_job, prepare_splice, splice_prepared,
    tracked_nodes, write,
};
use sc_bit::{BModuleId, BitIr, Lit, ModuleScopes, NodeId, NodeKind, UseIndex};
use sc_kernel::{Rng, TaskKey, threads, try_map};
use sc_worker::{Budgets, Outcome, WorkerEnv, run};

pub use abc::{AbcExchange, AbcInput, Answers, FIRST_FILE, First, RECIPE_A, sat_sweep, script_of};
use answer::Compared;
pub use cache::{
    Checked, Claim, Context, Done, FirstNote, Key, Refusal, RefusedAnswer, ResultCache, Verdict,
};
pub use estimate::{Census, Prices, census};
pub use jobs::{Cutter, JOB_TARGET, Part, job_parts, job_parts_frozen, job_parts_with, jobs};
pub use keep::frozen_cones;
pub use window::{PlanStats, WindowSettings};

use crate::codes::{
    SYN0201, SYN0202, SYN0203, SYN0204, SYN0208, SYN0209, SYN0210, SYN0211, SYN0212, SYN0214,
    SYN0215, SYN0216,
};
use crate::matchlib::MatchLib;

/// How the answer of the worker is checked against its job (`logic_opt.check`).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum AnswerCheck {
    /// The sweep and the proof within `conflicts`. A difference refuses the answer; an output
    /// left open accepts it with the warning `SYN0216`.
    Prove,
    /// Random patterns on every output, no solver. A difference that replays refuses the answer.
    Simulate,
    /// No check beyond the shape and the price.
    Off,
}

impl AnswerCheck {
    /// The check of a value of `logic_opt.check`; `None` for another name.
    #[must_use]
    pub fn from_name(name: &str) -> Option<AnswerCheck> {
        match name {
            "prove" => Some(AnswerCheck::Prove),
            "simulate" => Some(AnswerCheck::Simulate),
            "off" => Some(AnswerCheck::Off),
            _ => None,
        }
    }

    /// A number for each check, part of the key of a window.
    #[must_use]
    pub fn code(self) -> u8 {
        match self {
            AnswerCheck::Prove => 0,
            AnswerCheck::Simulate => 1,
            AnswerCheck::Off => 2,
        }
    }
}

/// The settings of one run of [`logic_opt`].
#[derive(Clone, Copy, Debug, PartialEq)]
#[allow(
    clippy::struct_excessive_bools,
    reason = "one flag for each knob of the pass"
)]
pub struct LogicOptOpts {
    /// The recipes run per job: 0 runs nothing, 1 runs the current script, 2 runs it and then the SAT sweeping script
    /// in the same worker run.
    pub recipes: u32,
    /// The smallest share of the area before that accepts an answer.
    pub accept_gain: f64,
    /// Cut the module at region borders: one job per region and one for the rest.
    pub region_cuts: bool,
    /// Keep the four-way multiplexers that the library has a cell for out of the jobs.
    pub keep_mux: bool,
    /// How the answer is checked.
    pub check: AnswerCheck,
    /// Words of 64 random patterns that the self-check simulates before it asks the solver.
    pub sim_words: u32,
    /// The conflict budget of each SAT call of the self-check.
    pub conflicts: u64,
    /// The run seed; the patterns of each job derive from it.
    pub seed: u64,
    /// Reuse the result of a window whose canonical form and context equal those of a window
    /// already run in this call (`logic_opt.reuse`). Off runs every window; the netlist is the
    /// same.
    pub reuse: bool,
}

/// What became of a job.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum JobStatus {
    /// The answer was equal to the job and spliced in.
    Accepted,
    /// The gain of the answer is below the threshold, so the job keeps its logic (the answer is not
    /// checked).
    BelowGain,
    /// The answer was refused: wrong shape, or, when it reaches the gain, a difference.
    Refused,
}

/// The report of one job.
#[derive(Clone, Debug, PartialEq)]
pub struct JobReport {
    /// The name: `<module>/rest` or `<module>/dp<N>` for the region with that tag, with `.g<K>`
    /// added for part `K` of a group that was cut into several parts.
    pub name: String,
    /// The module.
    pub module: BModuleId,
    /// What became of the job.
    pub status: JobStatus,
    /// The gates of the job as exported.
    pub before: Census,
    /// The gates of the answer when it was equal to the job, else those of the job.
    pub after: Census,
    /// The estimated area of the job, in square microns.
    pub area_before: f64,
    /// The estimated area after: of the answer when it was accepted, else of the job.
    pub area_after: f64,
    /// The answer of the whole script was refused. The job then holds the proved result of the
    /// current script alone when `status` is `Accepted` (it fell back), else its own logic.
    pub refused: Option<RefusedAnswer>,
    /// The result of the current script alone was taken on price (see [`Done::first_won`]).
    pub first_won: bool,
    /// What the check showed about the answer that was taken, when one was.
    pub checked: Option<Checked>,
}

/// How the accepted jobs of a report were checked.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct CheckStats {
    /// Jobs whose answer is proved equal.
    pub proved: u32,
    /// Jobs whose answer the proof left open (`logic_opt.check` `prove`).
    pub unproved: u32,
    /// Jobs whose answer was checked by simulation only.
    pub simulated: u32,
    /// Jobs whose answer was not checked.
    pub unchecked: u32,
}

/// What the refusals of the answers of the whole script cost, over the jobs of a report.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct RefusalStats {
    /// The jobs whose answer of the whole script was refused (`SYN0203`, `SYN0204`).
    pub refused: u32,
    /// Of those, the jobs that took the proved result of the current script alone.
    pub fell_back: u32,
    /// The AND gates that the refused jobs end with: the result of the fallback, or the job's own.
    pub ands_kept: u64,
    /// The jobs that took the result of the current script alone on price, because the answer of
    /// the whole script was priced higher or was below the gain.
    pub first_won: u32,
    /// The AND gates that the refused answers had fewer than `ands_kept`, summed over the jobs
    /// whose answer was valid AIGER: what a proof would have saved.
    pub ands_lost: u64,
}

/// The report of a run.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct OptReport {
    /// One report for each job, in job order.
    pub jobs: Vec<JobReport>,
    /// The notes and warnings of the jobs, in job order.
    pub diags: Vec<Diagnostic>,
    /// The gates of all jobs before.
    pub before: Census,
    /// The gates of all jobs after: the answer of an accepted job, the job otherwise.
    pub after: Census,
    /// The estimated area before, in square microns.
    pub area_before: f64,
    /// The estimated area after.
    pub area_after: f64,
    /// The sum of the splices.
    pub splice: SpliceStats,
    /// The splices that took the whole-design path because an earlier splice changed what
    /// they read (0 when the prepared state is used for every job).
    pub fallbacks: usize,
    /// The passes over the design that ran: 1 without windows, and with windows the whole pass
    /// (when it ran) and the rounds of windows.
    pub rounds: u32,
    /// The rounds of windows that ran (0 when every job was accepted whole).
    pub window_rounds: u32,
    /// The jobs that were not accepted whole and went to the windows. Their whole run is not in
    /// `jobs`; the windows that took them over are.
    pub whole_refused: u32,
    /// What the window planner did, over all rounds; zero without windows.
    pub plan: PlanStats,
    /// What the result cache did, over all rounds.
    pub reuse: ReuseStats,
}

/// What the result cache did. The counts do not depend on the thread count.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct ReuseStats {
    /// The windows (jobs) of the call.
    pub windows: u32,
    /// The distinct keys among them over the call, counted also with reuse off.
    pub keys: u32,
    /// The windows whose key had a worker run in an earlier window or round.
    pub hits: u32,
    /// The worker runs.
    pub runs: u32,
    /// The windows whose key was taken by another form or context (a hash collision); they ran
    /// on their own.
    pub collisions: u32,
}

impl ReuseStats {
    fn add(&mut self, o: ReuseStats) {
        self.windows += o.windows;
        self.hits += o.hits;
        self.runs += o.runs;
        self.collisions += o.collisions;
        self.keys += o.keys;
    }
}

impl OptReport {
    /// What the refusals cost, from the jobs.
    #[must_use]
    pub fn refusals(&self) -> RefusalStats {
        let mut s = RefusalStats::default();
        for j in &self.jobs {
            s.first_won += u32::from(j.first_won);
            let Some(r) = &j.refused else { continue };
            s.refused += 1;
            s.fell_back += u32::from(j.status == JobStatus::Accepted);
            s.ands_kept += u64::from(j.after.ands);
            if let Some(n) = r.ands {
                s.ands_lost += u64::from(j.after.ands.saturating_sub(n));
            }
        }
        s
    }

    /// How the accepted jobs were checked.
    #[must_use]
    pub fn checks(&self) -> CheckStats {
        let mut s = CheckStats::default();
        for j in &self.jobs {
            match &j.checked {
                Some(Checked::Proved) => s.proved += 1,
                Some(Checked::Unproved(_)) => s.unproved += 1,
                Some(Checked::Simulated) => s.simulated += 1,
                Some(Checked::Unchecked) => s.unchecked += 1,
                None => {}
            }
        }
        s
    }

    /// The number of jobs with `status`.
    #[must_use]
    pub fn count(&self, status: JobStatus) -> usize {
        self.jobs.iter().filter(|j| j.status == status).count()
    }
}

/// The name of a job.
#[must_use]
pub fn job_name(ir: &BitIr, spec: &JobSpec) -> String {
    let m = ir.module_name(spec.module);
    match spec.region {
        Some(r) => format!("{m}/dp{}", r.raw()),
        None => format!("{m}/rest"),
    }
}

/// The name of a part: [`job_name`], `.e<E>` for epoch `E` above 0 (see [`job_parts_frozen`]),
/// and `.g<N>` for part `N` of a group that was cut into several.
#[must_use]
pub fn part_name(ir: &BitIr, part: &Part) -> String {
    let mut base = job_name(ir, &part.spec);
    if part.epoch > 0 {
        base = format!("{base}.e{}", part.epoch);
    }
    match part.part {
        Some(p) => format!("{base}.g{p}"),
        None => base,
    }
}

/// What a job gave, before the splices: the key, the numbering of its canonical form and where
/// the verdict is. The two permutations are four bytes per leaf and output of the window, kept
/// until the splice, which is the order of the AIG of an accepted answer that the job held
/// before.
struct Outcome1 {
    key: Key,
    /// The hashes of the form and of the context: what the key stands for. Windows that share a
    /// key and differ here are a collision, counted in window order.
    ident: ([u8; 16], [u8; 16]),
    in_perm: Vec<u32>,
    out_perm: Vec<u32>,
    answer: Answer,
}

/// Where the verdict of a window is.
enum Answer {
    /// In the cache, under the key, when the results are used.
    Cached,
    /// Held by the window: it ran without the cache (reuse off or a collision).
    Own(Arc<Done>),
}

fn n64(n: usize) -> u64 {
    u64::try_from(n).unwrap_or(u64::MAX)
}

/// Runs every job of `ir` through the `abc` worker and splices the answers that are equal to
/// their job and smaller by `opts.accept_gain`.
///
/// Jobs run in parallel and their results are used in job order, so the result is the same at
/// any thread count. `ir` is changed only when the whole run succeeds.
///
/// # Errors
/// - `SYN0301` when the library has no usable AND or XOR cell to price a job with;
/// - `SYN0201` when the worker cannot run a job: the job with the lowest index among the
///   failures of the first chunk (in run order, see below) that has one;
/// - `KRN0003` or `KRN0002` from the job of `env`, and `WRK0001` or `WRK0003` when the worker
///   is not pinned or does not match its digest;
/// - the errors of `export_job` and `splice_job` (`BIT0406`, `BIT0401`, ...), which a job
///   made by [`jobs()`] does not cause.
pub fn logic_opt(
    ir: &mut BitIr,
    env: &WorkerEnv<'_>,
    lib: &MatchLib,
    opts: &LogicOptOpts,
) -> Result<OptReport, Vec<Diagnostic>> {
    logic_opt_with(ir, env, lib, opts, &|_, _| {})
}

/// [`logic_opt`] that calls `progress(jobs run, jobs)` before the first job and after each
/// chunk of jobs, from the calling thread. The jobs run in chunks of at least 32 (and one
/// hundredth of all), each in parallel, the largest jobs first (by gate count, then job index), so the result is the same as for
/// [`logic_opt`] and does not depend on `progress`.
///
/// # Errors
/// The errors of [`logic_opt`].
pub fn logic_opt_with(
    ir: &mut BitIr,
    env: &WorkerEnv<'_>,
    lib: &MatchLib,
    opts: &LogicOptOpts,
    progress: &dyn Fn(u64, u64),
) -> Result<OptReport, Vec<Diagnostic>> {
    logic_opt_planned(ir, env, lib, opts, None, progress)
}

/// [`logic_opt_with`] with the window planner when `windows` is given: each job is cut into
/// windows of the cost of the settings (see [`window`]) and the run is repeated for up to
/// `windows.rounds` rounds, each planned with the seams of the round before inside windows,
/// until a round gains less than `windows.round_gain` of its area. Without `windows` the jobs
/// are those of [`job_parts`] and the result is the one of [`logic_opt_with`].
///
/// # Errors
/// The errors of [`logic_opt`].
pub fn logic_opt_planned(
    ir: &mut BitIr,
    env: &WorkerEnv<'_>,
    lib: &MatchLib,
    opts: &LogicOptOpts,
    windows: Option<&WindowSettings>,
    progress: &dyn Fn(u64, u64),
) -> Result<OptReport, Vec<Diagnostic>> {
    logic_opt_run(
        ir,
        env,
        lib,
        opts,
        windows,
        progress,
        &ResultCache::new(),
        &Live::none(),
    )
}

/// [`logic_opt_planned`] that opens a unit of `live` named after each job while the job runs
/// (on the worker thread, in the innermost open phase of `live`), so a view can say which jobs
/// are running. The result is the one of [`logic_opt_planned`].
///
/// # Errors
/// The errors of [`logic_opt`].
pub fn logic_opt_live(
    ir: &mut BitIr,
    env: &WorkerEnv<'_>,
    lib: &MatchLib,
    opts: &LogicOptOpts,
    windows: Option<&WindowSettings>,
    progress: &dyn Fn(u64, u64),
    live: &Live,
) -> Result<OptReport, Vec<Diagnostic>> {
    logic_opt_run(
        ir,
        env,
        lib,
        opts,
        windows,
        progress,
        &ResultCache::new(),
        live,
    )
}

/// [`logic_opt_planned`] with the result cache of the call given by the caller (a test passes
/// one with another key function to force collisions). The cache must be new and used for one
/// call only: its entries hold the verdicts under the options of this call.
///
/// # Errors
/// The errors of [`logic_opt`].
#[doc(hidden)]
pub fn logic_opt_cached(
    ir: &mut BitIr,
    env: &WorkerEnv<'_>,
    lib: &MatchLib,
    opts: &LogicOptOpts,
    windows: Option<&WindowSettings>,
    progress: &dyn Fn(u64, u64),
    cache: &ResultCache,
) -> Result<OptReport, Vec<Diagnostic>> {
    logic_opt_run(ir, env, lib, opts, windows, progress, cache, &Live::none())
}

/// [`logic_opt_rounds`] and, when the design has array regions, the note `SYN0920` once, with
/// the regions and gates that stay as lowered.
#[allow(
    clippy::too_many_arguments,
    reason = "the state of one run, as for `run_round`"
)]
fn logic_opt_run(
    ir: &mut BitIr,
    env: &WorkerEnv<'_>,
    lib: &MatchLib,
    opts: &LogicOptOpts,
    windows: Option<&WindowSettings>,
    progress: &dyn Fn(u64, u64),
    cache: &ResultCache,
    live: &Live,
) -> Result<OptReport, Vec<Diagnostic>> {
    let mut report = logic_opt_rounds(ir, env, lib, opts, windows, progress, cache, live)?;
    // With region cuts off the array jobs run, so no gate is held (`SYN0922` says so).
    if opts.recipes > 0 && opts.region_cuts {
        let (regions, gates) = array_regions_held(ir);
        if regions > 0 {
            report.diags.push(Diagnostic::new(
                crate::codes::SYN0920,
                format!(
                    "{regions} array {} ({gates} {}) keep their logic",
                    if regions == 1 { "region" } else { "regions" },
                    if gates == 1 { "gate" } else { "gates" },
                ),
            ));
        }
    }
    Ok(report)
}

/// The array regions of the design and the gates that carry their tag, which no job runs.
fn array_regions_held(ir: &BitIr) -> (usize, usize) {
    let (mut regions, mut gates) = (0, 0);
    for m in ir.modules() {
        let held: std::collections::BTreeSet<u32> = ir
            .arith_regions_of(m)
            .filter(|(_, ports)| ports.iter().any(|p| matches!(p.0, sc_db::Role::RData(_))))
            .map(|(r, _)| r.raw())
            .collect();
        if held.is_empty() {
            continue;
        }
        regions += held.len();
        gates += ir
            .nodes_of(m)
            .into_iter()
            .filter(|n| {
                matches!(ir.node_kind(*n), NodeKind::And | NodeKind::Xor)
                    && ir
                        .node_dp_region(*n)
                        .is_some_and(|r| held.contains(&r.raw()))
            })
            .count();
    }
    (regions, gates)
}

#[allow(
    clippy::too_many_arguments,
    reason = "the state of one run, as for `run_round`"
)]
fn logic_opt_rounds(
    ir: &mut BitIr,
    env: &WorkerEnv<'_>,
    lib: &MatchLib,
    opts: &LogicOptOpts,
    windows: Option<&WindowSettings>,
    progress: &dyn Fn(u64, u64),
    cache: &ResultCache,
    live: &Live,
) -> Result<OptReport, Vec<Diagnostic>> {
    let prices = Prices::of(lib).map_err(|d| vec![d])?;
    if opts.recipes == 0 {
        return Ok(OptReport::default());
    }
    let exchange = recipe_exchange(opts).map_err(|d| vec![d])?;
    let top = tracing::info_span!(
        "logic_opt",
        job_count = tracing::field::Empty,
        and_before = tracing::field::Empty,
        and_after = tracing::field::Empty,
    );
    let _top = top.enter();
    let Some(base) = windows else {
        let round = run_round(
            ir, env, prices, opts, &exchange, None, progress, &top, cache, lib, live,
        )?;
        let mut report = round.report;
        report.rounds = 1;
        top.record("and_before", report.before.ands);
        top.record("and_after", report.after.ands);
        return Ok(report);
    };
    let mut total = OptReport::default();
    let mut seams: Vec<u32> = Vec::new();
    if base.whole_first {
        let (rep, refused) = whole_pass(
            ir, env, prices, opts, &exchange, progress, &top, cache, lib, live,
        )?;
        if refused == 0 {
            top.record("and_before", rep.before.ands);
            top.record("and_after", rep.after.ands);
            return Ok(rep);
        }
        total = rep;
    }
    let mut window_rounds = 0u32;
    for r in 0..base.rounds.max(1) {
        let set = WindowSettings { round: r, ..*base };
        let _round = tracing::info_span!("round", index = r).entered();
        let round = run_round(
            ir,
            env,
            prices,
            opts,
            &exchange,
            Some((&set, &seams)),
            progress,
            &top,
            cache,
            lib,
            live,
        )?;
        let rep = round.report;
        let gain = if rep.area_before > 0.0 {
            (rep.area_before - rep.area_after) / rep.area_before
        } else {
            0.0
        };
        seams = round.seams;
        if total.rounds == 0 {
            total.before = rep.before;
            total.area_before = rep.area_before;
        }
        total.after = rep.after;
        total.area_after = rep.area_after;
        total.jobs.extend(rep.jobs);
        total.diags.extend(rep.diags);
        total.splice.added += rep.splice.added;
        total.splice.removed += rep.splice.removed;
        total.splice.redirected += rep.splice.redirected;
        total.plan.add(rep.plan);
        total.reuse.add(rep.reuse);
        total.fallbacks += rep.fallbacks;
        total.rounds += 1;
        window_rounds += 1;
        total.window_rounds = window_rounds;
        if gain < base.round_gain {
            break;
        }
        if r + 1 >= base.rounds.max(1) {
            total.diags.push(Diagnostic::new(
                SYN0214,
                format!(
                    "the logic optimisation stopped at the cap of {} rounds of windows (`logic_opt.rounds`) and the last round still gained {:.2} % of the area (the stop is below {:.2} %)",
                    window_rounds,
                    gain * 100.0,
                    base.round_gain * 100.0
                ),
            ));
        }
    }
    top.record("and_before", total.before.ands);
    top.record("and_after", total.after.ands);
    Ok(total)
}

/// The first pass of the windows: every job whole, one run of the worker and one check of its
/// answer (serial for a flat body, which is one job; the jobs of a hierarchy run in parallel).
///
/// A job that the pass does not take whole goes to the windows: neither the answer of the whole
/// script nor that of the current script was accepted (a current script's answer without a gain
/// leaves the job refused as well), or the worker failed on the job (`SYN0201`, a hang-guard kill
/// included).
/// Returns the report and the number of such jobs, with the note `SYN0215` when it is above 0.
/// The jobs that are refused whole are not in the report (the windows that take them over are);
/// when the worker failed, the pass changed nothing and the report is empty.
#[allow(
    clippy::too_many_arguments,
    reason = "the state of one run, as for `run_round`"
)]
fn whole_pass(
    ir: &mut BitIr,
    env: &WorkerEnv<'_>,
    prices: Prices,
    opts: &LogicOptOpts,
    exchange: &AbcExchange,
    progress: &dyn Fn(u64, u64),
    top: &tracing::Span,
    cache: &ResultCache,
    lib: &MatchLib,
    live: &Live,
) -> Result<(OptReport, usize), Vec<Diagnostic>> {
    let round = match run_round(
        ir, env, prices, opts, exchange, None, progress, top, cache, lib, live,
    ) {
        Ok(r) => r,
        Err(d) if d.iter().any(|x| x.code().as_str() == "SYN0201") => {
            // `run_round` edits a clone: the design is as it was.
            let mut rep = OptReport {
                whole_refused: 1,
                ..OptReport::default()
            };
            rep.diags.push(Diagnostic::new(
                SYN0215,
                "the worker failed on a whole job; the windows take the design over",
            ));
            return Ok((rep, 1));
        }
        Err(d) => return Err(d),
    };
    let mut rep = round.report;
    rep.rounds = 1;
    let not_whole = |j: &JobReport| j.status == JobStatus::Refused;
    let refused = rep.jobs.iter().filter(|j| not_whole(j)).count();
    if refused > 0 {
        let of = rep.jobs.len();
        rep.jobs.retain(|j| !not_whole(j));
        rep.whole_refused = u32::try_from(refused).unwrap_or(u32::MAX);
        rep.diags.push(Diagnostic::new(
            SYN0215,
            format!(
                "{refused} of {of} jobs were not accepted whole (the answer of the whole script was refused and the current script gave no accepted answer, or there is no current script alone); the windows take the design over"
            ),
        ));
    }
    Ok((rep, refused))
}

/// What one round gave: its report and the seams (node IDs, ascending) that the next round
/// plans inside windows.
struct Round {
    report: OptReport,
    seams: Vec<u32>,
}

/// The parts the scan for the readers of the spliced nodes is cut into. The result does not
/// depend on it; it is a multiple of any usual thread count.
const SCAN_PARTS: u32 = 64;

/// The jobs prepared ahead of the serial splice, per thread. Peak memory of the prepared state
/// is `threads * PREPARE_AHEAD` jobs, each a cone, its operands and its origins. Small, so the
/// memory stays near that of the biggest jobs; large enough that the pool has several tasks
/// per thread. The result does not depend on it.
const PREPARE_AHEAD: usize = 4;

thread_local! {
    static WINDOW_OVERRIDE: std::cell::Cell<Option<usize>> = const { std::cell::Cell::new(None) };
}

/// The number of jobs prepared in one batch.
fn splice_window() -> usize {
    WINDOW_OVERRIDE
        .with(std::cell::Cell::get)
        .unwrap_or_else(|| threads() * PREPARE_AHEAD)
        .max(1)
}

/// Runs `f` with batches of `window` jobs in the splice of the rounds that `f` runs on this
/// thread. For tests that the batch size does not change the result.
#[doc(hidden)]
pub fn with_splice_window<R>(window: usize, f: impl FnOnce() -> R) -> R {
    let old = WINDOW_OVERRIDE.with(|c| c.replace(Some(window)));
    let r = f();
    WINDOW_OVERRIDE.with(|c| c.set(old));
    r
}

/// One round: cuts the jobs, runs them, splices the accepted answers in job order.
#[allow(
    clippy::too_many_lines,
    clippy::too_many_arguments,
    reason = "cut, run, splice: one pass"
)]
fn run_round(
    ir: &mut BitIr,
    env: &WorkerEnv<'_>,
    prices: Prices,
    opts: &LogicOptOpts,
    exchange: &AbcExchange,
    windows: Option<(&WindowSettings, &[u32])>,
    progress: &dyn Fn(u64, u64),
    top: &tracing::Span,
    cache: &ResultCache,
    lib: &MatchLib,
    live: &Live,
) -> Result<Round, Vec<Diagnostic>> {
    let runs_before = cache.runs();
    // The name, the job, the gates it holds and its seams, in splice order.
    let mut list: Vec<(String, JobSpec, usize, Vec<NodeId>)> = Vec::new();
    let mut plan = PlanStats::default();
    let mut role_diags: Vec<Diagnostic> = Vec::new();
    {
        let _s = tracing::info_span!("cut_jobs").entered();
        let cutter = windows.map_or(Cutter::Packed(JOB_TARGET), |(set, seams)| {
            Cutter::Windows(set, seams)
        });
        for m in ir.modules() {
            // A round of windows plans the modules that received a copy; the others were run
            // whole by the pass before.
            if windows.is_some_and(|(set, _)| set.copied_only) && ir.scope_tree(m).is_none() {
                continue;
            }
            let frozen = if opts.keep_mux {
                keep::frozen_cones(ir, m, lib).map_err(|d| vec![d])?
            } else {
                std::collections::BTreeSet::new()
            };
            // Without region cuts a job builds its gates with no region tag: the roles stay
            // boundaries of the jobs, and the gates of the marked regions lose their tag.
            let is_array =
                |p: &[(sc_db::Role, Lit)]| p.iter().any(|x| matches!(x.0, sc_db::Role::RData(_)));
            let arrays = ir.arith_regions_of(m).filter(|(_, p)| is_array(p)).count();
            let others = ir.arith_regions_of(m).filter(|(_, p)| !is_array(p)).count();
            if !opts.region_cuts && others > 0 {
                role_diags.push(Diagnostic::new(
                    crate::codes::SYN0919,
                    format!(
                        "module {} has arithmetic regions and logic_opt.region_cuts is off: the gates that the jobs rebuild lose their region tag",
                        ir.module_name(m)
                    ),
                ));
            }
            if !opts.region_cuts && arrays > 0 {
                role_diags.push(Diagnostic::new(
                    crate::codes::SYN0922,
                    format!(
                        "module {} has array regions and logic_opt.region_cuts is off: the jobs rebuild their gates with no region tag and regroup the rows",
                        ir.module_name(m)
                    ),
                ));
            }
            let (parts, stats) =
                job_parts_frozen(ir, m, opts.region_cuts, cutter, &frozen).map_err(|d| vec![d])?;
            plan.add(stats);
            // A region whose gates are no job of its own can lose its tag. Only with the two
            // knobs that can cause it (off by default), so the default path scans nothing.
            if others > 0 && (opts.keep_mux || !opts.region_cuts) {
                let mut tag_lost = false;
                let mut with_gates = std::collections::BTreeSet::new();
                for n in ir.nodes_of(m) {
                    if matches!(ir.node_kind(n), NodeKind::And | NodeKind::Xor)
                        && let Some(r) = ir.node_dp_region(n)
                    {
                        with_gates.insert(r);
                    }
                }
                for (r, ports) in ir.arith_regions_of(m) {
                    if !is_array(ports)
                        && with_gates.contains(&r)
                        && !parts.iter().any(|p| p.spec.region == Some(r))
                    {
                        tag_lost = true;
                    }
                }
                if tag_lost {
                    let knob = if opts.region_cuts {
                        "logic_opt.keep_mux"
                    } else {
                        "logic_opt.region_cuts"
                    };
                    role_diags.push(Diagnostic::new(
                        crate::codes::SYN0924,
                        format!(
                            "module {} has arithmetic regions and {knob} is set so that the tag of an adder can be lost: the adder may be rewritten by logic optimisation",
                            ir.module_name(m)
                        ),
                    ));
                }
            }
            // The roles of the module by node, once: the check of a part probes its inner gates.
            let roles = jobs::RoleIndex::new(ir, m);
            for p in parts {
                // The read of a memory keeps its gates: every bit has the same row grouping and
                // the job would regroup them per bit.
                if jobs::is_array(ir, &p.spec) {
                    continue;
                }
                // The job of an adder or a carry chain keeps its logic as lowered: the worker
                // would balance its levels for inputs at time 0 and lose the architecture that
                // the lowering (and later the datapath choice) picked.
                if jobs::is_marked(ir, &p.spec) {
                    continue;
                }
                // The cut makes every role an input or an output of its job; a job whose answer
                // could drop the signal of a role is not run and keeps its logic. It runs in
                // every build and only in a module with marks.
                if let Some(d) = jobs::dropped_role_in(ir, &p, &roles) {
                    role_diags.push(d);
                    continue;
                }
                list.push((part_name(ir, &p), p.spec, p.gates, p.seams));
            }
        }
    }
    top.record("job_count", list.len());
    let shared: &BitIr = ir;
    // The scope trees of the modules (the flat body of `synth.lower` has one): the origin of
    // a result that several scopes share is their common parent.
    let trees = shared.scope_trees();
    let scopes_of = |m: BModuleId| {
        trees
            .get(&m.raw())
            .map_or(ModuleScopes::Flat, |v| ModuleScopes::Rows(v))
    };
    let mut results = {
        let _s = tracing::info_span!("run_jobs", job_count = list.len()).entered();
        let parent = tracing::Span::current();
        let total = n64(list.len());
        let chunk = (list.len() / 100).max(32);
        // The largest jobs start first, so that they do not start last and keep the pool
        // waiting; the order depends on the jobs only. The results go back to job order.
        let mut order: Vec<usize> = (0..list.len()).collect();
        order.sort_by(|&a, &b| list[b].2.cmp(&list[a].2).then(a.cmp(&b)));
        let mut got_all: Vec<(usize, Outcome1)> = Vec::with_capacity(list.len());
        let mut done = 0;
        progress(0, total);
        // The job directory of a job that failed stays: every pass (the whole pass and each
        // round of windows) numbers its jobs from another base, so a later pass never meets it.
        let base = windows.map_or(0usize, |(set, _)| {
            (usize::try_from(set.round).unwrap_or(0) + 1) << 24
        });
        for part in order.chunks(chunk) {
            let got = try_map(part, |_, &i| {
                let (name, spec, _, _) = &list[i];
                // On the worker thread, in the phase of `live`; ends when the job does.
                let _unit = live.unit(name);
                Ok(run_job(
                    shared,
                    env,
                    prices,
                    opts,
                    exchange,
                    cache,
                    base + i,
                    name,
                    spec,
                    &parent,
                ))
            })
            .map_err(|d| vec![d])?;
            // The job with the lowest index of the chunk that failed. A worker that could not
            // run for a key fails every window with that key; the lowest index names it, so
            // the error does not depend on which window ran the worker.
            let mut first_err: Option<(usize, Diagnostic)> = None;
            for (&i, r) in part.iter().zip(got) {
                let o = match r {
                    Ok(o) => o,
                    Err(d) => {
                        if first_err.as_ref().is_none_or(|(j, _)| i < *j) {
                            first_err = Some((i, d));
                        }
                        continue;
                    }
                };
                if let Some(done) = verdict_of(cache, &o)
                    && let Some(d) = failure(&list[i].0, &done)
                    && first_err.as_ref().is_none_or(|(j, _)| i < *j)
                {
                    first_err = Some((i, d));
                }
                got_all.push((i, o));
            }
            if let Some((_, d)) = first_err {
                return Err(vec![d]);
            }
            done += part.len();
            progress(n64(done), total);
        }
        // Every job index is in exactly one chunk, so this puts the results in job order.
        got_all.sort_unstable_by_key(|(i, _)| *i);
        got_all.into_iter().map(|(_, o)| o).collect::<Vec<_>>()
    };
    let mut report = OptReport::default();
    report.diags.extend(role_diags);
    let splice_span = tracing::info_span!(
        "splice_all",
        job_count = list.len(),
        fallbacks = tracing::field::Empty
    )
    .entered();
    // Memory of the splice (the bound the design page states): the index (a node id and its
    // readers per node of the accepted jobs), one `Vec<NodeId>` per job of a window, the
    // prepared state of one window (`window` jobs, `threads * PREPARE_AHEAD`), and the hits of
    // one group of scan parts (`threads * PREPARE_AHEAD` parts). Nothing here is held for all jobs but the
    // index. The answers are held by the cache or by their window,
    // spliced stay held, in the cache or in their window.
    let accepted: Vec<usize> = (0..list.len())
        .filter(|&i| accepted_job(cache, &list[i].1, &results[i]).is_some())
        .collect();
    let window = splice_window();
    // The readers of the nodes the splices read and replace: the tracked nodes in windows,
    // then one scan of the design, in parts that run in parallel, merged in part order.
    let mut idx = {
        let _s = tracing::info_span!("splice_index").entered();
        let mut idx = UseIndex::default();
        for w in accepted.chunks(window) {
            let nodes = try_map(w, |_, &i| {
                Ok(accepted_job(cache, &list[i].1, &results[i])
                    .map_or_else(Vec::new, |(job, _)| tracked_nodes(shared, &job)))
            })
            .map_err(|d| vec![d])?;
            idx.track(nodes.into_iter().flatten());
        }
        let parts: Vec<u32> = (0..SCAN_PARTS).collect();
        for group in parts.chunks(threads() * PREPARE_AHEAD) {
            let hits = try_map(group, |_, &p| Ok(idx.scan_part(shared, p, SCAN_PARTS)))
                .map_err(|d| vec![d])?;
            for h in hits {
                idx.absorb(h);
            }
        }
        idx
    };
    // The part of each splice that only reads the Bit IR as it is now runs in parallel, one
    // task per accepted job (its cost follows the job), a window ahead of the serial edits.
    let mut ready: VecDeque<Option<Prepared>> = VecDeque::new();
    let mut next_acc = 0usize;
    let mut fallbacks = 0usize;
    let mut work = shared.clone();
    // The windows with each (key, form, context), so that a diagnostic is reported once, at the
    // first window of the group in window order, with the number of windows that share it. A
    // window whose form or context differs from the first one with its key is a collision.
    // Both are read from the windows in order, so they do not depend on which window ran.
    let mut sharing: HashMap<(Key, [u8; 16], [u8; 16]), u32> = HashMap::new();
    let mut first_ident: HashMap<Key, ([u8; 16], [u8; 16])> = HashMap::new();
    if opts.reuse {
        for r in &results {
            *sharing.entry((r.key, r.ident.0, r.ident.1)).or_insert(0) += 1;
        }
    }
    let mut reported: HashSet<(Key, [u8; 16], [u8; 16])> = HashSet::new();
    let mut stats = ReuseStats {
        windows: u32::try_from(list.len()).unwrap_or(u32::MAX),
        ..ReuseStats::default()
    };
    // The budget is charged here, in window order, from the verdict whether the window ran or
    // hit the cache, and not in the parallel jobs: the window that runs out of budget is then
    // the same at any thread count and with reuse on or off.
    let mut next_seams: Vec<u32> = Vec::new();
    for (li, (name, spec, _, seams)) in list.iter().enumerate() {
        let r = &results[li];
        let Some(done) = verdict_of(cache, r) else {
            return Err(vec![Diagnostic::new(
                SYN0209,
                format!("job `{name}`: the result of its key is missing"),
            )]);
        };
        let jr = job_report(name, spec, &done);
        env.job
            .charge(1 + n64(jr.before.ands as usize) + n64(jr.after.ands as usize))
            .map_err(|d| vec![d])?;
        report.before = report.before.plus(jr.before);
        report.after = report.after.plus(jr.after);
        report.area_before += jr.area_before;
        report.area_after += jr.area_after;
        let id3 = (r.key, r.ident.0, r.ident.1);
        let (count, first) = if opts.reuse {
            if *first_ident.entry(r.key).or_insert(r.ident) != r.ident {
                stats.collisions += 1;
            }
            (
                sharing.get(&id3).copied().unwrap_or(1),
                reported.insert(id3),
            )
        } else {
            (1, true)
        };
        if cache.note_key(r.key) {
            stats.keys += 1;
        }
        if first {
            report.diags.extend(verdict_diag(name, &done, opts, count));
        }
        let accepted_answer = match &done.verdict {
            Verdict::Accepted { answer, .. } => Some(answer),
            Verdict::Failed(_) | Verdict::Broken(_) => {
                return Err(vec![failure(name, &done).unwrap_or_else(|| {
                    Diagnostic::new(SYN0209, "a failed verdict without a failure")
                })]);
            }
            _ => None,
        };
        if accepted_answer.is_some() && ready.is_empty() {
            let w = &accepted[next_acc..(next_acc + window).min(accepted.len())];
            let _s = tracing::info_span!("splice_prepare", job_count = w.len()).entered();
            let got = try_map(w, |_, &i| {
                Ok(
                    accepted_job(cache, &list[i].1, &results[i]).and_then(|(job, d)| {
                        match &d.verdict {
                            Verdict::Accepted { answer, .. } => {
                                prepare_splice(shared, &job, answer, &scopes_of(job.module))
                            }
                            _ => None,
                        }
                    }),
                )
            })
            .map_err(|d| vec![d])?;
            next_acc += w.len();
            ready.extend(got);
        }
        if let Some(aig) = accepted_answer {
            let _sp = tracing::info_span!(
                "splice",
                job = name.as_str(),
                and_before = jr.before.ands,
                and_after = jr.after.ands
            )
            .entered();
            // The answer is in the numbering of the canonical form: the job in that order.
            let canon_spec = canon_job(spec, r);
            let prep = ready.pop_front().flatten();
            let (s, canon_lits, fell) = splice_prepared(
                &mut work,
                &mut idx,
                &canon_spec,
                aig,
                prep.as_ref(),
                &scopes_of(canon_spec.module),
            )
            .map_err(|d| {
                let msg = format!("job `{name}`: {}", d.message);
                vec![d.with_message(msg)]
            })?;
            fallbacks += usize::from(fell);
            // The new literal of each output of the job, in the order of the job.
            let mut lits = vec![Lit::FALSE; canon_lits.len()];
            for (&k, &l) in r.out_perm.iter().zip(&canon_lits) {
                lits[k as usize] = l;
            }
            report.splice.added += s.added;
            report.splice.removed += s.removed;
            report.splice.redirected += s.redirected;
            // A seam of this window is now the node of the new logic.
            for seam in seams {
                if let Ok(k) = spec
                    .outputs
                    .binary_search_by_key(&seam.raw(), |l| l.node().raw())
                {
                    next_seams.push(lits[k].node().raw());
                }
            }
        } else {
            next_seams.extend(seams.iter().map(|s| s.raw()));
        }
        report.jobs.push(jr);
        results[li].answer = Answer::Cached;
    }
    let runs = cache.runs() - runs_before;
    stats.runs = u32::try_from(runs).unwrap_or(u32::MAX);
    stats.hits = stats.windows.saturating_sub(stats.runs);
    report.reuse = stats;
    if stats.collisions > 0 {
        report.diags.push(Diagnostic::new(
            SYN0208,
            format!(
                "{} of {} windows had the key of a window with another form or context and ran on their own",
                stats.collisions, stats.windows
            ),
        ));
    }
    report.fallbacks = fallbacks;
    splice_span.record("fallbacks", fallbacks);
    drop(splice_span);
    report.plan = plan;
    // The seams that are still gates of the result.
    next_seams.retain(|&s| {
        let n = NodeId::new(s);
        work.is_alive(n) && matches!(work.node_kind(n), NodeKind::And | NodeKind::Xor)
    });
    next_seams.sort_unstable();
    next_seams.dedup();
    *ir = work;
    Ok(Round {
        report,
        seams: next_seams,
    })
}

/// The seed of the self-check patterns of a window: the run seed and the key (the form hash and
/// the context hash), never the window, so every window with the key gets the same patterns and
/// the same verdict, whichever window runs the check and with reuse on or off.
#[must_use]
pub fn selfcheck_seed(run_seed: u64, key: Key) -> u64 {
    Rng::new(run_seed, "synth.logic_opt", TaskKey(key.seed())).next_u64()
}

/// The window in the order of its canonical form, and its verdict, when the verdict is an
/// accepted answer.
fn accepted_job(cache: &ResultCache, spec: &JobSpec, o: &Outcome1) -> Option<(JobSpec, Arc<Done>)> {
    let done = verdict_of(cache, o)?;
    matches!(done.verdict, Verdict::Accepted { .. }).then(|| (canon_job(spec, o), done))
}

/// The job in the order of its canonical form, which is the numbering of its answer.
fn canon_job(spec: &JobSpec, o: &Outcome1) -> JobSpec {
    JobSpec {
        module: spec.module,
        region: spec.region,
        inputs: o.in_perm.iter().map(|&k| spec.inputs[k as usize]).collect(),
        outputs: o
            .out_perm
            .iter()
            .map(|&k| spec.outputs[k as usize])
            .collect(),
    }
}

/// The verdict of a window: its own, or the one of its key in the cache.
fn verdict_of(cache: &ResultCache, o: &Outcome1) -> Option<Arc<Done>> {
    match &o.answer {
        Answer::Own(done) => Some(Arc::clone(done)),
        Answer::Cached => cache.get(&o.key),
    }
}

/// The error of a verdict that ended in one, named by the window that reports it: a worker that
/// could not run (`SYN0201`, or the kernel's own code), or an error of the export, the write or
/// the self-check, as it was.
fn failure(name: &str, d: &Done) -> Option<Diagnostic> {
    match &d.verdict {
        Verdict::Failed(e) => Some(worker_failed(name, e.clone())),
        Verdict::Broken(e) => Some(e.clone()),
        _ => None,
    }
}

/// The report of a window from its verdict.
fn job_report(name: &str, spec: &JobSpec, d: &Done) -> JobReport {
    let (status, after, area_after) = match &d.verdict {
        Verdict::Accepted {
            after, area_after, ..
        } => (JobStatus::Accepted, *after, *area_after),
        Verdict::BelowGain { .. } => (JobStatus::BelowGain, d.before, d.area_before),
        Verdict::Refused(_) | Verdict::Failed(_) | Verdict::Broken(_) => {
            (JobStatus::Refused, d.before, d.area_before)
        }
    };
    JobReport {
        name: name.to_owned(),
        module: spec.module,
        status,
        before: d.before,
        after,
        area_before: d.area_before,
        area_after,
        refused: d.refused.clone(),
        first_won: d.first_won,
        checked: match &d.verdict {
            Verdict::Accepted { checked, .. } => Some(checked.clone()),
            _ => None,
        },
    }
}

/// The diagnostic of a refused answer; `tail` is added to its message.
fn refusal_diag(name: &str, r: &Refusal, tail: &str) -> Diagnostic {
    match r {
        Refusal::BadAiger(first) => Diagnostic::new(
            SYN0203,
            format!(
                "job `{name}` refused: the answer of the worker is not valid AIGER: {first}{tail}"
            ),
        ),
        Refusal::Shape(why) => {
            let mut m = shape_refusal(name, why);
            m.message.push_str(tail);
            m
        }
        Refusal::Differs(why) => Diagnostic::new(
            SYN0204,
            format!(
                "job `{name}` refused: the answer of the worker differs from the job: {why}{tail}"
            ),
        ),
    }
}

/// The diagnostic of a verdict, named by the window that reports it. `windows` is the number of
/// windows that share the key.
fn verdict_diag(name: &str, d: &Done, opts: &LogicOptOpts, windows: u32) -> Vec<Diagnostic> {
    let shared = if windows > 1 {
        format!(" (the same for {windows} windows with this form and context)")
    } else {
        String::new()
    };
    // The refusal of the whole script is reported also when the job fell back, and says so.
    let outcome = match (&d.refused, &d.verdict) {
        (Some(_), Verdict::Accepted { .. }) => {
            "; the job takes the proved result of the current script alone"
        }
        (Some(_), Verdict::BelowGain { .. }) => {
            "; the current script alone gains too little, so the job keeps its logic"
        }
        _ => "",
    };
    let mut out = Vec::new();
    if let Some(a) = &d.refused {
        // The sizes say whether a budget was meant for a job of this size.
        let answer = a
            .ands
            .map_or_else(String::new, |n| format!(" and the answer {n}"));
        let sizes = format!(" (the job has {} AND gates{answer})", d.before.ands);
        out.push(refusal_diag(
            name,
            &a.refusal,
            &format!("{sizes}{shared}{outcome}"),
        ));
    } else {
        match &d.verdict {
            // The refusal of the result of the current script alone, when it is the verdict.
            Verdict::Refused(r) => out.push(first_refusal_diag(name, r, &shared)),
            Verdict::BelowGain { area_after, gain } => out.push(
                Diagnostic::new(
                    SYN0202,
                    format!(
                        "job `{name}` keeps its logic: the estimated area {:.3} to \
                         {:.3} um2 is a gain of {gain:.4}, below the threshold {:.4}{shared}",
                        d.area_before, area_after, opts.accept_gain
                    ),
                )
                .with_payload(serde_json::json!({
                    "job": name,
                    "area_before_um2": d.area_before,
                    "area_after_um2": area_after,
                    "gain": gain,
                    "windows": windows,
                })),
            ),
            Verdict::Accepted { .. } | Verdict::Failed(_) | Verdict::Broken(_) => {}
        }
    }
    if let Verdict::Accepted {
        checked: Checked::Unproved(why),
        ..
    } = &d.verdict
    {
        out.push(Diagnostic::new(
            SYN0216,
            format!(
                "job `{name}`: the self-check did not prove the answer of the worker within a \
                 budget of {} conflicts and no output differs on the patterns, so the answer is \
                 used: {why}{shared}",
                opts.conflicts
            ),
        ));
    }
    match &d.first_note {
        Some(FirstNote::File(why)) => out.push(Diagnostic::new(
            SYN0211,
            format!("job `{name}`: the file `{FIRST_FILE}` {why}{shared}"),
        )),
        Some(FirstNote::Refused(r)) => out.push(first_refusal_diag(name, r, &shared)),
        None => {}
    }
    out
}

/// The warning for a refused result of the current script alone.
fn first_refusal_diag(name: &str, r: &Refusal, shared: &str) -> Diagnostic {
    let why = match r {
        Refusal::BadAiger(w) | Refusal::Shape(w) | Refusal::Differs(w) => w,
    };
    let kind = match r {
        Refusal::BadAiger(_) => "is not valid AIGER",
        Refusal::Shape(_) => "does not fit the job",
        Refusal::Differs(_) => "differs from the job",
    };
    Diagnostic::new(
        SYN0212,
        format!("job `{name}`: the result of the current script alone {kind}: {why}{shared}"),
    )
}

/// Exports, canonicalises and keys one window, and runs it unless its key has run. Needs only the
/// Bit IR as it was before the run.
#[allow(
    clippy::too_many_arguments,
    reason = "one job: its inputs and the cache"
)]
fn run_job(
    ir: &BitIr,
    env: &WorkerEnv<'_>,
    prices: Prices,
    opts: &LogicOptOpts,
    exchange: &AbcExchange,
    cache: &ResultCache,
    index: usize,
    name: &str,
    spec: &JobSpec,
    parent: &tracing::Span,
) -> Result<Outcome1, Diagnostic> {
    let job_span = tracing::info_span!(
        parent: parent,
        "job",
        name,
        index,
        and_before = tracing::field::Empty,
        and_after = tracing::field::Empty,
    );
    let _job = job_span.enter();
    let (exported, _sidecar) = {
        let _s = tracing::info_span!("export").entered();
        export_job(ir, spec)?
    };
    let canon = {
        let _s = tracing::info_span!("canonical").entered();
        cache::canonical(&exported)
    };
    drop(exported);
    let cache::Canon {
        form,
        in_perm,
        out_perm,
    } = canon;
    // Module bodies carry their facts as structure (see `cache`), so the context is empty.
    let parts = Arc::new(cache::Parts {
        form,
        context: Context::empty()
            .with_recipes(opts.recipes)
            .with_check(opts.check),
    });
    let key = cache.key(&parts);
    let ident = (parts.form.hash(), parts.context.hash());
    let claim = if opts.reuse {
        cache.claim(key, &parts)
    } else {
        Claim::Collision
    };
    let outcome = |answer| Outcome1 {
        key,
        ident,
        in_perm: in_perm.clone(),
        out_perm: out_perm.clone(),
        answer,
    };
    if claim == Claim::Hit {
        return Ok(outcome(Answer::Cached));
    }
    // A failure of the run is a verdict too, so that a key that is in flight always ends and
    // the error is the one of the lowest window with the key, whichever window ran.
    let done = Arc::new(execute(
        env,
        prices,
        opts,
        exchange,
        cache,
        index,
        spec.module,
        &parts,
        key,
        &job_span,
    ));
    if claim == Claim::Vacant {
        cache.finish(key, Arc::clone(&done));
        return Ok(outcome(Answer::Cached));
    }
    // Reuse off, or a collision: the window holds its own verdict.
    Ok(outcome(Answer::Own(done)))
}

/// The exchange of `opts.recipes`: `SYN0210` for a count that names no recipe.
fn recipe_exchange(opts: &LogicOptOpts) -> Result<AbcExchange, Diagnostic> {
    AbcExchange::of_recipes(opts.recipes, opts.conflicts).ok_or_else(|| {
        Diagnostic::new(
            SYN0210,
            format!("logic_opt.recipes {} names no recipe", opts.recipes),
        )
    })
}

/// Runs the worker on the canonical form, prices and checks the answer.
#[allow(
    clippy::too_many_arguments,
    clippy::too_many_lines,
    reason = "one window: worker, price, self-check, each in its span"
)]
fn execute(
    env: &WorkerEnv<'_>,
    prices: Prices,
    opts: &LogicOptOpts,
    exchange: &AbcExchange,
    cache: &ResultCache,
    index: usize,
    module: BModuleId,
    parts: &cache::Parts,
    key: Key,
    job_span: &tracing::Span,
) -> Done {
    cache.count_run();
    execute_inner(
        env, prices, opts, exchange, index, module, parts, key, job_span,
    )
    .unwrap_or_else(|d| Done {
        before: Census::default(),
        area_before: 0.0,
        verdict: Verdict::Broken(d),
        refused: None,
        first_won: false,
        first_note: None,
    })
}

#[allow(
    clippy::too_many_arguments,
    clippy::too_many_lines,
    reason = "one window: worker, price, self-check, each in its span"
)]
fn execute_inner(
    env: &WorkerEnv<'_>,
    prices: Prices,
    opts: &LogicOptOpts,
    exchange: &AbcExchange,
    index: usize,
    module: BModuleId,
    parts: &cache::Parts,
    key: Key,
    job_span: &tracing::Span,
) -> Result<Done, Diagnostic> {
    let exported = parts.form.to_aig();
    let before = census(&exported);
    job_span.record("and_before", before.ands);
    let area_before = prices.area(before);
    let done = |verdict| Done {
        before,
        area_before,
        verdict,
        refused: None,
        first_won: false,
        first_note: None,
    };
    let bytes = write(&exported, Format::Binary)?;
    let bytes_in = bytes.len();
    let child = env.job.child(None);
    let wenv = WorkerEnv {
        job: &child,
        ..*env
    };
    let task = format!("m{}-j{index}", module.raw());
    let worker_span = tracing::info_span!(
        "worker",
        bytes_in,
        recipe = exchange.script.as_str(),
        and_before = before.ands,
        and_after = tracing::field::Empty,
    );
    let outcome = {
        let _s = worker_span.enter();
        run(
            &wenv,
            exchange,
            &AbcInput { aig: bytes },
            Budgets { conflicts: 0 },
            &task,
        )
    };
    // A worker that cannot run is a verdict of the key; the first window with the key in
    // window order names it when the results are used.
    let outcome = match outcome {
        Ok(o) => o,
        Err(d) => return Ok(done(Verdict::Failed(d))),
    };
    let answers = match outcome {
        Outcome::Done(a) => a,
        Outcome::Exhausted(_) => {
            return Ok(done(Verdict::Failed(Diagnostic::new(
                SYN0201,
                "the worker reported an exhausted budget, which the recipes do not have",
            ))));
        }
    };
    // Counted only for a subscriber, for every parsed answer.
    if !worker_span.is_disabled()
        && let Ok(a) = &answers.last
    {
        let n = census(a).ands;
        worker_span.record("and_after", n);
        job_span.record("and_after", n);
    }
    let last = prepare(&exported, &answers.last, prices, opts, before);
    let mut first_note = None;
    let first = match answers.first {
        None => None,
        Some(abc::First::Answer(a)) => match prepare(&exported, &a, prices, opts, before) {
            Prepared1::Refused(Refusal::BadAiger(why), _) => {
                first_note = Some(FirstNote::File(format!("is not valid AIGER: {why}")));
                None
            }
            p => Some(p),
        },
        Some(abc::First::Missing) => {
            first_note = Some(FirstNote::File("was not written".to_owned()));
            None
        }
        Some(abc::First::TooLarge(size)) => {
            first_note = Some(FirstNote::File(format!(
                "has {size} bytes, above the limit of {} bytes",
                abc::max_answer_bytes(bytes_in)
            )));
            None
        }
    };
    // Both answers are priced; the cheaper one that reaches the gain is checked first (the
    // answer of the whole script wins a tie) and the other only when it is refused.
    let mut open: Vec<(bool, Aig, Priced)> = Vec::new();
    let mut last_refusal: Option<RefusedAnswer> = None;
    let mut first_refusal: Option<Refusal> = None;
    let mut below: Option<(f64, f64)> = None;
    for (is_first, p) in [(false, Some(last)), (true, first)] {
        match p {
            None => {}
            Some(Prepared1::Refused(r, ands)) => {
                if is_first {
                    first_refusal = Some(r);
                } else {
                    last_refusal = Some(RefusedAnswer { refusal: r, ands });
                }
            }
            Some(Prepared1::Below(q)) => {
                if below.is_none_or(|(area, _)| q.area_after < area) {
                    below = Some((q.area_after, q.gain));
                }
            }
            Some(Prepared1::Open(a, q)) => open.push((is_first, a, q)),
        }
    }
    open.sort_by(|x, y| {
        x.2.area_after
            .total_cmp(&y.2.area_after)
            .then(x.0.cmp(&y.0))
    });
    // Seeded by the run seed and the key (the form hash and the context hash), never by the
    // window, so every window with the key gets the verdict of the first.
    let seed = selfcheck_seed(opts.seed, key);
    let mut taken: Option<(bool, Verdict)> = None;
    for (is_first, a, q) in open {
        let compared = {
            let _s = tracing::info_span!("self_check", ands = q.after.ands).entered();
            answer::compare_answer(&exported, &a, opts, seed, &child)?
        };
        let refusal = match compared {
            Compared::Equal
            | Compared::Undecided(_)
            | Compared::Simulated
            | Compared::Unchecked => {
                taken = Some((
                    is_first,
                    Verdict::Accepted {
                        answer: a,
                        after: q.after,
                        area_after: q.area_after,
                        checked: match compared {
                            Compared::Equal => Checked::Proved,
                            Compared::Undecided(why) => Checked::Unproved(why),
                            Compared::Simulated => Checked::Simulated,
                            _ => Checked::Unchecked,
                        },
                    },
                ));
                break;
            }
            Compared::Shape(why) => Refusal::Shape(why),
            Compared::Differs(why) => Refusal::Differs(why),
        };
        if is_first {
            first_refusal = Some(refusal);
        } else {
            last_refusal = Some(RefusedAnswer {
                refusal,
                ands: Some(q.after.ands),
            });
        }
    }
    let took_first = taken.as_ref().is_some_and(|t| t.0);
    let first_won = took_first && last_refusal.is_none();
    let verdict = match taken {
        Some((_, v)) => v,
        None => match (&last_refusal, &first_refusal, below) {
            (Some(r), _, _) => Verdict::Refused(r.refusal.clone()),
            (None, _, Some((area_after, gain))) => Verdict::BelowGain { area_after, gain },
            (None, Some(r), None) => Verdict::Refused(r.clone()),
            (None, None, None) => Verdict::Failed(Diagnostic::new(
                SYN0209,
                "no answer of the worker was judged",
            )),
        },
    };
    // A refusal of the first answer is a note of its own, except when it is the verdict (then
    // there is no refusal of the whole script).
    let first_is_verdict = last_refusal.is_none() && matches!(verdict, Verdict::Refused(_));
    if first_note.is_none()
        && !first_is_verdict
        && let Some(r) = first_refusal
    {
        first_note = Some(FirstNote::Refused(r));
    }
    Ok(Done {
        before,
        area_before,
        verdict,
        refused: last_refusal,
        first_won,
        first_note,
    })
}

/// An answer after the checks that need no solver: parsed, shaped and priced.
#[allow(
    clippy::large_enum_variant,
    reason = "two values for each job, moved once"
)]
enum Prepared1 {
    /// Not valid AIGER or not the shape of the job, with the gates of the answer when read.
    Refused(Refusal, Option<u32>),
    /// Below the gain: not self-checked.
    Below(Priced),
    /// Reaches the gain: to be self-checked.
    Open(Aig, Priced),
}

/// Reads, shapes and prices one answer of the worker against the exported job.
fn prepare(
    exported: &Aig,
    answer: &abc::Answer,
    prices: Prices,
    opts: &LogicOptOpts,
    before: Census,
) -> Prepared1 {
    let answer = match answer {
        Ok(a) => a,
        Err(diags) => {
            let first = diags
                .first()
                .map_or_else(String::new, |d| d.message.clone());
            return Prepared1::Refused(Refusal::BadAiger(first), None);
        }
    };
    let ands = Some(census(answer).ands);
    // The cheap shape check comes first, then the price: an answer below the gain is discarded
    // whatever it computes, so it is not self-checked. Only an answer that reaches the gain is.
    if let Some(why) = shape(exported, answer) {
        return Prepared1::Refused(Refusal::Shape(why), ands);
    }
    let quote = Priced::of(prices, opts, before, answer);
    if quote.reaches {
        Prepared1::Open(answer.clone(), quote)
    } else {
        Prepared1::Below(quote)
    }
}

fn shape_refusal(name: &str, why: &str) -> Diagnostic {
    Diagnostic::new(
        SYN0203,
        format!("job `{name}` refused: the answer of the worker does not fit the job: {why}"),
    )
}

/// The price of an answer, read from the parsed AIG only.
struct Priced {
    after: Census,
    area_after: f64,
    gain: f64,
    reaches: bool,
}

impl Priced {
    fn of(prices: Prices, opts: &LogicOptOpts, before: Census, answer: &Aig) -> Priced {
        let area_before = prices.area(before);
        let after = census(answer);
        let area_after = prices.area(after);
        let gain = if area_before > 0.0 {
            (area_before - area_after) / area_before
        } else {
            0.0
        };
        Priced {
            after,
            area_after,
            gain,
            reaches: gain >= opts.accept_gain,
        }
    }
}

/// `SYN0201` for a failure of the worker run, with the cause kept in the payload. A pin that
/// is missing or wrong and a cancelled or exhausted job are not a failure of the job and pass
/// through.
fn worker_failed(name: &str, d: Diagnostic) -> Diagnostic {
    let code = d.code().as_str().to_owned();
    if code.starts_with("KRN") || code == "WRK0001" || code == "WRK0003" {
        return d;
    }
    let mut payload = match d.payload.clone() {
        serde_json::Value::Object(m) => m,
        _ => serde_json::Map::new(),
    };
    if code != SYN0201.as_str() {
        payload.insert("cause_code".into(), code.into());
    }
    Diagnostic::new(SYN0201, format!("job `{name}`: {}", d.message))
        .with_payload(serde_json::Value::Object(payload))
}

/// The cheap shape of the answer against the job: no sequential item, the same number of inputs
/// and outputs. `None` when it fits.
fn shape(exported: &Aig, answer: &Aig) -> Option<String> {
    if !answer.latches.is_empty()
        || !answer.bad.is_empty()
        || !answer.constraints.is_empty()
        || !answer.justice.is_empty()
        || !answer.fairness.is_empty()
    {
        return Some("it has a latch, bad state, constraint, justice or fairness item".to_owned());
    }
    if answer.inputs.len() != exported.inputs.len()
        || answer.outputs.len() != exported.outputs.len()
    {
        return Some(format!(
            "the job has {} inputs and {} outputs, the answer has {} and {}",
            exported.inputs.len(),
            exported.outputs.len(),
            answer.inputs.len(),
            answer.outputs.len()
        ));
    }
    None
}
