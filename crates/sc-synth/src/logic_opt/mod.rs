//! The technology-independent logic optimisation: jobs of a Bit IR module, run by the `abc`
//! worker, checked and spliced back.
//!
//! - [`jobs()`]: the jobs of a module, cut at cut points and at region borders.
//! - [`AbcExchange`]: the worker exchange, with recipe A ([`RECIPE_A`]).
//! - [`estimate`]: the area estimate that accepts or rejects an answer.
//! - [`logic_opt`]: runs the jobs in parallel, checks each answer against its job and splices
//!   the accepted ones in job order.
//!
//! The answer of the worker is hostile input. It is read by the AIGER reader, its shape is
//! checked, and `sc_check::check_comb_stop` compares it with the exported job, paired by input and
//! output position (`id_key` on the ports of the two scratch modules). The shape is checked
//! first and the answer is priced next: an answer whose gain is below the threshold keeps the
//! job's logic (`SYN0202`) and is not compared. An answer
//! that is wrong in shape (`SYN0203`), differs (`SYN0204`) or is not decided within the conflict
//! budget (`SYN0205`) is refused; the job keeps its logic and the run goes on. A worker that
//! fails to run is an error (`SYN0201`) and nothing is changed. The splices go to a copy of
//! the Bit IR, which replaces the original only when every splice succeeded.

pub mod abc;
pub mod estimate;
pub mod jobs;
pub mod window;

use sc_api::diag::Diagnostic;
use sc_bit::aiger::{
    Aig, Format, JobSpec, SpliceStats, aig_to_module, export_job, splice_job_lits, write,
};
use sc_bit::{BModuleId, BitIr, FlatScopes, NodeId, NodeKind};
use sc_check::{CheckOpts, MEMBER_TRIES, OutStatus, Stop, check_comb_stop, comb_cut, id_key, pair};
use sc_kernel::{Job, Rng, TaskKey, try_map};
use sc_sat::{BatSolver, Budget};
use sc_worker::{Budgets, Outcome, WorkerEnv, run};

pub use abc::{AbcExchange, AbcInput, RECIPE_A};
pub use estimate::{Census, Prices, census};
pub use jobs::{Cutter, JOB_TARGET, Part, job_parts, job_parts_with, jobs};
pub use window::{PlanStats, WindowSettings};

use crate::codes::{SYN0201, SYN0202, SYN0203, SYN0204, SYN0205};
use crate::matchlib::MatchLib;

/// The settings of one run of [`logic_opt`].
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct LogicOptOpts {
    /// The number of recipes tried per job: 0 runs nothing, 1 runs recipe A.
    pub recipes: u32,
    /// The smallest share of the area before that accepts an answer.
    pub accept_gain: f64,
    /// Cut the module at region borders: one job per region and one for the rest.
    pub region_cuts: bool,
    /// Words of 64 random patterns that the self-check simulates before it asks the solver.
    pub sim_words: u32,
    /// The conflict budget of each SAT call of the self-check.
    pub conflicts: u64,
    /// The run seed; the patterns of each job derive from it.
    pub seed: u64,
}

/// What became of a job.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum JobStatus {
    /// The answer was equal to the job and spliced in.
    Accepted,
    /// The gain of the answer is below the threshold, so the job keeps its logic (the answer is not
    /// checked).
    BelowGain,
    /// The answer was refused: wrong shape, or, when it reaches the gain, a difference or not decided.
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
    /// The rounds that ran (1 without windows).
    pub rounds: u32,
    /// What the window planner did, over all rounds; zero without windows.
    pub plan: PlanStats,
}

impl OptReport {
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

/// The name of a part: [`job_name`], and `.g<N>` for part `N` of a group that was cut into
/// several.
#[must_use]
pub fn part_name(ir: &BitIr, part: &Part) -> String {
    let base = job_name(ir, &part.spec);
    match part.part {
        Some(p) => format!("{base}.g{p}"),
        None => base,
    }
}

/// What a job gave, before the splices.
struct Outcome1 {
    report: JobReport,
    diag: Option<Diagnostic>,
    accepted: Option<Aig>,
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
    let prices = Prices::of(lib).map_err(|d| vec![d])?;
    if opts.recipes == 0 {
        return Ok(OptReport::default());
    }
    let top = tracing::info_span!(
        "logic_opt",
        job_count = tracing::field::Empty,
        and_before = tracing::field::Empty,
        and_after = tracing::field::Empty,
    );
    let _top = top.enter();
    let Some(base) = windows else {
        let round = run_round(ir, env, prices, opts, None, progress, &top)?;
        let mut report = round.report;
        report.rounds = 1;
        top.record("and_before", report.before.ands);
        top.record("and_after", report.after.ands);
        return Ok(report);
    };
    let mut total = OptReport::default();
    let mut seams: Vec<u32> = Vec::new();
    for r in 0..base.rounds.max(1) {
        let set = WindowSettings { round: r, ..*base };
        let _round = tracing::info_span!("round", index = r).entered();
        let round = run_round(ir, env, prices, opts, Some((&set, &seams)), progress, &top)?;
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
        total.rounds += 1;
        if gain < base.round_gain {
            break;
        }
    }
    top.record("and_before", total.before.ands);
    top.record("and_after", total.after.ands);
    Ok(total)
}

/// What one round gave: its report and the seams (node IDs, ascending) that the next round
/// plans inside windows.
struct Round {
    report: OptReport,
    seams: Vec<u32>,
}

/// One round: cuts the jobs, runs them, splices the accepted answers in job order.
#[allow(clippy::too_many_lines, reason = "cut, run, splice: one pass")]
fn run_round(
    ir: &mut BitIr,
    env: &WorkerEnv<'_>,
    prices: Prices,
    opts: &LogicOptOpts,
    windows: Option<(&WindowSettings, &[u32])>,
    progress: &dyn Fn(u64, u64),
    top: &tracing::Span,
) -> Result<Round, Vec<Diagnostic>> {
    // The name, the job, the gates it holds and its seams, in splice order.
    let mut list: Vec<(String, JobSpec, usize, Vec<NodeId>)> = Vec::new();
    let mut plan = PlanStats::default();
    {
        let _s = tracing::info_span!("cut_jobs").entered();
        let cutter = windows.map_or(Cutter::Packed(JOB_TARGET), |(set, seams)| {
            Cutter::Windows(set, seams)
        });
        for m in ir.modules() {
            let (parts, stats) =
                job_parts_with(ir, m, opts.region_cuts, cutter).map_err(|d| vec![d])?;
            plan.add(stats);
            for p in parts {
                list.push((part_name(ir, &p), p.spec, p.gates, p.seams));
            }
        }
    }
    top.record("job_count", list.len());
    let shared: &BitIr = ir;
    let results = {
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
        for part in order.chunks(chunk) {
            let got = try_map(part, |_, &i| {
                let (name, spec, _, _) = &list[i];
                Ok(run_job(shared, env, prices, opts, i, name, spec, &parent))
            })
            .map_err(|d| vec![d])?;
            // The job with the lowest index of the chunk that failed.
            let mut first_err: Option<(usize, Diagnostic)> = None;
            for (&i, r) in part.iter().zip(got) {
                match r {
                    Ok(o) => got_all.push((i, o)),
                    Err(d) if first_err.as_ref().is_none_or(|(j, _)| i < *j) => {
                        first_err = Some((i, d));
                    }
                    Err(_) => {}
                }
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
    let splice_span = tracing::info_span!("splice_all", job_count = list.len()).entered();
    let mut work = shared.clone();
    // The budget is charged here, in job order, and not in the parallel jobs: the job that
    // runs out of budget is then the same at any thread count.
    let mut next_seams: Vec<u32> = Vec::new();
    for ((_, spec, _, seams), r) in list.iter().zip(results) {
        env.job
            .charge(1 + n64(r.report.before.ands as usize) + n64(r.report.after.ands as usize))
            .map_err(|d| vec![d])?;
        report.before = report.before.plus(r.report.before);
        report.after = report.after.plus(r.report.after);
        report.area_before += r.report.area_before;
        report.area_after += r.report.area_after;
        if let Some(d) = r.diag {
            report.diags.push(d);
        }
        if let Some(aig) = &r.accepted {
            let _sp = tracing::info_span!(
                "splice",
                job = r.report.name.as_str(),
                and_before = r.report.before.ands,
                and_after = r.report.after.ands
            )
            .entered();
            let (s, lits) =
                splice_job_lits(&mut work, spec, aig, &FlatScopes).map_err(|d| {
                    let msg = format!("job `{}`: {}", r.report.name, d.message);
                    vec![d.with_message(msg)]
                })?;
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
        report.jobs.push(r.report);
    }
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

/// Exports, runs, prices and checks one job. Needs only the Bit IR as it was before the run.
#[allow(
    clippy::too_many_arguments,
    clippy::too_many_lines,
    reason = "one job: export, worker, price, self-check, each in its span"
)]
fn run_job(
    ir: &BitIr,
    env: &WorkerEnv<'_>,
    prices: Prices,
    opts: &LogicOptOpts,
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
    let before = census(&exported);
    job_span.record("and_before", before.ands);
    let area_before = prices.area(before);
    let report = |status, after, area_after| JobReport {
        name: name.to_owned(),
        module: spec.module,
        status,
        before,
        after,
        area_before,
        area_after,
    };
    let refused = |d: Diagnostic| Outcome1 {
        report: report(JobStatus::Refused, before, area_before),
        diag: Some(d),
        accepted: None,
    };
    let bytes = write(&exported, Format::Binary)?;
    let child = env.job.child(None);
    let wenv = WorkerEnv {
        job: &child,
        ..*env
    };
    let task = format!("m{}-j{index}", spec.module.raw());
    let worker_span = tracing::info_span!(
        "worker",
        bytes_in = bytes.len(),
        recipe = RECIPE_A,
        and_before = before.ands,
        and_after = tracing::field::Empty,
    );
    let outcome = {
        let _s = worker_span.enter();
        run(
            &wenv,
            &AbcExchange::recipe_a(),
            &AbcInput { aig: bytes },
            Budgets { conflicts: 0 },
            &task,
        )
        .map_err(|d| worker_failed(name, d))?
    };
    let answer = match outcome {
        Outcome::Done(Ok(a)) => a,
        Outcome::Done(Err(diags)) => {
            let first = diags
                .first()
                .map_or_else(String::new, |d| d.message.clone());
            return Ok(refused(Diagnostic::new(
                SYN0203,
                format!(
                    "job `{name}` refused: the answer of the worker is not valid AIGER: {first}"
                ),
            )));
        }
        Outcome::Exhausted(_) => {
            return Err(Diagnostic::new(
                SYN0201,
                format!(
                    "job `{name}`: the worker reported an exhausted budget, which recipe A does not have"
                ),
            ));
        }
    };
    // Counted only for a subscriber, for every parsed answer.
    if !worker_span.is_disabled() {
        let n = census(&answer).ands;
        worker_span.record("and_after", n);
        job_span.record("and_after", n);
    }
    // The cheap shape check comes first, then the price: an answer below the gain is discarded
    // whatever it computes, so it is not self-checked. Only an answer that reaches the gain is.
    if let Some(why) = shape(&exported, &answer) {
        return Ok(refused(shape_refusal(name, &why)));
    }
    let quote = Priced::of(prices, opts, before, &answer);
    if !quote.reaches {
        return Ok(Outcome1 {
            report: report(JobStatus::BelowGain, before, area_before),
            diag: Some(quote.note(name, opts)),
            accepted: None,
        });
    }
    let seed = Rng::new(opts.seed, "synth.logic_opt", TaskKey(n64(index))).next_u64();
    let compared = {
        let _s = tracing::info_span!("self_check", ands = quote.after.ands).entered();
        compare(&exported, &answer, opts, seed, &child)?
    };
    match compared {
        Compared::Shape(why) => Ok(refused(shape_refusal(name, &why))),
        Compared::Differs(why) => Ok(refused(Diagnostic::new(
            SYN0204,
            format!("job `{name}` refused: the answer of the worker differs from the job: {why}"),
        ))),
        Compared::Undecided(why) => Ok(refused(Diagnostic::new(
            SYN0205,
            format!(
                "job `{name}` refused: the self-check could not prove the answer of the worker \
                 within a budget of {} conflicts: {why}",
                opts.conflicts
            ),
        ))),
        Compared::Equal => Ok(Outcome1 {
            report: report(JobStatus::Accepted, quote.after, quote.area_after),
            diag: None,
            accepted: Some(answer),
        }),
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
    area_before: f64,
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
            area_before,
            area_after,
            gain,
            reaches: gain >= opts.accept_gain,
        }
    }

    /// `SYN0202`: the job keeps its logic.
    fn note(&self, name: &str, opts: &LogicOptOpts) -> Diagnostic {
        Diagnostic::new(
            SYN0202,
            format!(
                "job `{name}` keeps its logic: the estimated area {:.3} to \
                 {:.3} um2 is a gain of {:.4}, below the threshold {:.4}",
                self.area_before, self.area_after, self.gain, opts.accept_gain
            ),
        )
        .with_payload(serde_json::json!({
            "job": name,
            "area_before_um2": self.area_before,
            "area_after_um2": self.area_after,
            "gain": self.gain,
        }))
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

/// The verdict of the self-check.
enum Compared {
    Equal,
    Shape(String),
    Differs(String),
    Undecided(String),
}

/// The AIG as a combinational circuit without names, so that ports are `i<k>` and `o<k>`.
fn bare(aig: &Aig) -> Aig {
    let mut a = aig.clone();
    a.symbols.clear();
    a.comment = None;
    a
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

/// Compares the answer with the exported job with `check_comb_stop`, input and output `k` of one
/// with input and output `k` of the other.
fn compare(
    exported: &Aig,
    answer: &Aig,
    opts: &LogicOptOpts,
    seed: u64,
    job: &Job,
) -> Result<Compared, Diagnostic> {
    let mut scratch = BitIr::new();
    let (ma, _) = aig_to_module(&bare(exported), &mut scratch, "job")?;
    let mb = match aig_to_module(&bare(answer), &mut scratch, "answer") {
        Ok((m, _)) => m,
        Err(d) => return Ok(Compared::Shape(d.message)),
    };
    let key = id_key(&scratch);
    let pairs = pair(&comb_cut(&scratch, ma), &comb_cut(&scratch, mb), &key, &key)?;
    let check = CheckOpts {
        sim_words: opts.sim_words,
        budget: Budget::conflicts(opts.conflicts),
        // A job with an undecided output is refused and keeps its logic, so the check of an
        // answer does not escalate.
        escalation: 0,
        // The complete sweep: an answer node is asked against the next members of its class and
        // equal nodes of the job are merged first, so the cones above them close. A stop only
        // leaves outputs open, so `check_comb_stop` runs no second check after it.
        members: MEMBER_TRIES,
        local: true,
        seed,
    };
    // A job with an open output is refused, so the check stops at the first one.
    let stop = Stop {
        first_undecided: true,
    };
    let rep = check_comb_stop(
        (&scratch, ma),
        (&scratch, mb),
        &pairs,
        &check,
        stop,
        &mut BatSolver::new(),
        job,
    )?;
    let named = |p: &sc_check::CutPoint| key(p);
    if let Some(d) = rep
        .diagnostics(&named)
        .into_iter()
        .find(|d| d.code().as_str() == "CHK0001")
    {
        return Ok(Compared::Differs(d.message));
    }
    let open: Vec<String> = rep
        .outputs
        .iter()
        .filter(|(_, s)| *s == OutStatus::Undecided)
        .map(|(p, _)| key(p).unwrap_or_default())
        .collect();
    if let Some(first) = open.first() {
        let how = if rep.stopped {
            format!(
                "the check stopped after {} of {} outputs, the first open is `{first}`",
                rep.asked,
                rep.outputs.len()
            )
        } else {
            format!(
                "{} of {} outputs are open, the first is `{first}`",
                open.len(),
                rep.outputs.len()
            )
        };
        return Ok(Compared::Undecided(how));
    }
    Ok(Compared::Equal)
}
