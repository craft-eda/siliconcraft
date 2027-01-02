//! The check of two circuits that are paired at their cut points: the Bit IR side of the proof
//! engine `craft-prove`.
//!
//! A check restricts the two modules to the cones of the outputs it is asked about, copies them
//! into one [`craft_prove::Cone`] (`crate::convert`), and asks the engine whether each output pair
//! is equal. The engine sweeps the cone (simulation classes, structural hashing, matching by
//! truth tables, SAT); its module `craft_prove::sweep` describes the method. The answer is
//! translated back to the points of the cut, and every difference is simulated on the two
//! circuits before it is reported, so a wrong copy or a wrong engine cannot report one.
//!
//! The check is a self-check of our own work. It is never the sign-off verdict.

use std::sync::Arc;

use craft_api::diag::Diagnostic;
use craft_bit::{BModuleId, BitIr, Lit, NodeId, NodeKind};
use craft_kernel::Job;
use craft_prove::{Goal, Outcome, ProveError, Task, Verdict};
pub use craft_prove::{HintCounts, MEMBER_TRIES, ProveOpts as CheckOpts, SharedOpts};
use craft_sat::SatSolver;

use crate::codes::{CHK0001, CHK0002, CHK0003, CHK0103};
use crate::convert::Copied;
use crate::cut::{Cut, CutPoint, Pair, Pairs, SeqPin};
use crate::index::LocalIndex;
use crate::patterns::Patterns;
use crate::sim::{SimGraph, cut_order};

/// The verdict on one output pair.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum OutStatus {
    /// The two outputs are equal for every input.
    Equal,
    /// The outputs differ. The assignment gives a value to every paired input that the cones
    /// of the checked outputs read (all of them for a check of a whole list), named by the
    /// point of the first circuit, and the outputs differ under it. For a flop control that
    /// sets on one side and resets on the other, the assignment makes a control active.
    Differs(Vec<(CutPoint, bool)>),
    /// The solver used its budget without an answer.
    Undecided,
}

/// The result of [`check_comb`].
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct CheckReport {
    /// The status of each output pair, named by the point of the first circuit, in the order
    /// of the pairs.
    pub outputs: Vec<(CutPoint, OutStatus)>,
    /// Whether any SAT call used its budget without an answer. A call on a candidate pair
    /// that is exhausted only costs a merge; a call on an output makes it `Undecided`.
    pub exhausted: bool,
    /// The pairs proved equal and merged: the gates of the first circuit merged by its
    /// reduction, and the nodes of the second merged by the sweep and the escalation.
    pub merged: u32,
    /// The output pairs asked: all of them, or up to and including the one that stopped the
    /// check ([`Stop`]). An output not asked is `Undecided`.
    pub asked: u32,
    /// Whether the check stopped before it asked every output ([`Stop`]).
    pub stopped: bool,
    /// The gates merged by structural hashing, without a solver call: gates of the first
    /// circuit onto earlier gates of the first, and gates of the second onto literals of
    /// either circuit.
    pub hashed: u32,
    /// The rounds of the sweep: each asks the nodes of the second circuit that the round
    /// before refuted against every member it asked, after their counterexamples split the
    /// classes.
    pub rounds: u32,
    /// The second checks of [`CheckOpts::local`] that were not run (0 or 1 for one check, summed
    /// over units by the caller) because the escalation allowance left could not pay one round
    /// of escalation (the rule is in the design page `equivalence`).
    pub second_skipped: u32,
    /// What became of the hints of the check.
    pub hints: HintCounts,
}

/// When a check gives up instead of spending the budget on the rest. A stop only turns work
/// into `Undecided` outputs, never into an `Equal` one, so it is for a caller that refuses
/// the answer when any output is open. [`Stop::NEVER`] is the behaviour of [`check_comb`].
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Stop {
    /// Stop at the first output that is `Undecided`; the outputs after it are not asked (their
    /// simulation still runs).
    pub first_undecided: bool,
}

impl Stop {
    /// No early stop.
    pub const NEVER: Stop = Stop {
        first_undecided: false,
    };
}

impl CheckReport {
    /// Whether every output is proved equal.
    #[must_use]
    pub fn all_equal(&self) -> bool {
        self.outputs.iter().all(|o| o.1 == OutStatus::Equal)
    }

    /// The diagnostics of the report: `CHK0001` for each output that differs (with a
    /// counterexample) and `CHK0002` for each output that is undecided. `name` names a point
    /// of the first circuit, for example with [`crate::id_key`].
    #[must_use]
    pub fn diagnostics(&self, name: &dyn Fn(&CutPoint) -> Option<String>) -> Vec<Diagnostic> {
        let show = |p: &CutPoint| name(p).unwrap_or_else(|| format!("{p:?}"));
        let mut out = Vec::new();
        for (point, status) in &self.outputs {
            match status {
                OutStatus::Equal => {}
                OutStatus::Differs(cex) => {
                    const SHOWN: usize = 16;
                    let mut text: Vec<String> = cex
                        .iter()
                        .take(SHOWN)
                        .map(|(p, v)| format!("{}={}", show(p), u8::from(*v)))
                        .collect();
                    if cex.len() > SHOWN {
                        text.push(format!("and {} more", cex.len() - SHOWN));
                    }
                    let under = if cex.is_empty() {
                        "counterexample: the circuits have no inputs".to_string()
                    } else {
                        format!("counterexample: {}", text.join(", "))
                    };
                    out.push(Diagnostic::new(
                        CHK0001,
                        format!("output `{}` differs; {under}", show(point)),
                    ));
                }
                OutStatus::Undecided => out.push(Diagnostic::new(
                    CHK0002,
                    format!(
                        "output `{}` is undecided within the conflict budget",
                        show(point)
                    ),
                )),
            }
        }
        out
    }
}

/// Whether the node is an AND or XOR gate.
pub(crate) fn is_gate(ir: &BitIr, n: NodeId) -> bool {
    matches!(ir.node_kind(n), NodeKind::And | NodeKind::Xor)
}

/// Whether the point is the asynchronous or synchronous control of a flop.
fn is_control(p: &CutPoint) -> bool {
    matches!(
        p,
        CutPoint::Seq {
            pin: SeqPin::Async | SeqPin::Sync,
            ..
        }
    )
}

/// Whether the control of a flop point sets or resets it. `None` for any other point.
fn control_kind(ir: &BitIr, p: &CutPoint) -> Option<craft_bit::SetReset> {
    let CutPoint::Seq { seq, pin } = *p else {
        return None;
    };
    let info = ir.seq_info(seq);
    match pin {
        SeqPin::Async => info.async_ctrl.map(|c| c.1),
        SeqPin::Sync => info.sync_ctrl.map(|c| c.1),
        _ => None,
    }
}

/// The counterexamples that are replayed at once: the patterns of one word.
const CEX_BATCH: usize = 64;

/// Replays the counterexample of every `Differs` output on both circuits, 64 at a time, on the
/// graphs the caller already built.
/// Output `k` must differ under it, or, when `fire[k]` (a set control against a reset
/// control), one of its two controls must be active.
///
/// # Errors
/// `CHK0003` for the first output whose counterexample does not show it; the errors of
/// [`crate::sim::simulate`].
fn replay(
    (sim_a, cut_a): (&SimGraph, &Cut),
    (sim_b, cut_b): (&SimGraph, &Cut),
    outputs: &[(CutPoint, OutStatus)],
    fire: &[bool],
) -> Result<(), Diagnostic> {
    let shown: Vec<(usize, Vec<bool>)> = outputs
        .iter()
        .enumerate()
        .filter_map(|(k, (_, st))| match st {
            OutStatus::Differs(cex) => Some((k, cex.iter().map(|c| c.1).collect())),
            _ => None,
        })
        .collect();
    if shown.is_empty() {
        return Ok(());
    }
    for chunk in shown.chunks(CEX_BATCH) {
        let cex: Vec<Vec<bool>> = chunk.iter().map(|c| c.1.clone()).collect();
        let Some(word) = cex_patterns(&cex, cut_a.inputs.len()) else {
            continue;
        };
        let wa = sim_a.run(&word)?;
        let wb = sim_b.run(&word)?;
        for (bit, (k, _)) in chunk.iter().enumerate() {
            let bit = u32::try_from(bit).unwrap_or(u32::MAX);
            let x = wa.bit(cut_a.outputs[*k].1, bit);
            let y = wb.bit(cut_b.outputs[*k].1, bit);
            let replays = match (x, y) {
                (Some(x), Some(y)) if fire[*k] => x || y,
                (Some(x), Some(y)) => x != y,
                _ => false,
            };
            if !replays {
                return Err(Diagnostic::new(
                    CHK0003,
                    format!(
                        "the counterexample of output {:?} does not show its difference when                          it is simulated; the check is wrong, not the circuit",
                        outputs[*k].0
                    ),
                ));
            }
        }
    }
    Ok(())
}

/// One word of patterns from the first 64 input assignments, assignment `k` in bit `k`. The
/// bits after the last assignment are 0, which is an input assignment too.
fn cex_patterns(cex: &[Vec<bool>], inputs: usize) -> Option<Patterns> {
    let rows = (0..inputs)
        .map(|i| {
            cex.iter()
                .take(CEX_BATCH)
                .enumerate()
                .fold(0u64, |w, (k, a)| w | (u64::from(a[i]) << k))
        })
        .collect();
    Patterns::from_rows(1, rows)
}

/// Compares module `a.1` of `a.0` with module `b.1` of `b.0` at the paired points.
///
/// Both circuits are cut at their inputs, and an input of the second circuit is its pair in
/// the first, so a flop without reset is a free input and never 0. Each output pair is
/// `Equal` (proved), `Differs` (with an assignment of the inputs) or `Undecided` (the budget
/// ran out).
///
/// The solver is reset first and again whenever it has grown (`RESTART_VARS`), so
/// any clauses it held before the call are dropped.
///
/// The result is the same on every run: the patterns come from the seed, classes and queries
/// go in topological order, the solver restarts at fixed points and is deterministic.
///
/// With [`CheckOpts::local`], outputs that the check leaves undecided are asked once more by
/// a second check without the SAT reduction, the local matching and the member search (the
/// representative only), which merges other pairs:
/// the two strategies decide different outputs, and each answer is exact, so an output keeps
/// the answer of whichever check decided it.
///
/// # Errors
/// `CHK0102` for a combinational loop and `CHK0103` when the pairs do not describe the
/// modules (see [`crate::sim::simulate`]); `KRN0002` or `KRN0003` from the job.
pub fn check_comb(
    a: (&BitIr, BModuleId),
    b: (&BitIr, BModuleId),
    pairs: &Pairs,
    opts: &CheckOpts,
    solver: &mut dyn SatSolver,
    job: &Job,
) -> Result<CheckReport, Diagnostic> {
    check_comb_stop(a, b, pairs, opts, Stop::NEVER, solver, job)
}

/// [`check_comb`] that gives up as `stop` says: for a caller that refuses the answer when
/// any output stays open, so the rest of the budget is not spent. The outputs it decides
/// have the same status as in [`check_comb`] with the same options; the others are
/// `Undecided`, except that an unasked output whose simulation shows a difference is
/// `Differs`. With a stop, the escalation and the second check of `local` are not run.
///
/// # Errors
/// As [`check_comb`].
pub fn check_comb_stop(
    a: (&BitIr, BModuleId),
    b: (&BitIr, BModuleId),
    pairs: &Pairs,
    opts: &CheckOpts,
    stop: Stop,
    solver: &mut dyn SatSolver,
    job: &Job,
) -> Result<CheckReport, Diagnostic> {
    run(a, b, (pairs, None), (opts, stop, &[]), solver, job)
}

/// Compares the two circuits on `opts.sim_words` words of random patterns only, with no
/// solver call: an output whose two sides differ on a pattern is `Differs` with that pattern
/// as its counterexample, replayed on both circuits like any other; every other output is
/// `Undecided`, because simulation proves nothing. `opts.budget`, `opts.escalation`,
/// `opts.members` and `opts.local` are not read.
///
/// # Errors
/// As [`check_comb`].
pub fn check_simulated(
    a: (&BitIr, BModuleId),
    b: (&BitIr, BModuleId),
    pairs: &Pairs,
    opts: &CheckOpts,
) -> Result<CheckReport, Diagnostic> {
    let question = Question::new(a, b, (pairs, None), &[])?;
    let task = question.task(opts, Stop::NEVER);
    let mut report = question.report(craft_prove::simulate(&task).map_err(refused)?)?;
    report.asked = u32::try_from(report.outputs.len()).unwrap_or(u32::MAX);
    Ok(report)
}

/// A candidate pair that the caller knows of: literal `b` of the second circuit is expected to
/// equal literal `a` of the first. A hint is only a question to ask first; the check merges
/// the two only when it proves them equal.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Hint {
    /// The literal of the first circuit.
    pub a: Lit,
    /// The literal of the second circuit.
    pub b: Lit,
}

/// [`check_comb`] that asks the candidate pairs of `hints` first. Before the reduction and the
/// sweep, each gate of the second circuit with hints is asked against its hinted literals, in
/// topological order and in the order of the list: a hint that simulation refutes is passed;
/// one whose truth table over the merged points of its cone equals the table of the gate
/// (in `craft-prove`) is merged without SAT; otherwise the solver is asked
/// within the budget of a call, and a proved pair is merged. A hint that is not proved
/// leaves the gate to the class search. Then only the gates on a path to an output that
/// avoids every merged gate are swept: the gates inside a proved cell are not asked, and the
/// reduction reduces only the classes of the gates left. Every merge is proved, so a wrong
/// hint costs only its query: the verdicts are those of [`check_comb`] up to the budget (a
/// hint can decide an output that the budget leaves `Undecided` without it). A hint whose
/// literals are not nodes of the two modules, or whose second literal is not a gate, is
/// passed. The second check of [`CheckOpts::local`] does not use the hints.
///
/// # Errors
/// As [`check_comb`].
pub fn check_comb_hinted(
    a: (&BitIr, BModuleId),
    b: (&BitIr, BModuleId),
    pairs: &Pairs,
    (opts, hints): (&CheckOpts, &[Hint]),
    solver: &mut dyn SatSolver,
    job: &Job,
) -> Result<CheckReport, Diagnostic> {
    run(a, b, (pairs, None), (opts, Stop::NEVER, hints), solver, job)
}

/// [`check_comb_hinted`] for the outputs `only` (indices into `pairs.outputs`) only, in that
/// order: the report holds those outputs. `index` is `PairIndex::new(pairs)`, and `hints` are
/// sorted by the node of their second literal (a stable sort keeps the order of the hints of
/// one node). The check sizes its tables by the cones of those
/// outputs on each side and the inputs they read, never by the modules, so a caller that
/// splits the outputs of a module into units pays for each unit by its cones only.
///
/// # Errors
/// As [`check_comb_hinted`]; an index of `outs` that is not an output is `CHK0103`.
pub fn check_comb_outputs(
    a: (&BitIr, BModuleId),
    b: (&BitIr, BModuleId),
    (pairs, index, only): (&Pairs, &PairIndex, &[usize]),
    (opts, hints): (&CheckOpts, &[Hint]),
    solver: &mut dyn SatSolver,
    job: &Job,
) -> Result<CheckReport, Diagnostic> {
    run(
        a,
        b,
        (pairs, Some((index, only))),
        (opts, Stop::NEVER, hints),
        solver,
        job,
    )
}

/// [`check_comb_hinted`] in parallel ([`craft_prove::prove_shared`]): the two modules are covered
/// once by many small tasks, each with a solver of its own, which share the pairs they prove. It
/// is for a pair of modules too large for one solver, in place of units with overlapping cones
/// ([`check_comb_outputs`]). The allowance `opts.escalation` is one for the whole check. The
/// report is the same at any thread count; near the budget it can leave other outputs open than
/// [`check_comb_hinted`].
///
/// # Errors
/// As [`check_comb`].
pub fn check_comb_shared(
    a: (&BitIr, BModuleId),
    b: (&BitIr, BModuleId),
    pairs: &Pairs,
    (opts, hints, shared): (&CheckOpts, &[Hint], &SharedOpts),
    job: &Job,
) -> Result<CheckReport, Diagnostic> {
    let question = Question::new(a, b, (pairs, None), hints)?;
    let task = question.task(opts, Stop::NEVER);
    question.report(craft_prove::prove_shared(&task, shared, job).map_err(refused)?)
}

/// [`check_comb_stop`] with hints ([`check_comb_hinted`]).
fn run(
    a: (&BitIr, BModuleId),
    b: (&BitIr, BModuleId),
    pairs: (&Pairs, Option<(&PairIndex, &[usize])>),
    (opts, stop, hints): (&CheckOpts, Stop, &[Hint]),
    solver: &mut dyn SatSolver,
    job: &Job,
) -> Result<CheckReport, Diagnostic> {
    let question = Question::new(a, b, pairs, hints)?;
    let task = question.task(opts, stop);
    question.report(craft_prove::prove(&task, solver, job).map_err(refused)?)
}

/// The diagnostic of a task without an outcome.
fn refused(e: ProveError) -> Diagnostic {
    match e {
        ProveError::Job(d) => *d,
        ProveError::TooLarge => Diagnostic::new(CHK0103, e.to_string()),
    }
}

/// One check as a question to the engine.
struct Question<'a> {
    a: &'a BitIr,
    b: &'a BitIr,
    pairs: Pairs,
    ix_a: Arc<LocalIndex>,
    ix_b: Arc<LocalIndex>,
    copied: Copied,
    goals: Vec<Goal>,
}

impl<'a> Question<'a> {
    /// The pairs and hints of a check over the copied cones.
    ///
    /// Memory: 16 bytes for each node of the two cones while the check runs, and the tables of
    /// the copy, which are dropped.
    ///
    /// # Errors
    /// As [`check_comb`], but for the job.
    fn new(
        a: (&'a BitIr, BModuleId),
        b: (&'a BitIr, BModuleId),
        pairs: (&Pairs, Option<(&PairIndex, &[usize])>),
        hints: &[Hint],
    ) -> Result<Question<'a>, Diagnostic> {
        // Every table of the check is sized by the cones of the outputs it is asked about, on
        // each side, so the check costs time and memory by those cones, not by the modules and
        // not by the designs. The inputs are those the cones read.
        let Restricted {
            pairs,
            ix_a,
            ix_b,
            hints: cone_hints,
        } = restrict(a, b, pairs, hints)?;
        let hints = cone_hints.as_deref().unwrap_or(hints);
        let copied = Copied::new((a.0, &ix_a), (b.0, &ix_b), &pairs, hints)?;
        let goals = pairs
            .outputs
            .iter()
            .zip(&copied.outputs)
            .map(|(p, &(x, y))| {
                // A control that sets on one side and resets on the other differs whenever either
                // control is active, so the two are equal only when neither can be.
                let kinds_differ = is_control(&p.a.0)
                    && is_control(&p.b.0)
                    && control_kind(a.0, &p.a.0) != control_kind(b.0, &p.b.0);
                if kinds_differ {
                    Goal::BothZero(x, y)
                } else {
                    Goal::Equal(x, y)
                }
            })
            .collect();
        Ok(Question {
            a: a.0,
            b: b.0,
            pairs,
            ix_a,
            ix_b,
            copied,
            goals,
        })
    }

    fn task<'t>(&'t self, opts: &'t CheckOpts, stop: Stop) -> Task<'t> {
        Task {
            cone: &self.copied.cone,
            goals: &self.goals,
            hints: &self.copied.hints,
            opts,
            stop_at_open: stop.first_undecided,
            words: &[],
        }
    }

    /// The answer by the points of the first circuit, with every difference replayed on both
    /// circuits.
    ///
    /// # Errors
    /// `CHK0003` for a difference that does not show.
    fn report(&self, out: Outcome) -> Result<CheckReport, Diagnostic> {
        let inputs = &self.pairs.inputs;
        let outputs: Vec<(CutPoint, OutStatus)> = self
            .pairs
            .outputs
            .iter()
            .zip(out.verdicts)
            .map(|(p, v)| {
                let status = match v {
                    Verdict::Proved { .. } => OutStatus::Equal,
                    Verdict::Refuted(leaves) => OutStatus::Differs(
                        inputs.iter().map(|q| q.a.0).zip(leaves.iter()).collect(),
                    ),
                    Verdict::Open(_) => OutStatus::Undecided,
                };
                (p.a.0, status)
            })
            .collect();
        if outputs.iter().any(|o| matches!(o.1, OutStatus::Differs(_))) {
            let fire: Vec<bool> = self
                .goals
                .iter()
                .map(|g| matches!(g, Goal::BothZero(..)))
                .collect();
            let (cut_a, cut_b) = cuts(&self.pairs);
            let sim_a = SimGraph::new(
                &self.ix_a,
                self.a,
                &cut_order(self.a, &self.ix_a, &cut_a)?,
                &cut_a,
            )?;
            let sim_b = SimGraph::new(
                &self.ix_b,
                self.b,
                &cut_order(self.b, &self.ix_b, &cut_b)?,
                &cut_b,
            )?;
            replay((&sim_a, &cut_a), (&sim_b, &cut_b), &outputs, &fire)?;
        }
        let s = out.stats;
        Ok(CheckReport {
            outputs,
            exhausted: s.exhausted,
            merged: s.merged,
            asked: s.asked,
            stopped: s.stopped,
            hashed: s.hashed,
            rounds: s.rounds,
            second_skipped: s.second_skipped,
            hints: s.hints,
        })
    }
}

/// The two cuts of a list of pairs.
pub(crate) fn cuts(pairs: &Pairs) -> (Cut, Cut) {
    let side = |of: fn(&Pair) -> (CutPoint, Lit)| Cut {
        inputs: pairs.inputs.iter().map(of).collect(),
        outputs: pairs.outputs.iter().map(of).collect(),
    };
    (side(|p| p.a), side(|p| p.b))
}

/// The input pairs of a list of pairs by the node of each side, so that a check of some
/// outputs finds the inputs its cones read without scanning the list. Built once per module
/// ([`check_comb_outputs`]).
#[derive(Clone, Debug)]
pub struct PairIndex {
    /// (node of the first circuit, input position), ascending.
    by_a: Vec<(u32, u32)>,
    /// (node of the second circuit, input position), ascending.
    by_b: Vec<(u32, u32)>,
}

impl PairIndex {
    /// The index of the input pairs of `pairs`.
    #[must_use]
    pub fn new(pairs: &Pairs) -> PairIndex {
        let rows = |side: fn(&Pair) -> Lit| {
            let mut v: Vec<(u32, u32)> = pairs
                .inputs
                .iter()
                .enumerate()
                .map(|(i, p)| (side(p).node().raw(), u32::try_from(i).unwrap_or(u32::MAX)))
                .collect();
            v.sort_unstable();
            v
        };
        PairIndex {
            by_a: rows(|p| p.a.1),
            by_b: rows(|p| p.b.1),
        }
    }

    fn find(rows: &[(u32, u32)], n: NodeId) -> Option<u32> {
        let at = rows.partition_point(|r| r.0 < n.raw());
        rows.get(at).filter(|r| r.0 == n.raw()).map(|r| r.1)
    }
}

/// What a check works on: its pairs, the local index of each side and, for a check of some
/// outputs, the hints of its cones.
struct Restricted {
    pairs: Pairs,
    ix_a: Arc<LocalIndex>,
    ix_b: Arc<LocalIndex>,
    hints: Option<Vec<Hint>>,
}

fn is_node_of(ir: &BitIr, m: BModuleId, n: NodeId) -> bool {
    n.raw() != 0 && n.raw() < ir.node_count() && ir.is_alive(n) && ir.node_module(n) == Some(m)
}

/// The pairs of a check, with the local index of each side. A check of all outputs of the
/// list (`None`) or of no output keeps the whole module: it validates the cut and the
/// structure of the two modules. A check of some outputs is restricted to the cones of those
/// outputs on each side, the inputs those cones read (found by `index`), and the hints whose
/// second literal is a gate of the second cone (the cone of the first literal of such a hint
/// joins the first side, so a hint is asked as it would be in the module). A source node of a
/// cone that is no input pair is `CHK0103` in the simulation.
///
/// Memory and time: by the cones and the hints of those gates, never by the module; the
/// list of hints must be sorted by the node of the second literal.
///
/// # Errors
/// `CHK0103`, `CHK0105` and `CHK0106` for a cut point or a fanin of a cone that is not a
/// live node of its module.
fn restrict(
    (ira, ma): (&BitIr, BModuleId),
    (irb, mb): (&BitIr, BModuleId),
    (pairs, sel): (&Pairs, Option<(&PairIndex, &[usize])>),
    hints: &[Hint],
) -> Result<Restricted, Diagnostic> {
    let whole = |outputs: Vec<Pair>| Restricted {
        pairs: Pairs {
            inputs: pairs.inputs.clone(),
            outputs,
        },
        ix_a: Arc::new(LocalIndex::new(ira, ma)),
        ix_b: Arc::new(LocalIndex::new(irb, mb)),
        hints: None,
    };
    let Some((index, only)) = sel else {
        return Ok(whole(pairs.outputs.clone()));
    };
    let outputs: Vec<Pair> = only
        .iter()
        .map(|&o| {
            pairs.outputs.get(o).cloned().ok_or_else(|| {
                Diagnostic::new(CHK0103, format!("output {o} is not an output of the pairs"))
            })
        })
        .collect::<Result<_, _>>()?;
    if outputs.is_empty() {
        return Ok(whole(outputs));
    }
    let cone_b = LocalIndex::cone_nodes(irb, mb, outputs.iter().map(|p| p.b.1))?;
    let mut mine: Vec<Hint> = Vec::new();
    for &n in cone_b.iter().filter(|&&n| is_gate(irb, n)) {
        let lo = hints.partition_point(|h| h.b.node().raw() < n.raw());
        mine.extend(
            hints[lo..]
                .iter()
                .take_while(|h| h.b.node() == n)
                .filter(|h| h.a.node().raw() == 0 || is_node_of(ira, ma, h.a.node())),
        );
    }
    let roots_a = outputs
        .iter()
        .map(|p| p.a.1)
        .chain(mine.iter().map(|h| h.a));
    let cone_a = LocalIndex::cone_nodes(ira, ma, roots_a)?;
    let mut picked = std::collections::BTreeSet::new();
    let (mut nodes_a, mut nodes_b) = (cone_a.clone(), cone_b.clone());
    for (nodes, ir, rows) in [(&cone_a, ira, &index.by_a), (&cone_b, irb, &index.by_b)] {
        for &n in nodes.iter().filter(|&&n| !is_gate(ir, n)) {
            if let Some(i) = PairIndex::find(rows, n) {
                picked.insert(i);
            }
        }
    }
    let mut inputs = Vec::with_capacity(picked.len());
    for i in picked {
        let p = &pairs.inputs[i as usize];
        // The point on the other side is a source of its module as well, in or out of the cone.
        if is_node_of(ira, ma, p.a.1.node()) && !is_gate(ira, p.a.1.node()) {
            nodes_a.push(p.a.1.node());
        }
        if is_node_of(irb, mb, p.b.1.node()) && !is_gate(irb, p.b.1.node()) {
            nodes_b.push(p.b.1.node());
        }
        inputs.push(p.clone());
    }
    for v in [&mut nodes_a, &mut nodes_b] {
        v.sort_unstable();
        v.dedup();
    }
    Ok(Restricted {
        pairs: Pairs { inputs, outputs },
        ix_a: Arc::new(LocalIndex::of_nodes(nodes_a)),
        ix_b: Arc::new(LocalIndex::of_nodes(nodes_b)),
        hints: Some(mine),
    })
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used, reason = "tests unwrap")]

    use super::*;
    use crate::cut::{comb_cut, id_key, pair};

    /// `y` is the AND (or the OR) of `x[0]` and `x[1]`.
    fn gate(or: bool) -> (BitIr, BModuleId) {
        let mut ir = BitIr::new();
        let m = ir.add_module("g");
        let a = ir.add_input(m, "x", 0).unwrap();
        let b = ir.add_input(m, "x", 1).unwrap();
        let y = if or {
            ir.and(m, a.not(), b.not(), None).unwrap().not()
        } else {
            ir.and(m, a, b, None).unwrap()
        };
        ir.add_output(m, "y", 0, y).unwrap();
        (ir, m)
    }

    #[test]
    fn a_batch_of_more_than_64_counterexamples_makes_one_word() {
        // A member search adds up to MEMBER_TRIES counterexamples after the batch is full.
        // Assignment k sets input 0 when k is even: bit k of the row, for the first 64 only.
        let cex: Vec<Vec<bool>> = (0..CEX_BATCH + MEMBER_TRIES as usize)
            .map(|k| vec![k % 2 == 0, true])
            .collect();
        let p = cex_patterns(&cex, 2).unwrap();
        assert_eq!(p.words(), 1);
        assert_eq!(p.row(0), [0x5555_5555_5555_5555]);
        assert_eq!(p.row(1), [u64::MAX]);
    }

    #[test]
    fn a_counterexample_that_does_not_replay_is_chk0003() {
        let (a, b) = (gate(false), gate(true));
        let pairs = pair(
            &comb_cut(&a.0, a.1),
            &comb_cut(&b.0, b.1),
            &id_key(&a.0),
            &id_key(&b.0),
        )
        .unwrap();
        let cut = |side: usize| Cut {
            inputs: pairs
                .inputs
                .iter()
                .map(|p| if side == 0 { p.a } else { p.b })
                .collect(),
            outputs: pairs
                .outputs
                .iter()
                .map(|p| if side == 0 { p.a } else { p.b })
                .collect(),
        };
        let (cut_a, cut_b) = (cut(0), cut(1));
        let point = pairs.outputs[0].a.0;
        let witness = |bits: [bool; 2]| {
            vec![(
                point,
                OutStatus::Differs(
                    pairs
                        .inputs
                        .iter()
                        .zip(bits)
                        .map(|(p, v)| (p.a.0, v))
                        .collect(),
                ),
            )]
        };
        let run = |out: &[(CutPoint, OutStatus)], fire: bool| {
            let (ix_a, ix_b) = (
                Arc::new(LocalIndex::new(&a.0, a.1)),
                Arc::new(LocalIndex::new(&b.0, b.1)),
            );
            let (ta, tb) = (
                crate::sim::topo_in(&a.0, &ix_a).unwrap(),
                crate::sim::topo_in(&b.0, &ix_b).unwrap(),
            );
            let (sim_a, sim_b) = (
                SimGraph::new(&ix_a, &a.0, &ta, &cut_a).unwrap(),
                SimGraph::new(&ix_b, &b.0, &tb, &cut_b).unwrap(),
            );
            replay((&sim_a, &cut_a), (&sim_b, &cut_b), out, &[fire])
        };
        // AND and OR differ when exactly one input is 1.
        assert_eq!(run(&witness([true, false]), false), Ok(()));
        // A corrupted witness: both 0 shows no difference.
        let err = run(&witness([false, false]), false).unwrap_err();
        assert_eq!(err.code().as_str(), CHK0003.as_str());
        assert!(
            err.message.contains("does not show its difference"),
            "{}",
            err.message
        );
        // As controls, the witness must make one of them active.
        assert_eq!(run(&witness([true, false]), true), Ok(()));
        let err = run(&witness([false, false]), true).unwrap_err();
        assert_eq!(err.code().as_str(), CHK0003.as_str());
        // Outputs that are equal are not replayed.
        assert_eq!(run(&[(point, OutStatus::Equal)], false), Ok(()));
    }
}
