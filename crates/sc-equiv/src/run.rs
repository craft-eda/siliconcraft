//! The run API: inputs, steps and outputs of one equivalence run in frontend mode or netlist
//! mode.
//!
//! [`run_frontend`] reads the recorded slang AST of the gold design and the Word IR text of the
//! implementation, [`run_netlist`] the same gold design and a gate-level Verilog netlist, read by
//! `sc_verilog::read` and mapped with the cells and the combinational dependencies of the Liberty
//! files (which are required). Both sides are mapped onto the model and go to [`crate::cones`]: one
//! claim of one step for each compared bit and each register bit, under a register map, and a check
//! of the reset phase. When every claim that a bit rests on is proved, the certificate goes to the
//! checker (`sc_equiv_cert::cones`), which makes the claims itself and repeats the proofs. When a
//! claim fails, a search looks for a run from reset, which is replayed on the miter ([`build`]) with
//! the x rail in the registers of gold before it counts.
//!
//! Nothing here decides: the search is untrusted, the certificate and the trace check decide.
//! A bit is `Proved` only with an accepted certificate; a status of the run is `Equivalent`
//! only if every bit is proved and defined in some run (`Verdict::new`).
//!
//! # Cost
//!
//! Besides the mapping and the cones, each of which states its own cost: one pass over the graph to
//! write each file, and for a difference one more mapping, the miter and the replay of each trace.
//! Where a search stops depends on the input and never on the host. The wall time of the run
//! (`Budget::time`) is the hang guard of the whole run and the limit of the solver of the checker.
//!
//! # Determinism
//!
//! `verdict.json` holds no time, no memory and no path. Everything that varies with the host
//! (peak memory, the load average) goes to `stats.json`.

use std::cell::RefCell;
use std::collections::BTreeSet;
use std::fmt::Write as _;
use std::path::{Path, PathBuf};
use std::time::Duration;

use sc_api::diag::Diagnostic;
use sc_api::live::{Live, PhaseGuard};
use sc_equiv_aig::Model as TraceModel;
use sc_equiv_aig::{Aig, Form, Init, Lit, Side, Trace, eval, write_trace};
use sc_equiv_model::blast::mul::MulArch;
pub use sc_equiv_model::cells::BlackBoxEntry;
use sc_equiv_model::cells::{CellLib, from_liberty};
use sc_equiv_model::ir::{Level, Model};
use sc_equiv_model::miter::{
    BadKind, Cover, Miter, MiterSpec, OutputBitRef, RegBitRef, StartPair, build,
};
use sc_equiv_model::rules::Rules;
use sc_equiv_model::seq::ClockSpec;
use sc_equiv_model::step::one_step;
use sc_equiv_model::verify::verify;
use sc_equiv_search::bmc::{BmcResult, covers_counted};
use sc_equiv_search::candidate::Candidate;
use sc_equiv_search::regpair::register_pairs;
use sc_equiv_search::{SearchBudget, SearchStop};

use crate::budget::{Budget, Meter};
use crate::codes::{
    EQV0005, EQV0007, EQV0008, EQV0010, EQV0013, EQV0015, EQV0016, EQV0020, EQV0021, EQV0022,
    EQV0023, EQV0026, EQV0027, EQV0033, EQV0034, EQV0035, EQV0037, EQV0038, EQV0039, EQV0040,
    EQV0041, EQV0043, EQV0044, EQV0045,
};
use crate::cones;
use crate::cones::cover::Shows;
use crate::cones::graph::{Edge, Graph};
use crate::cones::hunt::Trail;
use crate::cones::report::{Defined, Outcome, first_names};
use crate::outputs::{Layout, write_file};
use crate::runner::{Runner, Tool, ToolIdentity};
use crate::verdict::{
    BitStatus, CoverStatus, OutputBit, Stats, Verdict, diagnostics as verdict_diagnostics,
};
use sc_equiv_cert::cones::file::Certificate;
use sc_equiv_model::step::Step;

/// The conflicts of one solver call of a bounded search (counterexamples, cover traces, the
/// gold start checks) when the budget of the run sets none. A call that uses them stops the
/// search (`EQV0022`). The value is ours, chosen from measurement: on cv32e40p.default the
/// calls of frames 0 to 5 used 8,646 units together and the longest call that returned (frame
/// 6) 81,902; the next call did not return in 15 minutes. See "Search budgets" on the design
/// page.
const BMC_CONFLICTS: u64 = 100_000;

/// The inputs of one run in frontend mode.
#[derive(Debug, Clone)]
pub struct FrontendJob {
    /// The slang AST JSON of the gold design (the `--ast-json` output of the worker).
    pub ast_json: Vec<u8>,
    /// The hash of the recorded bundle the AST was made from, kept in `verdict.json`.
    pub bundle_hash: String,
    /// The Word IR text of the implementation.
    pub word_text: PathBuf,
    /// The top module, in both designs.
    pub top: String,
    /// The clock of the run.
    pub clock: ClockSpec,
    /// The reset ports and their active levels.
    pub resets: Vec<(String, Level)>,
    /// The length of the reset phase in steps (`equiv.reset_steps`, see `MiterSpec`).
    pub reset_steps: u32,
    /// Liberty files, optional. Their cells go to both mappings.
    pub liberty: Vec<PathBuf>,
    /// The modules of the gold RTL that stand for library cells (`black_boxes` of
    /// `elaborate`). What a cell is, its function or a black box, says the Liberty library
    /// (`sc_equiv_model::cells::CellLib::model`).
    pub black_boxes: Vec<BlackBoxEntry>,
    /// The directory the files of the run are written below (`equiv/`).
    pub run_dir: PathBuf,
    /// The budget of the run.
    pub budget: Budget,
    /// The simulation rounds of the candidate lemmas and of the x rate.
    pub sim_rounds: u32,
    /// The bounded search depth for counterexamples and cover traces.
    pub bmc_depth: u32,
    /// The x rate above which a bit gets a hint, as numerator and denominator.
    pub x_rate_limit: (u64, u64),
    /// The seed of the random streams.
    pub seed: u64,
    /// The most loop iterations one procedural block of the gold design unrolls; one more is
    /// `EQV0127`.
    pub unroll_cap: u32,
    /// The architecture the gold model builds `*` in (`equiv.gold_mul`). It changes the
    /// structure of the gold model, never its function.
    pub gold_mul: MulArch,
    /// The input ports held constant (`equiv.constants`, see `MiterSpec::constants`).
    pub constants: Vec<(String, bool)>,
    /// The outputs of the implementation left out (`equiv.ignore_outputs`, see
    /// `MiterSpec::ignored_outputs`).
    pub ignored_outputs: Vec<String>,
}

/// The phases of a run, in the order they begin: `read` and `cones`, then `miter` and `replay` when
/// the search for a difference found a run.
pub const PHASES: &[&str] = &["read", "cones", "miter", "replay"];

/// The phases a run opens only as far as it gets: every phase after `read`, then the steps
/// inside them ([`SUB_PHASES`]).
pub const OPTIONAL_PHASES: &[&str] = &[
    "cones",
    "miter",
    "gold",
    "impl",
    "step",
    "cover-model",
    "map",
    "points",
    "base",
    "other-entries",
    "last",
    "defined",
    "hunt",
    "check",
    "replay",
];

/// The steps inside a phase, which a run opens nested in it when it reaches them: `gold` and
/// `impl` in `read` (the two reads of a netlist run), and the others in `cones`.
pub const SUB_PHASES: &[&str] = &[
    "gold",
    "impl",
    "step",
    "cover-model",
    "map",
    "points",
    "base",
    "other-entries",
    "last",
    "defined",
    "hunt",
    "check",
];

/// The inputs of one run in netlist mode: the gold RTL against a gate-level netlist.
#[derive(Debug, Clone)]
pub struct NetlistJob {
    /// The slang AST JSON of the gold design (the `--ast-json` output of the worker).
    pub ast_json: Vec<u8>,
    /// The hash of the recorded bundle the AST was made from, kept in `verdict.json`.
    pub bundle_hash: String,
    /// The gate-level Verilog netlist of the implementation.
    pub netlist: PathBuf,
    /// The top module, in both designs.
    pub top: String,
    /// The clock of the run.
    pub clock: ClockSpec,
    /// The reset ports and their active levels.
    pub resets: Vec<(String, Level)>,
    /// The length of the reset phase in steps (`equiv.reset_steps`, see `MiterSpec`).
    pub reset_steps: u32,
    /// Liberty files, at least one: the cells of the netlist are library cells.
    pub liberty: Vec<PathBuf>,
    /// The LEF files of the cells that no Liberty file has, optional: a tap, a filler or an end
    /// cap with supply pins only is left out of the check.
    pub cell_lefs: Vec<PathBuf>,
    /// The modules of the gold RTL that stand for library cells (`black_boxes` of
    /// `elaborate`). What a cell is, its function or a black box, says the Liberty library
    /// (`sc_equiv_model::cells::CellLib::model`).
    pub black_boxes: Vec<BlackBoxEntry>,
    /// The directory the files of the run are written below (`equiv/`).
    pub run_dir: PathBuf,
    /// The budget of the run.
    pub budget: Budget,
    /// The simulation rounds of the candidate lemmas and of the x rate.
    pub sim_rounds: u32,
    /// The bounded search depth for counterexamples and cover traces.
    pub bmc_depth: u32,
    /// The x rate above which a bit gets a hint, as numerator and denominator.
    pub x_rate_limit: (u64, u64),
    /// The seed of the random streams.
    pub seed: u64,
    /// The most loop iterations one procedural block of the gold design unrolls; one more is
    /// `EQV0127`.
    pub unroll_cap: u32,
    /// The architecture the gold model builds `*` in (`equiv.gold_mul`). It changes the
    /// structure of the gold model, never its function.
    pub gold_mul: MulArch,
    /// The record of register facts that synthesis wrote (`equiv-record`), if any. Untrusted:
    /// its entries only become candidate lemmas, and its hash joins the input hashes.
    pub record: Option<PathBuf>,
    /// The input ports held constant (`equiv.constants`, see `MiterSpec::constants`).
    pub constants: Vec<(String, bool)>,
    /// The outputs of the implementation left out (`equiv.ignore_outputs`, see
    /// `MiterSpec::ignored_outputs`).
    pub ignored_outputs: Vec<String>,
}

/// The implementation input of a run.
#[derive(Clone, Copy)]
enum ImplSrc<'a> {
    /// A Word IR text.
    Word(&'a Path),
    /// A gate-level netlist.
    Netlist(&'a Path),
}

/// The fields the two kinds of job share, borrowed.
struct Params<'a> {
    ast_json: &'a [u8],
    bundle_hash: &'a str,
    imp: ImplSrc<'a>,
    top: &'a str,
    clock: &'a ClockSpec,
    resets: &'a [(String, Level)],
    reset_steps: u32,
    liberty: &'a [PathBuf],
    cell_lefs: &'a [PathBuf],
    black_boxes: &'a [BlackBoxEntry],
    run_dir: &'a Path,
    budget: &'a Budget,
    sim_rounds: u32,
    bmc_depth: u32,
    x_rate_limit: (u64, u64),
    seed: u64,
    unroll_cap: u32,
    gold_mul: MulArch,
    record: Option<&'a Path>,
    constants: &'a [(String, bool)],
    ignored_outputs: &'a [String],
}

impl<'a> Params<'a> {
    fn frontend(j: &'a FrontendJob) -> Self {
        Self {
            ast_json: &j.ast_json,
            bundle_hash: &j.bundle_hash,
            imp: ImplSrc::Word(&j.word_text),
            top: &j.top,
            clock: &j.clock,
            resets: &j.resets,
            reset_steps: j.reset_steps,
            liberty: &j.liberty,
            cell_lefs: &[],
            black_boxes: &j.black_boxes,
            run_dir: &j.run_dir,
            budget: &j.budget,
            sim_rounds: j.sim_rounds,
            bmc_depth: j.bmc_depth,
            x_rate_limit: j.x_rate_limit,
            seed: j.seed,
            unroll_cap: j.unroll_cap,
            gold_mul: j.gold_mul,
            record: None,
            constants: &j.constants,
            ignored_outputs: &j.ignored_outputs,
        }
    }

    fn netlist(j: &'a NetlistJob) -> Self {
        Self {
            ast_json: &j.ast_json,
            bundle_hash: &j.bundle_hash,
            imp: ImplSrc::Netlist(&j.netlist),
            top: &j.top,
            clock: &j.clock,
            resets: &j.resets,
            reset_steps: j.reset_steps,
            liberty: &j.liberty,
            cell_lefs: &j.cell_lefs,
            black_boxes: &j.black_boxes,
            run_dir: &j.run_dir,
            budget: &j.budget,
            sim_rounds: j.sim_rounds,
            bmc_depth: j.bmc_depth,
            x_rate_limit: j.x_rate_limit,
            seed: j.seed,
            unroll_cap: j.unroll_cap,
            gold_mul: j.gold_mul,
            record: j.record.as_deref(),
            constants: &j.constants,
            ignored_outputs: &j.ignored_outputs,
        }
    }
}

/// The result of a run.
#[derive(Debug, Clone)]
pub struct Report {
    /// The diagnostics of the run: refusals, the summary of the verdict, the hints and the
    /// internal errors, in the order they arose.
    pub diagnostics: Vec<Diagnostic>,
    /// The verdict.
    pub verdict: Verdict,
    /// The resources and counts of the run.
    pub stats: Stats,
}

/// Runs the frontend check with the exact rules.
#[must_use]
pub fn run_frontend(job: &FrontendJob, runner: &dyn Runner, meter: &dyn Meter) -> Report {
    run_frontend_with_rules(job, runner, meter, &Rules::exact())
}

/// [`run_frontend`] with a given rule set. Only a test with the `mutation-controls` feature of
/// `sc-equiv-model` can build rules other than the exact ones.
#[must_use]
pub fn run_frontend_with_rules(
    job: &FrontendJob,
    runner: &dyn Runner,
    meter: &dyn Meter,
    rules: &Rules,
) -> Report {
    run(
        &Params::frontend(job),
        runner,
        meter,
        *rules,
        &Live::none(),
        Seams::default(),
    )
}

/// Runs the netlist check with the exact rules.
#[must_use]
pub fn run_netlist(job: &NetlistJob, runner: &dyn Runner, meter: &dyn Meter) -> Report {
    run_netlist_with_rules(job, runner, meter, &Rules::exact())
}

/// [`run_netlist`] with a given rule set. Only a test with the `mutation-controls` feature of
/// `sc-equiv-model` can build rules other than the exact ones.
#[must_use]
pub fn run_netlist_with_rules(
    job: &NetlistJob,
    runner: &dyn Runner,
    meter: &dyn Meter,
    rules: &Rules,
) -> Report {
    run(
        &Params::netlist(job),
        runner,
        meter,
        *rules,
        &Live::none(),
        Seams::default(),
    )
}

/// [`run_frontend`] that opens each phase (one of [`PHASES`]) with `live` as it begins, in the
/// thread of the caller. A phase ends when the next begins or the run returns. The steps of a
/// phase (one of [`SUB_PHASES`]) open inside it.
#[must_use]
pub fn run_frontend_observed(
    job: &FrontendJob,
    runner: &dyn Runner,
    meter: &dyn Meter,
    live: &Live,
) -> Report {
    run(
        &Params::frontend(job),
        runner,
        meter,
        Rules::exact(),
        live,
        Seams::default(),
    )
}

/// [`run_netlist`] that opens each phase (one of [`PHASES`]) with `live` as it begins, in the
/// thread of the caller (see [`run_frontend_observed`]).
#[must_use]
pub fn run_netlist_observed(
    job: &NetlistJob,
    runner: &dyn Runner,
    meter: &dyn Meter,
    live: &Live,
) -> Report {
    run(
        &Params::netlist(job),
        runner,
        meter,
        Rules::exact(),
        live,
        Seams::default(),
    )
}

/// [`run_frontend_with_rules`] where `corrupt` changes the text of every trace before the trace
/// check reads it: a test of the check, which must refuse what it is given (`EQV0007`).
#[cfg(any(test, feature = "testing"))]
#[must_use]
pub fn run_frontend_corrupting_traces(
    job: &FrontendJob,
    runner: &dyn Runner,
    meter: &dyn Meter,
    rules: &Rules,
    corrupt: fn(String) -> String,
) -> Report {
    run(
        &Params::frontend(job),
        runner,
        meter,
        *rules,
        &Live::none(),
        Seams {
            corrupt: Some(corrupt),
            ..Seams::default()
        },
    )
}

/// [`run_netlist_with_rules`] where `corrupt` changes the text of every trace before the trace
/// check reads it (see [`run_frontend_corrupting_traces`]).
#[cfg(any(test, feature = "testing"))]
#[must_use]
pub fn run_netlist_corrupting_traces(
    job: &NetlistJob,
    runner: &dyn Runner,
    meter: &dyn Meter,
    rules: &Rules,
    corrupt: fn(String) -> String,
) -> Report {
    run(
        &Params::netlist(job),
        runner,
        meter,
        *rules,
        &Live::none(),
        Seams {
            corrupt: Some(corrupt),
            ..Seams::default()
        },
    )
}

/// Where a test reaches into a run. A run of a user has none of them.
#[derive(Clone, Copy, Default)]
struct Seams<'a> {
    /// Changes the text of every trace before the trace check reads it.
    corrupt: Option<fn(String) -> String>,
    /// The seeded errors.
    faults: &'a [cones::Fault],
}

/// [`run_netlist_with_rules`] with seeded errors of its register map or of
/// its list of claims: a test of the check, which must never say `equivalent` with one that
/// matters.
#[cfg(any(test, feature = "testing"))]
#[must_use]
pub fn run_netlist_with_faults(
    job: &NetlistJob,
    runner: &dyn Runner,
    meter: &dyn Meter,
    rules: &Rules,
    faults: &[cones::Fault],
) -> Report {
    run(
        &Params::netlist(job),
        runner,
        meter,
        *rules,
        &Live::none(),
        Seams {
            faults,
            ..Seams::default()
        },
    )
}

/// Reports why a search stopped, when it stopped on its work budget (`EQV0021`), on the conflict
/// limit of a call of a bounded search (`EQV0022`) or on the hang guard (`EQV0020`), and counts
/// it as `stopped-<phase>-work`, `-conflicts` or `-guard`.
fn report_stop(st: &mut State, phase: &str, knob: &str, stop: Option<SearchStop>) {
    match stop {
        Some(SearchStop::Work) => {
            st.counts.push((format!("stopped-{phase}-work"), 1));
            st.diags.push(Diagnostic::new(
                EQV0021,
                format!("the {phase} search used its work budget (`{knob}`) and stopped"),
            ));
        }
        Some(SearchStop::Conflicts) => {
            st.counts.push((format!("stopped-{phase}-conflicts"), 1));
            st.diags.push(Diagnostic::new(
                EQV0022,
                format!(
                    "a call of the {phase} search used its conflict limit and the search \
                     stopped; its open targets stay open"
                ),
            ));
        }
        Some(SearchStop::Time) => {
            st.counts.push((format!("stopped-{phase}-guard"), 1));
            st.diags.push(Diagnostic::new(
                EQV0020,
                format!(
                    "the hang guard `equiv.time_s` stopped the {phase} search; the guard is no \
                     budget, the search budget is `{knob}`"
                ),
            ));
        }
        _ => {}
    }
}

/// The first stop of a bounded search among its results.
fn first_stop(results: &[(u32, BmcResult)]) -> Option<SearchStop> {
    results.iter().find_map(|(_, r)| match r {
        BmcResult::Stopped(s) => Some(*s),
        _ => None,
    })
}

/// The wall clock, for the search limits and `stats.json`. Times never reach `verdict.json`.
struct Clock(std::time::Instant);

impl Clock {
    #[allow(
        clippy::disallowed_methods,
        reason = "the limits of the searches and stats.json are wall times; the verdict has none"
    )]
    fn start() -> Self {
        Self(std::time::Instant::now())
    }

    fn ms(&self) -> u64 {
        u64::try_from(self.0.elapsed().as_millis()).unwrap_or(u64::MAX)
    }
}

/// What the steps of a run leave for the verdict.
#[derive(Default)]
struct State {
    diags: Vec<Diagnostic>,
    internal_errors: u64,
    refusals: u64,
    bits: Vec<OutputBit>,
    input_hashes: Vec<(String, String)>,
    model_hashes: Vec<(String, String)>,
    tools: Vec<ToolIdentity>,
    counts: Vec<(String, u64)>,
    /// The claims that rest on chosen values, by the checker.
    chosen: u64,
    /// The record file of the run (`equiv-record`), read with the netlist.
    record: Option<sc_equiv_search::record::Record>,
    sat_calls: u64,
    /// The gold start checks of the claims (`claims_refuted`): how many ran, the work units
    /// they used, how many stopped on their work budget or on the hang guard, and their wall
    /// time in milliseconds.
    claims: ClaimStats,
    /// The facts the RTL mapping read off the gold source, for the search.
    facts: sc_equiv_model::facts::Facts,
    /// The first difference of the wires of the two designs (`EQV0350`): the verdict is
    /// `different` whatever the logic check says.
    wire_diff: Option<Diagnostic>,
    /// The held inputs and the ports left out of the miter, for the verdict.
    held: sc_equiv_model::miter::Held,
    /// The clock edges of a run with several and what the reset phase needs of each, for the verdict.
    clocks: Vec<(String, u32)>,
    /// The pairs of made clocks that the check used; `None` for those of the names.
    clock_pairs: Option<Vec<sc_equiv_model::miter::ClockPair>>,
}

/// What the gold start checks of one search cost.
#[derive(Default, Clone, Copy)]
struct ClaimStats {
    checks: u64,
    work: u64,
    work_stops: u64,
    guard_stops: u64,
    conflict_stops: u64,
    /// The first stop of a check, reported once at the end of the search.
    first_stop: Option<SearchStop>,
    ms: u64,
}

struct Ctx<'a> {
    p: &'a Params<'a>,
    runner: &'a dyn Runner,
    meter: &'a dyn Meter,
    rules: Rules,
    layout: Layout,
    clock: Clock,
    corrupt: Option<fn(String) -> String>,
    live: &'a Live,
    /// The open phase of the run: it ends when the next begins or the run returns.
    slot: RefCell<Option<PhaseGuard>>,
    /// Seeded errors, for its tests.
    faults: &'a [cones::Fault],
}

impl Ctx<'_> {
    /// Ends the open phase and opens `name`.
    fn begin(&self, name: &'static str) {
        *self.slot.borrow_mut() = None;
        *self.slot.borrow_mut() = Some(self.live.phase(name));
    }

    /// The budget of a bounded search: `bmc_work` units for the whole search and a conflict
    /// limit for each call ([`BMC_CONFLICTS`] or the conflicts of the run's budget). Recorded
    /// as `budget-<phase>-work` and `budget-<phase>-conflicts`.
    fn bmc_budget(&self, st: &mut State, phase: &str) -> SearchBudget {
        let mut b = self.search_budget(st, phase, self.p.budget.bmc_work);
        let limit = b.conflicts.unwrap_or(BMC_CONFLICTS);
        b.conflicts = Some(limit);
        st.counts.push((format!("budget-{phase}-conflicts"), limit));
        b
    }

    /// The wall time left of the run, the hang guard of the searches and the limit of the
    /// processes the run starts.
    fn remaining(&self) -> Duration {
        self.p
            .budget
            .time
            .saturating_sub(Duration::from_millis(self.clock.ms()))
    }

    /// The search budget of a phase: `work` units, and the wall time left of the run as the
    /// hang guard. The work is recorded in the counts as `budget-<phase>-work`.
    fn search_budget(&self, st: &mut State, phase: &str, work: u64) -> SearchBudget {
        st.counts.push((format!("budget-{phase}-work"), work));
        flush_stats(self, st);
        SearchBudget {
            conflicts: self.p.budget.conflicts,
            work,
            backstop: self.remaining(),
        }
    }
}

fn hash(bytes: &[u8]) -> String {
    blake3::hash(bytes).to_hex().to_string()
}

fn file_name(p: &Path) -> String {
    p.file_name()
        .map_or_else(|| "?".to_owned(), |n| n.to_string_lossy().into_owned())
}

/// The rules of a check against the Word IR (`word`) or against a netlist. Gold has the sums as the
/// implementation has them: the bits that are read, or all those of the source.
pub(crate) fn rules_for(base: Rules, mul: MulArch, word: bool) -> Rules {
    base.with_mul(mul).with_read_bits_only(word)
}

fn run(
    job: &Params<'_>,
    runner: &dyn Runner,
    meter: &dyn Meter,
    rules: Rules,
    live: &Live,
    seams: Seams<'_>,
) -> Report {
    let load_average = load_average();
    let cx = Ctx {
        p: job,
        runner,
        meter,
        rules: rules_for(rules, job.gold_mul, matches!(job.imp, ImplSrc::Word(_))),
        layout: Layout::new(job.run_dir),
        clock: Clock::start(),
        corrupt: seams.corrupt,
        live,
        slot: RefCell::new(None),
        faults: seams.faults,
    };
    let mut st = State::default();
    // The files of an earlier run in this directory must not sit next to the new verdict. Only
    // a folder a run created (it holds the marker) is cleared; any other folder is refused.
    let blocked = match prepare_root(&cx.layout) {
        Ok(()) => false,
        Err(RootError::Foreign(d)) => {
            refuse(&mut st, vec![d]);
            true
        }
        Err(RootError::Write(d)) => {
            st.internal_errors += 1;
            st.diags.push(d);
            true
        }
    };
    if !blocked {
        execute(&cx, &mut st);
    }

    if let Some(d) = st.wire_diff.take() {
        // A difference of the wires is a difference of the design: one bit of the verdict, named
        // `wires`, with the message of the diagnostic.
        st.bits.push(OutputBit {
            port: "wires".to_owned(),
            bit: String::new(),
            status: BitStatus::Different,
            cover: CoverStatus::Open,
            x_steps: 0,
            sim_steps: 0,
        });
        st.diags.push(d);
    }
    let verdict = Verdict::new(
        std::mem::take(&mut st.bits),
        st.internal_errors,
        st.refusals,
        // `bits` marks as proved only the bits whose bads an accepted certificate covers.
        false,
        std::mem::take(&mut st.input_hashes),
        std::mem::take(&mut st.model_hashes),
        std::mem::take(&mut st.tools),
    )
    .with_held(std::mem::take(&mut st.held))
    .with_chosen(st.chosen)
    .with_clocks(std::mem::take(&mut st.clocks));
    // A refusal says so itself (`EQV0005` with its reasons); the summary of a verdict adds the
    // hint for an empty set of bits only when nothing was refused.
    let mut diagnostics = std::mem::take(&mut st.diags);
    if st.refusals > 0 {
        diagnostics.push(Diagnostic::new(EQV0005, "the run refused its input"));
    } else {
        diagnostics.extend(verdict_diagnostics(&verdict, job.x_rate_limit));
    }
    let stats = Stats {
        peak_rss_bytes: peak_rss(),
        sat_calls: st.sat_calls,
        counts: st.counts,
        load_average,
    };
    for (path, bytes) in [
        (cx.layout.verdict(), verdict.to_canonical_json()),
        (cx.layout.stats(), stats.to_json()),
        (cx.layout.report(), report_text(&diagnostics, &verdict)),
    ]
    .into_iter()
    .filter(|_| !blocked)
    {
        if let Err(d) = write_file(&path, bytes.as_bytes()) {
            diagnostics.push(d);
        }
    }
    Report {
        diagnostics,
        verdict,
        stats,
    }
}

/// Why [`prepare_root`] stopped the run.
enum RootError {
    /// `EQV0023`: the path is not a folder a run created.
    Foreign(Diagnostic),
    /// The marker cannot be written: a failure of the run, not of its input.
    Write(Diagnostic),
}

/// Takes `run_dir` for a run before the caller writes its own files `files` there: clears and
/// marks `equiv/` as the run itself does.
///
/// # Errors
///
/// Writes and deletes nothing with `EQV0023` when `equiv/` is not a folder a run created, and
/// with `EQV0043` when no run marked the directory and one of `files` is there. `EQV0013` when
/// the marker cannot be written.
pub fn claim_run_dir(run_dir: &Path, files: &[&str]) -> Result<(), Diagnostic> {
    let layout = Layout::new(run_dir);
    if !layout.marker().exists() {
        for name in files {
            let path = run_dir.join(name);
            if std::fs::symlink_metadata(&path).is_ok() {
                return Err(Diagnostic::new(
                    EQV0043,
                    format!(
                        "{} was not written by an earlier run and is left as it is",
                        path.display()
                    ),
                ));
            }
        }
    }
    prepare_root(&layout).map_err(|e| match e {
        RootError::Foreign(d) | RootError::Write(d) => d,
    })
}

/// Clears the folder `equiv/` when a run created it (it holds the marker) or it is empty, and
/// marks it. A folder with other content, or a symlink without the marker, dangling or not,
/// gives `EQV0023` and stays as it is.
fn prepare_root(layout: &Layout) -> Result<(), RootError> {
    let root = layout.root();
    let marker = layout.marker();
    if let Ok(meta) = std::fs::symlink_metadata(root)
        && !marker.exists()
    {
        let empty = !meta.file_type().is_symlink()
            && std::fs::read_dir(root).is_ok_and(|mut d| d.next().is_none());
        if !empty {
            return Err(RootError::Foreign(Diagnostic::new(
                EQV0023,
                format!(
                    "{} is not a folder this run created and is left as it is",
                    root.display()
                ),
            )));
        }
    }
    let _ = std::fs::remove_dir_all(root);
    write_file(
        &marker,
        b"written by a sc-equiv run; the next run clears this folder\n",
    )
    .map_err(RootError::Write)
}

fn load_average() -> String {
    std::fs::read_to_string("/proc/loadavg")
        .map(|s| s.split_whitespace().take(3).collect::<Vec<_>>().join(" "))
        .unwrap_or_default()
}

/// Writes the statistics so far to `stats.json`, so a run that is killed leaves what it
/// measured. The final write replaces it. Called at the end of each phase, at the start of
/// each search and after each claim check, so the file is written a bounded number of times
/// (the claims are bounded by the number of bits). Best effort: a failed write is ignored.
fn flush_stats(cx: &Ctx<'_>, st: &State) {
    let stats = Stats {
        peak_rss_bytes: peak_rss(),
        sat_calls: st.sat_calls,
        counts: st.counts.clone(),
        load_average: load_average(),
    };
    let _ = write_file(&cx.layout.stats(), stats.to_json().as_bytes());
}

fn peak_rss() -> Option<u64> {
    let s = std::fs::read_to_string("/proc/self/status").ok()?;
    let line = s.lines().find(|l| l.starts_with("VmHWM:"))?;
    let kb: u64 = line.split_whitespace().nth(1)?.parse().ok()?;
    kb.checked_mul(1024)
}

fn report_text(diags: &[Diagnostic], verdict: &Verdict) -> String {
    let mut out = String::new();
    for d in diags {
        out.push_str(d.code().as_str());
        out.push_str(": ");
        out.push_str(&d.message);
        out.push('\n');
    }
    let c = verdict.counts();
    let _ = writeln!(
        out,
        "status {}: {} outputs, {} proved, {} different, {} vacuous, {} undecided",
        verdict.status().as_str(),
        c.outputs,
        c.proved,
        c.different,
        c.vacuous,
        c.undecided
    );
    out
}

fn refuse(st: &mut State, diags: Vec<Diagnostic>) {
    st.refusals += u64::try_from(diags.len().max(1)).unwrap_or(u64::MAX);
    st.diags.extend(diags);
}

fn read_input(st: &mut State, path: &Path) -> Option<Vec<u8>> {
    match std::fs::read(path) {
        Ok(b) => Some(b),
        Err(e) => {
            refuse(
                st,
                vec![Diagnostic::new(
                    EQV0005,
                    format!("cannot read {}: {e}", file_name(path)),
                )],
            );
            None
        }
    }
}

/// The resolver of `include_file` for the Liberty files of a job. The reader and the verdict name
/// a file by its file name only; this maps a name back to the path on disk and lets
/// `sc_liberty::FolderIncludes` open the file (a file name, in the folder of the including file,
/// inside the folders of the job's Liberty files, regular files only).
struct JobIncludes {
    inner: sc_liberty::FolderIncludes,
    /// The path on disk of each file name seen: the job's files, then the includes.
    real: std::collections::HashMap<String, PathBuf>,
    /// How many files of `inner.opened()` `take_opened` has given out.
    given: usize,
}

impl JobIncludes {
    fn new(files: &[PathBuf]) -> Self {
        let paths: Vec<&Path> = files.iter().map(PathBuf::as_path).collect();
        let mut real = std::collections::HashMap::new();
        for p in files {
            real.entry(file_name(p)).or_insert_with(|| p.clone());
        }
        JobIncludes {
            inner: sc_liberty::FolderIncludes::new(&paths),
            real,
            given: 0,
        }
    }

    /// The include files opened since the last call, in the order opened.
    fn take_opened(&mut self) -> Vec<sc_liberty::OpenedFile> {
        let all = self.inner.opened();
        let new = all[self.given..].to_vec();
        self.given = all.len();
        new
    }
}

impl sc_liberty::Includes for JobIncludes {
    fn open(&mut self, from: &Path, name: &str) -> Result<(PathBuf, std::sync::Arc<str>), String> {
        let from_real = self
            .real
            .get(from.to_string_lossy().as_ref())
            .cloned()
            .ok_or_else(|| "the including file is unknown".to_owned())?;
        let (path, text) = self.inner.open(&from_real, name)?;
        let short = file_name(&path);
        match self.real.get(&short) {
            Some(p) if *p != path => {
                return Err(format!("another file is also named `{short}`"));
            }
            _ => {
                self.real.insert(short.clone(), path);
            }
        }
        Ok((PathBuf::from(short), text))
    }
}

/// The Liberty library of the job (the files merged) and its cells, or `None` without a Liberty
/// file.
fn liberty(
    files: &[PathBuf],
    st: &mut State,
) -> Result<Option<(CellLib, sc_liberty::Library)>, ()> {
    let mut merged: Option<sc_liberty::Library> = None;
    let mut includes = JobIncludes::new(files);
    for path in files {
        let bytes = read_input(st, path).ok_or(())?;
        st.input_hashes
            .push((format!("liberty:{}", file_name(path)), hash(&bytes)));
        let read = sc_liberty::read_with(&bytes, &file_name(path), &mut includes);
        // The files of `include_file` statements are inputs of the job too.
        for f in includes.take_opened() {
            st.input_hashes.push((
                format!("liberty:{}", file_name(Path::new(&f.path))),
                hash(&f.bytes),
            ));
        }
        match read {
            Ok((lib, notes)) => {
                st.diags.extend(notes);
                match &mut merged {
                    None => merged = Some(lib),
                    // When a name repeats, the first cell counts (`CellLib`). The `type` group of
                    // the file that a bus of a cell names goes with the cell, after the cell's
                    // own groups, so the bus finds the type of its file: one copy per bus.
                    Some(m) => {
                        let sc_liberty::Library { cells, types, .. } = lib;
                        m.cells.extend(cells.into_iter().map(|mut c| {
                            for b in &c.buses {
                                let Some(name) = &b.bus_type else { continue };
                                let own = c.types.iter().any(|t| t.name == name.value);
                                if let Some(t) = types.iter().find(|t| t.name == name.value)
                                    && !own
                                {
                                    c.types.push(t.clone());
                                }
                            }
                            c
                        }));
                    }
                }
            }
            Err(ds) => {
                refuse(st, ds);
                return Err(());
            }
        }
    }
    let Some(lib) = merged else {
        return Ok(None);
    };
    match from_liberty(&lib) {
        Ok(cells) => Ok(Some((cells, lib))),
        Err(ds) => {
            refuse(st, ds);
            Err(())
        }
    }
}

/// The cells without a signal pin of the LEF files of the job (`crate::physical`). The notes of the
/// reader are not kept: they are about the layout of each cell, which the check does not read.
fn physical_cells(files: &[PathBuf], st: &mut State) -> Option<Vec<String>> {
    let mut lefs = Vec::with_capacity(files.len());
    for path in files {
        let bytes = read_input(st, path)?;
        st.input_hashes
            .push((format!("lef:{}", file_name(path)), hash(&bytes)));
        match sc_lef::read(&bytes, &file_name(path)) {
            Ok((lef, found)) => {
                let kept = |d: &Diagnostic| d.severity() != sc_api::diag::Severity::Note;
                st.diags.extend(found.into_iter().filter(kept));
                lefs.push(lef);
            }
            Err(ds) => {
                refuse(st, ds);
                return None;
            }
        }
    }
    Some(crate::physical::supply_cells(&lefs))
}

/// Reads the gold design from the AST and maps it. `None` after a refusal (recorded).
fn load_gold(cx: &Ctx<'_>, st: &mut State, cells: Option<&CellLib>, rules: Rules) -> Option<Model> {
    let job = cx.p;
    let gold = match sc_equiv_rtl::json::read(job.ast_json) {
        Ok((ast, notes)) => {
            st.diags.extend(notes);
            let opts = sc_equiv_rtl::map::MapOptions {
                unroll_cap: job.unroll_cap,
                threads: job.budget.jobs.get(),
            };
            sc_equiv_rtl::map::map_proposing(&ast, job.top, cells, &rules, &opts).and_then(
                |(m, notes, facts)| {
                    verify(&m)?;
                    // The notes and warnings of the mapping (ignored constructs, `EQV0193`).
                    st.diags.extend(notes);
                    st.facts = facts;
                    Ok(m)
                },
            )
        }
        Err(ds) => Err(ds),
    };
    match gold {
        Ok(m) => Some(m),
        Err(ds) => {
            refuse(st, ds);
            None
        }
    }
}

/// Reads the record file `rp` into `st`: its hash, the counts of what the reader did and one
/// diagnostic for a file without the header (a warning, the whole file is ignored) or for lines
/// that are ignored (a note). `None` after a refusal (recorded).
fn read_record(st: &mut State, rp: &Path) -> Option<()> {
    let text = read_input(st, rp)?;
    st.input_hashes.push(("record".to_owned(), hash(&text)));
    let rec = sc_equiv_search::record::parse(&text);
    for (name, n) in [
        ("record-entries", rec.notes.entries),
        ("record-unknown-kind", rec.notes.unknown_kind),
        ("record-bad-name", rec.notes.bad_name),
        ("record-bad-value", rec.notes.bad_value),
        ("record-bad-header", usize::from(rec.notes.bad_header)),
    ] {
        st.counts.push((name.to_owned(), n as u64));
    }
    let n = &rec.notes;
    if n.bad_header {
        st.diags.push(Diagnostic::new(
            EQV0026,
            format!(
                "the record {} does not start with `{}` and is ignored",
                rp.display(),
                sc_equiv_search::record::HEADER
            ),
        ));
    } else if let Some((line, why)) = n.first_ignored {
        st.diags.push(Diagnostic::new(
            EQV0027,
            format!(
                "the record {} has lines that are ignored: {} with an unknown kind, {} with a bad name, {} with a bad value; the first is line {line}, with {why}",
                rp.display(),
                n.unknown_kind,
                n.bad_name,
                n.bad_value
            ),
        ));
    }
    st.record = Some(rec);
    Some(())
}

/// Reads and maps both designs, with the input ports cut that have a clock of the run as one of their bits
/// (`sc_equiv_model::clock_bits`). `None` after a refusal (already recorded).
///
/// `rules` are the rules of the RTL mapping.
fn load(cx: &Ctx<'_>, st: &mut State, rules: Rules) -> Option<(Model, Model)> {
    let (mut gold, mut imp) = load_whole(cx, st, rules)?;
    sc_equiv_model::clock_bits::split([&mut gold, &mut imp], cx.p.clock);
    Some((gold, imp))
}

/// Reads and maps both designs with their ports as they are.
fn load_whole(cx: &Ctx<'_>, st: &mut State, rules: Rules) -> Option<(Model, Model)> {
    let job = cx.p;
    st.input_hashes.push(("ast".to_owned(), hash(job.ast_json)));
    st.input_hashes
        .push(("bundle".to_owned(), job.bundle_hash.to_owned()));
    st.input_hashes.push((
        "black_boxes".to_owned(),
        hash(format!("{:?}", job.black_boxes).as_bytes()),
    ));
    if job.liberty.is_empty() && !job.black_boxes.is_empty() {
        let why =
            "`black_boxes` names library cells, so the run needs the Liberty file that has them";
        refuse(st, vec![Diagnostic::new(EQV0005, why)]);
        return None;
    }
    let libs = liberty(job.liberty, st).ok()?;
    let physical = physical_cells(job.cell_lefs, st)?;
    let libs = libs.map(|(cells, lib)| {
        let deps = sc_equiv_net::CellDeps::from_liberty(&lib);
        let targets = lib.cells.iter().map(|c| deps.target(&c.name));
        let cells = cells
            .with_black_boxes(job.black_boxes.to_vec())
            .with_targets(targets)
            .with_supply_cells(physical);
        (cells, lib)
    });
    match job.imp {
        ImplSrc::Word(path) => {
            let word = read_input(st, path)?;
            st.input_hashes.push(("word".to_owned(), hash(&word)));
            let gold = load_gold(cx, st, libs.as_ref().map(|l| &l.0), rules)?;
            let text = String::from_utf8_lossy(&word);
            let lib = libs.map(|l| l.0).unwrap_or_default();
            let imp = match sc_equiv_word::read_text(&text, &file_name(path)) {
                Ok((ir, notes)) => {
                    st.diags.extend(notes);
                    sc_equiv_word::to_model_with(&ir, job.top, &lib).map(|v| {
                        let (m, notes) = v.into_parts();
                        st.diags.extend(notes);
                        m
                    })
                }
                Err(ds) => Err(ds),
            };
            match imp {
                Ok(m) => Some((gold, m)),
                Err(ds) => {
                    refuse(st, ds);
                    None
                }
            }
        }
        ImplSrc::Netlist(path) => {
            let Some((cells, lib)) = libs else {
                refuse(
                    st,
                    vec![Diagnostic::new(
                        EQV0005,
                        "the netlist run needs a Liberty file for the cells of the netlist",
                    )],
                );
                return None;
            };
            let src = read_input(st, path)?;
            st.input_hashes.push(("netlist".to_owned(), hash(&src)));
            if let Some(rp) = job.record {
                read_record(st, rp)?;
            }
            let p = cx.live.phase("gold");
            let gold = load_gold(cx, st, Some(&cells), rules)?;
            drop(p);
            flush_stats(cx, st);
            let p = cx.live.phase("impl");
            let imp = match sc_verilog::read(&src, &file_name(path)) {
                Ok((nl, notes)) => {
                    st.diags.extend(notes);
                    let deps = sc_equiv_net::CellDeps::from_liberty(&lib);
                    sc_equiv_net::map_netlist_with(&nl, job.top, &cells, &deps)
                }
                Err(ds) => Err(ds),
            };
            drop(p);
            flush_stats(cx, st);
            match imp {
                Ok(m) => Some((gold, m)),
                Err(ds) => {
                    refuse(st, ds);
                    None
                }
            }
        }
    }
}

fn aig_bytes(aig: &Aig) -> Vec<u8> {
    let mut out = Vec::new();
    // A write into a vector fails only for a name with a line break or a graph too large for
    // the format; the model builder makes neither.
    if let Err(e) = sc_equiv_aig::write(aig, &mut out, Form::Binary) {
        unreachable!("the miter graph is writable: {e}");
    }
    out
}

/// Writes one model file and records its hash. `false` after an error (recorded).
fn put_model(st: &mut State, name: &str, path: &Path, aig: &Aig) -> bool {
    put_bytes(st, name, path, &aig_bytes(aig))
}

/// [`put_model`] with the bytes of the file.
fn put_bytes(st: &mut State, name: &str, path: &Path, bytes: &[u8]) -> bool {
    st.model_hashes.push((name.to_owned(), hash(bytes)));
    match write_file(path, bytes) {
        Ok(()) => true,
        Err(d) => {
            st.internal_errors += 1;
            st.diags.push(d);
            false
        }
    }
}

/// The one call of the trace check: whether `trace` (the text of the witness file) drives the
/// bad property `bad` of the model file `model` to hold in its last step.
fn check_trace(model: &TraceModel, trace: &str, bad: u32) -> Result<(), String> {
    use sc_equiv_aig::trace::{Claim, TraceVerdict};
    match model.check(trace, Claim::Bad(bad)) {
        Ok(TraceVerdict::Confirmed { .. }) => Ok(()),
        Ok(TraceVerdict::NotReached) => {
            Err("the property does not hold in the last step".to_owned())
        }
        Err(e) => Err(e.to_string()),
    }
}

/// The model file, read once: the read-only graph the replays share, or the text of
/// the error that every replay against it reports.
type ReadModel = Result<TraceModel, String>;

fn read_model(model: &[u8]) -> ReadModel {
    TraceModel::read(model).map_err(|e| e.to_string())
}

/// What the check of one trace found, and the write of its file.
struct Checked {
    result: Result<(), String>,
    written: Result<(), Diagnostic>,
}

/// Writes `trace`, replays the text on `model` and writes the file (the trace, or its
/// `.unconfirmed` twin). It touches nothing but its own file and its own scratch, so calls for
/// different paths run in parallel.
fn check_one(
    corrupt: Option<fn(String) -> String>,
    model: &ReadModel,
    trace: &Trace,
    bad: u32,
    path: &Path,
) -> Checked {
    let mut buf = Vec::new();
    let text = match write_trace(trace, &[bad as usize], &mut buf) {
        Ok(()) => String::from_utf8_lossy(&buf).into_owned(),
        Err(e) => unreachable!("a write into a vector: {e}"),
    };
    let text = corrupt.map_or(text.clone(), |f| f(text));
    let result = match model {
        Ok(m) => check_trace(m, &text, bad),
        Err(e) => Err(e.clone()),
    };
    // Only a confirmed trace is evidence; an unconfirmed one is kept for the report of the
    // internal error under another name.
    let target = if result.is_ok() {
        path.to_owned()
    } else {
        path.with_extension("unconfirmed")
    };
    let written = write_file(&target, text.as_bytes());
    Checked { result, written }
}

/// Whether the trace of a [`Checked`] counts, with its diagnostics and counts.
fn settle(st: &mut State, c: Checked, path: &Path) -> bool {
    if let Err(d) = c.written {
        st.internal_errors += 1;
        st.diags.push(d);
    }
    match c.result {
        Ok(()) => true,
        Err(why) => {
            st.internal_errors += 1;
            st.diags.push(Diagnostic::new(
                EQV0007,
                format!("the trace for {} was not confirmed: {why}", file_name(path)),
            ));
            false
        }
    }
}

/// The waveform of a counterexample: the inputs, the declared register bits of both sides and
/// the bad.
fn write_waveform(st: &mut State, m: &Miter, trace: &Trace, bad: u32, path: &Path) {
    let (model, names) = (&m.model, &m.names);
    let ev = eval(model, trace);
    // With several clocks: whether each edge comes in the step, and the level before the step of a
    // port that has both.
    let mut signals: Vec<(String, Vec<Lit>)> = Vec::new();
    for t in &m.ticks {
        signals.push((format!("clock.{}", t.event), vec![t.on]));
        if let Some(l) = t.level {
            let name = format!("clock.{}", t.event.port);
            if signals.iter().all(|s| s.0 != name) {
                signals.push((name, vec![l]));
            }
        }
    }
    let asked: BTreeSet<u32> = m.ticks.iter().map(|t| t.input.var()).collect();
    signals.extend(
        model
            .inputs()
            .filter(|(_, v)| !asked.contains(v))
            .map(|(n, v)| (format!("in.{n}"), vec![Lit::new(v, false)])),
    );
    for (id, side, name) in names.iter() {
        let Some(l) = model.latches().get(id.index()) else {
            continue;
        };
        let prefix = side.as_str();
        signals.push((format!("{prefix}.{name}"), vec![Lit::new(l.var, false)]));
    }
    if let Some((n, lit)) = model.bads().get(bad as usize) {
        signals.push((format!("bad.{n}"), vec![*lit]));
    }
    let mut out = Vec::new();
    let res = sc_equiv_aig::write_vcd(&ev, &signals, &mut out);
    if let Err(e) = res {
        st.diags.push(Diagnostic::new(
            EQV0013,
            format!("cannot make {}: {e}", file_name(path)),
        ));
    } else if let Err(d) = write_file(path, &out) {
        st.diags.push(d);
    }
}

/// Writes what a reader looks at for the run `trace` that shows bit `target`: the waveform, and the clock
/// edges with several clocks.
fn put_views(cx: &Ctx<'_>, st: &mut State, m: &Miter, (trace, target): (&Trace, u32)) {
    write_waveform(st, m, trace, target, &cx.layout.cex_vcd(target));
    if m.ticks.is_empty() {
        return;
    }
    let text = clock_edges(m, trace);
    if let Err(d) = write_file(&cx.layout.cex_clocks(target), text.as_bytes()) {
        st.diags.push(d);
    }
}

/// The clock edges of each step of a trace, one line for each.
fn clock_edges(m: &Miter, trace: &Trace) -> String {
    let ev = eval(&m.model, trace);
    let mut out = String::new();
    for step in 0..trace.steps.len() {
        let on = m.ticks.iter().filter(|t| ev.value(step, t.on));
        let made = m.made_edges.iter().filter(|e| ev.value(step, e.1));
        let on = on.map(|t| t.event.to_string());
        let on: Vec<String> = on.chain(made.map(|e| e.0.clone())).collect();
        let on = if on.is_empty() {
            "none".to_owned()
        } else {
            on.join(", ")
        };
        let _ = writeln!(out, "step {step}: {on}");
    }
    out
}

/// Whether the certificate check failed in a way that is a defect of the run, not a missing
/// tool or a stop.
fn is_defect(d: &Diagnostic) -> bool {
    let c = d.code();
    !(*c == EQV0008 || *c == EQV0010 || *c == EQV0015)
}

/// The miter of the two models and, when gold has register bits that start with a flop of impl,
/// the miter again with those starts shared (rule "paired start"); the first is then returned as
/// the unpaired one for the gold start check of a trace. `None` after a refusal (recorded).
fn build_miters(
    cx: &Ctx<'_>,
    st: &mut State,
    gold: &Model,
    imp: &Model,
) -> Option<(Miter, Option<Miter>)> {
    let job = cx.p;
    cx.begin("miter");
    let mut spec = MiterSpec {
        clock: job.clock.clone(),
        resets: job.resets.to_vec(),
        reset_steps: job.reset_steps,
        start_pairs: vec![],
        constants: job.constants.to_vec(),
        ignored_outputs: job.ignored_outputs.to_vec(),
        clock_pairs: st.clock_pairs.clone(),
    };
    let mut m = match build(gold, imp, &spec, &cx.rules) {
        Ok(m) => m,
        Err(ds) => {
            refuse(st, ds);
            return None;
        }
    };
    // Rule "paired start": the register pairs by name of the first miter pick the gold starts;
    // the miter is built again with them.
    spec.start_pairs = start_pairs(&m);
    st.counts
        .push(("start-pairs".to_owned(), spec.start_pairs.len() as u64));
    // The miter without pairs stays for the gold start check of a trace (`claims_refuted`).
    let mut unpaired = None;
    if !spec.start_pairs.is_empty() {
        let paired = match build(gold, imp, &spec, &cx.rules) {
            Ok(m) => m,
            Err(ds) => {
                refuse(st, ds);
                return None;
            }
        };
        unpaired = Some(std::mem::replace(&mut m, paired));
    }
    st.held = m.held.clone();
    st.counts
        .push(("held-constants".to_owned(), m.held.constants.len() as u64));
    flush_stats(cx, st);
    Some((m, unpaired))
}

/// The structural check of the wires. It is the checker's own bookkeeping, like the split
/// into claims: no solver or proof checker sees it, and its result does not depend on the logic
/// check. What the solvers see is the cut the mappings make: a wire is no input or output of
/// the logic, a driver pin on a wire is a free input of the cell (paired by instance name), a
/// load pin on a wire is no observation point.
fn check_wires(st: &mut State, gold: &Model, imp: &Model) {
    match sc_equiv_model::wires::compare(gold, imp) {
        Ok(c) => {
            st.counts.push(("wires".to_owned(), c.wires as u64));
            st.counts.push(("wire-leaves".to_owned(), c.leaves as u64));
        }
        Err(d) if *d.code() == sc_equiv_model::codes::EQV0350 => st.wire_diff = Some(d),
        Err(d) => {
            st.internal_errors += 1;
            st.diags.push(d);
        }
    }
}

fn execute(cx: &Ctx<'_>, st: &mut State) {
    cx.begin("read");
    let Some((gold, imp)) = load(cx, st, mapping_rules(cx)) else {
        return;
    };
    check_wires(st, &gold, &imp);
    flush_stats(cx, st);
    run_cones(cx, st, gold, imp);
}

/// The conflicts of a first solver call when the budget of the run sets
/// none. The value of the measurements of `sc-prove` on the same cones (design page "One check for each cone").
const CONE_CONFLICTS: u64 = 1000;

/// The rules of the RTL mapping: the check of one cone at a time needs the plain merge of unpacked
/// aggregates (`Rules::with_plain_aggregates`).
fn mapping_rules(cx: &Ctx<'_>) -> Rules {
    cx.rules.with_plain_aggregates(true)
}

fn changed() -> Diagnostic {
    Diagnostic::new(
        EQV0037,
        "an input of the run was changed or removed while the run read it",
    )
}

/// Reads and maps the inputs again, with other rules. They have to be the files of `hashes`.
fn load_again(
    cx: &Ctx<'_>,
    hashes: &[(String, String)],
    rules: Rules,
) -> Result<(Model, Model), Diagnostic> {
    let mut st = State::default();
    let models = load(cx, &mut st, rules).ok_or_else(changed)?;
    if cx.faults.contains(&cones::Fault::OtherInput) {
        st.input_hashes.push(("netlist".to_owned(), hash(b"other")));
    }
    if st.input_hashes.iter().all(|h| hashes.contains(h)) {
        Ok(models)
    } else {
        Err(changed())
    }
}

/// The graph of one step and the cover model.
fn cone_models(
    cx: &Ctx<'_>,
    (gold, imp): (&Model, &Model),
    spec: &MiterSpec,
) -> Result<(Step, Cover), Vec<Diagnostic>> {
    let phase = cx.live.phase("step");
    let step = one_step(gold, imp, spec, &cx.rules, &BTreeSet::new())?;
    drop(phase);
    let _phase = cx.live.phase("cover-model");
    let cover = sc_equiv_model::miter::cover(gold, imp, spec, &cx.rules)?;
    let cover = cones::cover::gold_only(cover).map_err(|d| vec![d])?;
    Ok((step, cover))
}

/// [`cone_models`] with the pairs of made clocks that no name gives, which go into `spec`.
fn paired_models(
    cx: &Ctx<'_>,
    of: (&Model, &Model),
    spec: &mut MiterSpec,
    record: Option<&sc_equiv_search::record::Record>,
) -> Result<(Step, Cover), Vec<Diagnostic>> {
    let models = cone_models(cx, of, spec)?;
    let Some(pairs) = cones::made::pairs(&models.0, record, cx.p.seed) else {
        return Ok(models);
    };
    spec.clock_pairs = Some(pairs);
    drop(models);
    cone_models(cx, of, spec)
}

/// The check: the claims of one step, the base, and the search for a difference when a
/// claim fails.
fn run_cones(cx: &Ctx<'_>, st: &mut State, gold: Model, imp: Model) {
    let job = cx.p;
    cx.begin("cones");
    let mut spec = MiterSpec {
        clock: job.clock.clone(),
        resets: job.resets.to_vec(),
        reset_steps: job.reset_steps,
        start_pairs: vec![],
        constants: job.constants.to_vec(),
        ignored_outputs: job.ignored_outputs.to_vec(),
        clock_pairs: None,
    };
    let models = paired_models(cx, (&gold, &imp), &mut spec, st.record.as_ref());
    st.clock_pairs.clone_from(&spec.clock_pairs);
    // The models are read again in the rare cases that need them: they are as large as the step.
    drop((gold, imp));
    let (step, cover) = match models {
        Ok(m) => m,
        Err(ds) => return refuse(st, ds),
    };
    st.held = step.held.clone();
    st.diags.extend(clock_note(job.clock, &step));
    st.diags.extend(made_note(&step));
    for (name, n) in [
        ("inputs", step.aig.num_inputs()),
        ("gold-register-bits", step.gold.len()),
        ("impl-register-bits", step.imp.len()),
        ("ands", step.aig.num_ands()),
        ("compared-bits", step.compares.len()),
    ] {
        st.counts.push((name.to_owned(), n as u64));
    }
    flush_stats(cx, st);
    // No output bit: nothing to prove. The verdict is `Refused` with `EQV0012`.
    if step.compares.is_empty() {
        return;
    }
    let record = st.record.take();
    let facts = std::mem::take(&mut st.facts);
    let cfg = cones::Config {
        rounds: job.sim_rounds,
        reset_steps: cone_reset_steps(job),
        seed: job.seed,
        conflicts: job.budget.conflicts.unwrap_or(CONE_CONFLICTS),
        record: record.as_ref(),
        facts: &facts,
        search: cones::cover::Search {
            depth: job.bmc_depth,
            budget: cx.bmc_budget(st, "cover-bmc"),
        },
        faults: cx.faults,
    };
    let guard = Guard::start(cx.remaining());
    let hashes = st.input_hashes.clone();
    let mut again: Option<(Model, Model)> = None;
    let mut encode = |stuck: &BTreeSet<RegBitRef>| {
        if again.is_none() {
            again = Some(load_again(cx, &hashes, mapping_rules(cx))?);
        }
        let (gold, imp) = again.as_ref().ok_or_else(changed)?;
        one_step(gold, imp, &spec, &cx.rules, stuck)
            .map_err(|ds| ds.into_iter().next().unwrap_or_else(changed))
    };
    let result = guard.watch(cx.meter, |job| {
        cones::check(&step, cover, &cfg, job, cx.live, &mut encode)
    });
    drop(again);
    let mut found = match result {
        Ok(o) => o,
        Err(stopped) => {
            check_stopped(cx, st, &guard, stopped);
            st.bits = cone_bits(&step, None);
            return;
        }
    };
    if guard.timed_out() {
        // The search for a difference was cut short, and it takes that for an open question.
        report_stop(st, "cones", "equiv.time_s", Some(SearchStop::Time));
    }
    st.sat_calls += 1;
    st.counts.extend(found.counts.iter().cloned());
    st.bits = cone_bits(&step, Some(&found));
    if let Err(d) = write_file(&cx.layout.points(), found.table().as_bytes()) {
        st.diags.push(d);
    }
    put_shows(cx, st, &std::mem::take(&mut found.shows));
    flush_stats(cx, st);
    cone_diagnostics(st, &found);
    reset_edges(st, &step, (&found.needs, found.never), job.reset_steps);
    let proved: Vec<bool> = st
        .bits
        .iter()
        .map(|b| b.status == BitStatus::Proved)
        .collect();
    drop(record);
    // A bit is proved by an accepted certificate only.
    let certificate = std::mem::take(&mut found.certificate);
    let certify =
        |_: &sc_kernel::Job| certify_cones(cx, st, step, certificate, (&proved, &guard.cancelled));
    if proved.contains(&true) && !guard.watch(cx.meter, certify) {
        for b in st.bits.iter_mut().filter(|b| b.status == BitStatus::Proved) {
            b.status = BitStatus::Undecided;
        }
    }
    show_difference(cx, st, &proved, found);
}

/// The clock edges that the registers of the two designs use, for a run with a list of clocks.
fn clock_note(clock: &ClockSpec, step: &Step) -> Option<Diagnostic> {
    if !matches!(clock, ClockSpec::Several(_)) {
        return None;
    }
    let of = |v: &[String]| v.join(", ");
    let events: Vec<String> = step.clocks.events.iter().map(ToString::to_string).collect();
    let mut text = match events.len() {
        0 => "no register is on a clock of the run".to_owned(),
        1 if step.ticks.is_empty() => format!("every step is the clock edge {}", of(&events)),
        1 => format!(
            "a step has the clock edge {} or none: an asynchronous reset needs no edge",
            of(&events)
        ),
        _ => format!(
            "a step is any set of these clock edges, in every order: {}",
            of(&events)
        ),
    };
    if !step.clocks.idle.is_empty() {
        text = format!("{text}; nothing is clocked by {}", of(&step.clocks.idle));
    }
    Some(Diagnostic::new(EQV0040, text))
}

/// The clocks that the designs make, and those of them that only one design has.
fn made_note(step: &Step) -> Vec<Diagnostic> {
    let name = |m: &sc_equiv_model::step::MadeClock| {
        let name = m.names.first().map_or("one without a name", String::as_str);
        match m.side {
            Side::Gold => name.to_owned(),
            Side::Impl => format!("{name} (implementation)"),
        }
    };
    let of = |is_paired: bool| {
        let of = step.made.iter().filter(|m| m.is_paired == is_paired);
        let of = of.filter(|m| m.side == Side::Gold || !is_paired);
        of.map(name).collect::<Vec<String>>()
    };
    let (both, one) = (of(true), of(false));
    let mut out = Vec::new();
    let names = |v: &[String]| first_names(v.iter().map(String::as_str));
    if !both.is_empty() {
        let text = format!("both designs make {} clocks: {}", both.len(), names(&both));
        out.push(Diagnostic::new(EQV0044, text));
    }
    if !one.is_empty() {
        let text = format!(
            "{} made clocks have no clock of the other design that has the same value: {}",
            one.len(),
            names(&one)
        );
        out.push(Diagnostic::new(EQV0045, text));
    }
    out
}

/// Says how often each clock edge has to come in the reset phase of a run with several.
fn reset_edges(st: &mut State, step: &Step, (needs, never): (&[u32], u64), steps: u32) {
    if needs.is_empty() {
        return;
    }
    let events = step.ticks.iter().map(|t| t.event.to_string());
    st.clocks = events.zip(needs.iter().copied()).collect();
    let list: Vec<String> = st.clocks.iter().map(|(e, n)| format!("{e} {n}")).collect();
    let most = needs.iter().copied().max().unwrap_or(0);
    let what = if never == 0 {
        "the register map holds".to_owned()
    } else {
        format!(
            "{never} entries of the register map need an order of the edges or do not hold, and the \
             others hold"
        )
    };
    let mut text = format!(
        "{what} when each clock edge comes this often in the reset phase, in any order: {}; the run \
         assumes {steps} of each",
        list.join(", ")
    );
    if most > steps {
        text = format!("{text}, which is not enough: `equiv.reset_steps` has to be {most}");
    }
    st.diags.push(Diagnostic::new(EQV0041, text));
}

/// Reports why the check ended without a result: the guard, a changed input, a cancelled job or a
/// defect. The claims that had no answer then are in the table of the claims and in a note.
fn check_stopped(cx: &Ctx<'_>, st: &mut State, guard: &Guard, stopped: cones::Stopped) {
    let cones::Stopped { why: d, rows } = stopped;
    if guard.timed_out() {
        report_stop(st, "cones", "equiv.time_s", Some(SearchStop::Time));
    } else if d.code() == EQV0037 {
        refuse(st, vec![d]);
    } else {
        // A defect of an encoder or of a list of bits.
        if [&EQV0034, &sc_equiv_model::codes::EQV0320].contains(&d.code()) {
            st.internal_errors += 1;
        }
        st.diags.push(d);
    }
    if !rows.is_empty() {
        let table = cones::report::table(&rows);
        if let Err(d) = write_file(&cx.layout.points(), table.as_bytes()) {
            st.diags.push(d);
        }
        st.diags.extend(not_proved(&rows));
    }
}

/// Replays the runs that the search for a difference found. Without a difference the message about
/// the mismatch to look at first.
fn show_difference(cx: &Ctx<'_>, st: &mut State, proved: &[bool], found: Outcome) {
    if !found.hunt.trails.is_empty() || found.on_miter {
        cone_difference(cx, st, proved, (&found.hunt.trails, found.on_miter));
    }
    let different = |b: &OutputBit| b.status == BitStatus::Different;
    if let Some(look) = found.look.filter(|_| !st.bits.iter().any(different)) {
        st.diags.push(Diagnostic::new(EQV0038, look));
    }
}

/// Writes the runs from reset that define the compared bits, and the model that they were replayed on.
fn put_shows(cx: &Ctx<'_>, st: &mut State, shows: &Shows) {
    report_stop(st, "cover-bmc", "equiv.bmc_work", shows.stopped);
    if shows.model.is_empty() {
        return;
    }
    put_bytes(st, "cover.aig", &cx.layout.cover(), &shows.model);
    for (run, k) in shows.runs.iter().zip(0..) {
        if let Err(d) = write_file(&cx.layout.cover_run(k), run.as_bytes()) {
            st.internal_errors += 1;
            st.diags.push(d);
        }
    }
    if !shows.unconfirmed.is_empty() {
        st.internal_errors += 1;
        let why = first_names(shows.unconfirmed.iter().map(String::as_str));
        st.diags.push(Diagnostic::new(
            EQV0007,
            format!("a run from reset was not confirmed: {why}"),
        ));
    }
}

/// Whether the checker accepts the proof for the compared bits in `proved`.
/// It reads the step, what its literals are and the certificate from their files.
fn certify_cones(
    cx: &Ctx<'_>,
    st: &mut State,
    step: Step,
    certificate: Certificate,
    (proved, cancel): (&[bool], &std::sync::atomic::AtomicBool),
) -> bool {
    let _phase = cx.live.phase("check");
    let tool = match cx.runner.identify(Tool::Certifaiger) {
        Ok(t) => t,
        Err(d) => {
            st.diags.push(d);
            return false;
        }
    };
    if !st.tools.contains(&tool) {
        st.tools.push(tool.clone());
    }
    let files = [
        cx.layout.cone_step(),
        cx.layout.cone_claims(),
        cx.layout.cone_certificate(),
    ];
    // The two files of the design go to the verdict with their hashes.
    let claims = cones::certify::claims(&step, cone_reset_steps(cx.p));
    let written = claims
        .map_err(|why| Diagnostic::new(EQV0034, why))
        .and_then(|claims| {
            let (mut list, mut cert) = (Vec::new(), Vec::new());
            let made = claims
                .write(&mut list)
                .and_then(|()| certificate.write(&mut cert));
            made.map_err(|e| {
                Diagnostic::new(EQV0013, format!("cannot make the certificate: {e}"))
            })?;
            st.model_hashes
                .push(("step.claims".to_owned(), hash(&list)));
            write_file(&files[1], &list)?;
            write_file(&files[2], &cert)
        });
    if let Err(d) = written {
        st.internal_errors += 1;
        st.diags.push(d);
        return false;
    }
    if !put_model(st, "step.aig", &files[0], &step.aig) {
        return false;
    }
    // The checker reads its own copies.
    drop((step, certificate));
    let checked = crate::cert::check_cones(
        (&tool.path, cx.runner),
        [&files[0], &files[1], &files[2]],
        &cx.layout.checker_log(),
        cx.remaining(),
        (cx.p.budget.jobs.get(), cancel),
        proved,
    );
    match checked {
        Ok(s) => {
            // What is proved rests on the numbers of the checker, not on those of the search.
            for ((_, n), checked) in st.clocks.iter_mut().zip(&s.needs) {
                *n = *checked;
            }
            st.chosen = s.chosen + s.reset_chosen;
            for (name, n) in [
                ("cert-points", s.points),
                ("cert-chosen", s.chosen),
                ("cert-reset-chosen", s.reset_chosen),
                ("cert-reset-claims", s.reset_claims),
                ("cert-facts", s.facts),
                ("cert-on-facts", s.on_facts),
                ("cert-steps", s.steps),
                ("cert-asked", s.asked),
                ("cert-words", s.words),
                ("cert-adders", s.adders),
                ("cert-calls", s.calls),
                ("cert-calls-again", s.again),
            ] {
                st.counts.push((name.to_owned(), n));
            }
            flush_stats(cx, st);
            true
        }
        Err(d) => {
            if is_defect(&d) {
                st.internal_errors += 1;
            }
            st.diags.push(d);
            false
        }
    }
}

/// The steps of the reset phase: none without a clock.
fn cone_reset_steps(job: &Params<'_>) -> u32 {
    if job.clock == &ClockSpec::None {
        0
    } else {
        job.reset_steps
    }
}

/// The compared bits with what the check found; none is proved without a result.
fn cone_bits(step: &sc_equiv_model::step::Step, found: Option<&Outcome>) -> Vec<OutputBit> {
    let refs: Vec<OutputBitRef> = step
        .compares
        .iter()
        .map(|c| OutputBitRef {
            kind: c.kind,
            port: c.port.clone(),
            bit: c.bit.clone(),
        })
        .collect();
    let mut proved = found.map_or_else(|| vec![false; refs.len()], |f| f.proved.clone());
    owned_together(&refs, &mut proved);
    refs.into_iter()
        .enumerate()
        .map(|(k, r)| {
            let (x_steps, sim_steps) = found.map_or((0, 0), |f| f.undefined[k]);
            OutputBit {
                port: r.port,
                bit: r.bit,
                status: if proved[k] {
                    BitStatus::Proved
                } else {
                    BitStatus::Undecided
                },
                cover: match found.map_or(Defined::Unknown, |f| f.defined[k]) {
                    Defined::Somewhere => CoverStatus::Covered,
                    Defined::Never => CoverStatus::Unreachable,
                    Defined::Unknown => CoverStatus::Open,
                },
                x_steps,
                sim_steps,
            }
        })
        .collect()
}

/// The claims that are not proved, with the ones to look at first; `None` when there is none.
fn not_proved(rows: &[cones::report::Row]) -> Option<Diagnostic> {
    let causes = || cones::report::causes(rows);
    let mut by: std::collections::BTreeMap<&str, usize> = std::collections::BTreeMap::new();
    for r in causes() {
        *by.entry(r.status.as_str()).or_default() += 1;
    }
    if by.is_empty() {
        return None;
    }
    let counts: Vec<String> = by.iter().map(|(s, n)| format!("{n} {s}")).collect();
    let first = causes().filter(|r| r.first).count();
    let look = if first == 0 {
        format!(
            "each reads another register bit whose claim is not proved: {}",
            first_names(causes().map(|r| r.name.as_str()))
        )
    } else {
        format!(
            "look first at the {first} that read no other register bit whose claim is not \
             proved: {}",
            first_names(causes().filter(|r| r.first).map(|r| r.name.as_str()))
        )
    };
    Some(Diagnostic::new(
        EQV0033,
        format!("claims that are not proved: {}; {look}", counts.join(", ")),
    ))
}

/// The diagnostics beside the verdict.
fn cone_diagnostics(st: &mut State, found: &Outcome) {
    if let Some(d) = &found.refused {
        st.internal_errors += 1;
        st.diags.push(d.clone());
        return;
    }
    if !found.unconfirmed.is_empty() {
        st.internal_errors += 1;
        st.diags.push(Diagnostic::new(
            EQV0007,
            format!(
                "the values that show a failure do not show it on the step: {}",
                first_names(found.unconfirmed.iter().map(String::as_str))
            ),
        ));
    }
    st.diags.extend(not_proved(&found.rows));
    if !found.left_out.is_empty() {
        let what = first_names(found.left_out.iter().map(String::as_str));
        st.diags.push(Diagnostic::new(
            EQV0039,
            format!("the register map leaves out wrong entries: {what}"),
        ));
    }
    if !found.free.is_empty() {
        st.diags.push(Diagnostic::new(
            EQV0035,
            format!(
                "{} of gold that a cone reads {} no entry in the register map and {} taken as any \
                 value: {}",
                if found.free.len() == 1 {
                    "1 register bit".to_owned()
                } else {
                    format!("{} register bits", found.free.len())
                },
                if found.free.len() == 1 { "has" } else { "have" },
                if found.free.len() == 1 { "is" } else { "are" },
                first_names(found.free.iter().map(String::as_str))
            ),
        ));
    }
}

/// Replays the runs that the search found on the miter, from reset, and checks
/// the start of gold. Only a run that shows a defined gold bit that differs there makes a bit
/// different.
///
/// The miter has the x rail in the registers of gold and the rule of the unpacked aggregates, as
/// the page of the semantics says. The step that the runs come from is stricter: it reads a stored x
/// as one value and merges aggregates bit by bit.
///
/// With `on_miter` the designs make clocks, and the runs are looked for here.
fn cone_difference(
    cx: &Ctx<'_>,
    st: &mut State,
    proved: &[bool],
    (trails, on_miter): (&[Trail], bool),
) {
    let (gold, imp) = match load_again(cx, &st.input_hashes, cx.rules) {
        Ok(models) => models,
        Err(d) => return refuse(st, vec![d]),
    };
    let Some((m, unpaired)) = build_miters(cx, st, &gold, &imp) else {
        return;
    };
    drop((gold, imp));
    // Both list the compared bits in the same order.
    if m.outputs.len() != proved.len() {
        st.internal_errors += 1;
        st.diags.push(Diagnostic::new(
            EQV0034,
            "the miter compares other bits than the claims",
        ));
        return;
    }
    if !put_model(st, "model.aig", &cx.layout.model(), &m.model) {
        return;
    }
    cx.begin("replay");
    let bytes = std::fs::read(cx.layout.model()).unwrap_or_default();
    let read = read_model(&bytes);
    drop(bytes);
    let budget = cx.bmc_budget(st, "replay");
    let mut found = 0;
    let mut replayed = 0u64;
    let mut evaluated = 0u64;
    // The bits that a run showed, but not for every start of gold.
    let mut excused: BTreeSet<usize> = BTreeSet::new();
    let mut runs: Vec<Shown<'_>> = trails.iter().map(Shown::Trail).collect();
    if on_miter {
        runs.extend(runs_on_miter(cx, st, &m, proved));
    }
    for t in &runs {
        // A run is evaluated for the bits that it was found for.
        let is_open = |k: &usize| st.bits[*k].status != BitStatus::Different;
        if found >= DIFFERENT_BITS || !t.bits().iter().any(is_open) {
            continue;
        }
        // With a difference in hand the others are worth less than the time of long runs.
        let cost = t.steps() as u64 * u64::from(m.model.num_vars());
        evaluated += cost;
        if found > 0 && evaluated > MORE_BITS {
            break;
        }
        let mut trace = t.trace(&m);
        let values = sc_equiv_aig::eval(&m.model, &trace);
        // The run was found for its last step.
        let Some(last) = trace.steps.len().checked_sub(1) else {
            continue;
        };
        let mut bads: Vec<usize> = (0..proved.len())
            .filter(|k| !proved[*k] && st.bits[*k].status != BitStatus::Different)
            .filter(|k| values.bad_at(*k, last))
            .collect();
        drop(values);
        replayed += u64::from(!bads.is_empty());
        trace.steps.truncate(last + 1);
        // A few bits at a time, those that no run showed yet first: a run that says nothing for a
        // few seldom does for the others.
        bads.sort_by_key(|k| excused.contains(k));
        let mut misses = 0;
        for bads in bads.chunks(FEW_BITS) {
            let is_enough = found > 0 && evaluated > MORE_BITS;
            if misses == MISSES || found >= DIFFERENT_BITS || is_enough {
                break;
            }
            // Each bit has its own trace, which is replayed.
            evaluated += cost * bads.len() as u64;
            let targets: Vec<u32> = bads
                .iter()
                .map(|k| u32::try_from(*k).unwrap_or(u32::MAX))
                .filter(|&target| {
                    let path = cx.layout.cex(target);
                    let checked = check_one(cx.corrupt, &read, &trace, target, &path);
                    settle(st, checked, &path)
                })
                .collect();
            let pair = (&m, unpaired.as_ref().unwrap_or(&m));
            let refuted = claims_refuted(cx, st, pair, &trace, &targets, &budget);
            let before = found;
            for (&target, refuted) in targets.iter().zip(refuted) {
                if !refuted {
                    excused.insert(target as usize);
                    continue;
                }
                found += 1;
                st.bits[target as usize].status = BitStatus::Different;
                put_views(cx, st, &m, (&trace, target));
            }
            misses += u32::from(found == before);
        }
    }
    // One note for each bit that only runs with a matching start showed.
    let mut named = BTreeSet::new();
    let bits = &st.bits;
    st.diags.retain(|d| {
        let bit = d.message.split('`').nth(1).unwrap_or_default().to_owned();
        let open = bits
            .iter()
            .any(|b| b.bit == bit && b.status != BitStatus::Different);
        *d.code() != EQV0016 || (open && named.insert(bit))
    });
    st.counts.push(("hunt-replayed".to_owned(), replayed));
    flush_claims(cx, st);
    report_stop(st, "claims", "equiv.bmc_work", st.claims.first_stop);
    flush_stats(cx, st);
}

/// The bits that a run from reset shows to be different at most: each has a trace of its
/// own on disk.
const DIFFERENT_BITS: usize = 16;

/// The gates of all runs that are evaluated for more bits than the first ones.
const MORE_BITS: u64 = 1 << 30;

/// The bits of a run that are checked at once, and the times that none of them is confirmed after which
/// the run is left.
const FEW_BITS: usize = 4;
const MISSES: u32 = 2;

/// Looks for runs of the miter that show a difference at a bit that is not proved.
fn runs_on_miter<'a>(cx: &Ctx<'_>, st: &mut State, m: &Miter, proved: &[bool]) -> Vec<Shown<'a>> {
    let open = |k: &usize| !proved[*k] && cones::made::can_show(m, *k);
    let open: Vec<usize> = (0..proved.len()).filter(open).collect();
    let how = (cx.p.reset_steps, cx.p.seed);
    match cones::made::search(m, &open, how, &sc_kernel::Job::new(None)) {
        Ok(of) => {
            let n = of.len() as u64;
            st.counts.push(("hunt-on-miter".to_owned(), n));
            of.into_iter().map(Shown::Run).collect()
        }
        Err(d) => {
            st.diags.push(d);
            Vec::new()
        }
    }
}

/// A run that may show a difference.
enum Shown<'a> {
    /// One of the step.
    Trail(&'a Trail),
    /// One of the miter.
    Run(cones::made::Shown),
}

impl Shown<'_> {
    fn bits(&self) -> &[usize] {
        match self {
            Shown::Trail(t) => &t.shows,
            Shown::Run(r) => &r.bits,
        }
    }

    fn steps(&self) -> usize {
        match self {
            Shown::Trail(t) => t.steps.len(),
            Shown::Run(r) => r.trace.steps.len(),
        }
    }

    fn trace(&self, m: &Miter) -> Trace {
        match self {
            Shown::Trail(t) => miter_trace(m, t),
            Shown::Run(r) => r.trace.clone(),
        }
    }
}

/// The trace of a run of the step on the miter `m`: the inputs by name and place among those of one
/// name, the free values of the implementation by their order, the registers by their bits. What the
/// miter has beside them is 0.
pub(crate) fn miter_trace(m: &Miter, t: &Trail) -> Trace {
    let mut times: std::collections::BTreeMap<&str, usize> = std::collections::BTreeMap::new();
    let at: std::collections::BTreeMap<(&str, usize), usize> = t
        .inputs
        .iter()
        .zip(0..)
        .map(|((n, k), i)| ((n.as_str(), *k), i))
        .collect();
    let frees: std::collections::BTreeMap<u32, usize> =
        m.impl_frees.iter().map(|l| l.var()).zip(0..).collect();
    // Both encodings make the free values of one implementation, so another number is no match.
    let same = frees.len() == t.free.len();
    let mut from: Vec<Option<usize>> = Vec::with_capacity(m.model.num_inputs());
    let mut input_of = std::collections::BTreeMap::new();
    for (i, (name, v)) in m.model.inputs().enumerate() {
        let k = times.entry(name).or_default();
        from.push(match frees.get(&v) {
            Some(at) => t.free.get(*at).filter(|_| same).copied(),
            None => at.get(&(name, *k)).copied(),
        });
        *k += 1;
        input_of.insert(v, i);
    }
    let level_of = |l: Lit| {
        let tick = m.ticks.iter().find(|t| t.level == Some(l))?;
        let of = t.levels.iter().find(|x| x.0 == tick.event.port);
        of.map(|x| x.1)
    };
    let imp: std::collections::BTreeMap<RegBitRef, bool> = t.imp.iter().copied().collect();
    let gold: std::collections::BTreeMap<RegBitRef, bool> = t.gold.iter().copied().collect();
    // The start that a pair of registers shares is an input.
    let start: Vec<(usize, bool)> = m
        .start_inputs
        .iter()
        .filter_map(|(bit, l)| Some((*input_of.get(&l.var())?, *imp.get(bit)? != l.is_negated())))
        .collect();
    let steps = t.steps.iter().map(|row| {
        let mut out: Vec<bool> = from.iter().map(|k| k.is_some_and(|k| row[k])).collect();
        for (i, x) in &start {
            out[*i] = *x;
        }
        out
    });
    let init = m.model.latches().iter().map(|l| {
        let lit = Lit::new(l.var, false);
        let of = m.reg_bits.get(&lit);
        let x = of.and_then(|(side, bit)| match side {
            Side::Gold => gold.get(bit).copied(),
            Side::Impl => imp.get(bit).copied(),
        });
        let x = x.or_else(|| level_of(lit));
        match l.init {
            Init::Zero => false,
            Init::One => true,
            Init::Free => x.unwrap_or(false),
        }
    });
    Trace {
        init: init.collect(),
        steps: steps.collect(),
    }
}

/// The hang guard: it cancels the job when the time of the run is over or
/// the caller cancels. It decides where a run stops, never a result.
struct Guard {
    job: sc_kernel::Job,
    deadline: std::time::Instant,
    late: std::sync::atomic::AtomicBool,
    /// The caller cancelled, for the certificate checker. It has the deadline itself.
    cancelled: std::sync::atomic::AtomicBool,
}

impl Guard {
    #[allow(
        clippy::disallowed_methods,
        reason = "the time limit only decides where a run is stopped, never a result"
    )]
    fn start(time: Duration) -> Guard {
        let now = std::time::Instant::now();
        Guard {
            job: sc_kernel::Job::new(None),
            deadline: now
                .checked_add(time)
                .unwrap_or_else(|| now + Duration::from_hours(24 * 365)),
            late: false.into(),
            cancelled: false.into(),
        }
    }

    /// Runs `f` with a watcher beside it.
    #[allow(
        clippy::disallowed_methods,
        reason = "the watcher only cancels, never gives a result, and the scope joins it"
    )]
    fn watch<R>(&self, meter: &dyn Meter, f: impl FnOnce(&sc_kernel::Job) -> R) -> R {
        let stop = || {
            let late = std::time::Instant::now() >= self.deadline;
            let over = late || meter.check().is_err();
            if over {
                self.late.store(late, std::sync::atomic::Ordering::Relaxed);
                self.cancelled
                    .store(!late, std::sync::atomic::Ordering::Relaxed);
                self.job.cancel();
            }
            over
        };
        // A run without time does nothing, however small it is.
        stop();
        std::thread::scope(|scope| {
            let (done, wait) = std::sync::mpsc::channel::<()>();
            scope.spawn(move || {
                while wait.recv_timeout(Duration::from_millis(20))
                    == Err(std::sync::mpsc::RecvTimeoutError::Timeout)
                {
                    if stop() {
                        return;
                    }
                }
            });
            let r = f(&self.job);
            drop(done);
            r
        })
    }

    fn timed_out(&self) -> bool {
        self.late.load(std::sync::atomic::Ordering::Relaxed)
    }
}

/// The start pairs of rule "paired start": the register pairs by name of `m`
/// (`regpair::register_pairs`, the polarity from the name table) whose latches are register
/// bits of gold and impl with free starts in `m` (a register with an initial value, two-state
/// or not, has no start to share). A gold bit in more than one pair keeps its first.
fn start_pairs(m: &Miter) -> Vec<StartPair> {
    let pairs = register_pairs(&m.model, &m.names, &|id| Some(m.names.is_inverted(id)));
    let free: std::collections::BTreeSet<u32> = m
        .model
        .latches()
        .iter()
        .filter(|l| l.init == Init::Free)
        .map(|l| l.var)
        .collect();
    let mut seen = std::collections::BTreeSet::new();
    let mut out = Vec::new();
    for c in pairs {
        let (g, i, inverted) = match c {
            Candidate::Equal(g, i) => (g, i, false),
            Candidate::Inverse(g, i) => (g, i, true),
            Candidate::Const(..) => continue,
        };
        let (Some(&(Side::Gold, gold)), Some(&(Side::Impl, imp))) =
            (m.reg_bits.get(&g), m.reg_bits.get(&i))
        else {
            continue;
        };
        if !free.contains(&g.var()) || !free.contains(&i.var()) {
            continue;
        }
        if seen.insert(gold) {
            out.push(StartPair {
                gold,
                imp,
                inverted,
            });
        }
    }
    out
}

/// A bit of a three-state port owns two bads, the enable (kind [`BadKind::TristateEnable`])
/// and right after it its value (`miter::build` makes them together): it counts as proved only
/// when both are, so each such pair of `proved` keeps the and of the two. The kind names the
/// enable; no label is read, and an enable is never paired with a bad of another bit.
fn owned_together(outputs: &[OutputBitRef], proved: &mut [bool]) {
    for k in 0..outputs.len().saturating_sub(1) {
        if outputs[k].kind == BadKind::TristateEnable {
            let both = proved[k] && proved[k + 1];
            proved[k] = both;
            proved[k + 1] = both;
        }
    }
}

/// The gates that the starts of gold reach in the unrolled miter at most, 16 bytes each: a check
/// with more is not run, and the bit stays undecided.
const START_GATES: usize = 1 << 25;

/// Rule "paired start", the refutation of the claim: a trace fixes one gold start, so it
/// counts as `different` only when no gold start matches. The check fixes
/// the impl starts and the inputs of the trace, leaves every free gold start free, and asks
/// whether some gold start keeps a bit of the trace equal (its bad of the miter without
/// pairs is false) in every step of the trace. UNSAT confirms the difference of that bit, so
/// it refutes the claim; a difference that needs two bits at once stays undecided; SAT refutes only the pairing
/// (`EQV0016`) and the bit stays undecided; a check that cannot run or stops leaves it
/// undecided. The result is written next to the trace. A miter without a free gold start
/// and without a clock that is read as data needs no check.
///
/// Where a clock is read as data, a register on an edge of that clock can read the level before the edge or the
/// one after it. The check leaves this choice free in every step, for each side. So the bit counts only when it
/// differs for every choice. The same is so for the orders in which made clocks have their edges.
///
/// The bits `targets` of one trace share the unrolling and the solver, with one answer for each.
fn claims_refuted(
    cx: &Ctx<'_>,
    st: &mut State,
    (m, m0): (&Miter, &Miter),
    trace: &Trace,
    targets: &[u32],
    budget: &SearchBudget,
) -> Vec<bool> {
    let none = vec![false; targets.len()];
    let gold_free = m.model.latches().iter().any(|l| {
        l.init == Init::Free
            && matches!(
                m.reg_bits.get(&Lit::new(l.var, false)),
                Some((Side::Gold, _))
            )
    });
    if !gold_free && m.start_inputs.is_empty() && m.races.is_empty() {
        return vec![true; targets.len()];
    }
    // A bit that differs whatever gold chooses, by three values, needs no solver.
    let always = unroll_starts(&mut Ternary, m, m0, trace, targets);
    let always: Vec<bool> = always.map_or_else(
        || none,
        |v| v.into_iter().map(|d| d == Some(true)).collect(),
    );
    let left: Vec<u32> = (targets.iter().zip(&always))
        .filter(|(_, a)| !**a)
        .map(|(t, _)| *t)
        .collect();
    let mut asked = start_answers(cx, st, (m, m0), trace, &left, budget).into_iter();
    targets
        .iter()
        .zip(always)
        .map(|(&target, always)| {
            let r = if always {
                Some(BmcResult::NoneUpTo(0))
            } else {
                asked.next()
            };
            r.is_some_and(|r| settle_start(cx, st, m, (target, trace.steps.len()), &r))
        })
        .collect()
}

/// The answer of [`claims_refuted`] for each of `bits` on a miter without pairs, outside a run.
#[cfg(any(test, feature = "testing"))]
pub(crate) fn is_sure(m: &Miter, trace: &Trace, bits: &[usize]) -> Vec<bool> {
    let targets: Vec<u32> = bits.iter().filter_map(|k| u32::try_from(*k).ok()).collect();
    let budget = SearchBudget {
        conflicts: None,
        work: u64::MAX,
        backstop: Duration::from_hours(1),
    };
    let Some(query) = gold_start_query(m, m, trace, &targets) else {
        return vec![false; bits.len()];
    };
    let (results, _) = covers_counted(&query, 0, &budget);
    { results.iter() }
        .map(|r| matches!(r.1, BmcResult::NoneUpTo(_)))
        .collect()
}

/// Asks the solver whether some gold start keeps the bits `targets` equal over `trace`: a trace in
/// the answer is such a start. No answer at all when the check cannot run.
fn start_answers(
    cx: &Ctx<'_>,
    st: &mut State,
    (m, m0): (&Miter, &Miter),
    trace: &Trace,
    targets: &[u32],
    budget: &SearchBudget,
) -> Vec<BmcResult> {
    if targets.is_empty() {
        return Vec::new();
    }
    let Some(query) = gold_start_query(m, m0, trace, targets) else {
        return Vec::new();
    };
    // All gold start checks of the run share one budget of `bmc_work` units: a check gets what
    // the earlier ones left, and none runs once it is used.
    let Some(budget) = claim_budget(cx.p.budget.bmc_work, st.claims.work, budget) else {
        st.claims.work_stops += 1;
        st.claims.first_stop.get_or_insert(SearchStop::Work);
        flush_claims(cx, st);
        return Vec::new();
    };
    let started = cx.clock.ms();
    let (results, work) = covers_counted(&query, 0, &budget);
    st.sat_calls += 1;
    st.claims.checks += 1;
    st.claims.work += work;
    st.claims.ms += cx.clock.ms().saturating_sub(started);
    if let Some(stop) = first_stop(&results) {
        match stop {
            SearchStop::Work => st.claims.work_stops += 1,
            SearchStop::Time => st.claims.guard_stops += 1,
            SearchStop::Conflicts => st.claims.conflict_stops += 1,
            SearchStop::Cancelled => {}
        }
        st.claims.first_stop.get_or_insert(stop);
    }
    flush_claims(cx, st);
    results.into_iter().map(|r| r.1).collect()
}

/// Writes what the gold start check of bit `target` found next to its trace of `steps` steps, and
/// tells whether the difference is confirmed.
fn settle_start(
    cx: &Ctx<'_>,
    st: &mut State,
    m: &Miter,
    (target, steps): (u32, usize),
    r: &BmcResult,
) -> bool {
    let (refuted, text) = match r {
        BmcResult::NoneUpTo(_) => (
            Some(true),
            format!(
                "no gold start matches the impl start of the trace over its {steps} steps: \
                 the difference is confirmed\n"
            ),
        ),
        BmcResult::Trace(_) => (
            Some(false),
            format!(
                "a gold start matches the impl start of the trace over its {steps} steps: \
                 the gold start of the trace is refuted, not the claim\n"
            ),
        ),
        BmcResult::Stopped(s) => (None, format!("the gold start check stopped: {s:?}\n")),
    };
    let path = cx.layout.cex(target).with_extension("confirm");
    if let Err(d) = write_file(&path, text.as_bytes()) {
        st.diags.push(d);
    }
    if refuted == Some(false) {
        let bit = m
            .outputs
            .get(target as usize)
            .map_or_else(String::new, |o| o.bit.clone());
        st.diags.push(Diagnostic::new(
            EQV0016,
            format!(
                "`{bit}`: the trace differs only for its gold start; another gold start \
                 matches over its {steps} steps, so the bit stays undecided"
            ),
        ));
    }
    refuted == Some(true)
}

/// The budget of the next gold start check: the work the earlier checks left of `total`, and
/// the conflict limit of a call ([`BMC_CONFLICTS`] unless `base` sets one). `None` when the
/// budget is used, so the checks of a run take at most `total` units together plus the unit of
/// the one failed charge that ends the last of them.
fn claim_budget(total: u64, used: u64, base: &SearchBudget) -> Option<SearchBudget> {
    (used < total).then(|| SearchBudget {
        work: total - used,
        conflicts: base.conflicts.or(Some(BMC_CONFLICTS)),
        ..*base
    })
}

/// Records the cost of the gold start checks so far in the counts (`claims-*`, replaced at
/// each call) and flushes the statistics.
fn flush_claims(cx: &Ctx<'_>, st: &mut State) {
    let c = st.claims;
    st.counts.retain(|(n, _)| !n.starts_with("claims-"));
    for (name, v) in [
        ("claims-checked", c.checks),
        ("claims-work", c.work),
        ("claims-work-stops", c.work_stops),
        ("claims-guard-stops", c.guard_stops),
        ("claims-conflict-stops", c.conflict_stops),
        ("claims-ms", c.ms),
    ] {
        st.counts.push((name.to_owned(), v));
    }
    flush_stats(cx, st);
}

/// The gates that the check of the gold start is unrolled with.
trait StartGates {
    type V: Copy;
    fn constant(&mut self, one: bool) -> Self::V;
    /// A value that gold may choose.
    fn free(&mut self) -> Self::V;
    fn not(v: Self::V) -> Self::V;
    fn and(&mut self, x: Self::V, y: Self::V) -> Self::V;
    /// Whether the unrolling is too large to go on.
    fn is_full(&self) -> bool {
        false
    }
}

/// A graph with hashing, where the constants of the trace fold most of the logic.
impl StartGates for Graph {
    type V = Edge;
    fn constant(&mut self, one: bool) -> Edge {
        if one { Edge::TRUE } else { Edge::FALSE }
    }
    fn free(&mut self) -> Edge {
        self.leaf()
    }
    fn not(v: Edge) -> Edge {
        !v
    }
    fn and(&mut self, x: Edge, y: Edge) -> Edge {
        Graph::and(self, x, y)
    }
    fn is_full(&self) -> bool {
        self.len() > START_GATES
    }
}

/// Three values: `None` is a value that depends on what gold chooses, or may do so. So a constant
/// is the value for every choice.
struct Ternary;

impl StartGates for Ternary {
    type V = Option<bool>;
    fn constant(&mut self, one: bool) -> Option<bool> {
        Some(one)
    }
    fn free(&mut self) -> Option<bool> {
        None
    }
    fn not(v: Option<bool>) -> Option<bool> {
        v.map(|v| !v)
    }
    fn and(&mut self, x: Option<bool>, y: Option<bool>) -> Option<bool> {
        match (x, y) {
            (Some(false), _) | (_, Some(false)) => Some(false),
            (Some(true), Some(true)) => Some(true),
            _ => None,
        }
    }
}

/// The combinational graph of the gold start check of [`claims_refuted`]: [`unroll_starts`] as a
/// graph. Bad `k` says that the bad `targets[k]` of `m0` holds in no step.
fn gold_start_query(m: &Miter, m0: &Miter, trace: &Trace, targets: &[u32]) -> Option<Aig> {
    let mut g = Graph::new();
    let differs = unroll_starts(&mut g, m, m0, trace, targets)?;
    let mut b = Aig::builder();
    for e in g.to_aig(&mut b, &differs) {
        b.bad("equal", !e);
    }
    b.finish().ok()
}

/// The miter without pairs `m0` unrolled over the steps of `trace` (a trace of the paired miter
/// `m`), with the inputs and the impl starts of the trace as constants and a value that gold
/// chooses for each free gold start and, in each step, for each gold free value
/// (`Miter::gold_frees`), and for what each side reads where a clock is read at its own edge
/// (`Miter::races`). Gives for each of `targets` whether that bad of `m0` holds in some step, or the choices give no
/// run (`Miter::wrong`).
/// `None` when the inputs or the latches of the two miters do not line up.
#[allow(
    clippy::many_single_char_names,
    reason = "m, g, n, k, l, v: the miter, the gates and indices of one unrolling"
)]
fn unroll_starts<G: StartGates>(
    g: &mut G,
    m: &Miter,
    m0: &Miter,
    trace: &Trace,
    targets: &[u32],
) -> Option<Vec<G::V>> {
    let start_vars: std::collections::BTreeSet<u32> =
        m.start_inputs.values().map(|l| l.var()).collect();
    // The inputs of `m` without the start inputs are the inputs of `m0`, in order.
    let m_inputs: Vec<(usize, &str)> = m
        .model
        .inputs()
        .enumerate()
        .filter(|(_, (_, v))| !start_vars.contains(v))
        .map(|(k, (n, _))| (k, n))
        .collect();
    let plain_inputs: Vec<&str> = m0.model.inputs().map(|(n, _)| n).collect();
    if m_inputs.len() != plain_inputs.len()
        || m_inputs.iter().zip(&plain_inputs).any(|((_, a), b)| a != b)
        || m.model.latches().len() != m0.model.latches().len()
    {
        return None;
    }
    let input_index: std::collections::BTreeMap<u32, usize> = m
        .model
        .inputs()
        .enumerate()
        .map(|(k, (_, v))| (v, k))
        .collect();
    let n = m0.model.num_vars() as usize + 1;
    // Step 0 latch values.
    let mut state: Vec<G::V> = Vec::with_capacity(m0.model.latches().len());
    for (k, l) in m0.model.latches().iter().enumerate() {
        let pos = Lit::new(l.var, false);
        let v = match (l.init, m0.reg_bits.get(&pos)) {
            (Init::Zero, _) => g.constant(false),
            (Init::One, _) => g.constant(true),
            (Init::Free, Some((Side::Gold, _))) => g.free(),
            (Init::Free, Some((Side::Impl, r))) => match m.start_inputs.get(r) {
                Some(s) => {
                    let i = *input_index.get(&s.var())?;
                    g.constant(*trace.steps.first()?.get(i)?)
                }
                None => g.constant(*trace.init.get(k)?),
            },
            (Init::Free, None) => g.constant(*trace.init.get(k)?),
        };
        state.push(v);
    }
    let gold_frees: std::collections::BTreeSet<u32> = { m0.gold_frees.iter().chain(&m0.races) }
        .map(|l| l.var())
        .collect();
    let mut all_equal = vec![g.constant(true); targets.len()];
    // Whether the choices give no run at all: an edge of a made clock without a change.
    let mut is_run = g.constant(true);
    for step in &trace.steps {
        if g.is_full() {
            return None;
        }
        let mut map = vec![g.constant(false); n];
        for (j, (_, var)) in m0.model.inputs().enumerate() {
            let (k, _) = m_inputs[j];
            map[var as usize] = if gold_frees.contains(&var) {
                g.free()
            } else {
                g.constant(*step.get(k)?)
            };
        }
        for (l, v) in m0.model.latches().iter().zip(&state) {
            map[l.var as usize] = *v;
        }
        let get = |map: &[G::V], l: Lit| {
            let v = map[l.var() as usize];
            if l.is_negated() { G::not(v) } else { v }
        };
        for (var, x, y) in m0.model.ands() {
            let (x, y) = (get(&map, x), get(&map, y));
            map[var as usize] = g.and(x, y);
        }
        for (all, target) in all_equal.iter_mut().zip(targets) {
            let (_, bad) = m0.model.bads().get(*target as usize)?;
            let bad = get(&map, *bad);
            *all = g.and(*all, G::not(bad));
        }
        if let Some(wrong) = m0.wrong {
            let wrong = get(&map, wrong);
            is_run = g.and(is_run, G::not(wrong));
        }
        state = m0
            .model
            .latches()
            .iter()
            .map(|l| get(&map, l.next))
            .collect();
    }
    let equal = all_equal.into_iter().map(|all| g.and(all, is_run));
    Some(equal.map(G::not).collect())
}

#[cfg(test)]
mod tests {
    use super::{BadKind, OutputBitRef, owned_together};

    #[test]
    fn liberty_files_with_includes_are_read_and_the_includes_are_inputs() {
        let d = tempfile::tempdir().unwrap();
        let main = d.path().join("main.lib");
        std::fs::write(
            &main,
            "library (t) { delay_model : table_lookup; include_file (cells.lib); }",
        )
        .unwrap();
        let cells = "cell (a) { area : 1.0; pin (A) { direction : input; } pin (Y) { direction : output; function : \"!A\"; } }";
        std::fs::write(d.path().join("cells.lib"), cells).unwrap();
        let mut st = super::State::default();
        let (_, lib) = super::liberty(&[main], &mut st).unwrap().unwrap();
        assert_eq!(lib.cells.len(), 1);
        assert_eq!(lib.cells[0].name, "a");
        let names: Vec<_> = st.input_hashes.iter().map(|(n, _)| n.as_str()).collect();
        assert_eq!(names, ["liberty:main.lib", "liberty:cells.lib"]);
        assert_eq!(st.input_hashes[1].1, super::hash(cells.as_bytes()));
        assert!(st.diags.is_empty(), "{:?}", st.diags);
    }

    #[test]
    fn an_include_is_looked_up_in_the_folder_of_the_including_file_only() {
        let d = tempfile::tempdir().unwrap();
        let sub = d.path().join("sub");
        std::fs::create_dir_all(&sub).unwrap();
        let main = sub.join("main.lib");
        std::fs::write(&main, "library (t) { include_file (up.lib); }").unwrap();
        std::fs::write(d.path().join("up.lib"), "").unwrap();
        let mut st = super::State::default();
        assert!(super::liberty(&[main], &mut st).is_err());
        let e = st
            .diags
            .iter()
            .find(|d| d.code().as_str() == "LIB0019")
            .unwrap();
        assert!(e.message.contains("No such file"), "{}", e.message);
    }

    #[test]
    fn the_gold_start_checks_of_a_run_share_one_work_budget() {
        use sc_equiv_search::SearchBudget;
        use std::time::Duration;
        let base = SearchBudget {
            conflicts: None,
            work: 0,
            backstop: Duration::from_secs(60),
        };
        // Claim after claim takes what it can of the run's budget; the sum never passes it.
        let total = 1_000;
        let mut used = 0;
        let mut ran = 0;
        for claim in 0..50 {
            let Some(b) = super::claim_budget(total, used, &base) else {
                break;
            };
            assert_eq!(b.work, total - used, "claim {claim}");
            assert_eq!(b.conflicts, Some(super::BMC_CONFLICTS));
            used += b.work.min(300);
            ran += 1;
        }
        assert!(used <= total, "{used}");
        assert_eq!(ran, 4);
        // Once the budget is used no claim runs at all.
        assert!(super::claim_budget(total, total, &base).is_none());
        assert!(super::claim_budget(total, total + 1, &base).is_none());
        // The limit of a call is the knob when it is set.
        let own = SearchBudget {
            conflicts: Some(7),
            ..base
        };
        assert_eq!(
            super::claim_budget(total, 0, &own).map(|b| b.conflicts),
            Some(Some(7))
        );
    }

    fn out(port: &str, bit: &str) -> OutputBitRef {
        of_kind(BadKind::Output, port, bit)
    }

    fn of_kind(kind: BadKind, port: &str, bit: &str) -> OutputBitRef {
        OutputBitRef {
            kind,
            port: port.to_owned(),
            bit: bit.to_owned(),
        }
    }

    #[test]
    fn a_three_state_bit_is_proved_only_with_its_enable() {
        let outs = [
            of_kind(BadKind::TristateEnable, "q", "q[0].en"),
            out("q", "q[0]"),
            of_kind(BadKind::TristateEnable, "q", "q[1].en"),
            out("q", "q[1]"),
            out("y", "y"),
        ];
        let mut p = vec![true, false, true, true, true];
        owned_together(&outs, &mut p);
        assert_eq!(p, vec![false, false, true, true, true]);
        let mut p = vec![false, true, false, false, false];
        owned_together(&outs, &mut p);
        assert_eq!(p, vec![false; 5]);
    }

    #[test]
    fn escaped_names_are_classified_by_kind_not_by_label() {
        // A port named `inst:b` is an output; a port whose bits end in `.en` is no enable.
        let outs = [
            out("inst:b", "inst:b"),
            out("side:a", "side:a"),
            out("q", "q.en"),
            out("q", "q"),
        ];
        let mut p = vec![true, true, true, false];
        owned_together(&outs, &mut p);
        assert_eq!(p, vec![true, true, true, false]);
        // The last enable of the outputs has no partner; it is never paired with the bad after
        // them.
        let outs = [out("y", "y"), of_kind(BadKind::TristateEnable, "q", "q.en")];
        let mut p = vec![true, true];
        owned_together(&outs, &mut p);
        assert_eq!(p, vec![true, true]);
    }

    /// A hand-made miter without pairs. Bad 0 is the input `in`: an output bit that differs whenever `in`
    /// is 1, whatever the gold start. Bads 1 and 2 are the free gold start `g` and its complement. The
    /// impl latch `i` has a free start.
    fn start_miter() -> sc_equiv_model::miter::Miter {
        use sc_equiv_aig::names::{NameTable, RailMap};
        use sc_equiv_model::miter::{Miter, RegBitRef};
        let mut b = sc_equiv_aig::Aig::builder();
        let input = b.input("in");
        let gold = b.latch("g", sc_equiv_aig::Init::Free);
        let imp = b.latch("i", sc_equiv_aig::Init::Free);
        let (gl, il) = (b.latch_lit(gold), b.latch_lit(imp));
        b.set_next(gold, gl);
        b.set_next(imp, il);
        b.bad("size", input);
        b.bad("start", gl);
        b.bad("complement", !gl);
        let model = b.finish().unwrap();
        let cover = model.clone();
        let mut reg_bits = std::collections::BTreeMap::new();
        let bit = RegBitRef { reg: 0, bit: 0 };
        reg_bits.insert(gl, (sc_equiv_aig::Side::Gold, bit));
        reg_bits.insert(il, (sc_equiv_aig::Side::Impl, bit));
        Miter {
            ticks: Vec::new(),
            wrong: None,
            made_edges: vec![],
            idle: 0,
            model,
            cover,
            first: None,
            outputs: ["size", "start", "complement"].map(|n| out(n, n)).into(),
            names: NameTable::default(),
            rails: RailMap::default(),
            reg_bits,
            start_inputs: std::collections::BTreeMap::new(),
            gold_frees: vec![],
            races: vec![],
            impl_frees: vec![],
            gold_reg_origins: vec![],
            held: sc_equiv_model::miter::Held::default(),
            reset_inputs: vec![],
        }
    }

    /// The trace of [`start_miter`] with the impl start 1, the gold start 0 and one step with `in`.
    fn start_trace(input: bool) -> sc_equiv_aig::Trace {
        sc_equiv_aig::Trace {
            init: vec![false, true],
            steps: vec![vec![input]],
        }
    }

    /// Bad 0 has no start that keeps it equal: a difference. Bads 1 and 2 have one each, and no start
    /// does it for both. Each bit is asked for a start of its own, so none of the two is different.
    #[test]
    fn each_bit_is_asked_for_a_start_of_its_own() {
        let m = start_miter();
        let q = super::gold_start_query(&m, &m, &start_trace(true), &[0, 1, 2]).unwrap();
        // One free input for the one gold start.
        assert_eq!(q.inputs().count(), 1);
        let equal = |start| {
            let t = sc_equiv_aig::Trace {
                init: vec![],
                steps: vec![vec![start]],
            };
            let v = sc_equiv_aig::eval(&q, &t);
            [0, 1, 2].map(|k| v.bad_at(k, 0))
        };
        assert_eq!(equal(false), [false, true, false]);
        assert_eq!(equal(true), [false, false, true]);
    }

    /// Three values say that a bit differs only where it does for every gold start, and they do say it
    /// where no start is read.
    #[test]
    fn three_values_confirm_only_what_every_start_does() {
        let m = start_miter();
        let always = |input, target| {
            let t = start_trace(input);
            super::unroll_starts(&mut super::Ternary, &m, &m, &t, &[target]).unwrap()[0]
        };
        assert_eq!(always(true, 0), Some(true));
        assert_eq!(always(false, 0), Some(false));
        assert_eq!(always(true, 1), None);
        assert_eq!(always(true, 2), None);
    }
}
