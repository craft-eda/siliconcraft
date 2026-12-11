//! SAT sweeping of two circuits that are paired at their cut points.
//!
//! The method, in order:
//!
//! 1. Simulate both circuits on the same random patterns.
//! 2. Group the nodes by their values on all patterns (a node and its complement are one
//!    class). A node of the second circuit that falls in the class of a node of the first is
//!    a candidate pair.
//! 3. Hash the first circuit: a gate with the structure of an earlier gate is merged with it
//!    (`crate::hash`). With `CheckOpts::local` the first circuit is then reduced (equal gates
//!    of one class merged by SAT).
//! 4. In rounds, in topological order over the second circuit: hash each gate against both
//!    circuits (a gate whose fanins are merged reads its partners, so a merge is hashed into
//!    its fanouts), then ask the solver whether each candidate pair can differ. A proven pair
//!    is merged: its equality is added as clauses and the node of the second circuit is
//!    replaced by its partner, so later cones read the first circuit through it. A pair that
//!    the budget does not decide is left alone. A pair that differs gives a counterexample;
//!    every 64 of them are simulated as one more word, which splits the classes. With
//!    `CheckOpts::local` a node is matched by its function over merged points before SAT
//!    (`crate::local`); with `CheckOpts::members` above 1 a refuted node is asked against the
//!    next members of its class. A node refuted against every member it was asked against is
//!    asked again in the next round, after the counterexamples split the classes.
//! 5. Decide each output pair: simulation first (a differing pattern is a counterexample),
//!    then the solver. The outputs that the budget leaves undecided are asked again in
//!    rounds, with the budget of a call doubled in each round, while the escalation
//!    allowance lasts (`CheckOpts::escalation`); the merges of a round are hashed into
//!    their fanouts.
//! 6. Replay every counterexample through the simulator on both circuits. One that does not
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

use std::sync::Arc;

use sc_api::diag::Diagnostic;
use sc_bit::{BModuleId, BitIr, Lit, NodeId, NodeKind};
use sc_kernel::Job;
use sc_sat::{Budget, SatResult, SatSolver};

use crate::cnf::{Encoder, Side, SideLit};
use crate::codes::{CHK0001, CHK0002, CHK0003, CHK0103};
use crate::cut::{Cut, CutPoint, Pair, Pairs, SeqPin};
use crate::hash::Strash;
use crate::index::LocalIndex;
use crate::local::{Fanouts, local_match, table_equal};
use crate::patterns::{Patterns, patterns};
use crate::sim::{SimGraph, Values, check_cut};

/// The settings of one check.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct CheckOpts {
    /// Words of 64 patterns to simulate before SAT is asked. At least one word is run.
    pub sim_words: u32,
    /// The conflict budget of each SAT call of the sweep and of the first query of each
    /// output.
    pub budget: Budget,
    /// The conflicts that the escalation of the undecided outputs may use in total, 0 for no
    /// escalation. An output that the first query leaves undecided is asked again in rounds,
    /// with the budget of a call doubled in each round, while the calls fit in what is left.
    pub escalation: u64,
    /// The members of a candidate class that a node of the second circuit is asked against
    /// at most, in topological order, until one is proved equal; 1 asks the representative
    /// only.
    pub members: u32,
    /// Whether the first circuit is reduced first (a gate proved equal to an earlier member
    /// of its class is replaced by it) and a node of the second circuit is then matched to a
    /// node of the first by its function over the merged points of its cone
    /// (`crate::local`), before SAT.
    pub local: bool,
    /// The seed of the patterns.
    pub seed: u64,
}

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
fn is_gate(ir: &BitIr, n: NodeId) -> bool {
    matches!(ir.node_kind(n), NodeKind::And | NodeKind::Xor)
}

/// Marks the nodes in the cones of `roots`, by local number in `ix`, the index of the module
/// that `order` orders.
fn cone(
    ir: &BitIr,
    ix: &LocalIndex,
    order: &[NodeId],
    roots: impl Iterator<Item = Lit>,
) -> Vec<bool> {
    let mut mark = vec![false; ix.len()];
    for r in roots {
        if let Some(k) = ix.get(r.node()) {
            mark[k] = true;
        }
    }
    for &n in order.iter().rev() {
        if ix.get(n).is_some_and(|k| mark[k]) && is_gate(ir, n) {
            for f in ir.fanins(n) {
                if let Some(k) = ix.get(f.node()) {
                    mark[k] = true;
                }
            }
        }
    }
    mark
}

/// The nodes of the second circuit on a path from `roots` that avoids every node replaced by a
/// literal of the first circuit, as marks by local number. Such a node is marked and the walk
/// does not go below it. A gate hashed onto an earlier gate of the second circuit stands for
/// that gate: its target is marked in place of its fanins.
fn open_cone(
    ir: &BitIr,
    ix: &LocalIndex,
    order: &[NodeId],
    roots: impl Iterator<Item = Lit>,
    enc: &Encoder,
) -> Vec<bool> {
    let mut mark = vec![false; ix.len()];
    for r in roots {
        if let Some(k) = ix.get(r.node()) {
            mark[k] = true;
        }
    }
    for &n in order.iter().rev() {
        if !ix.get(n).is_some_and(|k| mark[k]) || !is_gate(ir, n) || enc.replaced(n) {
            continue;
        }
        let to = enc.canon_of(Side::B, Lit::new(n, false)).lit.node();
        if to != n {
            if let Some(k) = ix.get(to) {
                mark[k] = true;
            }
            continue;
        }
        for f in ir.fanins(n) {
            if let Some(k) = ix.get(f.node()) {
                mark[k] = true;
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
    (x, y): (sc_sat::Lit, sc_sat::Lit),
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
    (x, y): (sc_sat::Lit, sc_sat::Lit),
    budget: Budget,
    job: &Job,
) -> Result<SatResult, Diagnostic> {
    let q = sc_sat::Lit::pos(s.new_var());
    s.add_clause(&[!q, x, y]);
    let r = s.solve(&[q], budget, job);
    s.add_clause(&[!q]);
    r
}

/// Ties the solver literals `x` and `y` of two nodes that were just proved equal: the two
/// clauses of the equivalence.
///
/// The decisions of a call are restricted to the variables of its cones
/// ([`Miter::call`]), and the soundness of that rests on this function: a node that is
/// replaced by another keeps its old variable `y` in the solver, no cone reads it any more,
/// and `y` is assigned only because these two clauses make it follow `x`, which is in the
/// cones. Every replacement of a node that already has a variable must therefore call this
/// before it is aliased. The sites are `Miter::take` (a node hashed onto another), the member
/// search of the sweep, `decide` (an output proved equal), `reduce_first`, `merge_proved`
/// (a hint proved by truth tables), `ask_hints` and `prove_open`. A replacement of a node
/// that has no variable needs no clause, since there is no variable to fix. The solver cannot
/// check this (it does not give the clauses back), so a new site is checked by reading this
/// note; the test `restricting_the_decisions_does_not_change_a_verdict` runs the sweeps with
/// the restriction and without and compares them.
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
/// Measured on the jobs of the stage `logic_opt`, see the design page `equivalence`.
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
    /// The restarts so far.
    restarts: u32,
    /// The variables of the cones of the last call, a scratch list.
    cone: Vec<sc_sat::Var>,
    /// The gates of both circuits by their structure.
    hash: Strash,
    /// Per node of each circuit (by local number): its place in the topological order.
    pos: (Vec<u32>, Vec<u32>),
}

/// Per node of a module (by local number in `ix`): its place in `order`, `u32::MAX` for a
/// node not in it.
fn places(ix: &LocalIndex, order: &[NodeId]) -> Vec<u32> {
    let mut pos = vec![u32::MAX; ix.len()];
    for (i, &n) in order.iter().enumerate() {
        if let Some(k) = ix.get(n) {
            pos[k] = u32::try_from(i).unwrap_or(u32::MAX);
        }
    }
    pos
}

impl Miter<'_> {
    /// The place of node `n` of `side` in its topological order; the constant comes first.
    fn place(&self, side: Side, n: NodeId) -> u32 {
        if n.raw() == 0 {
            return 0;
        }
        let k = self.enc.local_index(side).get(n);
        let pos = if side == Side::A {
            &self.pos.0
        } else {
            &self.pos.1
        };
        k.map_or(u32::MAX, |k| pos[k])
    }

    /// Hashes gate `n` of `side`, which is not replaced, and merges it with the literal of
    /// the same structure, if there is one (`crate::hash`). A gate of the first circuit is
    /// only merged onto an earlier gate of the first, a gate of the second onto any literal
    /// of the first or an earlier one of the second, so the replacements stay acyclic.
    fn hash(&mut self, s: &mut dyn SatSolver, side: Side, n: NodeId) -> bool {
        let Some(to) = self.hash.find(self.irs, &self.enc, side, n) else {
            return false;
        };
        let earlier = self.place(to.side, to.lit.node()) < self.place(side, n);
        let ok = match (side, to.side) {
            (Side::B, Side::A) => true,
            (Side::A, Side::A) | (Side::B, Side::B) => earlier,
            (Side::A, Side::B) => false,
        };
        if ok {
            self.take(s, side, n, to);
            if side == Side::B {
                self.enc.mark_hashed(n);
            }
        }
        ok
    }

    /// Replaces node `n` of `side` by `to`, which it equals. A variable that `n` already has
    /// is tied to the variable of `to`.
    fn take(&mut self, s: &mut dyn SatSolver, side: Side, n: NodeId, to: SideLit) {
        let old = self.enc.var(side, n);
        match (side, to.side) {
            (Side::A, _) => self.enc.replace_a(n, to.lit),
            (Side::B, Side::A) => self.enc.replace(n, to.lit),
            (Side::B, Side::B) => self.enc.replace_b(n, to.lit),
        }
        if let Some(y) = old {
            let x = self.lit(s, to.side, to.lit);
            merge(s, x, y);
            if side == Side::A {
                self.enc.alias_a(n, x);
            } else {
                self.enc.alias(n, x);
            }
        }
    }

    fn lit(&mut self, s: &mut dyn SatSolver, side: Side, l: Lit) -> sc_sat::Lit {
        self.enc.lit(s, self.irs, side, l)
    }

    /// Restarts the solver when it is due. Called before a query, never between encoding a
    /// query and asking it.
    fn restart_if_due(&mut self, s: &mut dyn SatSolver) {
        if s.num_vars() > RESTART_VARS
            && (self.calls >= RESTART_CALLS || (self.calls > 0 && s.num_vars() > 16_384))
        {
            s.reset();
            self.enc.forget();
            self.calls = 0;
            self.restarts += 1;
        }
    }

    /// Records a call about the literals `roots`, whose cones are loaded, before it is asked:
    /// the search may decide on the variables of those cones only (Mishchenko et al. 2006,
    /// section 3.3), so a call costs the cones it asks about and not what the solver holds.
    fn call(&mut self, s: &mut dyn SatSolver, roots: [(Side, Lit); 2]) {
        self.calls += 1;
        self.cone.clear();
        self.enc.cone_vars(self.irs, roots, &mut self.cone);
        s.restrict_decisions(&self.cone);
    }

    /// The value of each paired input under `model`, by the point of the first circuit. An
    /// input that no cone of the query reads is 0: no queried literal depends on it.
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

/// The candidate classes: per node of each circuit (by local number in the index of its
/// side) its class (or [`NONE`]) and whether it is in it complemented, and per class its
/// members of the first circuit in topological order, each complemented by its flip. The
/// first member is the representative (the constant for class 0).
struct Classes {
    ix_a: Arc<LocalIndex>,
    ix_b: Arc<LocalIndex>,
    class_a: Vec<u32>,
    flip_a: Vec<bool>,
    class_b: Vec<u32>,
    flip_b: Vec<bool>,
    members: Vec<Vec<Lit>>,
}

impl Classes {
    /// The classes of the simulation values that a gate of the second circuit marked by
    /// `mark_b` has: every node of the first circuit in a cone with such values, and every
    /// marked gate whose values a node of the first (or the constant) has.
    fn new(
        (ix_a, va, ta, mark_a): (&Arc<LocalIndex>, &Values, &[NodeId], &[bool]),
        (ix_b, vb, tb, mark_b): (&Arc<LocalIndex>, &Values, &[NodeId], &[bool]),
        irb: &BitIr,
        words: u32,
    ) -> Classes {
        // The values of the gates of the second circuit first: a class that none of them is
        // in is never asked, so only the nodes of the first circuit with one of these values
        // get a class, numbered in their topological order. The constant is class 0.
        let mut ids: std::collections::BTreeMap<Vec<u64>, u32> = std::collections::BTreeMap::new();
        ids.insert(vec![0; words as usize], 0);
        for &n in tb {
            if ix_b.get(n).is_some_and(|i| mark_b[i])
                && is_gate(irb, n)
                && let Some((key, _)) = signature(vb, n)
            {
                ids.entry(key).or_insert(NONE);
            }
        }
        let mut c = Classes {
            ix_a: Arc::clone(ix_a),
            ix_b: Arc::clone(ix_b),
            class_a: vec![NONE; mark_a.len()],
            flip_a: vec![false; mark_a.len()],
            class_b: vec![NONE; mark_b.len()],
            flip_b: vec![false; mark_b.len()],
            members: vec![vec![Lit::FALSE]],
        };
        for &n in ta {
            let Some(i) = ix_a.get(n).filter(|&i| mark_a[i]) else {
                continue;
            };
            if let Some((key, flip)) = signature(va, n)
                && let Some(id) = ids.get_mut(&key)
            {
                if *id == NONE {
                    *id = u32::try_from(c.members.len()).unwrap_or(NONE);
                    c.members.push(Vec::new());
                }
                c.members[*id as usize].push(Lit::new(n, flip));
                c.class_a[i] = *id;
                c.flip_a[i] = flip;
            }
        }
        for &n in tb {
            let Some(i) = ix_b.get(n).filter(|&i| mark_b[i]) else {
                continue;
            };
            if !is_gate(irb, n) {
                continue;
            }
            if let Some((key, flip)) = signature(vb, n)
                && let Some(&id) = ids.get(&key)
                && id != NONE
            {
                c.class_b[i] = id;
                c.flip_b[i] = flip;
            }
        }
        c
    }

    /// The local number of node `n` of the first circuit.
    fn a(&self, n: NodeId) -> Option<usize> {
        self.ix_a.get(n)
    }

    /// The class of node `n` of the second circuit and whether it is in it complemented.
    fn of_b(&self, n: NodeId) -> (u32, bool) {
        self.ix_b
            .get(n)
            .map_or((NONE, false), |i| (self.class_b[i], self.flip_b[i]))
    }

    /// Per class, whether a node of the second circuit in `tb` is in it.
    fn met(&self, tb: &[NodeId]) -> Vec<bool> {
        let mut met = vec![false; self.members.len()];
        for &n in tb {
            let (c, _) = self.of_b(n);
            if c != NONE {
                met[c as usize] = true;
            }
        }
        met
    }

    /// Splits the classes by one more word of values: the nodes of the first circuit, and
    /// the nodes `rest` of the second that may still be asked (the class of any other node of
    /// the second is stale afterwards and is never read).
    ///
    /// The new classes of an old class are found from its index, each with its word: a class
    /// splits into a few, so a short list per old class (linked in one table) is searched
    /// instead of an ordered map of all of them. The new classes are numbered in the order of
    /// their first member.
    fn refine(&mut self, wa: &Values, wb: &Values, ta: &[NodeId], rest: &[NodeId]) {
        let mut split = Split::new(self.members.len());
        split.add(0, 0, 0);
        let mut members = vec![vec![Lit::FALSE]];
        for &n in ta {
            let Some(i) = self.a(n) else { continue };
            if self.class_a[i] == NONE {
                continue;
            }
            let l = Lit::new(n, self.flip_a[i]);
            let Some(w) = wa.word(l, 0) else {
                self.class_a[i] = NONE;
                continue;
            };
            let c = self.class_a[i];
            let id = if let Some(id) = split.find(c, w) {
                id
            } else {
                let next = u32::try_from(members.len()).unwrap_or(NONE);
                split.add(c, w, next);
                members.push(Vec::new());
                next
            };
            members[id as usize].push(l);
            self.class_a[i] = id;
        }
        for &n in rest {
            let Some(i) = self.ix_b.get(n) else { continue };
            if self.class_b[i] == NONE {
                continue;
            }
            let w = wb.word(Lit::new(n, self.flip_b[i]), 0);
            self.class_b[i] = w
                .and_then(|w| split.find(self.class_b[i], w))
                .unwrap_or(NONE);
        }
        self.members = members;
    }
}

/// The new classes of each old class in a refinement: per old class the head of a list of
/// (word, new class) entries in one table.
struct Split {
    head: Vec<u32>,
    /// The entries: word, new class, next entry of the same old class (`NONE` ends a list).
    entries: Vec<(u64, u32, u32)>,
}

impl Split {
    fn new(classes: usize) -> Split {
        Split {
            head: vec![NONE; classes],
            entries: Vec::new(),
        }
    }

    /// The new class of the members of old class `c` with word `w`.
    fn find(&self, c: u32, w: u64) -> Option<u32> {
        let mut e = *self.head.get(c as usize)?;
        while e != NONE {
            let (word, id, next) = self.entries[e as usize];
            if word == w {
                return Some(id);
            }
            e = next;
        }
        None
    }

    /// Records new class `id` for the members of old class `c` with word `w`.
    fn add(&mut self, c: u32, w: u64, id: u32) {
        let Some(h) = self.head.get_mut(c as usize) else {
            return;
        };
        let e = u32::try_from(self.entries.len()).unwrap_or(NONE);
        self.entries.push((w, id, *h));
        *h = e;
    }
}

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

/// The most consecutive candidate refutations on the constant class (`c == 0`) without an UNSAT
/// proof before the sweep skips probing constant-class nodes. Sparse multi-bit decoders or wide
/// ANDs put thousands of false constant-0 nodes into class 0 after random simulation
/// (`reduce_first` skips class 0 for the same reason). Every output pair is still decided by
/// `decide` and `escalate`.
const CONST0_MISS_LIMIT: u32 = 128;

/// The rounds of the sweep at most. A proposed bound, not a measured one: a round only asks
/// the nodes that the round before refuted, so the rounds end early when the classes stop
/// splitting; see the design page `equivalence`.
const ROUNDS: u32 = 8;

/// One word of patterns for the refinement of the classes from up to 64 counterexamples:
/// the counterexamples, then their distance-1 neighbours (one input flipped each, Mishchenko
/// et al. 2006, "Improvements to Combinational Equivalence Checking", section 3.1) in the
/// bits that are left, so the word splits more classes at no further cost. The paper flips
/// the inputs in the support of the pair; here the flipped input is a fixed spread of all
/// inputs, which needs no cone walk.
fn refine_patterns(cex: &[Vec<bool>], inputs: usize) -> Option<Patterns> {
    let cex = &cex[..cex.len().min(CEX_BATCH)];
    if inputs == 0 || cex.is_empty() {
        return cex_patterns(cex, inputs);
    }
    // Slot `k` below the counterexamples is counterexample `k`; slot `k` above is
    // counterexample `k % len` with input `flip(k)` flipped.
    let len = cex.len();
    let flip = |j: usize| (j.wrapping_mul(0x9E37_79B9) >> 7) % inputs;
    let mut rows: Vec<u64> = (0..inputs)
        .map(|i| (0..CEX_BATCH).fold(0u64, |w, k| w | (u64::from(cex[k % len][i]) << k)))
        .collect();
    for k in len..CEX_BATCH {
        rows[flip(k - len)] ^= 1u64 << k;
    }
    Patterns::from_rows(1, rows)
}

/// Splits the classes by the counterexamples `cex`, 64 a word ([`refine_patterns`]): the
/// nodes of the first circuit in `ta` and of the second in `rest`. A node refuted against
/// several members can leave more than 64, and every one of them is used.
///
/// # Errors
/// The errors of the simulation.
fn split(
    classes: &mut Classes,
    resim: &Resim<'_>,
    (ta, rest): (&[NodeId], &[NodeId]),
    cex: &[Vec<bool>],
    inputs: usize,
) -> Result<(), Diagnostic> {
    for chunk in cex.chunks(CEX_BATCH) {
        if let Some(word) = refine_patterns(chunk, inputs) {
            let (wa, wb) = resim(&word)?;
            classes.refine(&wa, &wb, ta, rest);
        }
    }
    Ok(())
}

/// Splits the classes by the first 64 counterexamples of `cex`, one word for each 64, and
/// keeps the rest for the next word: a member search can leave a few more than 64, and a
/// word of them alone would cost a whole simulation for a few patterns.
///
/// # Errors
/// The errors of the simulation.
fn split_full(
    classes: &mut Classes,
    resim: &Resim<'_>,
    (ta, rest): (&[NodeId], &[NodeId]),
    cex: &mut Vec<Vec<bool>>,
    inputs: usize,
) -> Result<(), Diagnostic> {
    while cex.len() >= CEX_BATCH {
        if let Some(word) = cex_patterns(&cex[..CEX_BATCH], inputs) {
            let (wa, wb) = resim(&word)?;
            classes.refine(&wa, &wb, ta, rest);
        }
        cex.drain(..CEX_BATCH);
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
    let ((ira, _), (irb, _)) = (a, b);
    let Restricted {
        pairs: restricted,
        ix_a,
        ix_b,
        ..
    } = restrict(a, b, (pairs, None), &[])?;
    let pairs = &restricted;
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
    let _span = tracing::info_span!("check_simulate", words = pats.words()).entered();
    let ta = check_cut(ira, &ix_a, &cut_a, &pats)?;
    let sim_a = SimGraph::new(&ix_a, ira, &ta, &cut_a)?;
    let va = sim_a.run(&pats)?;
    let tb = check_cut(irb, &ix_b, &cut_b, &pats)?;
    let sim_b = SimGraph::new(&ix_b, irb, &tb, &cut_b)?;
    let vb = sim_b.run(&pats)?;
    let mut outputs = Vec::with_capacity(pairs.outputs.len());
    let mut fire = Vec::with_capacity(pairs.outputs.len());
    for p in &pairs.outputs {
        let kinds_differ = is_control(&p.a.0)
            && is_control(&p.b.0)
            && control_kind(ira, &p.a.0) != control_kind(irb, &p.b.0);
        // A set control against a reset control needs a solver to ask whether one can be
        // active; simulation leaves it open.
        let shown = if kinds_differ {
            None
        } else {
            first_difference(&va, &vb, p.a.1, p.b.1, pats.words())
        };
        let status = shown.map_or(OutStatus::Undecided, |pattern| {
            OutStatus::Differs(
                pairs
                    .inputs
                    .iter()
                    .enumerate()
                    .map(|(i, q)| (q.a.0, pats.bit(u32::try_from(i).unwrap_or(0), pattern)))
                    .collect(),
            )
        });
        outputs.push((p.a.0, status));
        fire.push(false);
    }
    replay((&sim_a, &cut_a), (&sim_b, &cut_b), &outputs, &fire)?;
    Ok(CheckReport {
        asked: u32::try_from(outputs.len()).unwrap_or(u32::MAX),
        outputs,
        exhausted: false,
        merged: 0,
        stopped: false,
        hashed: 0,
        rounds: 0,
    })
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
/// ([`crate::local::table_equal`]) is merged without SAT; otherwise the solver is asked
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

/// [`check_comb_stop`] with hints ([`check_comb_hinted`]).
fn run(
    a: (&BitIr, BModuleId),
    b: (&BitIr, BModuleId),
    pairs: (&Pairs, Option<(&PairIndex, &[usize])>),
    (opts, stop, hints): (&CheckOpts, Stop, &[Hint]),
    solver: &mut dyn SatSolver,
    job: &Job,
) -> Result<CheckReport, Diagnostic> {
    // The escalation allowance of the module, shared by both checks.
    let mut left = opts.escalation;
    let mut report = check_once(a, b, pairs, (opts, stop, hints), &mut left, solver, job)?;
    if report.stopped || !opts.local || report.outputs.iter().all(|o| o.1 != OutStatus::Undecided) {
        return Ok(report);
    }
    let plain = CheckOpts {
        local: false,
        members: 1,
        ..*opts
    };
    let again = check_once(a, b, pairs, (&plain, stop, &[]), &mut left, solver, job)?;
    take_second(&mut report, again);
    Ok(report)
}

/// Gives each output that `first` leaves undecided the answer of `second`, adds the merges of
/// `second`, and sets `exhausted` to whether `second` ran out of budget or an output stays
/// undecided: the outputs that the first check could not answer are answered by the second.
fn take_second(first: &mut CheckReport, second: CheckReport) {
    for (o, p) in first.outputs.iter_mut().zip(second.outputs) {
        if o.1 == OutStatus::Undecided {
            o.1 = p.1;
        }
    }
    first.merged += second.merged;
    first.hashed += second.hashed;
    first.rounds += second.rounds;
    first.asked = first.asked.max(second.asked);
    first.stopped |= second.stopped;
    first.exhausted = second.exhausted || first.outputs.iter().any(|o| o.1 == OutStatus::Undecided);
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

/// One check of [`check_comb`] with the strategies of `opts`.
#[allow(
    clippy::too_many_lines,
    reason = "one pass: simulate, sweep the candidates, decide the outputs"
)]
fn check_once(
    a: (&BitIr, BModuleId),
    b: (&BitIr, BModuleId),
    pairs: (&Pairs, Option<(&PairIndex, &[usize])>),
    (opts, stop, hints): (&CheckOpts, Stop, &[Hint]),
    left: &mut u64,
    solver: &mut dyn SatSolver,
    job: &Job,
) -> Result<CheckReport, Diagnostic> {
    let ((ira, _), (irb, _)) = (a, b);
    // Every table of the check is indexed by the local index of the cones of the outputs it
    // is asked about, on each side, so the check costs time and memory by those cones, not by
    // the modules and not by the designs. The inputs are those the cones read.
    let Restricted {
        pairs: restricted,
        ix_a,
        ix_b,
        hints: cone_hints,
    } = restrict(a, b, pairs, hints)?;
    let pairs = &restricted;
    let hints: &[Hint] = cone_hints.as_deref().unwrap_or(hints);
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
    let ta = check_cut(ira, &ix_a, &cut_a, &pats)?;
    let sim_a = SimGraph::new(&ix_a, ira, &ta, &cut_a)?;
    let va = sim_a.run(&pats)?;
    let tb = check_cut(irb, &ix_b, &cut_b, &pats)?;
    let sim_b = SimGraph::new(&ix_b, irb, &tb, &cut_b)?;
    let vb = sim_b.run(&pats)?;
    drop(sim_span);
    let mark_a = cone(ira, &ix_a, &ta, cut_a.outputs.iter().map(|o| o.1));
    let mark_b = cone(irb, &ix_b, &tb, cut_b.outputs.iter().map(|o| o.1));
    // One more word of patterns on both modules, for the refinement of the classes.
    let resim = |word: &Patterns| -> Result<(Values, Values), Diagnostic> {
        Ok((sim_a.run(word)?, sim_b.run(word)?))
    };

    // The check restarts the solver when it has grown, so it starts from no clauses too.
    solver.reset();
    let base = solver.stats();
    let mut miter = Miter {
        irs: (ira, irb),
        enc: Encoder::new(Arc::clone(&ix_a), Arc::clone(&ix_b)),
        calls: 0,
        restarts: 0,
        cone: Vec::new(),
        hash: Strash::new(),
        pos: (places(&ix_a, &ta), places(&ix_b, &tb)),
    };
    for p in &pairs.inputs {
        let (la, lb) = (p.a.1, p.b.1);
        miter.enc.replace(
            lb.node(),
            Lit::new(la.node(), la.is_compl() != lb.is_compl()),
        );
    }
    let mut exhausted = false;

    // Sweep the second circuit in topological order against the classes.
    let sweep_span = tracing::info_span!(
        "check_sweep",
        sweep_nodes = tb.len(),
        sat_calls = tracing::field::Empty,
        hinted = tracing::field::Empty,
        restarts = tracing::field::Empty,
        conflicts = tracing::field::Empty,
        propagations = tracing::field::Empty,
        decisions = tracing::field::Empty
    )
    .entered();
    let mut sat_calls = 0u32;
    let mut hinted = 0u32;
    let hint_table = HintTable::new(hints, &ix_a, &ix_b, irb);
    let mut cex: Vec<Vec<bool>> = Vec::new();
    let mut open: Vec<Open> = Vec::new();
    // Both circuits are hashed first, the first, then the second onto it: a gate of the
    // second with the structure of a gate of the first needs no candidate.
    let mut hashed = rehash(&mut miter, solver, Side::A, &ta, &mark_a);
    hashed += rehash(&mut miter, solver, Side::B, &tb, &mark_b);
    let mut merged = 0u32;
    let all_outputs_hashed = |enc: &Encoder| {
        pairs.outputs.iter().all(|p| {
            let kinds_differ = is_control(&p.a.0)
                && is_control(&p.b.0)
                && control_kind(ira, &p.a.0) != control_kind(irb, &p.b.0);
            !kinds_differ && enc.canon_of(Side::A, p.a.1) == enc.canon_of(Side::B, p.b.1)
        })
    };
    let mut swept = mark_b.clone();
    let mut done_hashed = all_outputs_hashed(&miter.enc);
    if !done_hashed && !hint_table.rows.is_empty() {
        for &n in tb.iter() {
            if !ix_b.get(n).is_some_and(|i| swept[i])
                || !is_gate(irb, n)
                || miter.enc.is_replaced(Side::B, n)
            {
                continue;
            }
            if miter.hash(solver, Side::B, n) {
                hashed += 1;
                continue;
            }
            if !hint_table.has(n) {
                continue;
            }
            let mut q = Ask {
                miter: &mut miter,
                solver: &mut *solver,
                sim: (&va, &vb, &pats),
                pairs,
                budget: opts.budget,
                job,
            };
            let h = ask_hints(&mut q, &hint_table, n)?;
            sat_calls += h.calls;
            exhausted |= h.exhausted;
            // The counterexamples split the classes when the sweep starts; one batch is kept.
            cex.extend(h.cex);
            cex.truncate(CEX_BATCH);
            open.extend(h.open);
            if h.merged {
                merged += 1;
                hinted += 1;
            }
        }
        done_hashed = all_outputs_hashed(&miter.enc);
        if !done_hashed {
            let enc = &miter.enc;
            let reach = open_cone(irb, &ix_b, &tb, cut_b.outputs.iter().map(|o| o.1), enc);
            for &n in tb.iter() {
                if let Some(i) = ix_b.get(n) {
                    swept[i] = swept[i] && reach[i] && !enc.replaced(n);
                }
            }
        }
    }
    if done_hashed {
        sweep_span.record("sat_calls", sat_calls);
        sweep_span.record("hinted", hinted);
        sweep_span.record("restarts", miter.restarts);
        record_work(&sweep_span, solver.stats(), base);
        drop(sweep_span);
        solver.lift_decisions();
        return Ok(CheckReport {
            outputs: pairs
                .outputs
                .iter()
                .map(|p| (p.a.0, OutStatus::Equal))
                .collect(),
            exhausted,
            merged,
            asked: u32::try_from(pairs.outputs.len()).unwrap_or(u32::MAX),
            stopped: false,
            hashed,
            rounds: 0,
        });
    }
    let mut classes = Classes::new(
        (&ix_a, &va, &ta, &mark_a),
        (&ix_b, &vb, &tb, &swept),
        irb,
        pats.words(),
    );
    // The first circuit is reduced (with `local`, hashed again after each merge) in the
    // classes that the second circuit still meets: those of its gates that are still open and
    // of their fanins, which the open gates read (with hints, a fanin merged into the first
    // circuit is not swept and has no class).
    let mut meets = vec![false; ix_b.len()];
    for &n in tb.iter() {
        let Some(i) = ix_b.get(n).filter(|&i| swept[i]) else {
            continue;
        };
        if is_gate(irb, n) && !miter.enc.is_replaced(Side::B, n) {
            meets[i] = true;
            for f in irb.fanins(n) {
                if let Some(k) = ix_b.get(f.node()) {
                    meets[k] = true;
                }
            }
        }
    }
    let open_b: Vec<NodeId> = tb
        .iter()
        .copied()
        .filter(|&n| ix_b.get(n).is_some_and(|i| meets[i]))
        .collect();
    let (reduced, again) = {
        let _s = tracing::info_span!("reduce_first", open = open_b.len()).entered();
        reduce_first(
            &mut miter,
            solver,
            (ira, &ta, &mark_a),
            &open_b,
            &resim,
            &mut classes,
            pairs,
            opts,
            job,
        )?
    };
    merged += reduced;
    hashed += again;
    let fanouts = if opts.local {
        Fanouts::new(ira, &ta, &mark_a, &miter.enc)
    } else {
        Fanouts::empty()
    };
    // Rounds over the second circuit in topological order. Every gate is hashed first (its
    // fanins have their merges of this round). The first round asks every node that has a
    // candidate; a later round asks again the nodes that the round before refuted against
    // every member it asked, after their counterexamples split the classes (the iterations
    // of fraiging of Mishchenko et al. 2006, section 4), so a refuted representative does
    // not leave an equal member unasked.
    let mut ask = vec![true; ix_b.len()];
    let mut rounds = 0u32;
    let mut const0_misses = 0u32;
    while rounds < ROUNDS {
        rounds += 1;
        let mut again = vec![false; ix_b.len()];
        // The nodes of this round to ask again, in order: with the nodes still ahead, they are
        // the nodes whose classes a split must keep.
        let mut pend: Vec<NodeId> = Vec::new();
        for (k, &n) in tb.iter().enumerate() {
            if cex.len() >= CEX_BATCH {
                let rest: Vec<NodeId> = pend.iter().chain(&tb[k..]).copied().collect();
                split_full(
                    &mut classes,
                    &resim,
                    (&ta, &rest),
                    &mut cex,
                    pairs.inputs.len(),
                )?;
            }
            let Some(i) = ix_b.get(n).filter(|&i| swept[i]) else {
                continue;
            };
            if !is_gate(irb, n) || miter.enc.is_replaced(Side::B, n) {
                continue;
            }
            if miter.hash(solver, Side::B, n) {
                hashed += 1;
                continue;
            }
            if !ask[i] {
                continue;
            }
            let (c, flip) = classes.of_b(n);
            if c == NONE || (c == 0 && const0_misses >= CONST0_MISS_LIMIT) {
                continue;
            }
            if opts.local && merge_local(&mut miter, solver, &fanouts, n) {
                merged += 1;
                continue;
            }
            // The members of the class in turn, until one is proved equal (Mishchenko et al.
            // 2005, figure 4): a class of the first circuit can hold nodes that simulation did
            // not tell apart, and the node may be equal to a later one. A refuted member is
            // passed; an exhausted one ends the search. A member replaced by an earlier one
            // is that one, so it is not asked.
            let mut tried = 0u32;
            let mut refuted = false;
            for t in 0..classes.members[c as usize].len() {
                if tried >= opts.members.max(1) {
                    break;
                }
                let ra = classes.members[c as usize][t];
                if miter.enc.canon(ra.node()).node() != ra.node() {
                    continue;
                }
                tried += 1;
                miter.restart_if_due(solver);
                let x = miter.lit(solver, Side::A, ra);
                let y = miter.lit(solver, Side::B, Lit::new(n, flip));
                if x == y {
                    refuted = false;
                    break;
                }
                sat_calls += 1;
                miter.call(solver, [(Side::A, ra), (Side::B, Lit::new(n, flip))]);
                match can_differ(solver, (x, y), opts.budget, job)? {
                    SatResult::Unsat(_) => {
                        merge(solver, x, y);
                        // Node `n` is `ra` complemented by `flip`: later cones read the first
                        // circuit.
                        miter.enc.replace(n, if flip { ra.not() } else { ra });
                        miter.enc.alias(n, if flip { !x } else { x });
                        merged += 1;
                        refuted = false;
                        break;
                    }
                    SatResult::Sat(model) => {
                        cex.push(miter.witness(pairs, &model));
                        refuted = true;
                        if c == 0 {
                            const0_misses += 1;
                            if const0_misses >= CONST0_MISS_LIMIT {
                                refuted = false;
                                break;
                            }
                        }
                    }
                    SatResult::Exhausted => {
                        // A hard pair: the next members would cost as much. Escalation asks
                        // it again.
                        exhausted = true;
                        open.push(Open { n, flip, ra });
                        refuted = false;
                        break;
                    }
                }
            }
            if refuted {
                again[i] = true;
                pend.push(n);
            }
        }
        // A round that refuted nothing ends the sweep; nothing reads the classes after it.
        if pend.is_empty() {
            break;
        }
        // The counterexamples of the round split the classes of the nodes asked next.
        split(&mut classes, &resim, (&ta, &pend), &cex, pairs.inputs.len())?;
        cex.clear();
        ask = again;
    }

    sweep_span.record("sat_calls", sat_calls);
    sweep_span.record("hinted", hinted);
    sweep_span.record("restarts", miter.restarts);
    record_work(&sweep_span, solver.stats(), base);
    drop(sweep_span);
    let (out_base, out_restarts) = (solver.stats(), miter.restarts);
    let out_span = tracing::info_span!(
        "check_outputs",
        outputs = pairs.outputs.len(),
        escalated = tracing::field::Empty,
        restarts = tracing::field::Empty,
        conflicts = tracing::field::Empty,
        propagations = tracing::field::Empty,
        decisions = tracing::field::Empty
    )
    .entered();
    // The output pairs.
    let sim = (&va, &vb, &pats);
    let mut outputs = Vec::with_capacity(pairs.outputs.len());
    let mut fire = Vec::with_capacity(pairs.outputs.len());
    let mut asked = 0u32;
    let mut stopped = false;
    for p in &pairs.outputs {
        let kinds_differ = is_control(&p.a.0)
            && is_control(&p.b.0)
            && control_kind(ira, &p.a.0) != control_kind(irb, &p.b.0);
        if stopped {
            // Not asked: not proved either. Simulation is cheap, so a difference it shows
            // is still reported.
            stopped = true;
            let shown = if kinds_differ {
                None
            } else {
                first_difference(&va, &vb, p.a.1, p.b.1, pats.words())
            };
            let status = shown.map_or(OutStatus::Undecided, |pattern| {
                OutStatus::Differs(
                    pairs
                        .inputs
                        .iter()
                        .enumerate()
                        .map(|(i, q)| (q.a.0, pats.bit(u32::try_from(i).unwrap_or(0), pattern)))
                        .collect(),
                )
            });
            outputs.push((p.a.0, status));
            fire.push(kinds_differ);
            continue;
        }
        miter.restart_if_due(solver);
        let status = decide(
            &mut miter,
            solver,
            pairs,
            (p.a.1, p.b.1, kinds_differ),
            sim,
            opts.budget,
            job,
        )?;
        asked += 1;
        exhausted |= status == OutStatus::Undecided;
        // An open output refuses the answer, so the rest is not asked.
        stopped |= stop.first_undecided && status == OutStatus::Undecided;
        outputs.push((p.a.0, status));
        fire.push(kinds_differ);
    }
    let escalated = if stopped {
        0
    } else {
        escalate(
            &mut miter,
            solver,
            (pairs, &mut outputs, &fire),
            (irb, &ix_b, &tb, &mark_b, &mut open, &fanouts),
            sim,
            (opts, left, &mut merged, &mut hashed),
            job,
        )?
    };
    out_span.record("escalated", escalated);
    out_span.record("restarts", miter.restarts - out_restarts);
    record_work(&out_span, solver.stats(), out_base);
    drop(out_span);
    replay((&sim_a, &cut_a), (&sim_b, &cut_b), &outputs, &fire)?;
    solver.lift_decisions();
    Ok(CheckReport {
        outputs,
        exhausted,
        merged,
        asked,
        stopped,
        hashed,
        rounds,
    })
}

/// Simulates both modules of a check on one set of patterns.
type Resim<'a> = dyn Fn(&Patterns) -> Result<(Values, Values), Diagnostic> + 'a;

/// The values of both circuits on the patterns, and the patterns.
type Sim<'a> = (&'a Values, &'a Values, &'a Patterns);

/// Records on `span` the work the solver did since `base`: the conflicts, propagations and
/// decisions that a call costs, so a report can say which part of a check the solver spent.
fn record_work(span: &tracing::Span, now: sc_sat::SatStats, base: sc_sat::SatStats) {
    span.record("conflicts", now.conflicts.saturating_sub(base.conflicts));
    span.record(
        "propagations",
        now.propagations.saturating_sub(base.propagations),
    );
    span.record("decisions", now.decisions.saturating_sub(base.decisions));
}

/// Decides one output pair `(la, lb)` within `budget` conflicts a solver call: simulation
/// first (a differing pattern is a counterexample), then the solver. With `kinds_differ` (a
/// set control against a reset control) the solver is first asked whether one of the two
/// controls can be active. `Undecided` when a call used its budget.
fn decide(
    miter: &mut Miter<'_>,
    solver: &mut dyn SatSolver,
    pairs: &Pairs,
    (la, lb, kinds_differ): (Lit, Lit, bool),
    (va, vb, pats): Sim<'_>,
    budget: Budget,
    job: &Job,
) -> Result<OutStatus, Diagnostic> {
    let assignment = |values: &dyn Fn(usize) -> bool| -> Vec<(CutPoint, bool)> {
        pairs
            .inputs
            .iter()
            .enumerate()
            .map(|(i, p)| (p.a.0, values(i)))
            .collect()
    };
    // A control that sets on one side and resets on the other differs whenever either
    // control is active, so ask the solver whether one can be.
    if kinds_differ {
        let x = miter.lit(solver, Side::A, la);
        let y = miter.lit(solver, Side::B, lb);
        miter.call(solver, [(Side::A, la), (Side::B, lb)]);
        match can_fire(solver, (x, y), budget, job)? {
            SatResult::Sat(model) => {
                let w = miter.witness(pairs, &model);
                return Ok(OutStatus::Differs(assignment(&|i| w[i])));
            }
            SatResult::Exhausted => return Ok(OutStatus::Undecided),
            SatResult::Unsat(_) => {}
        }
    }
    if let Some(pattern) = first_difference(va, vb, la, lb, pats.words()) {
        return Ok(OutStatus::Differs(assignment(&|i| {
            pats.bit(u32::try_from(i).unwrap_or(0), pattern)
        })));
    }
    if miter.enc.canon_of(Side::A, la) == miter.enc.canon_of(Side::B, lb) {
        return Ok(OutStatus::Equal);
    }
    let x = miter.lit(solver, Side::A, la);
    let y = miter.lit(solver, Side::B, lb);
    if x == y {
        return Ok(OutStatus::Equal);
    }
    miter.call(solver, [(Side::A, la), (Side::B, lb)]);
    Ok(match can_differ(solver, (x, y), budget, job)? {
        SatResult::Unsat(_) => {
            merge(solver, x, y);
            OutStatus::Equal
        }
        SatResult::Sat(model) => {
            let w = miter.witness(pairs, &model);
            OutStatus::Differs(assignment(&|i| w[i]))
        }
        SatResult::Exhausted => OutStatus::Undecided,
    })
}

/// The members of a candidate class that the stage `map` and `synth.check` ask a node against,
/// at most ([`CheckOpts::members`]). A proposed bound, not a measured one: it bounds the
/// calls after a refutation; see the design page `equivalence`.
pub const MEMBER_TRIES: u32 = 16;

/// The factor by which the budget of a solver call grows from one escalation round to the
/// next. Doubling keeps the conflicts of all rounds of an output below twice those of its
/// last round, so an output costs at most about four times the conflicts it needs.
const ESCALATE_FACTOR: u64 = 2;

/// A candidate pair of the sweep that the budget left open: node `n` of the second circuit,
/// complemented by `flip`, against `ra` of the first.
struct Open {
    n: NodeId,
    flip: bool,
    ra: Lit,
}

/// Asks again, in rounds with the budget of a call doubled in each round, what the first
/// budget left open: the undecided outputs in the order of the pairs, then the candidate
/// pairs of the sweep in the cones of the outputs still undecided (in topological order, so
/// a pair proved and merged makes the pairs after it and the outputs of the next round
/// easier). The outputs come first so that the pairs never use up the budget of a round
/// before an output that needs only that budget is asked. Sweeping and the output queries both get
/// more effort in each round (Kuehlmann et al. 2002, p. 1389). The rounds stop when every
/// output is decided, or before a call whose budget is above the conflicts of
/// [`CheckOpts::escalation`] still left, so the escalation uses at most that many conflicts
/// (plus the few a call may run over). An output still undecided then stays `Undecided`.
/// Gives the number of outputs that the escalation decided.
fn escalate(
    miter: &mut Miter<'_>,
    solver: &mut dyn SatSolver,
    (pairs, outputs, fire): (&Pairs, &mut [(CutPoint, OutStatus)], &[bool]),
    (irb, ix_b, tb, mark_b, open, fanouts): (
        &BitIr,
        &LocalIndex,
        &[NodeId],
        &[bool],
        &mut Vec<Open>,
        &Fanouts,
    ),
    sim: Sim<'_>,
    (opts, left, merged, hashed): (&CheckOpts, &mut u64, &mut u32, &mut u32),
    job: &Job,
) -> Result<u32, Diagnostic> {
    let mut budget = opts.budget.conflicts.unwrap_or(0).max(1);
    let mut decided = 0u32;
    while outputs.iter().any(|o| o.1 == OutStatus::Undecided) {
        budget = budget.saturating_mul(ESCALATE_FACTOR);
        // The undecided outputs first, so that each gets the budget of every round.
        for (k, p) in pairs.outputs.iter().enumerate() {
            if outputs[k].1 != OutStatus::Undecided {
                continue;
            }
            if budget > *left {
                return Ok(decided);
            }
            miter.restart_if_due(solver);
            let before = solver.stats().conflicts;
            let status = decide(
                miter,
                solver,
                pairs,
                (p.a.1, p.b.1, fire[k]),
                sim,
                Budget::conflicts(budget),
                job,
            )?;
            *left = left.saturating_sub(solver.stats().conflicts.saturating_sub(before));
            if status != OutStatus::Undecided {
                decided += 1;
            }
            outputs[k].1 = status;
        }
        if outputs.iter().all(|o| o.1 != OutStatus::Undecided) {
            break;
        }
        // Then the open pairs in the cones of the outputs still undecided, in topological
        // order, for the next round.
        let mark = cone(
            irb,
            ix_b,
            tb,
            pairs
                .outputs
                .iter()
                .zip(outputs.iter())
                .filter(|(_, o)| o.1 == OutStatus::Undecided)
                .map(|(p, _)| p.b.1),
        );
        // The pairs still open after this round, rebuilt once per round in their order.
        let mut kept = Vec::with_capacity(open.len());
        let mut pending = std::mem::take(open).into_iter();
        for o in pending.by_ref() {
            if miter.enc.replaced(o.n) {
                continue;
            }
            if !ix_b.get(o.n).is_some_and(|k| mark[k]) {
                kept.push(o);
                continue;
            }
            if budget > *left {
                kept.push(o);
                break;
            }
            miter.restart_if_due(solver);
            let before = solver.stats().conflicts;
            let r = if opts.local && merge_local(miter, solver, fanouts, o.n) {
                SatResult::Unsat(Vec::new())
            } else {
                prove_open(miter, solver, &o, Budget::conflicts(budget), job)?
            };
            *left = left.saturating_sub(solver.stats().conflicts.saturating_sub(before));
            match r {
                SatResult::Exhausted => kept.push(o),
                SatResult::Unsat(_) => *merged += 1,
                SatResult::Sat(_) => {}
            }
        }
        kept.extend(pending);
        *open = kept;
        // The pairs merged in this round are hashed into their fanouts.
        *hashed += rehash(miter, solver, Side::B, tb, mark_b);
        if budget > *left {
            return Ok(decided);
        }
    }
    Ok(decided)
}

/// Hashes the first circuit and, with [`CheckOpts::local`], reduces it. Each gate in a cone
/// of an output that has the structure of an earlier gate is merged with it
/// (`crate::hash`). Then each gate of a class that is not its first member, in a class
/// that a node of the second circuit is in and that is not the class of the constant, is
/// asked, in topological order, against the
/// earlier members that are not replaced, at most
/// [`CheckOpts::members`] of them, and replaced by the first that is proved equal. The second
/// circuit then meets one node of the first for each function, and a node of the second
/// circuit merged with one of two equal nodes of the first still matches the cones built on
/// the other (Kuehlmann et al. 2002 and Mishchenko et al. 2005 merge every pair of equal
/// nodes of the miter, not only pairs across the two circuits). Every 64 counterexamples
/// split the classes, as in the sweep. Gives the number of nodes replaced by SAT and by
/// hashing.
#[allow(
    clippy::too_many_arguments,
    reason = "both circuits with their cuts, as check_comb holds them"
)]
fn reduce_first(
    miter: &mut Miter<'_>,
    solver: &mut dyn SatSolver,
    (ira, ta, mark_a): (&BitIr, &[NodeId], &[bool]),
    tb: &[NodeId],
    resim: &Resim<'_>,
    classes: &mut Classes,
    pairs: &Pairs,
    opts: &CheckOpts,
    job: &Job,
) -> Result<(u32, u32), Diagnostic> {
    let (mut merged, mut hashed) = (0u32, 0u32);
    let mut cex: Vec<Vec<bool>> = Vec::new();
    let mut met = classes.met(tb);
    for &x in ta {
        if cex.len() >= CEX_BATCH {
            split_full(classes, resim, (ta, tb), &mut cex, pairs.inputs.len())?;
            met = classes.met(tb);
        }
        let Some(i) = classes.a(x).filter(|&i| mark_a[i]) else {
            continue;
        };
        if !is_gate(ira, x) || miter.enc.is_replaced(Side::A, x) {
            continue;
        }
        // Hashed again: an earlier gate may have been merged by SAT since the first pass.
        if miter.hash(solver, Side::A, x) {
            hashed += 1;
            continue;
        }
        if !opts.local {
            continue;
        }
        let c = classes.class_a[i];
        // A class that no node of the second circuit is in: nothing will be matched to it.
        // The class of the constant: its members are 0 on every pattern, many, rarely equal
        // and slow to refute.
        if c == NONE || c == 0 || !met[c as usize] {
            continue;
        }
        let fx = classes.flip_a[i];
        let mut tries = 0;
        for &m in &classes.members[c as usize] {
            if m.node() == x || tries >= opts.members.max(1) {
                break;
            }
            if miter.enc.canon(m.node()).node() != m.node() {
                continue;
            }
            tries += 1;
            miter.restart_if_due(solver);
            let a = miter.lit(solver, Side::A, m);
            let b = miter.lit(solver, Side::A, Lit::new(x, fx));
            if a == b {
                break;
            }
            miter.call(solver, [(Side::A, m), (Side::A, Lit::new(x, fx))]);
            match can_differ(solver, (a, b), opts.budget, job)? {
                SatResult::Unsat(_) => {
                    merge(solver, a, b);
                    // `x` complemented by `fx` is `m`.
                    miter.enc.replace_a(x, if fx { m.not() } else { m });
                    miter.enc.alias_a(x, if fx { !a } else { a });
                    merged += 1;
                    break;
                }
                SatResult::Sat(model) => cex.push(miter.witness(pairs, &model)),
                // A hard pair: the next members would cost as much.
                SatResult::Exhausted => break,
            }
        }
    }
    Ok((merged, hashed))
}

/// Hashes every gate of `side` in a cone of an output (`mark`) that is not replaced, in the
/// topological order `order`: before the sweep, and again after merges made outside it.
/// Gives the number of gates merged.
fn rehash(
    miter: &mut Miter<'_>,
    solver: &mut dyn SatSolver,
    side: Side,
    order: &[NodeId],
    mark: &[bool],
) -> u32 {
    let ir = if side == Side::A {
        miter.irs.0
    } else {
        miter.irs.1
    };
    let mut hashed = 0;
    for &n in order {
        if miter.enc.local_index(side).get(n).is_some_and(|i| mark[i])
            && is_gate(ir, n)
            && !miter.enc.is_replaced(side, n)
            && miter.hash(solver, side, n)
        {
            hashed += 1;
        }
    }
    hashed
}

/// Merges node `n` of the second circuit with a literal of the first that
/// [`local_match`] finds equal to it, and tells whether it found one.
fn merge_local(
    miter: &mut Miter<'_>,
    solver: &mut dyn SatSolver,
    fanouts: &Fanouts,
    n: NodeId,
) -> bool {
    let Some(l) = local_match(miter.irs, &miter.enc, fanouts, n) else {
        return false;
    };
    merge_proved(miter, solver, n, l);
    true
}

/// Replaces node `n` of the second circuit by `l` of the first, which a truth table proved
/// equal to it, and ties the variable of `n` to it when a loaded cone reads it.
fn merge_proved(miter: &mut Miter<'_>, solver: &mut dyn SatSolver, n: NodeId, l: Lit) {
    if let Some(y) = miter.enc.var(Side::B, n) {
        // Cones already loaded read the variable of `n`: tie it to its partner.
        let x = miter.lit(solver, Side::A, l);
        merge(solver, x, y);
        miter.enc.replace(n, l);
        miter.enc.alias(n, x);
    } else {
        miter.enc.replace(n, l);
    }
}

/// The hints of a check by node of the second circuit: per entry the local number of the
/// node, and the literal of the first circuit that the node (not complemented) should equal,
/// sorted by the node and in the order of the list for one node.
struct HintTable {
    ix_b: Arc<LocalIndex>,
    rows: Vec<(usize, Lit)>,
}

impl HintTable {
    /// The hints whose literals are nodes of the two modules and whose second literal is a
    /// gate.
    fn new(hints: &[Hint], ix_a: &LocalIndex, ix_b: &Arc<LocalIndex>, irb: &BitIr) -> HintTable {
        let mut rows: Vec<(usize, Lit)> = hints
            .iter()
            .filter(|h| ix_a.get(h.a.node()).is_some())
            .filter_map(|h| {
                let k = ix_b.get(h.b.node())?;
                is_gate(irb, h.b.node())
                    .then_some((k, if h.b.is_compl() { h.a.not() } else { h.a }))
            })
            .collect();
        // Stable: the hints of one node keep the order of the list.
        rows.sort_by_key(|e| e.0);
        HintTable {
            ix_b: Arc::clone(ix_b),
            rows,
        }
    }

    /// Whether node `n` of the second circuit has a hint: the output of a cell.
    fn has(&self, n: NodeId) -> bool {
        !self.of(n).is_empty()
    }

    /// The hinted literals of node `n` of the second circuit.
    fn of(&self, n: NodeId) -> &[(usize, Lit)] {
        let Some(k) = self.ix_b.get(n) else {
            return &[];
        };
        let lo = self.rows.partition_point(|e| e.0 < k);
        let hi = self.rows.partition_point(|e| e.0 <= k);
        &self.rows[lo..hi]
    }
}

/// What asking the hints of one node needs.
struct Ask<'a, 'b> {
    miter: &'a mut Miter<'b>,
    solver: &'a mut dyn SatSolver,
    sim: Sim<'a>,
    pairs: &'a Pairs,
    budget: Budget,
    job: &'a Job,
}

/// What asking the hints of one node gave.
#[derive(Default)]
struct Asked {
    /// Whether a hint was proved and the node merged.
    merged: bool,
    /// The solver calls.
    calls: u32,
    /// Whether a call used its budget without an answer.
    exhausted: bool,
    /// The counterexamples of the refuted hints.
    cex: Vec<Vec<bool>>,
    /// The hints that the budget left open, for the escalation.
    open: Vec<Open>,
}

/// Asks the hinted literals of node `n` of the second circuit in turn until one is proved
/// equal and merged: simulation first (a difference refutes the hint), then the truth tables
/// over the inputs of the cell ([`table_equal`], with the hinted nodes as the cell
/// boundaries; equal tables prove the pair), then the solver within the budget of a call when
/// there is no table or the tables differ (over points that depend on each other, equal
/// functions can have different tables).
fn ask_hints(ask: &mut Ask<'_, '_>, table: &HintTable, n: NodeId) -> Result<Asked, Diagnostic> {
    let hints = table.of(n);
    let mut out = Asked::default();
    let (va, vb, pats) = ask.sim;
    for &(_, l) in hints {
        // The node of the first circuit that `l` stands for after the reduction.
        let c = ask.miter.enc.canon(l.node());
        let target = if l.is_compl() { c.not() } else { c };
        if first_difference(va, vb, l, Lit::new(n, false), pats.words()).is_some() {
            continue;
        }
        // Different tables prove nothing (the points can depend on each other), so they go to
        // the solver like a cone without a table.
        if table_equal(ask.miter.irs, &ask.miter.enc, n, target, &|v| table.has(v)) == Some(true) {
            merge_proved(ask.miter, ask.solver, n, target);
            out.merged = true;
            return Ok(out);
        }
        ask.miter.restart_if_due(ask.solver);
        let x = ask.miter.lit(ask.solver, Side::A, target);
        let y = ask.miter.lit(ask.solver, Side::B, Lit::new(n, false));
        if x != y {
            out.calls += 1;
            ask.miter.call(
                ask.solver,
                [(Side::A, target), (Side::B, Lit::new(n, false))],
            );
            match can_differ(ask.solver, (x, y), ask.budget, ask.job)? {
                SatResult::Unsat(_) => merge(ask.solver, x, y),
                SatResult::Sat(model) => {
                    out.cex.push(ask.miter.witness(ask.pairs, &model));
                    continue;
                }
                SatResult::Exhausted => {
                    out.exhausted = true;
                    out.open.push(Open {
                        n,
                        flip: false,
                        ra: target,
                    });
                    continue;
                }
            }
        }
        ask.miter.enc.replace(n, target);
        ask.miter.enc.alias(n, x);
        out.merged = true;
        return Ok(out);
    }
    Ok(out)
}

/// Asks an open candidate pair again within `budget`, and merges it when it is proved.
fn prove_open(
    miter: &mut Miter<'_>,
    solver: &mut dyn SatSolver,
    o: &Open,
    budget: Budget,
    job: &Job,
) -> Result<SatResult, Diagnostic> {
    let x = miter.lit(solver, Side::A, o.ra);
    let y = miter.lit(solver, Side::B, Lit::new(o.n, o.flip));
    let r = if x == y {
        SatResult::Unsat(Vec::new())
    } else {
        miter.call(solver, [(Side::A, o.ra), (Side::B, Lit::new(o.n, o.flip))]);
        can_differ(solver, (x, y), budget, job)?
    };
    if let SatResult::Unsat(_) = r {
        merge(solver, x, y);
        miter
            .enc
            .replace(o.n, if o.flip { o.ra.not() } else { o.ra });
        miter.enc.alias(o.n, if o.flip { !x } else { x });
    }
    Ok(r)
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
    use crate::sim::simulate;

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
    fn the_open_cone_follows_a_gate_hashed_onto_another_gate_of_the_second_circuit() {
        // `t` and `d` are the same AND; `d` is hashed onto `t`. `t` is read only by `u`, which
        // is merged into the first circuit, so the only open path to `t` goes through `d`.
        let mut ira = BitIr::new();
        let ma = ira.add_module("a");
        let pa = ira.add_input(ma, "x", 0).unwrap();
        let mut irb = BitIr::new();
        let mb = irb.add_module("b");
        let x: Vec<Lit> = (0..3).map(|i| irb.add_input(mb, "x", i).unwrap()).collect();
        let t = irb.and(mb, x[0], x[1], None).unwrap();
        let u = irb.and(mb, t, x[2], None).unwrap();
        let d = irb.and(mb, x[0], x[1], None).unwrap();
        irb.add_output(mb, "u", 0, u).unwrap();
        irb.add_output(mb, "d", 0, d).unwrap();
        let (ix_a, ix_b) = (
            Arc::new(LocalIndex::new(&ira, ma)),
            Arc::new(LocalIndex::new(&irb, mb)),
        );
        let mut enc = Encoder::new(Arc::clone(&ix_a), Arc::clone(&ix_b));
        enc.replace(u.node(), pa);
        enc.replace_b(d.node(), t);
        assert_ne!(d.node(), t.node());
        let order = crate::sim::topo_in(&irb, &ix_b).unwrap();
        let open = open_cone(&irb, &ix_b, &order, [u, d].into_iter(), &enc);
        let at = |l: Lit| open[ix_b.get(l.node()).unwrap()];
        assert!(at(u), "a merged output is marked");
        assert!(at(d), "the hashed gate is marked");
        assert!(at(t), "the target of the hashed gate is open through it");
        assert!(at(x[0]) && at(x[1]), "the fanins of the target");
        assert!(!at(x[2]), "only the merged gate reads `x[2]`");
    }

    /// The parity of 10 inputs: chained XOR nodes up, or (`ands`) XORs of three ANDs chained
    /// down. The two forms are a pair the solver needs conflicts for.
    fn parity(ands: bool) -> (BitIr, BModuleId, Lit) {
        let mut ir = BitIr::new();
        let m = ir.add_module("par");
        let x: Vec<Lit> = (0..10).map(|i| ir.add_input(m, "x", i).unwrap()).collect();
        let p = if ands {
            x.iter().rev().skip(1).fold(x[9], |acc, &l| {
                let a = ir.and(m, acc, l.not(), None).unwrap();
                let b = ir.and(m, acc.not(), l, None).unwrap();
                ir.and(m, a.not(), b.not(), None).unwrap().not()
            })
        } else {
            x[1..]
                .iter()
                .fold(x[0], |acc, &l| ir.xor(m, acc, l, None).unwrap())
        };
        ir.add_output(m, "p", 0, p).unwrap();
        (ir, m, p)
    }

    #[test]
    fn a_hint_the_budget_leaves_open_is_kept_for_the_escalation() {
        let (a, b) = (parity(false), parity(true));
        let pairs = pair(
            &comb_cut(&a.0, a.1),
            &comb_cut(&b.0, b.1),
            &id_key(&a.0),
            &id_key(&b.0),
        )
        .unwrap();
        let pats = patterns(1, 10, 1);
        let cut = |side: usize| Cut {
            inputs: pairs
                .inputs
                .iter()
                .map(|p| if side == 0 { p.a } else { p.b })
                .collect(),
            outputs: Vec::new(),
        };
        let va = simulate(&a.0, a.1, &cut(0), &pats).unwrap();
        let vb = simulate(&b.0, b.1, &cut(1), &pats).unwrap();
        let (ix_a, ix_b) = (
            Arc::new(LocalIndex::new(&a.0, a.1)),
            Arc::new(LocalIndex::new(&b.0, b.1)),
        );
        let table = HintTable::new(&[Hint { a: a.2, b: b.2 }], &ix_a, &ix_b, &b.0);
        let want = if b.2.is_compl() { a.2.not() } else { a.2 };
        let ask_with = |conflicts: u64| {
            let mut miter = Miter {
                irs: (&a.0, &b.0),
                enc: Encoder::new(Arc::clone(&ix_a), Arc::clone(&ix_b)),
                calls: 0,
                restarts: 0,
                cone: Vec::new(),
                hash: Strash::new(),
                pos: (
                    places(&ix_a, &check_cut(&a.0, &ix_a, &cut(0), &pats).unwrap()),
                    places(&ix_b, &check_cut(&b.0, &ix_b, &cut(1), &pats).unwrap()),
                ),
            };
            for p in &pairs.inputs {
                let (la, lb) = (p.a.1, p.b.1);
                miter.enc.replace(
                    lb.node(),
                    Lit::new(la.node(), la.is_compl() != lb.is_compl()),
                );
            }
            let mut solver = sc_sat::BatSolver::new();
            let job = Job::default();
            let mut ask = Ask {
                miter: &mut miter,
                solver: &mut solver,
                sim: (&va, &vb, &pats),
                pairs: &pairs,
                budget: Budget::conflicts(conflicts),
                job: &job,
            };
            ask_hints(&mut ask, &table, b.2.node()).unwrap()
        };
        // No conflict allowed: the hint stays open and is handed to the escalation.
        let open = ask_with(0);
        assert!(!open.merged && open.exhausted);
        assert_eq!(open.open.len(), 1);
        assert_eq!(
            (open.open[0].n, open.open[0].flip, open.open[0].ra),
            (b.2.node(), false, want)
        );
        // With a budget it is proved and merged, and nothing is left open.
        let proved = ask_with(100_000);
        assert!(proved.merged && proved.open.is_empty());
    }

    #[test]
    fn a_hint_whose_tables_differ_is_asked_of_the_solver() {
        // a: u = x0 & x1. b: u = x0 & x1 and n = u & x0, a cell over the output `u` of another
        // cell and `x0`. `n` is hinted with `u`: over the points `u` and `x0` the tables differ
        // (`u & x0` against `u`), because `u` depends on `x0`; the solver proves the pair.
        let mut ia = BitIr::new();
        let ma = ia.add_module("t");
        let (a0, a1) = (
            ia.add_input(ma, "x", 0).unwrap(),
            ia.add_input(ma, "x", 1).unwrap(),
        );
        let ua = ia.and(ma, a0, a1, None).unwrap();
        ia.add_output(ma, "y", 0, ua).unwrap();
        let mut ib = BitIr::new();
        let mb = ib.add_module("t");
        let (b0, b1) = (
            ib.add_input(mb, "x", 0).unwrap(),
            ib.add_input(mb, "x", 1).unwrap(),
        );
        let ub = ib.and(mb, b0, b1, None).unwrap();
        let nb = ib.and(mb, ub, b0, None).unwrap();
        ib.add_output(mb, "y", 0, nb).unwrap();
        let pairs = pair(
            &comb_cut(&ia, ma),
            &comb_cut(&ib, mb),
            &id_key(&ia),
            &id_key(&ib),
        )
        .unwrap();
        let pats = patterns(1, 2, 1);
        let cut = |side: usize| Cut {
            inputs: pairs
                .inputs
                .iter()
                .map(|p| if side == 0 { p.a } else { p.b })
                .collect(),
            outputs: Vec::new(),
        };
        let va = simulate(&ia, ma, &cut(0), &pats).unwrap();
        let vb = simulate(&ib, mb, &cut(1), &pats).unwrap();
        let (ix_a, ix_b) = (
            Arc::new(LocalIndex::new(&ia, ma)),
            Arc::new(LocalIndex::new(&ib, mb)),
        );
        let table = HintTable::new(
            &[Hint { a: ua, b: ub }, Hint { a: ua, b: nb }],
            &ix_a,
            &ix_b,
            &ib,
        );
        let mut miter = Miter {
            irs: (&ia, &ib),
            enc: Encoder::new(Arc::clone(&ix_a), Arc::clone(&ix_b)),
            calls: 0,
            restarts: 0,
            cone: Vec::new(),
            hash: Strash::new(),
            pos: (
                places(&ix_a, &check_cut(&ia, &ix_a, &cut(0), &pats).unwrap()),
                places(&ix_b, &check_cut(&ib, &ix_b, &cut(1), &pats).unwrap()),
            ),
        };
        for p in &pairs.inputs {
            miter.enc.replace(p.b.1.node(), p.a.1);
        }
        // `u` of b is merged, as its own hint would have done.
        miter.enc.replace(ub.node(), ua);
        assert_eq!(
            crate::local::table_equal((&ia, &ib), &miter.enc, nb.node(), ua, &|v| table.has(v)),
            Some(false)
        );
        let mut solver = sc_sat::BatSolver::new();
        let job = Job::default();
        let mut ask = Ask {
            miter: &mut miter,
            solver: &mut solver,
            sim: (&va, &vb, &pats),
            pairs: &pairs,
            budget: Budget::conflicts(1000),
            job: &job,
        };
        let out = ask_hints(&mut ask, &table, nb.node()).unwrap();
        assert!(
            out.merged && out.calls == 1,
            "{:?}",
            (out.merged, out.calls)
        );
        assert_eq!(miter.enc.replacement(nb.node()), Some(ua));
    }

    #[test]
    fn the_second_check_answers_what_the_first_left_open() {
        let p = |i: u32| CutPoint::Port {
            name: sc_bit::BStrId::new(1),
            bit: i,
        };
        let differs = OutStatus::Differs(vec![(p(9), true)]);
        let mut first = CheckReport {
            outputs: vec![
                (p(0), OutStatus::Equal),
                (p(1), OutStatus::Undecided),
                (p(2), OutStatus::Undecided),
            ],
            exhausted: true,
            merged: 3,
            asked: 0,
            stopped: false,
            hashed: 0,
            rounds: 1,
        };
        let second = CheckReport {
            outputs: vec![
                (p(0), OutStatus::Undecided),
                (p(1), OutStatus::Equal),
                (p(2), differs.clone()),
            ],
            exhausted: false,
            merged: 4,
            asked: 0,
            stopped: false,
            hashed: 0,
            rounds: 1,
        };
        take_second(&mut first, second);
        // An answer of the first check stays; the open ones take the answers of the second.
        assert_eq!(
            first.outputs,
            vec![
                (p(0), OutStatus::Equal),
                (p(1), OutStatus::Equal),
                (p(2), differs),
            ]
        );
        assert_eq!(first.merged, 7);
        assert!(
            !first.exhausted,
            "the second check decided every open output"
        );
        let mut open = CheckReport {
            outputs: vec![(p(0), OutStatus::Undecided)],
            exhausted: true,
            merged: 0,
            asked: 0,
            stopped: false,
            hashed: 0,
            rounds: 1,
        };
        take_second(
            &mut open,
            CheckReport {
                outputs: vec![(p(0), OutStatus::Undecided)],
                exhausted: true,
                merged: 0,
                asked: 0,
                stopped: false,
                hashed: 0,
                rounds: 1,
            },
        );
        assert!(open.exhausted);
        assert_eq!(open.outputs[0].1, OutStatus::Undecided);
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
