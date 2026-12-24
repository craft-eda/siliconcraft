//! The run API: inputs, steps and outputs of one equivalence run in frontend mode or netlist
//! mode.
//!
//! [`run_frontend`] reads the recorded slang AST of the gold design and the Word IR text of the
//! implementation, maps both onto the model, builds the miter and the cover model and searches:
//! name pairs and simulation give candidate lemmas, induction keeps the inductive ones.
//! [`run_netlist`] takes the same gold design and a gate-level Verilog netlist as the
//! implementation, read by `sc_verilog::read` and mapped with the cells and the
//! combinational dependencies of the Liberty files (which are required); its candidate lemmas
//! add the register pairs by name (`seed_candidates`). Every other step is shared. When the
//! lemmas prove every bad the run writes the witness and asks the pinned certifaiger about
//! `model.aig`; when they prove some bads only, it writes `model-partial.aig` (the cone of
//! influence of those bads in `model.aig`, `cone.rs`) and a witness for those, and asks about
//! that file. A bit is proved only by an accepted certificate that covers its bad. Otherwise
//! bounded model checking looks for a counterexample for the bads that are not proved, and every
//! trace is replayed on the model before it counts. The covers get the same treatment: a bit
//! needs a checked cover trace, and a target without one is vacuous only if induction proves it
//! unreachable.
//!
//! Nothing here decides: the search is untrusted, the certificate and the trace check decide.
//! A bit is `Proved` only with `CertOutcome::Accepted`; a status of the run is `Equivalent`
//! only if every bit is proved and covered (`Verdict::new`).
//!
//! # Cost
//!
//! Besides the mapping, the miter and the search, each of which states its own cost: one pass
//! over the AIG to write each of `model.aig`, `cover.aig` and `witness.aig`; one restriction
//! of the AIG to the unproved bads and one to the uncovered targets (`O(size)` each, not one per
//! target, because the targets share an unrolling); sorting and de-duplicating the candidate
//! lemmas, `O(n log n)`. The search crates are single threaded and deterministic, so the
//! verdict does not depend on `Budget::jobs`. Each search has a budget of work units
//! (`Budget::induct_work` for an induction, `Budget::bmc_work` for a bounded search), so where
//! a search stops depends on the input and never on the host. The wall time of the run
//! (`Budget::time`) is the hang guard of the whole run and of the processes it starts; the
//! searches do not split it.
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
use sc_equiv_aig::aig::Node;
use sc_equiv_aig::{
    Aig, Form, Init, LatchId, Lit, NameTable, RailMap, Side, Trace, eval, write_trace,
};
use sc_equiv_model::blast::mul::MulArch;
pub use sc_equiv_model::cells::BlackBoxEntry;
use sc_equiv_model::cells::{CellLib, from_liberty};
use sc_equiv_model::facts::{FactKind, Facts};
use sc_equiv_model::ir::{Level, Model};
use sc_equiv_model::miter::{
    BadKind, Cover, Miter, MiterSpec, OutputBitRef, RegBitRef, SideConditionBad, StartPair, build,
};
use sc_equiv_model::rules::{Rules, ValueRail};
use sc_equiv_model::seq::ClockSpec;
use sc_equiv_model::step::one_step;
use sc_equiv_model::verify::verify;
use sc_equiv_search::bmc::{BmcProgress, BmcResult, covers_observed};
use sc_equiv_search::candidate::Candidate;
use sc_equiv_search::cover::{CoverParams, Simulation};
use sc_equiv_search::induct::{
    Induction, Progress, Row, StepCheck, induct_covered_on, induct_with_on,
};
use sc_equiv_search::names::name_pairs;
use sc_equiv_search::prune::{Reduced, zero_latches};
use sc_equiv_search::regpair::{register_pairs, seeds_with_record_on};
use sc_equiv_search::signature::{SimScope, candidates_on};
use sc_equiv_search::simulate::SimCache;
use sc_equiv_search::witness::{Extras, witness_with};
use sc_equiv_search::xrate::x_rate_from;
use sc_equiv_search::{SearchBudget, SearchStop};

use crate::budget::{Budget, Meter};
use crate::cert::check;
use crate::codes::{
    EQV0005, EQV0006, EQV0007, EQV0008, EQV0010, EQV0013, EQV0014, EQV0015, EQV0016, EQV0017,
    EQV0018, EQV0020, EQV0021, EQV0022, EQV0023, EQV0025, EQV0026, EQV0027, EQV0033, EQV0034,
    EQV0035, EQV0037, EQV0038,
};
use crate::cone;
use crate::cones;
use crate::cones::cover::Shows;
use crate::cones::graph::{Edge, Graph};
use crate::cones::hunt::Trail;
use crate::cones::report::{Defined, Outcome, first_names};
use crate::outputs::{Layout, write_file};
use crate::ric3::Answer;
use crate::runner::{Limits, Runner, Tool, ToolIdentity};
use crate::verdict::{
    BitStatus, CoverStatus, OutputBit, Stats, Verdict, diagnostics as verdict_diagnostics,
};
use sc_equiv_cert::cones::file::Certificate;
use sc_equiv_model::step::Step;

/// The steps of each simulation round of the cover rows and the x rate.
const SIM_STEPS: u32 = 16;

/// The steps of the second run of the candidate simulation, the one with the reset inputs held
/// inactive after the reset phase (the first run has `SIM_STEPS` and draws them at random).
/// Our own value, measured (design page "Search").
const HELD_STEPS: u32 = 512;

/// The cache of the candidate simulations: with the reset inputs of the miter held in a second
/// run (a miter without a listed reset has no second run).
fn hold_of(m: &Miter, reset_steps: u32) -> SimCache {
    if m.reset_inputs.is_empty() {
        return SimCache::new();
    }
    SimCache::held(sc_equiv_search::simulate::Hold {
        resets: m.reset_inputs.clone(),
        reset_steps: reset_steps as usize,
        steps: HELD_STEPS,
    })
}

/// The share of the time left that rIC3 may take: the certificate check, the bounded search
/// and the covers keep the rest.
const RIC3_SHARE: (u32, u32) = (3, 5);

/// The conflicts of one step call of the induction (`StepCheck::Each`) when the budget of the
/// run sets none: a call that needs more drops its item, as the conflict limit of the
/// signal correspondence in \[@mishchenko08\] does.
const STEP_CONFLICTS: u64 = 1000;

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
    /// The nodes the simulation candidates relate: latches only (the default), or gates too.
    pub sim_scope: SimScope,
    /// The engine of the proof (`equiv.engine`).
    pub engine: Engine,
    /// The certificate checker (`equiv.checker`).
    pub checker: Checker,
    /// The architecture the gold model builds `*` in (`equiv.gold_mul`). It changes the
    /// structure of the gold model, never its function.
    pub gold_mul: MulArch,
    /// The input ports held constant (`equiv.constants`, see `MiterSpec::constants`).
    pub constants: Vec<(String, bool)>,
    /// The outputs of the implementation left out (`equiv.ignore_outputs`, see
    /// `MiterSpec::ignored_outputs`).
    pub ignored_outputs: Vec<String>,
    /// The folder of the log of the sweep calls (`equiv.sweep_log`), if any: a diagnostic that
    /// changes no result (see `sweep_log`).
    pub sweep_log: Option<PathBuf>,
}

/// The phases of a run, in the order they begin. A run opens `read` first and then, as far as
/// it gets, the others in this order: `miter` after both designs are mapped, `induct` for the
/// lemmas, `cert` when they prove every bad, `ric3` for the run of rIC3 (engines `ric3` and
/// `both`), `cert` again when rIC3 answers that every bad holds, `bmc` for the counterexample
/// search, `cover` for the cover traces. The engine `cones` opens `cones` after `read`, then
/// `miter` and `replay` when its search found a run.
pub const PHASES: &[&str] = &[
    "read", "cones", "miter", "induct", "cert", "ric3", "bmc", "cover", "replay",
];

/// The phases a run opens only as far as it gets: every phase after `read`, then the steps
/// inside them ([`SUB_PHASES`]).
pub const OPTIONAL_PHASES: &[&str] = &[
    "cones",
    "miter",
    "induct",
    "cert",
    "ric3",
    "bmc",
    "cover",
    "gold",
    "impl",
    "write",
    "x-rate",
    "sim-model",
    "prune",
    "candidates",
    "bmc-search",
    "bmc-claims",
    "cover-bmc-search",
    "cover-induct",
    "step",
    "cover-model",
    "map",
    "points",
    "base",
    "last",
    "defined",
    "hunt",
    "check",
    "replay",
];

/// The steps inside a phase, which a run opens nested in it when it reaches them: `gold` and
/// `impl` (the two reads of a netlist run), `write` and `x-rate` (the models and the
/// simulation before the proof), `sim-model` (the kernel model of an AIG, inside `x-rate` and
/// `candidates`), `prune` and `candidates` (of the induction), `bmc-search` and
/// `bmc-claims` (of the counterexample search), `cover-bmc-search` and `cover-induct` (of
/// the cover traces) and `step`, `cover-model`, `map`, `points`, `base`, `last`, `defined`, `hunt` and
/// `check`
/// (of the engine `cones`).
pub const SUB_PHASES: &[&str] = &[
    "gold",
    "impl",
    "write",
    "x-rate",
    "sim-model",
    "prune",
    "candidates",
    "bmc-search",
    "bmc-claims",
    "cover-bmc-search",
    "cover-induct",
    "step",
    "cover-model",
    "map",
    "points",
    "base",
    "last",
    "defined",
    "hunt",
    "check",
];

/// The engine of the proof. The certificate check decides in every case.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Engine {
    /// Our induction: the name and register pairs, then the simulation candidates.
    Induct,
    /// rIC3 alone on `model.aig`.
    Ric3,
    /// Our induction on the name and register pairs alone, then rIC3 when that does not
    /// prove every bad.
    Both,
    /// One claim of one step for each cone, with a fixed register map, on the shared proof engine
    /// (`cones`). Its certificate has a form and a checker of its own (`sc_equiv_cert::cones`).
    Cones,
}

impl Engine {
    /// The value of the knob `equiv.engine`.
    #[must_use]
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Induct => "induct",
            Self::Ric3 => "ric3",
            Self::Both => "both",
            Self::Cones => "cones",
        }
    }

    /// The engine of a knob value, `None` for an unknown one.
    #[must_use]
    pub fn from_name(name: &str) -> Option<Self> {
        match name {
            "induct" => Some(Self::Induct),
            "ric3" => Some(Self::Ric3),
            "both" => Some(Self::Both),
            "cones" => Some(Self::Cones),
            _ => None,
        }
    }
}

/// The certificate checker that decides a proof.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum Checker {
    /// The pinned certifaiger, unmodified (the independent oracle of the agreement tests).
    Certifaiger,
    /// The own split checker of `sc-equiv-cert`, with the `CaDiCaL` and lrat-trim of the
    /// pinned certifaiger. The default.
    #[default]
    Own,
}

impl Checker {
    /// The value of the knob `equiv.checker`.
    #[must_use]
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Certifaiger => "certifaiger",
            Self::Own => "own",
        }
    }

    /// The checker of a knob value, `None` for an unknown one.
    #[must_use]
    pub fn from_name(name: &str) -> Option<Self> {
        match name {
            "certifaiger" => Some(Self::Certifaiger),
            "own" => Some(Self::Own),
            _ => None,
        }
    }
}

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
    /// The modules of the gold RTL that stand for library cells (`black_boxes` of
    /// `elaborate`). The cells are not modelled: their inputs are properties and their
    /// outputs are shared by both sides.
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
    /// The nodes the simulation candidates relate: latches only (the default), or gates too.
    pub sim_scope: SimScope,
    /// The engine of the proof (`equiv.engine`).
    pub engine: Engine,
    /// The certificate checker (`equiv.checker`).
    pub checker: Checker,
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
    /// The folder of the log of the sweep calls (`equiv.sweep_log`), if any: a diagnostic that
    /// changes no result (see `sweep_log`).
    pub sweep_log: Option<PathBuf>,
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
    black_boxes: &'a [BlackBoxEntry],
    run_dir: &'a Path,
    budget: &'a Budget,
    sim_rounds: u32,
    bmc_depth: u32,
    x_rate_limit: (u64, u64),
    seed: u64,
    unroll_cap: u32,
    sim_scope: SimScope,
    engine: Engine,
    checker: Checker,
    gold_mul: MulArch,
    record: Option<&'a Path>,
    constants: &'a [(String, bool)],
    ignored_outputs: &'a [String],
    sweep_log: Option<&'a Path>,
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
            black_boxes: &[],
            run_dir: &j.run_dir,
            budget: &j.budget,
            sim_rounds: j.sim_rounds,
            bmc_depth: j.bmc_depth,
            x_rate_limit: j.x_rate_limit,
            seed: j.seed,
            unroll_cap: j.unroll_cap,
            sim_scope: j.sim_scope,
            engine: j.engine,
            checker: j.checker,
            gold_mul: j.gold_mul,
            record: None,
            constants: &j.constants,
            ignored_outputs: &j.ignored_outputs,
            sweep_log: j.sweep_log.as_deref(),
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
            black_boxes: &j.black_boxes,
            run_dir: &j.run_dir,
            budget: &j.budget,
            sim_rounds: j.sim_rounds,
            bmc_depth: j.bmc_depth,
            x_rate_limit: j.x_rate_limit,
            seed: j.seed,
            unroll_cap: j.unroll_cap,
            sim_scope: j.sim_scope,
            engine: j.engine,
            checker: j.checker,
            gold_mul: j.gold_mul,
            record: j.record.as_deref(),
            constants: &j.constants,
            ignored_outputs: &j.ignored_outputs,
            sweep_log: j.sweep_log.as_deref(),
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

/// Latches a test takes as 0 in the search besides the ones the fixed point finds.
type ForceZero = fn(&Aig) -> Vec<LatchId>;

/// Where a test reaches into a run. A run of a user has none of them.
#[derive(Clone, Copy, Default)]
struct Seams<'a> {
    /// Changes the text of every trace before the trace check reads it.
    corrupt: Option<fn(String) -> String>,
    force_zero: Option<ForceZero>,
    /// The seeded errors of the engine `cones`.
    faults: &'a [cones::Fault],
}

/// [`run_frontend_with_rules`] where the search also takes the latches `force` names as 0: a
/// test of the checks behind the pruned search, which must catch a wrong prune (the trace check
/// a wrong trace, the certificate check a wrong lemma).
#[cfg(any(test, feature = "testing"))]
#[must_use]
pub fn run_frontend_forcing_zeros(
    job: &FrontendJob,
    runner: &dyn Runner,
    meter: &dyn Meter,
    rules: &Rules,
    force: ForceZero,
) -> Report {
    run(
        &Params::frontend(job),
        runner,
        meter,
        *rules,
        &Live::none(),
        Seams {
            force_zero: Some(force),
            ..Seams::default()
        },
    )
}

/// [`run_netlist_with_rules`] of the engine `cones` with seeded errors of its register map or of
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
        // Only the bounded searches stop on a conflict limit (EQV0022 means that); a step call of
        // an induction that runs out is an answer, not a stop.
        Some(SearchStop::Conflicts) if !phase.contains("induct") => {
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
    accepted: bool,
    input_hashes: Vec<(String, String)>,
    model_hashes: Vec<(String, String)>,
    tools: Vec<ToolIdentity>,
    counts: Vec<(String, u64)>,
    /// The claims of the engine `cones` that rest on chosen values, by the checker.
    chosen: u64,
    /// The text of `register-unmatched.txt`, set when the candidates of a netlist run are made.
    register_unmatched: Option<String>,
    /// The record file of the run (`equiv-record`), read with the netlist.
    record: Option<sc_equiv_search::record::Record>,
    sat_calls: u64,
    /// The gold start checks of the claims (`claim_refuted`): how many ran, the work units
    /// they used, how many stopped on their work budget or on the hang guard, and their wall
    /// time in milliseconds.
    claims: ClaimStats,
    /// The facts the RTL mapping read off the gold source, for the search.
    facts: sc_equiv_model::facts::Facts,
    /// For each side-condition bad of the miter (`Miter::side_conditions`, same order): the first
    /// replayed trace in which it holds. A refused side condition.
    side_hits: Vec<Option<SideHit>>,
    /// The first difference of the wires of the two designs (`EQV0350`): the verdict is
    /// `different` whatever the logic check says.
    wire_diff: Option<Diagnostic>,
    /// The held inputs and the ports left out of the miter, for the verdict.
    held: sc_equiv_model::miter::Held,
}

/// A trace that shows a side-condition bad: the condition fires.
#[derive(Clone, Debug, PartialEq, Eq)]
struct SideHit {
    /// The first step of the trace in which the bad holds.
    step: usize,
    /// The file name of the trace, below `equiv/cex/`.
    trace: String,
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
    force_zero: Option<ForceZero>,
    /// Seeded errors of the engine `cones`, for its tests.
    faults: &'a [cones::Fault],
}

impl Ctx<'_> {
    /// Ends the open phase and opens `name`.
    fn begin(&self, name: &'static str) {
        *self.slot.borrow_mut() = None;
        *self.slot.borrow_mut() = Some(self.live.phase(name));
    }

    /// The step check of the inductions: one call per item with the conflicts of the budget,
    /// or [`STEP_CONFLICTS`].
    fn step_check(&self) -> StepCheck {
        StepCheck::Each {
            conflicts: self.p.budget.conflicts.unwrap_or(STEP_CONFLICTS),
            lanes: true,
        }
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
            rounds: u32::MAX,
        }
    }

    /// The wall time of a process the run starts for a phase: the share `num / den` of the
    /// time left, so a process that runs out of time leaves time for the phases after it. It
    /// is recorded in the counts as `budget-<phase>-ms`. Such a process (rIC3) cannot report
    /// work, so its stop point depends on the host.
    fn process_time(&self, st: &mut State, phase: &str, (num, den): (u32, u32)) -> Duration {
        let time = (self.remaining() / den.max(1)).saturating_mul(num);
        st.counts.push((
            format!("budget-{phase}-ms"),
            u64::try_from(time.as_millis()).unwrap_or(u64::MAX),
        ));
        time
    }
}

fn hash(bytes: &[u8]) -> String {
    blake3::hash(bytes).to_hex().to_string()
}

fn file_name(p: &Path) -> String {
    p.file_name()
        .map_or_else(|| "?".to_owned(), |n| n.to_string_lossy().into_owned())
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
        // The induction keeps fewer lemmas on the two-valued rail, see `ValueRail::KnownBits`; the
        // engine `cones` sets its own rail.
        rules: rules
            .with_mul(job.gold_mul)
            .with_value_rail(ValueRail::KnownBits),
        layout: Layout::new(job.run_dir),
        clock: Clock::start(),
        corrupt: seams.corrupt,
        live,
        slot: RefCell::new(None),
        force_zero: seams.force_zero,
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
    .with_chosen(st.chosen);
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

/// One line of `rounds.jsonl` for a row of an induction loop. The counters come first and are
/// the same at every thread count; the times (`ms`, `slowest_call_us`) come last.
fn row_line(row: &Row) -> String {
    match row {
        Row::Round(r) => format!(
            "{{\"row\":\"round\",\"loop\":{},\"round\":{},\"candidates\":{},\"sat_calls\":{},\"sweep_calls\":{},\"sweep_conflicts\":{},\"sweep_unsat\":{},\"sweep_sat\":{},\"sweep_exhausted\":{},\"kept_unsat\":{},\"kept_sat\":{},\"sat\":{},\"drops\":{},\"replayed\":{},\"replay_work\":{},\"kept\":{},\"cut\":{},\"ms\":{},\"slowest_call_us\":{}}}\n",
            r.loop_no,
            r.round,
            r.candidates,
            r.sat_calls,
            r.sweep_calls,
            r.sweep_conflicts,
            r.sweep_unsat,
            r.sweep_sat,
            r.sweep_exhausted,
            r.kept_unsat,
            r.kept_sat,
            r.sat,
            r.drops,
            r.replayed,
            r.replay_work,
            r.kept,
            r.cut,
            r.ms,
            r.slowest_call_us
        ),
        Row::Drop(_) => String::new(),
        Row::Phase(p) => format!(
            "{{\"row\":\"phase\",\"loop\":{},\"round\":{},\"reset\":{},\"kind\":\"{}\",\"group\":{},\"groups\":{},\"group_vars\":{},\"hyps\":{},\"calls\":{},\"sat\":{},\"exhausted\":{},\"unsat\":{},\"solver_vars_max\":{},\"conflicts_unsat\":{},\"conflicts_sat\":{},\"conflicts_exhausted\":{},\"kept_unsat\":{},\"kept_sat\":{},\"drops\":{},\"retries\":{},\"refines\":{},\"merges\":{},\"ands\":{},\"swept\":{},\"ms\":{},\"slowest_call_us\":{}}}\n",
            p.loop_no,
            p.round,
            p.reset,
            p.kind,
            p.group,
            p.groups,
            p.group_vars,
            p.hyps,
            p.calls,
            p.sat,
            p.exhausted,
            p.unsat,
            p.solver_vars_max,
            p.conflicts_unsat,
            p.conflicts_sat,
            p.conflicts_exhausted,
            p.kept_unsat,
            p.kept_sat,
            p.drops,
            p.retries,
            p.refines,
            p.merges,
            p.ands,
            p.swept,
            p.ms,
            p.slowest_call_us
        ),
    }
}

/// Appends the row to `rounds.jsonl`. The rows are bounded by the rounds and the items (one
/// per phase and per `PHASE_ROW_CALLS` calls), not by the run time. Best effort, like
/// `flush_stats`: a failed write is ignored.
fn append_row(path: &Path, row: &Row) {
    use std::io::Write;
    if matches!(row, Row::Drop(_)) {
        return;
    }
    if let Some(dir) = path.parent() {
        let _ = std::fs::create_dir_all(dir);
    }
    if let Ok(mut f) = std::fs::OpenOptions::new()
        .create(true)
        .append(true)
        .open(path)
    {
        let _ = f.write_all(row_line(row).as_bytes());
    }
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
    } else if n.unknown_kind + n.bad_name + n.bad_value > 0 {
        st.diags.push(Diagnostic::new(
            EQV0027,
            format!(
                "the record {} has lines that are ignored: {} with an unknown kind, {} with a bad name, {} with a bad value",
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

/// Reads and maps both designs. `None` after a refusal (already recorded).
///
/// `rules` are the rules of the RTL mapping.
fn load(cx: &Ctx<'_>, st: &mut State, rules: Rules) -> Option<(Model, Model)> {
    let job = cx.p;
    st.input_hashes.push(("ast".to_owned(), hash(job.ast_json)));
    st.input_hashes
        .push(("bundle".to_owned(), job.bundle_hash.to_owned()));
    st.input_hashes.push((
        "black_boxes".to_owned(),
        hash(format!("{:?}", job.black_boxes).as_bytes()),
    ));
    let libs = liberty(job.liberty, st).ok()?.map(|(cells, lib)| {
        let deps = sc_equiv_net::CellDeps::from_liberty(&lib);
        let targets = lib.cells.iter().map(|c| deps.target(&c.name));
        let cells = cells
            .with_black_boxes(job.black_boxes.to_vec())
            .with_targets(targets);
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
                    sc_equiv_net::map_netlist_with(&nl, job.top, &cells, &deps, &cx.rules)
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
/// claimed bad property of the model file `model` to hold in its last step.
fn check_trace(model: &TraceModel, trace: &str, claim: Claim) -> Result<(), String> {
    use sc_equiv_aig::trace::{Claim as C, TraceVerdict};
    let claim = match claim {
        Claim::Bad(i) => C::Bad(i),
        Claim::Cover(i) => C::Cover(i),
    };
    match model.check(trace, claim) {
        Ok(TraceVerdict::Confirmed { .. }) => Ok(()),
        Ok(TraceVerdict::NotReached) => {
            Err("the property does not hold in the last step".to_owned())
        }
        Err(e) => Err(e.to_string()),
    }
}

/// The model file of a claim, read once: the read-only graph the replays share, or the text of
/// the error that every replay against it reports.
type ReadModel = Result<TraceModel, String>;

fn read_model(model: &[u8]) -> ReadModel {
    TraceModel::read(model).map_err(|e| e.to_string())
}

/// The claim a trace makes about the file it is checked against.
#[derive(Clone, Copy)]
enum Claim {
    /// Bad `i` of `model.aig` holds in the last step.
    Bad(u32),
    /// Target `i` of `cover.aig` holds in the last step.
    Cover(u32),
}

/// A trace of the search, written, read back and replayed. `Some(text)` only for a trace that
/// the check confirms; an unconfirmed one is `EQV0007` and an internal error.
fn confirmed(
    cx: &Ctx<'_>,
    st: &mut State,
    model: &[u8],
    trace: &Trace,
    claim: Claim,
    path: &Path,
) -> Option<String> {
    confirmed_from(cx, st, model, trace, claim, path, Source::Search)
}

/// Where a trace comes from.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Source {
    /// Our own search: a trace that fails the replay is an internal error (`EQV0007`).
    Search,
    /// rIC3, an untrusted engine: a trace that fails the replay is a note (`EQV0017`) and the
    /// bit stays undecided.
    Ric3,
}

/// [`confirmed`] for a trace of `source`.
fn confirmed_from(
    cx: &Ctx<'_>,
    st: &mut State,
    model: &[u8],
    trace: &Trace,
    claim: Claim,
    path: &Path,
    source: Source,
) -> Option<String> {
    let read = read_model(model);
    let checked = check_one(cx.corrupt, &read, trace, claim, path);
    settle(st, checked, path, source)
}

/// What the check of one trace found, and the write of its file.
struct Checked {
    text: String,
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
    claim: Claim,
    path: &Path,
) -> Checked {
    let (Claim::Bad(index) | Claim::Cover(index)) = claim;
    let mut buf = Vec::new();
    let text = match write_trace(trace, &[index as usize], &mut buf) {
        Ok(()) => String::from_utf8_lossy(&buf).into_owned(),
        Err(e) => unreachable!("a write into a vector: {e}"),
    };
    let text = corrupt.map_or(text.clone(), |f| f(text));
    let result = match model {
        Ok(m) => check_trace(m, &text, claim),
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
    Checked {
        text,
        result,
        written,
    }
}

/// The diagnostics and counts of a [`Checked`], in the order the caller settles them.
fn settle(st: &mut State, c: Checked, path: &Path, source: Source) -> Option<String> {
    if let Err(d) = c.written {
        st.internal_errors += 1;
        st.diags.push(d);
    }
    match c.result {
        Ok(()) => Some(c.text),
        Err(why) if source == Source::Ric3 => {
            st.diags.push(Diagnostic::new(
                EQV0017,
                format!(
                    "the witness of rIC3 for {} was not confirmed: {why}",
                    file_name(path)
                ),
            ));
            None
        }
        Err(why) => {
            st.internal_errors += 1;
            st.diags.push(Diagnostic::new(
                EQV0007,
                format!("the trace for {} was not confirmed: {why}", file_name(path)),
            ));
            None
        }
    }
}

/// The waveform of a counterexample: the inputs, the declared register bits of both sides and
/// the bad.
fn write_waveform(
    st: &mut State,
    model: &Aig,
    names: &NameTable,
    trace: &Trace,
    bad: u32,
    path: &Path,
) {
    let ev = eval(model, trace);
    let mut signals: Vec<(String, Vec<Lit>)> = model
        .inputs()
        .map(|(n, v)| (format!("in.{n}"), vec![Lit::new(v, false)]))
        .collect();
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

/// `aig` with only the bads in `keep` (indices in increasing order), in that order. The inputs,
/// latches and gates keep their variables, so literals of `aig` are literals of the result.
/// Cost `O(size)`.
fn restrict_bads(aig: &Aig, keep: &[u32]) -> Aig {
    let names: Vec<&str> = aig.inputs().map(|(n, _)| n).collect();
    let mut b = Aig::builder();
    let mut ids = Vec::with_capacity(aig.latches().len());
    for var in 1..=aig.num_vars() {
        match aig.node(var) {
            Some(Node::Input(k)) => {
                b.input(names.get(k).copied().unwrap_or(""));
            }
            Some(Node::Latch(id)) => {
                let l = &aig.latches()[id.index()];
                ids.push(b.latch(l.name.clone(), l.init));
            }
            Some(Node::And(x, y)) => {
                b.and(x, y);
            }
            None => {}
        }
    }
    for (id, l) in ids.iter().zip(aig.latches()) {
        b.set_next(*id, l.next);
    }
    for (n, lit) in aig.outputs() {
        b.output(n.clone(), *lit);
    }
    for &k in keep {
        if let Some((n, lit)) = aig.bads().get(k as usize) {
            b.bad(n.clone(), *lit);
        }
    }
    match b.finish() {
        Ok(a) => a,
        Err(e) => unreachable!("a copy of a valid graph: {e}"),
    }
}

fn spend(cx: &Ctx<'_>, st: &mut State, units: u64) -> bool {
    match cx.meter.charge(units) {
        Ok(()) => true,
        Err(d) => {
            st.diags.push(d);
            false
        }
    }
}

/// Whether the certificate check failed in a way that is a defect of the run, not a missing
/// tool or a stop.
fn is_defect(d: &Diagnostic) -> bool {
    let c = d.code();
    !(*c == EQV0008 || *c == EQV0010 || *c == EQV0015 || *c == EQV0018)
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
    // The miter without pairs stays for the gold start check of a trace (`claim_refuted`).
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

/// The rate of x on the targets of the cover, sampled from the end of the reset phase.
fn cover_rates(cx: &Ctx<'_>, m: &Miter) -> Vec<(u64, u64)> {
    let job = cx.p;
    let p = cx.live.phase("x-rate");
    let cover_sim = SimCache::new();
    let pm = cx.live.phase("sim-model");
    let cover_model = cover_sim.get(&m.cover);
    drop(pm);
    // The targets of the cover are 0 in the reset phase: sample from its end.
    let rates = x_rate_from(
        cover_model,
        &m.cover,
        job.sim_rounds,
        SIM_STEPS + job.reset_steps.max(1),
        job.seed,
        job.reset_steps as usize,
    );
    drop(p);
    rates
}

fn execute(cx: &Ctx<'_>, st: &mut State) {
    let job = cx.p;
    cx.begin("read");
    let Some((gold, imp)) = load(cx, st, mapping_rules(cx)) else {
        return;
    };
    check_wires(st, &gold, &imp);
    flush_stats(cx, st);
    if job.engine == Engine::Cones {
        run_cones(cx, st, gold, imp);
        return;
    }

    let Some((m, unpaired)) = build_miters(cx, st, &gold, &imp) else {
        return;
    };
    model_counts(st, &m);
    st.side_hits = vec![None; m.side_conditions.len()];
    // No output bit: nothing to prove. The verdict is `Refused` with `EQV0012`.
    if m.outputs.is_empty() {
        return;
    }
    let size = u64::try_from(m.model.num_ands() + m.model.latches().len() + 1).unwrap_or(u64::MAX);
    let p = cx.live.phase("write");
    if !put_model(st, "model.aig", &cx.layout.model(), &m.model)
        || !put_model(st, "cover.aig", &cx.layout.cover(), &m.cover)
    {
        st.bits = bits(&m, &[], &[], &[], &[]);
        return;
    }
    let n = m.outputs.len();
    let mut proved = false;
    // The bits an accepted certificate covers, also short of a full proof.
    let mut proved_bits: Vec<bool> = vec![false; n];
    let mut different: Vec<bool> = vec![false; n];
    // The bads an accepted certificate covers (`Proof::certified`), side-condition bads included.
    let mut certified: Vec<u32> = Vec::new();
    let mut cover: Vec<CoverStatus> = vec![CoverStatus::Open; n];
    drop(p);
    flush_stats(cx, st);
    let rates = cover_rates(cx, &m);
    flush_stats(cx, st);

    if spend(cx, st, size) {
        let unpaired = unpaired.as_ref().unwrap_or(&m);
        let proof = match job.engine {
            Engine::Induct => prove(cx, st, &m, false),
            Engine::Both => prove(cx, st, &m, true),
            Engine::Ric3 | Engine::Cones => Proof {
                full: false,
                certified: Vec::new(),
                proves: Vec::new(),
            },
        };
        proved = proof.full;
        certified.clone_from(&proof.certified);
        for &k in &proof.certified {
            if let Some(b) = proved_bits.get_mut(k as usize) {
                *b = true;
            }
        }
        owned_together(&m.outputs, &mut proved_bits);
        let lemmas = proof.proves;
        let mut refuted = vec![false; n];
        if !proved && job.engine != Engine::Induct {
            let r = ric3_stage(cx, st, &m, unpaired);
            proved = r.accepted;
            refuted = r.different;
        }
        if !proved {
            // The bads rIC3 refuted keep its trace; the bounded search looks at the others.
            let mut skip: Vec<u32> = lemmas.clone();
            skip.extend((0u32..).zip(&refuted).filter(|(_, r)| **r).map(|(k, _)| k));
            // A side-condition bad that a trace already shows needs no search of its own.
            skip.extend(
                m.side_conditions
                    .iter()
                    .zip(&st.side_hits)
                    .filter(|(_, h)| h.is_some())
                    .filter_map(|(o, _)| u32::try_from(o.bad).ok()),
            );
            skip.sort_unstable();
            skip.dedup();
            different = counterexamples(cx, st, &m, &skip, unpaired);
            for (d, r) in different.iter_mut().zip(&refuted) {
                *d |= *r;
            }
        }
        cover = covered(cx, st, &m);
    }
    settle_side_conditions(
        st,
        &gold,
        &m,
        proved,
        &certified,
        &mut proved_bits,
        &mut cover,
    );
    st.accepted = proved;
    if proved {
        proved_bits = vec![true; n];
    }
    st.bits = bits(&m, &rates, &different, &cover, &proved_bits);
}

/// The conflicts of a first solver call of the engine `cones` when the budget of the run sets
/// none. The value of the measurements of `sc-prove` on the same cones (design page "Cones").
const CONE_CONFLICTS: u64 = 1000;

/// The rules of the RTL mapping: the check of one cone at a time needs the plain merge of unpacked
/// aggregates (`Rules::with_plain_aggregates`).
fn mapping_rules(cx: &Ctx<'_>) -> Rules {
    cx.rules.with_plain_aggregates(cx.p.engine == Engine::Cones)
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

/// The graph of one step and the cover model of the engine `cones`.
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

/// The engine `cones`: the claims of one step, the base, and the search for a difference when a
/// claim fails.
fn run_cones(cx: &Ctx<'_>, st: &mut State, gold: Model, imp: Model) {
    let job = cx.p;
    cx.begin("cones");
    let spec = MiterSpec {
        clock: job.clock.clone(),
        resets: job.resets.to_vec(),
        reset_steps: job.reset_steps,
        start_pairs: vec![],
        constants: job.constants.to_vec(),
        ignored_outputs: job.ignored_outputs.to_vec(),
    };
    let models = cone_models(cx, (&gold, &imp), &spec);
    // The models are read again in the rare cases that need them: they are as large as the step.
    drop((gold, imp));
    let (step, cover) = match models {
        Ok(m) => m,
        Err(ds) => return refuse(st, ds),
    };
    st.held = step.held.clone();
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
        Err(d) => {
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
            st.bits = cone_bits(&step, None);
            return;
        }
    };
    st.sat_calls += 1;
    st.counts.extend(found.counts.iter().cloned());
    st.bits = cone_bits(&step, Some(&found));
    if let Err(d) = write_file(&cx.layout.points(), found.table().as_bytes()) {
        st.diags.push(d);
    }
    put_shows(cx, st, &std::mem::take(&mut found.shows));
    flush_stats(cx, st);
    cone_diagnostics(st, &found);
    let proved: Vec<bool> = st
        .bits
        .iter()
        .map(|b| b.status == BitStatus::Proved)
        .collect();
    drop(record);
    // A bit is proved by an accepted certificate only.
    let certificate = std::mem::take(&mut found.certificate);
    if proved.contains(&true) && !certify_cones(cx, st, step, certificate, &proved) {
        for b in st.bits.iter_mut().filter(|b| b.status == BitStatus::Proved) {
            b.status = BitStatus::Undecided;
        }
    }
    show_difference(cx, st, &proved, found);
}

/// Replays the runs that the search for a difference found. Without a difference the message about
/// the mismatch to look at first.
fn show_difference(cx: &Ctx<'_>, st: &mut State, proved: &[bool], found: Outcome) {
    if !found.hunt.trails.is_empty() {
        cone_difference(cx, st, proved, &found.hunt.trails);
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

/// Whether the checker accepts the proof of the engine `cones` for the compared bits in `proved`.
/// It reads the step, what its literals are and the certificate from their files.
fn certify_cones(
    cx: &Ctx<'_>,
    st: &mut State,
    step: Step,
    certificate: Certificate,
    proved: &[bool],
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
    // The two files of the design go to the verdict with their hashes, like the models of the other
    // engines.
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
    let limits = Limits {
        time: cx.remaining(),
        memory_bytes: cx.p.budget.memory_bytes,
    };
    let checked = crate::cert::check_cones(
        (&tool.path, cx.runner),
        [&files[0], &files[1], &files[2]],
        &cx.layout.checker_log(),
        &limits,
        cx.p.budget.jobs.get(),
        proved,
    );
    match checked {
        Ok(s) => {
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

/// The steps of the reset phase of the engine `cones`: none without a clock.
fn cone_reset_steps(job: &Params<'_>) -> u32 {
    if job.clock == &ClockSpec::None {
        0
    } else {
        job.reset_steps
    }
}

/// The compared bits with what the engine `cones` found; none is proved without a result.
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

/// The diagnostics of the engine `cones` beside the verdict.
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
    let mut by: std::collections::BTreeMap<&str, usize> = std::collections::BTreeMap::new();
    for r in found.causes() {
        *by.entry(r.status.as_str()).or_default() += 1;
    }
    if !by.is_empty() {
        let counts: Vec<String> = by.iter().map(|(s, n)| format!("{n} {s}")).collect();
        let first = found.causes().filter(|r| r.first).count();
        let look = if first == 0 {
            format!(
                "each reads another register bit whose claim is not proved: {}",
                first_names(found.causes().map(|r| r.name.as_str()))
            )
        } else {
            format!(
                "look first at the {first} that read no other register bit whose claim is not \
                 proved: {}",
                first_names(found.causes().filter(|r| r.first).map(|r| r.name.as_str()))
            )
        };
        st.diags.push(Diagnostic::new(
            EQV0033,
            format!("claims that are not proved: {}; {look}", counts.join(", ")),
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

/// Replays the runs that the search of the engine `cones` found on the miter, from reset, and checks
/// the start of gold. Only a run that shows a defined gold bit that differs there makes a bit
/// different.
///
/// The miter has the x rail in the registers of gold and the rule of the unpacked aggregates, as
/// the page of the semantics says. The step that the runs come from is stricter: it reads a stored x
/// as one value and merges aggregates bit by bit.
fn cone_difference(cx: &Ctx<'_>, st: &mut State, proved: &[bool], trails: &[Trail]) {
    let (gold, imp) = match load_again(cx, &st.input_hashes, cx.rules) {
        Ok(models) => models,
        Err(d) => return refuse(st, vec![d]),
    };
    let Some((m, unpaired)) = build_miters(cx, st, &gold, &imp) else {
        return;
    };
    drop((gold, imp));
    // Both list the compared bits in the same order.
    if m.outputs.len() != proved.len() || !m.side_conditions.is_empty() {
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
    // The bits that a run showed, but not for every start of gold.
    let mut excused: BTreeSet<usize> = BTreeSet::new();
    for t in trails {
        let mut trace = miter_trace(&m, t);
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
            if misses == MISSES || found >= DIFFERENT_BITS {
                break;
            }
            let targets: Vec<u32> = bads
                .iter()
                .map(|k| u32::try_from(*k).unwrap_or(u32::MAX))
                .filter(|&target| {
                    let path = cx.layout.cex(target);
                    let checked = check_one(cx.corrupt, &read, &trace, Claim::Bad(target), &path);
                    settle(st, checked, &path, Source::Search).is_some()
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
                let vcd = cx.layout.cex_vcd(target);
                write_waveform(st, &m.model, &m.names, &trace, target, &vcd);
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

/// The bits that a run of the engine `cones` shows to be different at most: each has a trace of its
/// own on disk.
const DIFFERENT_BITS: usize = 16;

/// The bits of a run that are checked at once, and the times that none of them is confirmed after which
/// the run is left.
const FEW_BITS: usize = 4;
const MISSES: u32 = 2;

/// The trace of a run of the step on the miter `m`: the inputs by name and place among those of one
/// name, the registers by their bits. What the miter has beside them is 0.
fn miter_trace(m: &Miter, t: &Trail) -> Trace {
    let mut times: std::collections::BTreeMap<&str, usize> = std::collections::BTreeMap::new();
    let at: std::collections::BTreeMap<(&str, usize), usize> = t
        .inputs
        .iter()
        .zip(0..)
        .map(|((n, k), i)| ((n.as_str(), *k), i))
        .collect();
    let mut from: Vec<Option<usize>> = Vec::with_capacity(m.model.num_inputs());
    let mut input_of = std::collections::BTreeMap::new();
    for (i, (name, v)) in m.model.inputs().enumerate() {
        let k = times.entry(name).or_default();
        from.push(at.get(&(name, *k)).copied());
        *k += 1;
        input_of.insert(v, i);
    }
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
        let of = m.reg_bits.get(&Lit::new(l.var, false));
        let x = of.and_then(|(side, bit)| match side {
            Side::Gold => gold.get(bit),
            Side::Impl => imp.get(bit),
        });
        match l.init {
            Init::Zero => false,
            Init::One => true,
            Init::Free => x.copied().unwrap_or(false),
        }
    });
    Trace {
        init: init.collect(),
        steps: steps.collect(),
    }
}

/// The hang guard of the engine `cones`: it cancels the job when the time of the run is over or
/// the caller cancels. It decides where a run stops, never a result.
struct Guard {
    job: sc_kernel::Job,
    deadline: std::time::Instant,
    late: std::sync::atomic::AtomicBool,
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

/// Records the loops of a staged induction in the counts and returns the last one,
/// with the rounds and drops of both.
fn staged_counts(st: &mut State, staged: sc_equiv_search::induct::Staged) -> Induction {
    let mut ind = staged.last;
    if let Some(one) = &staged.paired {
        round_counts(st, "paired", one);
        st.sat_calls += calls(one);
        st.counts
            .push(("lemmas-paired".to_owned(), one.lemmas.len() as u64));
        st.counts
            .push(("rounds-paired".to_owned(), u64::from(one.rounds)));
    }
    round_counts(st, "all", &ind);
    st.sat_calls += calls(&ind);
    for (k, b) in staged.batches.iter().enumerate() {
        let stage = format!("batch{}", k + 2);
        round_counts(st, &stage, b);
        st.sat_calls += calls(b);
        st.counts.push((format!("work-{stage}"), b.work));
        st.counts
            .push((format!("lemmas-{stage}"), b.lemmas.len() as u64));
        st.counts
            .push((format!("proved-bads-{stage}"), b.proves.len() as u64));
    }
    for (name, n) in [
        ("cover-batches", u64::from(staged.cover.batches)),
        ("cover-ctis", u64::from(staged.cover.ctis)),
        ("cover-ctis-too-long", u64::from(staged.cover.too_long)),
        ("cover-pairs", staged.cover.pairs),
        ("cover-triples", staged.cover.triples),
    ] {
        st.counts.push((name.to_owned(), n));
    }
    st.counts.push(("work-all".to_owned(), ind.work));
    st.counts.push((
        "work-paired".to_owned(),
        staged.paired.as_ref().map_or(0, |one| one.work),
    ));
    if let Some(one) = &staged.paired {
        ind.rounds += one.rounds;
        ind.drops.by_model += one.drops.by_model;
        ind.drops.by_lanes += one.drops.by_lanes;
        ind.drops.replayed += one.drops.replayed;
    }
    for b in &staged.batches {
        ind.rounds += b.rounds;
        ind.drops.by_model += b.drops.by_model;
        ind.drops.by_lanes += b.drops.by_lanes;
        ind.drops.replayed += b.drops.replayed;
    }
    ind
}

/// The step calls of an induction.
fn calls(ind: &Induction) -> u64 {
    ind.log.iter().map(|r| r.calls).sum()
}

/// The rounds of an induction in the counts: `induct-<stage>-<k>-<field>` for round `k` from 1
/// (live items, calls, counterexamples, calls out of conflicts, drops, conflicts, assumption
/// literals, ms, items settled without a call, sweep calls, sweep merges, sweep ms).
fn round_counts(st: &mut State, stage: &str, ind: &Induction) {
    for (k, r) in ind.log.iter().enumerate() {
        for (field, v) in [
            ("live", r.live),
            ("calls", r.calls),
            ("sat", r.sat),
            ("exhausted", r.exhausted),
            ("dropped", r.dropped),
            ("conflicts", r.conflicts),
            ("assumed", r.assumed),
            ("ms", r.ms),
            ("settled", r.settled),
            ("sweep-calls", r.sweep_calls),
            ("sweep-conflicts", r.sweep_conflicts),
            ("sweep-unsat", r.sweep_unsat),
            ("sweep-sat", r.sweep_sat),
            ("sweep-exhausted", r.sweep_exhausted),
            ("kept-unsat", r.kept_unsat),
            ("kept-sat", r.kept_sat),
            ("merges", r.merges),
            ("sweep-ms", r.sweep_ms),
            ("retries", r.retries),
            ("retried", r.retried),
            ("refines", r.refines),
            ("replayed", r.replayed),
            ("replay-work", r.replay_work),
        ] {
            st.counts
                .push((format!("induct-{stage}-{}-{field}", k + 1), v));
        }
    }
}

/// The sizes of the miter: inputs, latches (all, and the declared register bits of each side),
/// AND gates, bads and cover targets.
fn model_counts(st: &mut State, m: &Miter) {
    let (mut gold, mut imp) = (0usize, 0usize);
    for (_, side, _) in m.names.iter() {
        if side == Side::Gold {
            gold += 1;
        } else {
            imp += 1;
        }
    }
    for (name, n) in [
        ("inputs", m.model.inputs().count()),
        ("latches", m.model.latches().len()),
        ("gold-register-bits", gold),
        ("impl-register-bits", imp),
        ("ands", m.model.num_ands()),
        ("bads", m.model.bads().len()),
        ("side-condition-bads", m.side_conditions.len()),
        ("cover-targets", m.cover.bads().len()),
    ] {
        st.counts.push((name.to_owned(), n as u64));
    }
}

/// The search AIG of `aig` (the model, the cover model or a restriction of either): the latches
/// that stay 0 replaced by 0 (`sc_equiv_search::prune`), plus those a test forces.
fn reduce(cx: &Ctx<'_>, aig: &Aig, m: &Miter) -> Reduced {
    let mut zeros = zero_latches(aig);
    if let Some(force) = cx.force_zero {
        zeros.extend(force(aig));
        zeros.sort_unstable();
        zeros.dedup();
    }
    Reduced::with_zeros(
        aig,
        &m.rails,
        &m.names,
        m.first.unwrap_or(Lit::FALSE),
        &zeros,
    )
}

/// Which variables are the x latch of a gold value latch. `O(V + rails)`.
fn x_latches(aig: &Aig, rails: &RailMap) -> Vec<bool> {
    let mut is_x = vec![false; aig.num_vars() as usize + 1];
    for (v, x) in rails.iter() {
        if matches!(aig.node(v.var()), Some(Node::Latch(_)))
            && !x.is_negated()
            && matches!(aig.node(x.var()), Some(Node::Latch(_)))
        {
            is_x[x.var() as usize] = true;
        }
    }
    is_x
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
    for c in pairs.candidates {
        let (g, i, inverted) = match c {
            Candidate::Equal(g, i) => (g, i, false),
            Candidate::Inverse(g, i) => (g, i, true),
            Candidate::Const(..)
            | Candidate::EqualWhen(..)
            | Candidate::Or2(..)
            | Candidate::Or3(..) => continue,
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

/// The counts of the facts of the RTL mapping and of their candidates.
fn rtl_counts(st: &mut State, facts: &Facts, rtl: &crate::facts::Expanded) {
    let mut proposed = [0u64; 4];
    for row in rtl.origin.iter().map(|&o| &rtl.facts[o]) {
        let i = FactKind::ALL
            .iter()
            .position(|x| *x == row.kind)
            .unwrap_or(0);
        proposed[i] += 1;
    }
    for (i, k) in FactKind::ALL.iter().enumerate() {
        let n = facts
            .modules
            .iter()
            .flatten()
            .filter(|f| f.kind == *k)
            .count();
        st.counts
            .push((format!("rtl-facts-{}", k.name()), n as u64));
        st.counts.push((
            format!("rtl-facts-{}-unresolved", k.name()),
            facts.unresolved[i],
        ));
        st.counts
            .push((format!("candidates-rtl-{}", k.name()), proposed[i]));
    }
    st.counts
        .push(("rtl-positions-dropped".to_owned(), facts.positions_dropped));
    st.counts
        .push(("rtl-facts-too-wide".to_owned(), rtl.too_wide));
    st.counts.push((
        "rtl-clauses-without-literals".to_owned(),
        rtl.clauses_without_lits,
    ));
    st.counts
        .push(("rtl-clauses-capped".to_owned(), rtl.capped));
}

/// The search AIG of the model, with its sizes in the counts.
fn search_model(cx: &Ctx<'_>, st: &mut State, m: &Miter) -> Reduced {
    let red = reduce(cx, &m.model, m);
    let is_x = x_latches(&m.model, &m.rails);
    let zero_x = red
        .zeros()
        .iter()
        .filter_map(|id| m.model.latch(*id))
        .filter(|l| is_x[l.var as usize])
        .count();
    for (name, n) in [
        ("model-ands", m.model.num_ands()),
        ("model-latches", m.model.latches().len()),
        ("x-latches", is_x.iter().filter(|b| **b).count()),
        ("zero-latches", red.zeros().len()),
        ("zero-x-latches", zero_x),
        ("search-ands", red.aig.num_ands()),
        ("search-latches", red.aig.latches().len()),
    ] {
        st.counts.push((name.to_owned(), n as u64));
    }
    red
}

/// The candidate lemmas of the search on the search AIG `r`, without repeats, how many of them
/// come first from the name and register pairs, and the simulation candidates for the second
/// loop of the proof (in netlist mode; empty in frontend mode). In netlist mode the list starts
/// with the exact name pairs and the register pairs by name (`seeds`); in frontend mode it is
/// the name pairs and the simulation candidates, sorted. The size of each source goes to the
/// counts of `st` when there is one.
fn lemma_candidates(
    job: &Params<'_>,
    sim: &SimCache,
    mut st: Option<&mut State>,
    r: &Reduced,
    rtl: &[Candidate],
) -> (Vec<Candidate>, usize, Vec<Candidate>) {
    if matches!(job.imp, ImplSrc::Netlist(_)) {
        let record = st.as_deref_mut().and_then(|s| s.record.take());
        let s = seeds_with_record_on(
            sim,
            &r.aig,
            &r.names,
            &r.rails,
            (job.sim_rounds, SIM_STEPS, job.seed),
            job.sim_scope,
            rtl,
            record.as_ref(),
        );
        for (name, n) in [
            ("candidates-names", s.names),
            ("candidates-registers", s.registers),
            ("candidates-sim", s.sim),
            ("candidates-x-zero", s.x_zeros),
            ("candidates-register-classes", s.reg_classes),
            ("candidates-excused", s.excused),
            ("candidates-excused-bits-cut", s.excused_bits_cut),
            ("candidates-x-guards", s.x_guards),
            ("candidates-x-guard-latches", s.x_guard_latches),
            ("candidates-holds", s.holds),
            ("candidates-rtl", s.rtl),
            ("register-pairs", s.reg_stats.paired),
            ("register-unmatched-gold", s.reg_stats.unmatched_gold),
            ("register-unmatched-impl", s.reg_stats.unmatched_impl),
            ("register-ambiguous-names", s.reg_stats.ambiguous_names),
        ] {
            if let Some(st) = st.as_deref_mut() {
                st.counts.push((name.to_owned(), n as u64));
            }
        }
        if let Some(st) = st.as_deref_mut() {
            st.record = record;
        }
        if let Some(st) = st.as_deref_mut().filter(|st| st.record.is_some()) {
            for (name, n) in [
                ("candidates-record-const", s.record_const),
                ("candidates-record-merge", s.record_merge),
                ("record-unpaired", s.record_unpaired),
                ("candidates-holds-in-record", s.record_holds),
            ] {
                st.counts.push((name.to_owned(), n as u64));
            }
        }
        if let Some(st) = st {
            st.register_unmatched = Some(s.unmatched.render());
        }
        return (s.candidates, s.paired, s.simulated);
    }
    let mut c = name_pairs(&r.aig, &r.names);
    let sim = candidates_on(
        sim.get(&r.aig),
        &r.aig,
        &r.rails,
        job.sim_rounds,
        SIM_STEPS,
        job.seed,
        job.sim_scope,
    );
    if let Some(st) = st {
        st.counts
            .push(("candidates-names".to_owned(), c.len() as u64));
        st.counts
            .push(("candidates-sim".to_owned(), sim.len() as u64));
    }
    c.extend(sim);
    c.extend_from_slice(rtl);
    c.sort_unstable();
    c.dedup();
    let n = c.len();
    (c, n, Vec::new())
}

/// Steps 3 and 4: the lemmas, and if they prove every bad, the witness and the certificate.
/// `true` only for an accepted certificate of the full model. With `paired_only` the
/// induction runs on the name and register pairs alone (engine `both`; in frontend mode all
/// candidates are pairs).
#[allow(
    clippy::too_many_lines,
    reason = "one pass: the induction, then the full or the partial certificate"
)]
fn prove(cx: &Ctx<'_>, st: &mut State, m: &Miter, paired_only: bool) -> Proof {
    cx.begin("induct");
    let p = cx.live.phase("prune");
    let first = m.first.unwrap_or(Lit::FALSE);
    let red = search_model(cx, st, m);
    drop(p);
    flush_stats(cx, st);
    let p = cx.live.phase("candidates");
    // The simulation model of the search AIG, made once for the candidates, the covering clauses
    // and the lanes of the induction.
    let sim = hold_of(m, cx.p.reset_steps);
    let pm = cx.live.phase("sim-model");
    let n_resets = sim.get(&red.aig).reset_inputs();
    drop(pm);
    st.counts
        .push(("sim-reset-inputs".to_owned(), n_resets as u64));
    let facts = std::mem::take(&mut st.facts);
    let rtl = crate::facts::expand(m, &facts, &red);
    rtl_counts(st, &facts, &rtl);
    let (mut paired, n_paired, mut simulated) =
        lemma_candidates(cx.p, &sim, Some(st), &red, &rtl.candidates);
    paired.truncate(n_paired);
    if let Some(text) = st.register_unmatched.take()
        && let Err(d) = write_file(&cx.layout.register_unmatched(), text.as_bytes())
    {
        st.diags.push(d);
    }
    if paired_only {
        simulated.clear();
    }
    drop(p);
    flush_stats(cx, st);
    let n_cands = paired.len() + simulated.len();
    let budget = cx.search_budget(st, "induct", cx.p.budget.induct_work);
    // The name and register pairs go to a fixed point on their own first, then their lemmas
    // with the simulation candidates (`induct_staged`). Both loops share the budget.
    let cover = CoverParams::new(Simulation {
        rounds: cx.p.sim_rounds,
        steps: SIM_STEPS,
        seed: cx.p.seed,
    });
    let rounds_path = cx.layout.rounds();
    // The rows of `drops.tsv` go to the file as each round ends, named with the model, on the
    // thread of the loop; the table written below replaces the file when the loops end.
    let live = crate::drops::Live::new(&m.model, &m.names, &red, first, &cx.layout.drops());
    // The first drop of each candidate, for the fate column of `facts.tsv`.
    let fates: std::sync::Mutex<std::collections::BTreeMap<Candidate, crate::facts::Drop>> =
        std::sync::Mutex::default();
    let sweep_log = match cx.p.sweep_log.map(crate::sweep_log::SweepLog::open) {
        Some(Ok(l)) => Some(l),
        Some(Err(d)) => {
            st.diags.push(d);
            None
        }
        None => None,
    };
    let progress = Progress::new(|r| {
        append_row(&rounds_path, r);
        match r {
            Row::Drop(d) => {
                if let sc_equiv_search::induct::DropItem::Cand(c) = d.dropped.item {
                    fates
                        .lock()
                        .unwrap_or_else(std::sync::PoisonError::into_inner)
                        .entry(c)
                        .or_insert(crate::facts::Drop {
                            loop_no: d.loop_no,
                            round: d.dropped.round,
                            cause: d.dropped.cause.name(),
                        });
                }
                live.drop_row(d);
            }
            Row::Round(_) => live.round_end(),
            Row::Phase(_) => {}
        }
    });
    // The side of each latch of the search AIG, for the rows of the sweep log.
    let progress = match &sweep_log {
        Some(l) => {
            let mut sides = vec![0u8; red.aig.latches().len()];
            let mut names = vec![String::new(); sides.len()];
            for (id, side, name) in red.names.iter() {
                if let Some(n) = names.get_mut(id.index()) {
                    name.clone_into(n);
                }
                if let Some(s) = sides.get_mut(id.index()) {
                    *s = match side {
                        Side::Gold => 1,
                        Side::Impl => 2,
                    };
                }
            }
            l.write_latches(&sides, &names);
            progress.with_sweep_log(sides, &names, |e| l.event(e))
        }
        None => progress,
    };
    let staged = induct_covered_on(
        &sim,
        &red.aig,
        &red.rails,
        red.first,
        paired,
        simulated,
        &budget,
        cx.step_check(),
        &cover,
        Some(&progress),
    );
    drop(progress);
    if let Some(d) = sweep_log.and_then(crate::sweep_log::SweepLog::finish) {
        st.diags.push(d);
    }
    let stop = staged.stop;
    let mut loops: Vec<(String, &Induction)> = Vec::new();
    match &staged.paired {
        Some(one) => loops.push(("paired".to_owned(), one)),
        None => loops.push(("single".to_owned(), &staged.last)),
    }
    for (k, b) in staged.batches.iter().enumerate() {
        loops.push((format!("batch{}", k + 2), b));
    }
    let table = crate::drops::table(&m.model, &m.names, &red, first, &loops);
    if let Err(d) = write_file(&cx.layout.drops(), table.as_bytes()) {
        st.diags.push(d);
    }
    let roots = crate::roots::table(&m.model, &m.names, &red, first, &loops);
    if let Err(d) = write_file(&cx.layout.roots(), roots.as_bytes()) {
        st.diags.push(d);
    }
    for (name, n) in crate::roots::counts(&loops) {
        st.counts.push((name.to_owned(), n));
    }
    let ind = staged_counts(st, staged);
    report_stop(st, "induct", "equiv.induct_work", stop);
    for (name, n) in [
        ("candidates", n_cands),
        ("lemmas", ind.lemmas.len()),
        ("proved-bads", ind.proves.len()),
        ("rounds", ind.rounds as usize),
        (
            "drops-sat",
            usize::try_from(ind.drops.by_model).unwrap_or(usize::MAX),
        ),
        (
            "drops-lanes",
            usize::try_from(ind.drops.by_lanes).unwrap_or(usize::MAX),
        ),
        (
            "drops-replayed",
            usize::try_from(ind.drops.replayed).unwrap_or(usize::MAX),
        ),
    ] {
        st.counts.push((name.to_owned(), n as u64));
    }
    flush_stats(cx, st);
    let kept = rtl.kinds_of(&ind.lemmas);
    for (k, n) in FactKind::ALL.iter().zip(kept) {
        st.counts.push((format!("lemmas-rtl-{}", k.name()), n));
    }
    if !rtl.facts.is_empty()
        && let Err(d) = write_file(
            &cx.layout.facts(),
            rtl.table(
                &ind.lemmas,
                &fates
                    .lock()
                    .unwrap_or_else(std::sync::PoisonError::into_inner),
            )
            .as_bytes(),
        )
    {
        st.diags.push(d);
    }
    let bads = m.model.bads().len();
    let proves = if ind.stopped.is_some() {
        Vec::new()
    } else {
        ind.proves.clone()
    };
    let none = Proof {
        full: false,
        certified: Vec::new(),
        proves: proves.clone(),
    };
    if ind.stopped.is_some() || bads == 0 || proves.is_empty() {
        return none;
    }
    let full = proves.len() == bads;
    // The shared outputs of library cells are sound only while every cell input bad holds, so
    // a partial proof counts only when it holds all of them.
    if !full && !cell_inputs_held(&m.outputs, &proves) {
        return none;
    }
    // A partial certificate keeps every side-condition bad: a result of the miter holds only on
    // the runs where no side condition fires. One bad unproved, no output bit is.
    if !full && !side_conditions_held(&m.side_conditions, &proves) {
        return none;
    }

    cx.begin("cert");
    // The lemmas in model literals, after the facts the search assumed: each zero latch is 0.
    let mut lemmas = red.zero_lemmas();
    lemmas.extend(ind.lemmas.iter().filter_map(|c| red.lemma_back(*c)));
    st.counts
        .push(("witness-lemmas".to_owned(), lemmas.len() as u64));
    // A proof of some bads only is checked against the cone of influence of those bads in
    // `model.aig` (`cone::cut`), with a witness for exactly those and the lemmas that lie in
    // the cone, in its literals.
    let mut rails = red.back_rails().clone();
    let mut first_w = first;
    let mut extras = Extras::none(m.model.num_vars());
    let (model, model_path, witness_path, log, all) = if full {
        (
            None,
            cx.layout.model(),
            cx.layout.witness(),
            cx.layout.checker_log(),
            proves.clone(),
        )
    } else {
        let c = cone::cut_with(&m.model, &extras, &proves, first, &lemmas, &rails);
        // Every proved index names a bad of `model.aig`, so the cut holds one bad per index;
        // anything else would certify bads the cut does not hold.
        if c.aig.bads().len() != proves.len() {
            st.internal_errors += 1;
            st.diags.push(Diagnostic::new(
                EQV0006,
                format!(
                    "the cone of {} proved bads holds {} bads",
                    proves.len(),
                    c.aig.bads().len()
                ),
            ));
            return none;
        }
        let (kept, kept_rails) = cone::lemmas(&c, &lemmas, &rails);
        lemmas = kept;
        rails = kept_rails;
        first_w = c.lit(first).unwrap_or(first);
        st.counts.push((
            "cert-partial-latches".to_owned(),
            c.aig.latches().len() as u64,
        ));
        st.counts
            .push(("cert-partial-ands".to_owned(), c.aig.num_ands() as u64));
        st.counts
            .push(("cert-partial-lemmas".to_owned(), lemmas.len() as u64));
        if !put_model(st, "model-partial.aig", &cx.layout.model_partial(), &c.aig) {
            return none;
        }
        extras = c.extras;
        (
            Some(c.aig),
            cx.layout.model_partial(),
            cx.layout.witness_partial(),
            cx.layout.checker_partial_log(),
            (0..u32::try_from(proves.len()).unwrap_or(u32::MAX)).collect(),
        )
    };
    let target = model.as_ref().unwrap_or(&m.model);
    let w = match witness_with(target, &extras, &lemmas, &rails, first_w, &all).map(|(w, _)| w) {
        Ok(w) => w,
        Err(e) => {
            st.internal_errors += 1;
            st.diags.push(Diagnostic::new(
                EQV0006,
                format!("no witness for proved bads: {e:?}"),
            ));
            return none;
        }
    };
    let name = if full {
        "witness.aig"
    } else {
        "witness-partial.aig"
    };
    if !put_model(st, name, &witness_path, &w) {
        return none;
    }
    let ok = certify(cx, st, &model_path, &witness_path, &log);
    flush_stats(cx, st);
    Proof {
        full: ok && full,
        certified: if ok { proves.clone() } else { Vec::new() },
        proves,
    }
}

/// Whether every cell input bad (kind [`BadKind::CellInput`], never the label: an escaped
/// identifier can be named `inst:b`) of `outputs` is in `proves` (increasing). The shared
/// outputs of the library cells are sound only while the cells read the same values on both
/// sides, which those bads say.
fn cell_inputs_held(outputs: &[OutputBitRef], proves: &[u32]) -> bool {
    outputs
        .iter()
        .enumerate()
        .filter(|(_, o)| o.kind == BadKind::CellInput)
        .all(|(k, _)| u32::try_from(k).is_ok_and(|k| proves.binary_search(&k).is_ok()))
}

/// Whether every side-condition bad of `side_conditions` (by position in `model.aig`, never by
/// label) is in `proves` (increasing).
fn side_conditions_held(side_conditions: &[SideConditionBad], proves: &[u32]) -> bool {
    side_conditions
        .iter()
        .all(|o| u32::try_from(o.bad).is_ok_and(|b| proves.binary_search(&b).is_ok()))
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

/// What the induction of [`prove`] gave.
struct Proof {
    /// certifaiger accepted a certificate of `model.aig` with every bad.
    full: bool,
    /// The bads (of `model.aig`) that an accepted certificate covers: every bad with `full`,
    /// the proved ones after an accepted partial certificate, or none.
    certified: Vec<u32>,
    /// The bads the induction proved, certified or not (increasing).
    proves: Vec<u32>,
}

/// Asks the pinned certifaiger whether `witness` is a certificate of `model` (`model.aig`, the
/// exact model file with every bad, or `model-partial.aig`, the cone of influence of the bads
/// of a partial proof in that file), with the checker log in `log`. `true` only for
/// `CertOutcome::Accepted`.
fn certify(cx: &Ctx<'_>, st: &mut State, model: &Path, witness: &Path, log: &Path) -> bool {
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
    let limits = Limits {
        time: cx.remaining(),
        memory_bytes: cx.p.budget.memory_bytes,
    };
    let res = match cx.p.checker {
        Checker::Certifaiger => check(cx.runner, model, witness, log, &limits).map(|_| ()),
        Checker::Own => crate::cert::check_own(
            &tool.path,
            model,
            witness,
            log,
            &limits,
            cx.p.budget.jobs.get(),
            &[],
        ),
    };
    match res {
        Ok(()) => true,
        Err(d) => {
            if is_defect(&d) {
                st.internal_errors += 1;
            }
            st.diags.push(d);
            false
        }
    }
}

/// What the rIC3 stage found.
struct Ric3Stage {
    /// certifaiger accepted the certificate of rIC3 for `model.aig`.
    accepted: bool,
    /// The bads with a witness of rIC3 that the trace check and the gold start check
    /// confirm.
    different: Vec<bool>,
}

/// The rIC3 stage: rIC3 on `model.aig` (every bad, [`crate::ric3`]) with [`RIC3_SHARE`] of the
/// time left. Its answer decides nothing. `UNSAT` counts only when certifaiger accepts the
/// certificate of rIC3 as a certificate of `model.aig`; `SAT` counts only for the bads whose
/// witness passes the trace check on `model.aig` and the gold start check of
/// [`claim_refuted`]; `UNKNOWN`, a stop and a failure of rIC3 leave every bad open. A failure of
/// rIC3 is reported but is no internal error: the engine is a search, and its bads stay
/// undecided. Time, memory and the answer go to the counts (`ric3-ms`, `ric3-peak-rss-bytes`,
/// `ric3-<answer>`).
fn ric3_stage(cx: &Ctx<'_>, st: &mut State, m: &Miter, unpaired: &Miter) -> Ric3Stage {
    let n = m.model.bads().len();
    let mut out = Ric3Stage {
        accepted: false,
        different: vec![false; n],
    };
    cx.begin("ric3");
    let tool = match cx.runner.identify(Tool::Ric3) {
        Ok(t) => t,
        Err(d) => {
            st.counts.push(("ric3-failed".to_owned(), 1));
            st.diags.push(d);
            return out;
        }
    };
    st.tools.push(tool);
    let limits = Limits {
        time: cx.process_time(st, "ric3", RIC3_SHARE),
        memory_bytes: cx.p.budget.memory_bytes,
    };
    let res = crate::ric3::run(
        cx.runner,
        &cx.layout.model(),
        &cx.layout.ric3_witness(),
        &cx.layout.ric3_log(),
        &limits,
    );
    flush_stats(cx, st);
    let run = match res {
        Ok(r) => r,
        Err(d) => {
            st.counts.push(("ric3-failed".to_owned(), 1));
            st.diags.push(d);
            return out;
        }
    };
    st.counts.push((
        "ric3-ms".to_owned(),
        u64::try_from(run.wall.as_millis()).unwrap_or(u64::MAX),
    ));
    if let Some(rss) = run.peak_rss_bytes {
        st.counts.push(("ric3-peak-rss-bytes".to_owned(), rss));
    }
    let answer = match run.answer {
        Ok(a) => a,
        Err(d) => {
            st.counts.push(("ric3-failed".to_owned(), 1));
            st.diags.push(d);
            return out;
        }
    };
    st.counts.push((format!("ric3-{}", answer.as_str()), 1));
    let file = std::fs::read(cx.layout.ric3_witness());
    match answer {
        Answer::Unknown => {}
        Answer::Unsat => {
            let Ok(bytes) = file else {
                st.diags.push(Diagnostic::new(
                    EQV0014,
                    "the output of rIC3 is not recognised: it answered UNSAT and wrote no \
                     certificate",
                ));
                return out;
            };
            st.model_hashes
                .push(("witness-ric3.aig".to_owned(), hash(&bytes)));
            cx.begin("cert");
            out.accepted = certify(
                cx,
                st,
                &cx.layout.model(),
                &cx.layout.ric3_witness(),
                &cx.layout.ric3_checker_log(),
            );
            flush_stats(cx, st);
        }
        Answer::Sat => ric3_witness(cx, st, m, unpaired, file, &mut out),
    }
    out
}

/// The `SAT` answer of rIC3: the witness in `file` (read from the certificate path), fitted to
/// `model.aig` and confirmed bad by bad as in [`counterexamples`].
fn ric3_witness(
    cx: &Ctx<'_>,
    st: &mut State,
    m: &Miter,
    unpaired: &Miter,
    file: std::io::Result<Vec<u8>>,
    out: &mut Ric3Stage,
) {
    let n = m.model.bads().len();
    // The witness is no evidence of its own: it is moved out of the certificate path
    // and only the trace check and the gold start check make a difference of it.
    let _ = std::fs::remove_file(cx.layout.ric3_witness());
    let text = file.map(|b| String::from_utf8_lossy(&b).into_owned());
    let parsed = match &text {
        Ok(t) => sc_equiv_aig::trace::read_witness(t).map_err(|e| e.to_string()),
        Err(e) => Err(format!("cannot read the witness: {e}")),
    };
    let (claimed, trace) = match parsed {
        Ok(w) => w,
        Err(why) => {
            st.diags.push(Diagnostic::new(
                EQV0014,
                format!("the output of rIC3 is not recognised: its witness: {why}"),
            ));
            return;
        }
    };
    let trace = match crate::ric3::fit_trace(&m.model, trace) {
        Ok(t) => t,
        Err(why) => {
            st.diags.push(Diagnostic::new(
                EQV0014,
                format!(
                    "the output of rIC3 is not recognised: its witness does not fit \
                     model.aig: {why}"
                ),
            ));
            return;
        }
    };
    let bytes = std::fs::read(cx.layout.model()).unwrap_or_default();
    let gold_budget = cx.bmc_budget(st, "ric3-confirm");
    let mut n_side = 0u64;
    for k in claimed {
        let Ok(target) = u32::try_from(k) else {
            continue;
        };
        if k >= n {
            st.diags.push(Diagnostic::new(
                EQV0014,
                format!(
                    "the output of rIC3 is not recognised: its witness names bad {k} \
                     of a model with {n} bads"
                ),
            ));
            continue;
        }
        let Some(text) = confirmed_from(
            cx,
            st,
            &bytes,
            &trace,
            Claim::Bad(target),
            &cx.layout.cex(target),
            Source::Ric3,
        ) else {
            continue;
        };
        if k >= m.outputs.len() {
            // A side-condition bad: the trace is a refusal (`report_side_conditions`), no difference.
            if !note_side_hits(st, m, &bytes, &text, &cx.layout.cex(target)) {
                n_side += 1;
                write_waveform(
                    st,
                    &m.model,
                    &m.names,
                    &trace,
                    target,
                    &cx.layout.cex_vcd(target),
                );
            }
            continue;
        }
        if note_side_hits(st, m, &bytes, &text, &cx.layout.cex(target))
            && claim_refuted(cx, st, m, unpaired, &trace, target, &gold_budget)
        {
            out.different[k] = true;
            write_waveform(
                st,
                &m.model,
                &m.names,
                &trace,
                target,
                &cx.layout.cex_vcd(target),
            );
        }
    }
    let n_confirmed = out.different.iter().filter(|d| **d).count();
    st.counts
        .push(("ric3-confirmed".to_owned(), n_confirmed as u64));
    st.counts.push(("ric3-side-conditions".to_owned(), n_side));
}

/// Step 5: bounded search for the bads not in `skip` (sorted: the bads the lemmas prove and
/// those rIC3 refuted). Every trace is checked on `model.aig`, then by the gold start check of
/// [`claim_refuted`] on `unpaired` (the miter without start pairs; `m` itself when it has
/// none). The flags say which bad has a confirmed counterexample.
fn counterexamples(
    cx: &Ctx<'_>,
    st: &mut State,
    m: &Miter,
    skip: &[u32],
    unpaired: &Miter,
) -> Vec<bool> {
    cx.begin("bmc");
    let n = m.model.bads().len();
    let mut found = vec![false; n];
    let bytes = std::fs::read(cx.layout.model()).unwrap_or_default();
    // Only the bads the lemmas did not prove: one restricted graph, one shared unrolling.
    let unproved: Vec<u32> = (0..u32::try_from(n).unwrap_or(u32::MAX))
        .filter(|k| skip.binary_search(k).is_err())
        .collect();
    let sub = reduce(cx, &restrict_bads(&m.model, &unproved), m);
    let budget = cx.bmc_budget(st, "bmc");
    let p = cx.live.phase("bmc-search");
    let (results, work) = covers_observed(&sub.aig, cx.p.bmc_depth, &budget, &mut |p| {
        show_progress(cx, st, "bmc", p);
    });
    drop(p);
    flush_stats(cx, st);
    st.counts.push(("work-bmc".to_owned(), work));
    st.counts
        .push(("bmc-unproved".to_owned(), unproved.len() as u64));
    st.counts.push((
        "bmc-traces".to_owned(),
        results
            .iter()
            .filter(|(_, r)| matches!(r, BmcResult::Trace(_)))
            .count() as u64,
    ));
    report_stop(st, "bmc", "equiv.bmc_work", first_stop(&results));
    st.sat_calls += 1;
    let claims = cx.live.phase("bmc-claims");
    for (k, r) in results {
        let Some(&target) = unproved.get(k as usize) else {
            continue;
        };
        if let BmcResult::Trace(trace) = r {
            let trace = sub.trace_back(&trace);
            let claim = Claim::Bad(target);
            let Some(text) = confirmed(cx, st, &bytes, &trace, claim, &cx.layout.cex(target))
            else {
                continue;
            };
            if target as usize >= m.outputs.len() {
                // A side-condition bad: the trace is a refusal (`report_side_conditions`),
                // no difference.
                if !note_side_hits(st, m, &bytes, &text, &cx.layout.cex(target)) {
                    write_waveform(
                        st,
                        &m.model,
                        &m.names,
                        &trace,
                        target,
                        &cx.layout.cex_vcd(target),
                    );
                }
                continue;
            }
            if note_side_hits(st, m, &bytes, &text, &cx.layout.cex(target))
                && claim_refuted(cx, st, m, unpaired, &trace, target, &budget)
            {
                found[target as usize] = true;
                write_waveform(
                    st,
                    &m.model,
                    &m.names,
                    &trace,
                    target,
                    &cx.layout.cex_vcd(target),
                );
            }
        }
    }
    drop(claims);
    flush_claims(cx, st);
    report_stop(st, "claims", "equiv.bmc_work", st.claims.first_stop);
    flush_stats(cx, st);
    found
}

/// Reads the replay of a confirmed trace for the side-condition bads: records, for each
/// side-condition bad that holds in some step of `text` and has no trace yet, the first such
/// step and the trace file `path` (`SideHit`). `true` when no side-condition bad holds in any
/// step of the trace (also without side conditions). A trace ends at the failing step of its
/// bad, so "any step of the trace" is "up to and including the failing step". A replay that
/// fails is an internal error (`EQV0007`) and reads as a hit, so no difference rests on it.
fn note_side_hits(st: &mut State, m: &Miter, model: &[u8], text: &str, path: &Path) -> bool {
    if m.side_conditions.is_empty() {
        return true;
    }
    let bads: Vec<u32> = m
        .side_conditions
        .iter()
        .map(|o| u32::try_from(o.bad).unwrap_or(u32::MAX))
        .collect();
    match sc_equiv_aig::first_hits(model, text, &bads) {
        Ok(hits) => {
            let file = file_name(path);
            let mut clean = true;
            for (slot, hit) in st.side_hits.iter_mut().zip(hits) {
                if let Some(step) = hit {
                    clean = false;
                    if slot.is_none() {
                        *slot = Some(SideHit {
                            step,
                            trace: file.clone(),
                        });
                    }
                }
            }
            clean
        }
        Err(e) => {
            st.internal_errors += 1;
            st.diags.push(Diagnostic::new(
                EQV0007,
                format!(
                    "the side-condition bads of the trace for {} could not be replayed: {e}",
                    file_name(path)
                ),
            ));
            false
        }
    }
}

/// Rule "side conditions": an output bit counts as proved only when every side-condition bad is
/// covered too (`prove` already builds no partial certificate otherwise; this keeps the
/// bookkeeping closed whatever the stages above did). Then the side conditions are reported
/// ([`report_side_conditions`]). A cover target proved unreachable on the model does not carry
/// over to the run where a side condition fires, so with one not covered it reads open.
fn settle_side_conditions(
    st: &mut State,
    gold: &Model,
    m: &Miter,
    proved: bool,
    certified: &[u32],
    proved_bits: &mut [bool],
    cover: &mut [CoverStatus],
) {
    let covered = proved || side_conditions_held(&m.side_conditions, certified);
    if !covered {
        for b in proved_bits.iter_mut() {
            *b = false;
        }
        for c in cover.iter_mut() {
            if *c == CoverStatus::Unreachable {
                *c = CoverStatus::Open;
            }
        }
    }
    report_side_conditions(st, gold, m, covered);
}

/// The end of the side-condition rules: each side-condition bad that no accepted certificate
/// covers (`covered` says all are) and that a replayed trace shows is a refusal with the code
/// and message of the construct that recorded it, the instance, the step and the trace file;
/// each one neither covered nor shown is `EQV0025`. Both in the order of the side conditions,
/// so the output does not depend on the threads.
fn report_side_conditions(st: &mut State, gold: &Model, m: &Miter, covered: bool) {
    if m.side_conditions.is_empty() {
        return;
    }
    if covered {
        // A certificate of the full model and a replayed trace of one of its bads cannot both
        // be right: the checker or the lowering is broken.
        if st.side_hits.iter().any(Option::is_some) {
            st.internal_errors += 1;
            st.diags.push(Diagnostic::new(
                EQV0006,
                "an accepted certificate covers a side-condition bad that a replayed trace shows",
            ));
        }
        return;
    }
    for (k, sc) in m.side_conditions.iter().enumerate() {
        let Some(c) = gold.side_conditions.get(sc.side_condition) else {
            st.internal_errors += 1;
            st.diags.push(Diagnostic::new(
                EQV0006,
                format!(
                    "the side-condition bad `{}` names no side condition of gold",
                    sc.label
                ),
            ));
            continue;
        };
        let mut base = c.refusal.clone();
        let place = if sc.path.is_root() {
            "the top module".to_owned()
        } else {
            format!("instance `{}`", sc.path.as_flat())
        };
        if let Some(hit) = st.side_hits.get(k).and_then(Clone::clone) {
            base.message = format!(
                "{}; the side condition fires in {place} in step {} of the trace cex/{} ({})",
                base.message, hit.step, hit.trace, sc.label
            );
            refuse(st, vec![base]);
        } else {
            let message = format!(
                "no certificate covers `{}` and no trace shows it: {}",
                sc.label, base.message
            );
            st.diags.push(Diagnostic::new(EQV0025, message));
        }
    }
}

/// Rule "paired start", the refutation of the claim: a trace fixes one gold start, so it
/// counts as `different` only when no gold start matches. The check fixes
/// the impl starts and the inputs of the trace, leaves every free gold start free, and asks
/// whether some gold start keeps the bit of the trace equal (its bad of the miter without
/// pairs is false) in every step of the trace. UNSAT confirms the difference of that bit, so
/// it refutes the claim; a difference that needs two bits at once stays undecided; SAT refutes only the pairing
/// (`EQV0016`) and the bit stays undecided; a check that cannot run or stops leaves it
/// undecided. The result is written next to the trace. A miter without a free gold start
/// needs no check.
fn claim_refuted(
    cx: &Ctx<'_>,
    st: &mut State,
    m: &Miter,
    m0: &Miter,
    trace: &Trace,
    target: u32,
    budget: &SearchBudget,
) -> bool {
    claims_refuted(cx, st, (m, m0), trace, &[target], budget) == [true]
}

/// The gates that the starts of gold reach in the unrolled miter at most, 16 bytes each: a check
/// with more is not run, and the bit stays undecided.
const START_GATES: usize = 1 << 25;

/// [`claim_refuted`] for several bits of one trace, with one answer for each: they share the
/// unrolling and the solver.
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
    if !gold_free && m.start_inputs.is_empty() {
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
    let (results, work) = covers_observed(&query, 0, &budget, &mut |_| {});
    st.sat_calls += 1;
    st.claims.checks += 1;
    st.claims.work += work;
    st.claims.ms += cx.clock.ms().saturating_sub(started);
    if let Some(stop) = first_stop(&results) {
        match stop {
            SearchStop::Work => st.claims.work_stops += 1,
            SearchStop::Time => st.claims.guard_stops += 1,
            SearchStop::Conflicts => st.claims.conflict_stops += 1,
            _ => {}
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

/// Shows a bounded search while it runs: the counts `<phase>-at-*` hold its progress (replaced
/// at each call, so they do not grow) and the statistics are flushed. Written at most once per
/// target and frame.
fn show_progress(cx: &Ctx<'_>, st: &mut State, phase: &str, p: &BmcProgress) {
    let prefix = format!("{phase}-at-");
    st.counts.retain(|(n, _)| !n.starts_with(&prefix));
    for (name, v) in [
        ("frame", u64::from(p.frame)),
        ("open", p.open),
        ("calls", p.calls),
        ("work", p.work),
        ("call-ms", p.ms),
        ("max-call-ms", p.max_call_ms),
        ("max-call-work", p.max_call_work),
    ] {
        st.counts.push((format!("{prefix}{name}"), v));
    }
    flush_stats(cx, st);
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

/// The combinational graph of the gold start check of [`claim_refuted`]: [`unroll_starts`] as a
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
/// (`Miter::gold_frees`). Gives for each of `targets` whether that bad of `m0` holds in some step.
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
    let gold_frees: std::collections::BTreeSet<u32> =
        m0.gold_frees.iter().map(|l| l.var()).collect();
    let mut all_equal = vec![g.constant(true); targets.len()];
    // Some side-condition bad holds in some step of the trace under this gold start.
    let mut none_fired = g.constant(true);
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
        for o in &m0.side_conditions {
            let (_, ob) = m0.model.bads().get(o.bad)?;
            let ob = get(&map, *ob);
            none_fired = g.and(none_fired, G::not(ob));
        }
        state = m0
            .model
            .latches()
            .iter()
            .map(|l| get(&map, l.next))
            .collect();
    }
    // Rule "paired start": some gold start keeps the bit equal in every step, or makes some
    // side-condition bad hold in some step (then the side condition fails, and the trace says
    // nothing about the claim).
    let differs = all_equal.into_iter();
    Some(differs.map(|all| g.and(G::not(all), none_fired)).collect())
}

/// Step 6: a checked trace for each cover target, or a proof that it is unreachable.
fn covered(cx: &Ctx<'_>, st: &mut State, m: &Miter) -> Vec<CoverStatus> {
    cx.begin("cover");
    let n = m.cover.bads().len();
    let mut out = vec![CoverStatus::Open; n];
    let red = reduce(cx, &m.cover, m);
    let budget = cx.bmc_budget(st, "cover-bmc");
    let p = cx.live.phase("cover-bmc-search");
    let (results, work) = covers_observed(&red.aig, cx.p.bmc_depth, &budget, &mut |p| {
        show_progress(cx, st, "cover-bmc", p);
    });
    drop(p);
    flush_stats(cx, st);
    st.counts.push(("work-cover-bmc".to_owned(), work));
    report_stop(st, "cover-bmc", "equiv.bmc_work", first_stop(&results));
    st.sat_calls += 1;
    // The confirmations are independent: each writes its own file and reads the shared model.
    // The model file is read once, and only when some target has a trace; the graph is shared by
    // reference and dropped when the replays are done, so it is not held through the cover
    // induction below. A confirmation holds its own two rows of values (about two bytes per
    // variable of the model), so the peak memory is the file and graph of the model plus
    // threads times one confirmation. The cost of a replay is its steps times the variables of
    // the model, and the variables are the same for every target, so the number of steps is the
    // cost: the map starts the deepest traces first from one shared queue and the shortest
    // fill the gaps, so the tail is at most one replay of the deepest trace, which started
    // first. The results come back in target order and are settled serially in that order, so
    // diagnostics, counts and files do not depend on the thread count. Reading and parsing the
    // model is serial and grows with the design, once per run.
    let checked: Vec<Option<Checked>> = if results
        .iter()
        .any(|(_, r)| matches!(r, BmcResult::Trace(_)))
    {
        let file = std::fs::read(cx.layout.cover()).unwrap_or_default();
        let shared = read_model(&file);
        drop(file);
        let corrupt = cx.corrupt;
        let layout = &cx.layout;
        sc_kernel::try_map_costed(
            &results,
            |(_, r)| match r {
                BmcResult::Trace(t) => t.steps.len() as u64,
                BmcResult::NoneUpTo(_) | BmcResult::Stopped(_) => 0,
            },
            |_, (target, r)| {
                Ok(match r {
                    BmcResult::Trace(trace) => Some(check_one(
                        corrupt,
                        &shared,
                        &red.trace_back(trace),
                        Claim::Cover(*target),
                        &layout.cover_trace(*target),
                    )),
                    BmcResult::NoneUpTo(_) | BmcResult::Stopped(_) => None,
                })
            },
        )
        .unwrap_or_else(|_| unreachable!("the confirmations do not fail"))
    } else {
        results.iter().map(|_| None).collect()
    };
    let mut open = Vec::new();
    for ((target, _), c) in results.iter().zip(checked) {
        let target = *target;
        let ok = c.is_some_and(|c| {
            settle(st, c, &cx.layout.cover_trace(target), Source::Search).is_some()
        });
        if ok {
            out[target as usize] = CoverStatus::Covered;
        } else {
            open.push(target);
        }
    }
    if !open.is_empty() {
        // One induction over all open targets: a target that survives the fixed point is
        // proved by an inductive set of its own (the largest inductive set contains it).
        let sub = reduce(cx, &restrict_bads(&m.cover, &open), m);
        let sub_sim = hold_of(m, cx.p.reset_steps);
        let (cands, _, _) = lemma_candidates(cx.p, &sub_sim, None, &sub, &[]);
        let budget = cx.search_budget(st, "cover-induct", cx.p.budget.induct_work);
        let p = cx.live.phase("cover-induct");
        let ind = induct_with_on(
            &sub_sim,
            &sub.aig,
            &sub.rails,
            sub.first,
            cands,
            &budget,
            cx.step_check(),
        );
        st.sat_calls += calls(&ind);
        st.counts.push(("work-cover-induct".to_owned(), ind.work));
        drop(p);
        flush_stats(cx, st);
        report_stop(st, "cover-induct", "equiv.induct_work", ind.stopped);
        if ind.stopped.is_none() {
            for k in ind.proves {
                if let Some(&target) = open.get(k as usize) {
                    out[target as usize] = CoverStatus::Unreachable;
                }
            }
        }
    }
    flush_stats(cx, st);
    out
}

/// The output bits of the miter with what the steps found. `proved` holds, per bit, whether an
/// accepted certificate covers its bad; the slices are empty when their step did not run.
fn bits(
    m: &Miter,
    rates: &[(u64, u64)],
    different: &[bool],
    cover: &[CoverStatus],
    proved: &[bool],
) -> Vec<OutputBit> {
    m.outputs
        .iter()
        .enumerate()
        .map(|(i, o)| {
            let (x_steps, sim_steps) = rates.get(i).copied().unwrap_or((0, 0));
            let status = if different.get(i).copied().unwrap_or(false) {
                BitStatus::Different
            } else if proved.get(i).copied().unwrap_or(false) {
                BitStatus::Proved
            } else {
                BitStatus::Undecided
            };
            OutputBit {
                port: o.port.clone(),
                bit: o.bit.clone(),
                status,
                cover: cover.get(i).copied().unwrap_or(CoverStatus::Open),
                x_steps,
                sim_steps,
            }
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::{BadKind, OutputBitRef, cell_inputs_held, owned_together};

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
    fn unsupported_memory_limit_is_not_an_internal_defect() {
        let diagnostic = sc_api::diag::Diagnostic::new(
            crate::codes::EQV0018,
            "process tree memory limits require Linux",
        );
        assert!(!super::is_defect(&diagnostic));
    }

    #[test]
    fn the_gold_start_checks_of_a_run_share_one_work_budget() {
        use sc_equiv_search::SearchBudget;
        use std::time::Duration;
        let base = SearchBudget {
            conflicts: None,
            work: 0,
            backstop: Duration::from_secs(60),
            rounds: u32::MAX,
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
    fn a_partial_proof_needs_every_cell_input_bad() {
        let outs = [
            out("y", "y"),
            of_kind(BadKind::CellInput, "inst:u.A", "inst:u.A[0]"),
            out("z", "z"),
        ];
        assert!(!cell_inputs_held(&outs, &[0, 2]));
        assert!(cell_inputs_held(&outs, &[0, 1]));
        assert!(cell_inputs_held(&[out("y", "y")], &[]));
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
        assert!(cell_inputs_held(&outs, &[]));
        let mut p = vec![true, true, true, false];
        owned_together(&outs, &mut p);
        assert_eq!(p, vec![true, true, true, false]);
        // The last enable of the outputs has no partner; it is never paired with the bad after
        // them (a side-condition bad is no output).
        let outs = [out("y", "y"), of_kind(BadKind::TristateEnable, "q", "q.en")];
        let mut p = vec![true, true];
        owned_together(&outs, &mut p);
        assert_eq!(p, vec![true, true]);
    }

    #[allow(
        clippy::default_trait_access,
        reason = "sc-equiv may not name sc-core (`xtask/layers.toml`), so the path type stays unnamed"
    )]
    fn side(bad: usize, label: &str) -> sc_equiv_model::miter::SideConditionBad {
        sc_equiv_model::miter::SideConditionBad {
            bad,
            side_condition: 0,
            instance: String::new(),
            path: Default::default(),
            label: label.to_owned(),
        }
    }

    #[test]
    fn side_condition_bads_are_found_by_position_not_by_label() {
        use super::side_conditions_held;
        // The side condition is bad 3, whatever its label looks like; a port named `side:a` (bad 1)
        // does not count as one.
        let obl = [side(3, "y[0]")];
        assert!(side_conditions_held(&obl, &[0, 1, 3]));
        assert!(!side_conditions_held(&obl, &[0, 1, 2]));
        assert!(!side_conditions_held(&obl, &[]));
        assert!(side_conditions_held(&[], &[]));
        let outs = [out("side:a", "side:a"), out("y", "y")];
        assert!(
            cell_inputs_held(&outs, &[]),
            "an output named side:a is no side condition"
        );
        let two = [side(2, "side:a"), side(4, "inst:u.A[0]")];
        assert!(side_conditions_held(&two, &[2, 4]));
        assert!(!side_conditions_held(&two, &[2, 3]));
    }

    /// A hand-made miter without pairs: bad 0 is the input `in` (an output bit that differs
    /// whenever `in` is 1, whatever the gold start), bad 1 (a side condition, if `with`) is the
    /// free gold start `g`. The impl latch `i` has a free start.
    fn start_miter(with: bool) -> sc_equiv_model::miter::Miter {
        use sc_equiv_aig::names::{NameTable, RailMap};
        use sc_equiv_model::miter::{Miter, RegBitRef};
        let mut b = sc_equiv_aig::Aig::builder();
        let input = b.input("in");
        let g = b.latch("g", sc_equiv_aig::Init::Free);
        let i = b.latch("i", sc_equiv_aig::Init::Free);
        let (gl, il) = (b.latch_lit(g), b.latch_lit(i));
        b.set_next(g, gl);
        b.set_next(i, il);
        b.bad("size", input);
        if with {
            b.bad("side:g", gl);
        }
        let model = b.finish().unwrap();
        let cover = model.clone();
        let mut reg_bits = std::collections::BTreeMap::new();
        reg_bits.insert(gl, (sc_equiv_aig::Side::Gold, RegBitRef { reg: 0, bit: 0 }));
        reg_bits.insert(il, (sc_equiv_aig::Side::Impl, RegBitRef { reg: 0, bit: 0 }));
        Miter {
            model,
            cover,
            first: None,
            outputs: vec![out("size", "size")],
            side_conditions: if with {
                vec![side(1, "side:g")]
            } else {
                vec![]
            },
            names: NameTable::default(),
            rails: RailMap::default(),
            reg_bits,
            start_inputs: std::collections::BTreeMap::new(),
            gold_frees: vec![],
            gold_reg_origins: vec![],
            held: sc_equiv_model::miter::Held::default(),
            reset_inputs: vec![],
        }
    }

    /// Whether some gold start makes the query bad (rule "paired start") hold.
    fn start_query_satisfiable(m: &sc_equiv_model::miter::Miter) -> bool {
        // The trace: impl start 1, gold start 0, input 1: the output bit differs in step 0.
        let trace = sc_equiv_aig::Trace {
            init: vec![false, true],
            steps: vec![vec![true]],
        };
        let q = super::gold_start_query(m, m, &trace, &[0]).unwrap();
        // The query has one free input per free gold start that is read (here at most one).
        assert!(q.inputs().count() <= 1);
        [false, true].into_iter().any(|g| {
            let t = sc_equiv_aig::Trace {
                init: vec![],
                steps: vec![vec![g]],
            };
            sc_equiv_aig::eval(&q, &t).bad_at(0, 0)
        })
    }

    #[test]
    fn the_gold_start_check_also_accepts_a_start_that_fires_a_side_condition() {
        // Every gold start differs on the output bit, but the start g = 1 fires the side condition:
        // the trace says nothing about the claim, so the query is satisfiable (EQV0016, the bit
        // stays undecided). Without the side condition no gold start matches (a difference).
        assert!(start_query_satisfiable(&start_miter(true)));
        assert!(!start_query_satisfiable(&start_miter(false)));
    }

    /// Three values say that a bit differs only where it does for every gold start, and they do say it
    /// where no start is read.
    #[test]
    fn three_values_confirm_only_what_every_start_does() {
        let trace = |input| sc_equiv_aig::Trace {
            init: vec![false, true],
            steps: vec![vec![input]],
        };
        let always = |m: &sc_equiv_model::miter::Miter, input, target| {
            super::unroll_starts(&mut super::Ternary, m, m, &trace(input), &[target]).unwrap()[0]
        };
        let (with, without) = (start_miter(true), start_miter(false));
        assert_eq!(always(&without, true, 0), Some(true));
        assert_eq!(always(&without, false, 0), Some(false));
        // The start that fires the side condition is not excluded.
        assert_eq!(always(&with, true, 0), None);
        // Bad 1 is the start itself.
        assert_eq!(always(&with, true, 1), None);
    }

    fn settle_gold() -> sc_equiv_model::ir::Model {
        sc_equiv_model::ir::Model {
            modules: vec![],
            top: sc_equiv_model::ir::ModuleId(0),
            side_conditions: vec![sc_equiv_model::ir::SideCondition {
                module: sc_equiv_model::ir::ModuleId(0),
                sig: sc_equiv_model::ir::SigId(0),
                refusal: sc_api::diag::Diagnostic::new(sc_equiv_model::codes::EQV0320, "the loop"),
            }],
            wires: std::collections::BTreeMap::new(),
        }
    }

    #[test]
    fn an_uncovered_side_condition_clears_the_proof_and_is_undecided() {
        let m = start_miter(true);
        let mut st = super::State {
            side_hits: vec![None],
            ..Default::default()
        };
        let mut bits = vec![true];
        let mut cover = vec![super::CoverStatus::Unreachable];
        super::settle_side_conditions(
            &mut st,
            &settle_gold(),
            &m,
            false,
            &[0],
            &mut bits,
            &mut cover,
        );
        assert_eq!(bits, [false]);
        assert_eq!(cover, [super::CoverStatus::Open]);
        assert_eq!(st.diags.len(), 1);
        assert_eq!(st.diags[0].code().as_str(), "EQV0025");
        assert!(st.diags[0].message.contains("`side:g`"), "{:?}", st.diags);
        assert!(st.diags[0].message.contains("the loop"), "{:?}", st.diags);
        assert_eq!(st.refusals, 0);
    }

    #[test]
    fn a_shown_side_condition_is_a_refusal_with_the_trace() {
        let m = start_miter(true);
        let mut st = super::State {
            side_hits: vec![Some(super::SideHit {
                step: 3,
                trace: "b1.witness".to_owned(),
            })],
            ..Default::default()
        };
        let mut bits = vec![true];
        let mut cover = vec![super::CoverStatus::Open];
        super::settle_side_conditions(
            &mut st,
            &settle_gold(),
            &m,
            false,
            &[],
            &mut bits,
            &mut cover,
        );
        assert_eq!(bits, [false]);
        assert_eq!(st.refusals, 1);
        assert_eq!(st.diags.len(), 1);
        assert_eq!(st.diags[0].code().as_str(), "EQV0320");
        let msg = &st.diags[0].message;
        assert!(msg.contains("step 3 of the trace cex/b1.witness"), "{msg}");
        assert!(msg.contains("the top module"), "{msg}");
    }

    #[test]
    fn a_certificate_and_a_trace_on_one_side_condition_is_an_internal_error() {
        let m = start_miter(true);
        let mut st = super::State {
            side_hits: vec![Some(super::SideHit {
                step: 0,
                trace: "b1.witness".to_owned(),
            })],
            ..Default::default()
        };
        let mut bits = vec![true];
        let mut cover = vec![super::CoverStatus::Open];
        super::settle_side_conditions(
            &mut st,
            &settle_gold(),
            &m,
            true,
            &[0, 1],
            &mut bits,
            &mut cover,
        );
        assert_eq!(bits, [true]);
        assert_eq!(st.internal_errors, 1);
        assert_eq!(st.diags[0].code().as_str(), "EQV0006");
    }
}
