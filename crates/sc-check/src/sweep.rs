//! SAT sweeping of two circuits that are paired at their cut points.
//!
//! The method, in order:
//!
//! 1. Simulate both circuits on the same random patterns.
//! 2. Group the nodes by their values on all patterns (a node and its complement are one
//!    class). A node of the second circuit that falls in the class of a node of the first is
//!    a candidate pair.
//! 3. In topological order, ask the solver whether each candidate pair can differ. A proven
//!    pair is merged: its equality is added as clauses, so later queries see through it. A
//!    pair that differs, or that the budget does not decide, is left alone.
//! 4. Decide each output pair: simulation first (a differing pattern is a counterexample),
//!    then the solver.
//!
//! Simulation classes and SAT sweeping follow Kuehlmann et al. (2002) and Mishchenko et al.
//! (2005); see the design page `equivalence`.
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

use crate::cnf::Encoder;
use crate::codes::{CHK0001, CHK0002};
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

/// Compares module `a.1` of `a.0` with module `b.1` of `b.0` at the paired points.
///
/// Both circuits are cut at their inputs, which share one free variable per pair, so a flop
/// without reset is a free input and never 0. Each output pair is `Equal` (proved), `Differs`
/// (with an assignment of the inputs) or `Undecided` (the budget ran out).
///
/// The result is the same on every run: the patterns come from the seed, classes and queries
/// go in topological order, and the solver is deterministic.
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

    let mut ea = Encoder::new();
    let mut eb = Encoder::new();
    let mut in_vars = Vec::with_capacity(pairs.inputs.len());
    for p in &pairs.inputs {
        let v = sc_sat::Lit::pos(solver.new_var());
        in_vars.push(v);
        ea.bind(p.a.1.node(), if p.a.1.is_compl() { !v } else { v });
        eb.bind(p.b.1.node(), if p.b.1.is_compl() { !v } else { v });
    }
    let mut exhausted = false;

    // Candidate classes: the first circuit's nodes in topological order, the constant first.
    let mut reps: std::collections::BTreeMap<Vec<u64>, Lit> = std::collections::BTreeMap::new();
    reps.insert(vec![0; pats.words() as usize], Lit::FALSE);
    for &n in &ta {
        if !mark_a[n.raw() as usize] {
            continue;
        }
        if let Some((key, flip)) = signature(&va, n) {
            reps.entry(key).or_insert(Lit::new(n, flip));
        }
    }
    // Sweep the second circuit in topological order against them.
    let sweep_span = tracing::info_span!(
        "check_sweep",
        nodes = tb.len(),
        sat_calls = tracing::field::Empty
    )
    .entered();
    let mut sat_calls = 0u32;
    for &n in &tb {
        if !mark_b[n.raw() as usize] || !is_gate(irb, n) {
            continue;
        }
        let Some((key, flip)) = signature(&vb, n) else {
            continue;
        };
        let Some(&ra) = reps.get(&key) else {
            continue;
        };
        let x = ea.lit(solver, ira, ra);
        let y = eb.lit(solver, irb, Lit::new(n, flip));
        if x == y {
            continue;
        }
        sat_calls += 1;
        match can_differ(solver, x, y, opts.budget, job)? {
            SatResult::Unsat(_) => merge(solver, x, y),
            SatResult::Sat(_) => {}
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
    for p in &pairs.outputs {
        let (la, lb) = (p.a.1, p.b.1);
        let kinds_differ = is_control(&p.a.0)
            && is_control(&p.b.0)
            && control_kind(ira, &p.a.0) != control_kind(irb, &p.b.0);
        // A control that sets on one side and resets on the other differs whenever either
        // control is active, so ask the solver whether one can be.
        let early = if kinds_differ {
            let x = ea.lit(solver, ira, la);
            let y = eb.lit(solver, irb, lb);
            match can_fire(solver, x, y, opts.budget, job)? {
                SatResult::Sat(model) => Some(OutStatus::Differs(assignment(&|i| {
                    model.lit_value(in_vars[i])
                }))),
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
            let x = ea.lit(solver, ira, la);
            let y = eb.lit(solver, irb, lb);
            if x == y {
                OutStatus::Equal
            } else {
                match can_differ(solver, x, y, opts.budget, job)? {
                    SatResult::Unsat(_) => {
                        merge(solver, x, y);
                        OutStatus::Equal
                    }
                    SatResult::Sat(model) => {
                        OutStatus::Differs(assignment(&|i| model.lit_value(in_vars[i])))
                    }
                    SatResult::Exhausted => {
                        exhausted = true;
                        OutStatus::Undecided
                    }
                }
            }
        };
        outputs.push((p.a.0, status));
    }
    Ok(CheckReport { outputs, exhausted })
}

/// The first pattern on which `la` of `va` and `lb` of `vb` differ.
fn first_difference(va: &Values, vb: &Values, la: Lit, lb: Lit, words: u32) -> Option<u32> {
    (0..words).find_map(|w| {
        let d = va.word(la, w)? ^ vb.word(lb, w)?;
        (d != 0).then(|| w * 64 + d.trailing_zeros())
    })
}
