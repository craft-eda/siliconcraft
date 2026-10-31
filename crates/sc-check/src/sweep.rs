//! SAT sweeping of two circuits that are paired at their cut points.
//!
//! The method, in order:
//!
//! 1. Simulate both circuits on the same random patterns.
//! 2. Group the nodes by their values on all patterns (a node and its complement are one
//!    class). A node of the second circuit that falls in the class of a node of the first is
//!    a candidate pair.
//! 3. In topological order, ask the solver whether each candidate pair can differ. A proven
//!    pair is merged: its equality is added as clauses and the node of the second circuit is
//!    replaced by its partner, so later cones read the first circuit through it. A pair that
//!    the budget does not decide is left alone. A pair that differs gives a counterexample;
//!    every 64 of them are simulated as one more word, which splits the classes.
//! 4. Decide each output pair: simulation first (a differing pattern is a counterexample),
//!    then the solver.
//! 5. Replay every counterexample through the simulator on both circuits. One that does not
//!    show its difference is a fault of the check (`CHK0003`), never a `CHK0001`.
//!
//! Only the cones asked about are loaded, and the solver is restarted when it has grown, so
//! a call costs about the size of its cones and not of the whole check. The check is linear
//! in the size of the job while the cones of single queries stay small. Two costs remain:
//! every 64 counterexamples the refinement simulates both whole circuits, and after a
//! restart the cone of a representative in the first circuit is loaded again.
//!
//! Simulation classes and SAT sweeping follow Kuehlmann et al. (2002) and Mishchenko et al.
//! (2005, 2006); see the design page `equivalence`.
//!
//! The check is a self-check of our own work. It is never the sign-off verdict.
#![allow(
    clippy::many_single_char_names,
    reason = "literals and nodes read best as a, b, n, x, y"
)]

use sc_api::diag::Diagnostic;
use sc_bit::{BModuleId, BitIr, Lit, NodeId, NodeKind};
use sc_kernel::Job;
use sc_sat::{Budget, SatResult, SatSolver};

use crate::cnf::{Encoder, Side};
use crate::codes::{CHK0001, CHK0002, CHK0003};
use crate::cut::{Cut, CutPoint, Pairs, SeqPin};
use crate::patterns::{Patterns, patterns};
use crate::sim::{Values, simulate, topo};

/// The settings of one check.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct CheckOpts {
    /// Words of 64 patterns to simulate before SAT is asked. At least one word is run.
    pub sim_words: u32,
    /// The conflict budget of each SAT call.
    pub budget: Budget,
    /// The seed of the patterns.
    pub seed: u64,
}

/// The verdict on one output pair.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum OutStatus {
    /// The two outputs are equal for every input.
    Equal,
    /// The outputs differ. The assignment gives a value to every paired input, named by the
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
fn is_gate(ir: &BitIr, n: NodeId) -> bool {
    matches!(ir.node_kind(n), NodeKind::And | NodeKind::Xor)
}

/// Marks the nodes in the cones of `roots`, by node number.
fn cone(ir: &BitIr, order: &[NodeId], roots: impl Iterator<Item = Lit>) -> Vec<bool> {
    let mut mark = vec![false; ir.node_count() as usize];
    for r in roots {
        mark[r.node().raw() as usize] = true;
    }
    for &n in order.iter().rev() {
        if mark[n.raw() as usize] && is_gate(ir, n) {
            for f in ir.fanins(n) {
                mark[f.node().raw() as usize] = true;
            }
        }
    }
    mark
}

/// The values of `n` over all patterns, flipped so that bit 0 of word 0 is 0, and whether it
/// was flipped. A node and its complement have the same normalised row.
fn signature(v: &Values, n: NodeId) -> Option<(Vec<u64>, bool)> {
    let row = v.node(n)?;
    let flip = row.first().is_some_and(|w| w & 1 == 1);
    Some((
        row.iter().map(|&w| if flip { !w } else { w }).collect(),
        flip,
    ))
}

/// Asks whether `x` and `y` can differ. The query variable is fixed false afterwards, so the
/// query leaves no assumption behind.
fn can_differ(
    s: &mut dyn SatSolver,
    x: sc_sat::Lit,
    y: sc_sat::Lit,
    budget: Budget,
    job: &Job,
) -> Result<SatResult, Diagnostic> {
    let q = sc_sat::Lit::pos(s.new_var());
    s.add_clause(&[!q, x, y]);
    s.add_clause(&[!q, !x, !y]);
    let r = s.solve(&[q], budget, job);
    s.add_clause(&[!q]);
    r
}

/// Asks whether the control `x` or the control `y` can be active (1). The query variable is
/// fixed false afterwards.
fn can_fire(
    s: &mut dyn SatSolver,
    x: sc_sat::Lit,
    y: sc_sat::Lit,
    budget: Budget,
    job: &Job,
) -> Result<SatResult, Diagnostic> {
    let q = sc_sat::Lit::pos(s.new_var());
    s.add_clause(&[!q, x, y]);
    let r = s.solve(&[q], budget, job);
    s.add_clause(&[!q]);
    r
}

fn merge(s: &mut dyn SatSolver, x: sc_sat::Lit, y: sc_sat::Lit) {
    s.add_clause(&[!x, y]);
    s.add_clause(&[x, !y]);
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
fn control_kind(ir: &BitIr, p: &CutPoint) -> Option<sc_bit::SetReset> {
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

/// The solver is restarted, and the cones are loaded again as they are asked for, when it
/// holds more than this many variables and has answered [`RESTART_CALLS`] calls since its
/// last restart. A call costs about the size of the loaded clauses, not of its cones, so the
/// bound keeps the cost of a call near the size of the cones it asks about, which keeps the
/// sweep linear while those cones stay small. A cone is loaded again after each restart.
/// Measured on the jobs of `synth.logic_opt`, see the design page `equivalence`.
const RESTART_VARS: u32 = 2_000;

/// The calls a solver answers at least between two restarts, so that cones shared by the
/// queries that follow each other are loaded once.
const RESTART_CALLS: u32 = 50;

/// The counterexamples of candidate pairs that are collected, one pattern each, before they
/// are simulated to split the classes.
const CEX_BATCH: usize = 64;

/// No class.
const NONE: u32 = u32::MAX;

/// The solver with the cones loaded so far.
struct Miter<'a> {
    irs: (&'a BitIr, &'a BitIr),
    enc: Encoder,
    /// Calls since the last restart.
    calls: u32,
}

impl Miter<'_> {
    fn lit(&mut self, s: &mut dyn SatSolver, side: Side, l: Lit) -> sc_sat::Lit {
        self.enc.lit(s, self.irs, side, l)
    }

    /// Restarts the solver when it is due. Called before a query, never between encoding a
    /// query and asking it.
    fn restart_if_due(&mut self, s: &mut dyn SatSolver) {
        if s.num_vars() > RESTART_VARS && self.calls >= RESTART_CALLS {
            s.reset();
            self.enc.forget();
            self.calls = 0;
        }
    }

    /// The value of each paired input under `model`, by the point of the first circuit. An
    /// input that no loaded cone reads is 0: no queried literal depends on it.
    fn witness(&self, pairs: &Pairs, model: &sc_sat::Model) -> Vec<bool> {
        pairs
            .inputs
            .iter()
            .map(|p| {
                self.enc
                    .var(Side::A, p.a.1.node())
                    .is_some_and(|v| model.lit_value(v) != p.a.1.is_compl())
            })
            .collect()
    }
}

/// The candidate classes: per node of each circuit its class (or [`NONE`]) and whether it is
/// in it complemented, and per class its representative, the first node of the first
/// circuit in topological order (the constant for class 0).
struct Classes {
    class_a: Vec<u32>,
    flip_a: Vec<bool>,
    class_b: Vec<u32>,
    flip_b: Vec<bool>,
    rep: Vec<Lit>,
}

impl Classes {
    /// The classes of the simulation values: every node of the first circuit in a cone, and
    /// every gate of the second circuit in a cone whose values a node of the first (or the
    /// constant) has.
    fn new(
        (va, ta, mark_a): (&Values, &[NodeId], &[bool]),
        (vb, tb, mark_b): (&Values, &[NodeId], &[bool]),
        irb: &BitIr,
        words: u32,
    ) -> Classes {
        let mut ids: std::collections::BTreeMap<Vec<u64>, u32> = std::collections::BTreeMap::new();
        ids.insert(vec![0; words as usize], 0);
        let mut c = Classes {
            class_a: vec![NONE; mark_a.len()],
            flip_a: vec![false; mark_a.len()],
            class_b: vec![NONE; mark_b.len()],
            flip_b: vec![false; mark_b.len()],
            rep: vec![Lit::FALSE],
        };
        for &n in ta {
            if !mark_a[n.raw() as usize] {
                continue;
            }
            if let Some((key, flip)) = signature(va, n) {
                let next = u32::try_from(c.rep.len()).unwrap_or(NONE);
                let id = *ids.entry(key).or_insert(next);
                if id == next {
                    c.rep.push(Lit::new(n, flip));
                }
                c.class_a[n.raw() as usize] = id;
                c.flip_a[n.raw() as usize] = flip;
            }
        }
        for &n in tb {
            if !mark_b[n.raw() as usize] || !is_gate(irb, n) {
                continue;
            }
            if let Some((key, flip)) = signature(vb, n)
                && let Some(&id) = ids.get(&key)
            {
                c.class_b[n.raw() as usize] = id;
                c.flip_b[n.raw() as usize] = flip;
            }
        }
        c
    }

    /// Splits the classes by one more word of values: the nodes of the first circuit, and
    /// the nodes `rest` of the second that are still to be asked.
    fn refine(&mut self, wa: &Values, wb: &Values, ta: &[NodeId], rest: &[NodeId]) {
        let mut ids: std::collections::BTreeMap<(u32, u64), u32> =
            std::collections::BTreeMap::new();
        ids.insert((0, 0), 0);
        let mut rep = vec![Lit::FALSE];
        for &n in ta {
            let i = n.raw() as usize;
            if self.class_a[i] == NONE {
                continue;
            }
            let l = Lit::new(n, self.flip_a[i]);
            let Some(w) = wa.word(l, 0) else {
                self.class_a[i] = NONE;
                continue;
            };
            let next = u32::try_from(rep.len()).unwrap_or(NONE);
            let id = *ids.entry((self.class_a[i], w)).or_insert(next);
            if id == next {
                rep.push(l);
            }
            self.class_a[i] = id;
        }
        for &n in rest {
            let i = n.raw() as usize;
            if self.class_b[i] == NONE {
                continue;
            }
            let w = wb.word(Lit::new(n, self.flip_b[i]), 0);
            self.class_b[i] = w
                .and_then(|w| ids.get(&(self.class_b[i], w)).copied())
                .unwrap_or(NONE);
        }
        self.rep = rep;
    }
}

/// Replays the counterexample of every `Differs` output on both circuits, 64 at a time.
/// Output `k` must differ under it, or, when `fire[k]` (a set control against a reset
/// control), one of its two controls must be active.
///
/// # Errors
/// `CHK0003` for the first output whose counterexample does not show it; the errors of
/// [`simulate`].
fn replay(
    (ira, ma, cut_a): (&BitIr, BModuleId, &Cut),
    (irb, mb, cut_b): (&BitIr, BModuleId, &Cut),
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
    for chunk in shown.chunks(CEX_BATCH) {
        let cex: Vec<Vec<bool>> = chunk.iter().map(|c| c.1.clone()).collect();
        let Some(word) = cex_patterns(&cex, cut_a.inputs.len()) else {
            continue;
        };
        let wa = simulate(ira, ma, cut_a, &word)?;
        let wb = simulate(irb, mb, cut_b, &word)?;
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

/// One word of patterns from up to 64 input assignments, assignment `k` in bit `k`. The bits
/// after the last assignment are 0, which is an input assignment too.
fn cex_patterns(cex: &[Vec<bool>], inputs: usize) -> Option<Patterns> {
    let rows = (0..inputs)
        .map(|i| {
            cex.iter()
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
/// # Errors
/// `CHK0102` for a combinational loop and `CHK0103` when the pairs do not describe the
/// modules (see [`simulate`]); `KRN0002` or `KRN0003` from the job.
#[allow(
    clippy::too_many_lines,
    reason = "one pass: simulate, sweep the candidates, decide the outputs"
)]
pub fn check_comb(
    a: (&BitIr, BModuleId),
    b: (&BitIr, BModuleId),
    pairs: &Pairs,
    opts: &CheckOpts,
    solver: &mut dyn SatSolver,
    job: &Job,
) -> Result<CheckReport, Diagnostic> {
    let ((ira, ma), (irb, mb)) = (a, b);
    let cut_a = Cut {
        inputs: pairs.inputs.iter().map(|p| p.a).collect(),
        outputs: pairs.outputs.iter().map(|p| p.a).collect(),
    };
    let cut_b = Cut {
        inputs: pairs.inputs.iter().map(|p| p.b).collect(),
        outputs: pairs.outputs.iter().map(|p| p.b).collect(),
    };
    let n_in = u32::try_from(pairs.inputs.len()).unwrap_or(u32::MAX);
    let pats: Patterns = patterns(opts.seed, n_in, opts.sim_words.max(1));
    let sim_span = tracing::info_span!("check_simulate", words = pats.words()).entered();
    let va = simulate(ira, ma, &cut_a, &pats)?;
    let vb = simulate(irb, mb, &cut_b, &pats)?;
    let (ta, tb) = (topo(ira, ma)?, topo(irb, mb)?);
    drop(sim_span);
    let mark_a = cone(ira, &ta, cut_a.outputs.iter().map(|o| o.1));
    let mark_b = cone(irb, &tb, cut_b.outputs.iter().map(|o| o.1));

    // The check restarts the solver when it has grown, so it starts from no clauses too.
    solver.reset();
    let mut miter = Miter {
        irs: (ira, irb),
        enc: Encoder::new(ira.node_count(), irb.node_count()),
        calls: 0,
    };
    for p in &pairs.inputs {
        let (la, lb) = (p.a.1, p.b.1);
        miter.enc.replace(
            lb.node(),
            Lit::new(la.node(), la.is_compl() != lb.is_compl()),
        );
    }
    let mut exhausted = false;

    let mut classes = Classes::new((&va, &ta, &mark_a), (&vb, &tb, &mark_b), irb, pats.words());
    // Sweep the second circuit in topological order against the classes.
    let sweep_span = tracing::info_span!(
        "check_sweep",
        sweep_nodes = tb.len(),
        sat_calls = tracing::field::Empty
    )
    .entered();
    let mut sat_calls = 0u32;
    let mut cex: Vec<Vec<bool>> = Vec::new();
    for (k, &n) in tb.iter().enumerate() {
        if cex.len() >= CEX_BATCH {
            if let Some(word) = cex_patterns(&cex, pairs.inputs.len()) {
                let wa = simulate(ira, ma, &cut_a, &word)?;
                let wb = simulate(irb, mb, &cut_b, &word)?;
                classes.refine(&wa, &wb, &ta, &tb[k..]);
            }
            cex.clear();
        }
        let c = classes.class_b[n.raw() as usize];
        if c == NONE {
            continue;
        }
        let ra = classes.rep[c as usize];
        let flip = classes.flip_b[n.raw() as usize];
        miter.restart_if_due(solver);
        let x = miter.lit(solver, Side::A, ra);
        let y = miter.lit(solver, Side::B, Lit::new(n, flip));
        if x == y {
            continue;
        }
        sat_calls += 1;
        miter.calls += 1;
        match can_differ(solver, x, y, opts.budget, job)? {
            SatResult::Unsat(_) => {
                merge(solver, x, y);
                // Node `n` is `ra` complemented by `flip`: later cones read the first circuit.
                miter.enc.replace(n, if flip { ra.not() } else { ra });
                miter.enc.alias(n, if flip { !x } else { x });
            }
            SatResult::Sat(model) => cex.push(miter.witness(pairs, &model)),
            SatResult::Exhausted => exhausted = true,
        }
    }

    sweep_span.record("sat_calls", sat_calls);
    drop(sweep_span);
    let _outs = tracing::info_span!("check_outputs", outputs = pairs.outputs.len()).entered();
    // The output pairs.
    let assignment = |values: &dyn Fn(usize) -> bool| -> Vec<(CutPoint, bool)> {
        pairs
            .inputs
            .iter()
            .enumerate()
            .map(|(i, p)| (p.a.0, values(i)))
            .collect()
    };
    let mut outputs = Vec::with_capacity(pairs.outputs.len());
    let mut fire = Vec::with_capacity(pairs.outputs.len());
    for p in &pairs.outputs {
        let (la, lb) = (p.a.1, p.b.1);
        let kinds_differ = is_control(&p.a.0)
            && is_control(&p.b.0)
            && control_kind(ira, &p.a.0) != control_kind(irb, &p.b.0);
        miter.restart_if_due(solver);
        // A control that sets on one side and resets on the other differs whenever either
        // control is active, so ask the solver whether one can be.
        let early = if kinds_differ {
            let x = miter.lit(solver, Side::A, la);
            let y = miter.lit(solver, Side::B, lb);
            miter.calls += 1;
            match can_fire(solver, x, y, opts.budget, job)? {
                SatResult::Sat(model) => {
                    let w = miter.witness(pairs, &model);
                    Some(OutStatus::Differs(assignment(&|i| w[i])))
                }
                SatResult::Exhausted => {
                    exhausted = true;
                    Some(OutStatus::Undecided)
                }
                SatResult::Unsat(_) => None,
            }
        } else {
            None
        };
        let status = if let Some(status) = early {
            status
        } else if let Some(pattern) = first_difference(&va, &vb, la, lb, pats.words()) {
            OutStatus::Differs(assignment(&|i| {
                pats.bit(u32::try_from(i).unwrap_or(0), pattern)
            }))
        } else {
            let x = miter.lit(solver, Side::A, la);
            let y = miter.lit(solver, Side::B, lb);
            if x == y {
                OutStatus::Equal
            } else {
                miter.calls += 1;
                match can_differ(solver, x, y, opts.budget, job)? {
                    SatResult::Unsat(_) => {
                        merge(solver, x, y);
                        OutStatus::Equal
                    }
                    SatResult::Sat(model) => {
                        let w = miter.witness(pairs, &model);
                        OutStatus::Differs(assignment(&|i| w[i]))
                    }
                    SatResult::Exhausted => {
                        exhausted = true;
                        OutStatus::Undecided
                    }
                }
            }
        };
        outputs.push((p.a.0, status));
        fire.push(kinds_differ);
    }
    replay((ira, ma, &cut_a), (irb, mb, &cut_b), &outputs, &fire)?;
    Ok(CheckReport { outputs, exhausted })
}

/// The first pattern on which `la` of `va` and `lb` of `vb` differ.
fn first_difference(va: &Values, vb: &Values, la: Lit, lb: Lit, words: u32) -> Option<u32> {
    (0..words).find_map(|w| {
        let d = va.word(la, w)? ^ vb.word(lb, w)?;
        (d != 0).then(|| w * 64 + d.trailing_zeros())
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
            replay((&a.0, a.1, &cut_a), (&b.0, b.1, &cut_b), out, &[fire])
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
