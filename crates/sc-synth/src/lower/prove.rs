//! The proof of a counter tree of the golden side of `synth.check`.
//!
//! The golden side of the check lowers a sum of plain addends as one counter tree and one final
//! adder, the shape the netlist has (`csa_merge` makes the `macc`). So that a fault of the tree lowering is not
//! shared by both sides unseen, each tree is proved, when the golden side is made, equal to the
//! Word IR sum it replaces. The method is the one of the algebraic checkers for adder circuits
//! (Ritirc, Biere and Kauers, FMCAD 2017; Kaufmann, Biere and Kauers, FMCAD 2019), cut down to
//! what a counter tree needs:
//!
//! 1. The spec: the terms of the `macc` read again from the Word IR (sign, shift, extension), which
//!    gives the sum as a linear form over the bits of the operands, modulo `2^w`. It uses neither
//!    the lowering nor the record of the tree. The `macc` itself is proved against the ops it
//!    replaced by `prove_macc`.
//! 2. The cells: the lowering logs every full and half adder of the counter tree. The log is
//!    never trusted. Each cell is checked by its truth table over the nodes of its inputs:
//!    `sum + 2 carry == a + b + c`.
//! 3. The rewrite: from the two rows that enter the final adder, `sum 2^i (A_i + B_i)` is
//!    rewritten backwards through the cells (a cell replaces its sum and its carry by its three
//!    inputs, `!x = 1 - x`), which is linear in the cells. The result must be the spec.
//! 4. The final adder: `sum == A + B` modulo `2^w` by SAT against a ripple adder, the cone of the
//!    sum stopping at the nodes of the rows.
//!
//! A tree with a product is out of scope (neither proved nor refuted; it is lowered as the netlist
//! has it). A root wider than `MAX_WALK_WIDTH` bits (the coefficients are `Co`, 256 bits) is never
//! rewritten by `csa_merge`, on either side. A tree whose proof does not finish within its conflict budget, or
//! whose shape the proof does not read, is unproved and its root is lowered as chained adders. No
//! polynomial crate is needed: the form is a `BTreeMap` from nodes to coefficients.
//!
//! The proof never refutes. Whatever stops it from proving a tree (a log that does not match the
//! circuit, a rewrite that is not the spec, a final adder that is not the sum of its rows, a
//! budget) leaves the tree unproved, and the golden side lowers that root as chained adders.
//! If the tree of the netlist is really wrong, the comparison of the netlist with the golden side
//! finds the difference with its own replayed counterexample.
//!
//! The log is made only when the lowering is asked for it (`LowerOpts::tree_proof`). The cells of
//! one tree are collected while it is summed; the logs of all trees of a lowering stay in
//! `Lowered::tree_log` until they are proved, so the memory is the size of the counter trees of
//! the design (cells, rows and operand literals), and it is freed with the lowering.

#![allow(
    clippy::many_single_char_names,
    reason = "a b c adder inputs, s sum, p parity, n node, k coefficient, w width"
)]

use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};

use craft_api::diag::Diagnostic;
use craft_bit::{BitIr, Lit, NodeKind};
use craft_kernel::Job;
use craft_prove::linear::{Coef as Co, Form};
use craft_sat::{BatSolver, Budget, Circuit, SatResult, SatSolver};
use craft_word::{OpId, OpKind, ValueId, WordIr};

use super::{Lowerer, R};
use crate::codes::{SYN0132, SYN0133, SYN1736};

/// The budgets of the proof of a tree, both read from knobs that exist (`sat.inproc_conflicts`
/// and `check.escalation_conflicts`): the call of the final adder gets `conflicts`, and when it
/// is exhausted it is asked again with the budget doubled while the calls fit in `escalation`,
/// the rule of the escalation of the check. No new limit.
#[derive(Copy, Clone, Debug, PartialEq, Eq)]
pub struct TreeProof {
    /// The conflicts of the first call.
    pub conflicts: u64,
    /// The conflicts that all calls of one tree may use together.
    pub escalation: u64,
}

impl TreeProof {
    /// The budgets of the knobs `sat.inproc_conflicts` and `check.escalation_conflicts`.
    #[must_use]
    pub fn from_knobs(sat: &craft_sat::SatKnobs, check: &sc_check::CheckKnobs) -> TreeProof {
        TreeProof {
            conflicts: u64::try_from(sat.inproc_conflicts).unwrap_or(1),
            escalation: u64::try_from(check.escalation_conflicts).unwrap_or(0),
        }
    }
}

impl Default for TreeProof {
    /// The defaults of the two knobs.
    fn default() -> TreeProof {
        TreeProof::from_knobs(
            &craft_sat::SatKnobs::default(),
            &sc_check::CheckKnobs::default(),
        )
    }
}

/// One full or half adder of a counter tree, as the lowering says it built it:
/// `sum + 2 carry == a + b + c`. A half adder has `c` = `Lit::FALSE`.
#[derive(Copy, Clone, Debug, PartialEq, Eq)]
pub struct CellLog {
    /// The inputs.
    pub a: Lit,
    /// The inputs.
    pub b: Lit,
    /// The inputs.
    pub c: Lit,
    /// The sum output.
    pub sum: Lit,
    /// The carry output.
    pub carry: Lit,
}

/// The two rows that enter the final adder.
#[derive(Clone, Debug)]
pub(crate) struct Rows {
    pub(crate) a: Vec<Lit>,
    pub(crate) b: Vec<Lit>,
}

/// The adders and rows of one logged tree.
pub(crate) type Logged = (Vec<CellLog>, Rows);

/// Everything the lowering says about one counter tree.
#[derive(Clone, Debug)]
pub struct TreeLog {
    /// The root op of the tree.
    pub root: OpId,
    /// The width of the root.
    pub width: usize,
    /// Whether the tree has a product (out of scope).
    pub product: bool,
    /// The literals of the operands of the tree, by Word IR value.
    pub leaves: BTreeMap<ValueId, Vec<Lit>>,
    /// The adders of the counter tree, in build order.
    pub cells: Vec<CellLog>,
    /// The first row that enters the final adder.
    pub a: Vec<Lit>,
    /// The second row.
    pub b: Vec<Lit>,
    /// The sum the final adder gave.
    pub sum: Vec<Lit>,
    /// The region of the plan of the record `tree_arrival` whose counters the tree has
    /// (`lower::replay`); `None` for the Dadda tree of the lowering.
    pub plan: Option<craft_core::id::DpRegionId>,
    /// The columns of the matrix of a tree with a product whose counters come from a plan, the
    /// constant placed (`Matrix::into_columns`): the spec its proof reads. Empty otherwise.
    pub columns: Vec<Vec<Lit>>,
}

/// The verdict on one tree.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Verdict {
    /// The tree is the sum of its Word IR ops.
    Proved,
    /// The tree is out of scope (it has a product): neither proved nor refuted, and the lowering
    /// of its root does not change.
    OutOfScope(String),
    /// The proof did not finish or does not apply (budget, a shape it does not read, a log that
    /// does not match the circuit); the root is lowered as chained adders.
    Unproved(String),
}

impl Verdict {
    /// The reason of a verdict that is not a proof.
    #[must_use]
    pub fn reason(&self) -> &str {
        match self {
            Verdict::Proved => "",
            Verdict::OutOfScope(m) | Verdict::Unproved(m) => m,
        }
    }
}

impl Lowerer<'_> {
    /// Logs the adder the Dadda stage just built (only while a tree is logged).
    pub(crate) fn log_cell(&mut self, (a, b, c): (Lit, Lit, Lit), (sum, carry): (Lit, Lit)) {
        if self.log_cells {
            self.cell_log.push(CellLog {
                a,
                b,
                c,
                sum,
                carry,
            });
        }
    }

    /// Opens the log of one tree: the cells of the matrix about to be summed.
    pub(crate) fn begin_cells(&mut self) {
        self.cell_log.clear();
        self.last_rows = None;
        self.log_cells = true;
    }

    /// Closes the log of the tree and gives its cells and rows.
    pub(crate) fn end_cells(&mut self) -> (Vec<CellLog>, Option<Rows>) {
        self.log_cells = false;
        (std::mem::take(&mut self.cell_log), self.last_rows.take())
    }

    /// The sum of a matrix, with the two rows noted when a tree is logged.
    pub(crate) fn note_rows(&mut self, a: &[Lit], b: &[Lit]) {
        if self.log_cells {
            self.last_rows = Some(Rows {
                a: a.to_vec(),
                b: b.to_vec(),
            });
        }
    }

    /// Sums the columns `cols` of a matrix as [`Lowerer::sum_columns`] does, for a tree the log
    /// of which is wanted.
    pub(crate) fn sum_logged(
        &mut self,
        m: craft_bit::BModuleId,
        cols: Vec<Vec<Lit>>,
        dp: Option<craft_core::id::DpRegionId>,
    ) -> R<(Vec<Lit>, Option<Logged>)> {
        self.begin_cells();
        let sum = self.sum_columns(m, cols, dp);
        let (cells, rows) = self.end_cells();
        Ok((sum?, rows.map(|r| (cells, r))))
    }
}

// ---- the spec --------------------------------------------------------------------------------

/// The form 0 of a tree of width `w`.
fn form(w: usize) -> Form<u32> {
    Form::new(u32::try_from(w).unwrap_or(u32::MAX))
}

/// Adds `coef` times the value of the literal `l`.
fn add_lit(f: &mut Form<u32>, l: Lit, coef: Co) {
    let n = l.node().raw();
    if n != 0 {
        f.add_bit(n, l.is_compl(), coef);
    } else if l == Lit::TRUE {
        f.add_constant(coef);
    }
}

/// Removes the node of `l` and returns the coefficient of the value of `l`.
fn take_lit(f: &mut Form<u32>, l: Lit) -> Co {
    f.take_bit(&l.node().raw(), l.is_compl())
}

/// The spec of a tree with a product whose counters come from a plan: the sum of its matrix,
/// each bit at the weight of its column, as a linear form over the bits of the matrix. The
/// matrix is placed by the rows of the lowering (`place_rows`), as the Dadda tree of such a sum
/// is; the counters and the final adder of the plan are proved against it.
fn matrix_spec(t: &TreeLog) -> Result<Form<u32>, String> {
    if t.columns.len() != t.width {
        return Err("the matrix is not as wide as the root".into());
    }
    let mut out = form(t.width);
    for (c, col) in (0u32..).zip(&t.columns) {
        for l in col {
            add_lit(&mut out, *l, Co::ONE.wrapping_shl(c));
        }
    }
    Ok(out)
}

/// The spec of the root: the terms of its `macc` as a linear form over the bits of the operands.
/// A term that is a product is out of scope before this is asked.
fn spec_of(word: &WordIr, t: &TreeLog) -> Result<Form<u32>, String> {
    let mut out = form(t.width);
    if word.op_kind(t.root) != OpKind::Macc {
        return Err(format!("the root op {:?}", word.op_kind(t.root)));
    }
    let terms = word.macc_terms_checked(t.root)?;
    for term in terms {
        if term.b.is_some() {
            return Err("a product term in a tree of plain addends".into());
        }
        let lits = t
            .leaves
            .get(&term.a)
            .ok_or_else(|| "a term that is no operand of the tree".to_string())?;
        let n = lits.len();
        let w = t.width;
        match term.ext {
            craft_word::Ext::None if n != w => return Err("the width of a term".into()),
            craft_word::Ext::Zext | craft_word::Ext::Sext if n >= w => {
                return Err("the width of an extension".into());
            }
            _ => {}
        }
        let sign: Co = if term.sub { Co::MAX } else { Co::ONE };
        if term.shift as usize >= w {
            continue;
        }
        let scale = sign.wrapping_shl(term.shift);
        for (i, l) in (0u32..).zip(lits.iter()) {
            let c = if term.ext == craft_word::Ext::Sext && i as usize + 1 == n {
                scale.wrapping_neg().wrapping_shl(i)
            } else {
                scale.wrapping_shl(i)
            };
            add_lit(&mut out, *l, c);
        }
    }
    Ok(out)
}

// ---- the cells -------------------------------------------------------------------------------

/// The value of `l` over the assignment `env` of some nodes; `None` when the cone reaches a node
/// outside it that is not a gate.
fn eval(
    bit: &BitIr,
    l: Lit,
    env: &HashMap<u32, bool>,
    memo: &mut HashMap<u32, bool>,
) -> Option<bool> {
    let n = l.node();
    let v = if let Some(v) = env.get(&n.raw()) {
        *v
    } else if let Some(v) = memo.get(&n.raw()) {
        *v
    } else {
        let v = match bit.node_kind(n) {
            NodeKind::Const0 => false,
            NodeKind::And => {
                let [x, y] = bit.fanins(n);
                eval(bit, x, env, memo)? & eval(bit, y, env, memo)?
            }
            NodeKind::Xor => {
                let [x, y] = bit.fanins(n);
                eval(bit, x, env, memo)? ^ eval(bit, y, env, memo)?
            }
            _ => return None,
        };
        memo.insert(n.raw(), v);
        v
    };
    Some(v ^ l.is_compl())
}

/// The table of a cell: `sum + 2 carry == a + b + c` for every value of the distinct nodes of
/// its inputs (at most 3, so at most 8 rows).
fn check_cell(bit: &BitIr, c: &CellLog) -> Result<(), String> {
    let mut nodes: Vec<u32> = [c.a, c.b, c.c]
        .iter()
        .map(|l| l.node().raw())
        .filter(|n| *n != 0)
        .collect();
    nodes.sort_unstable();
    nodes.dedup();
    for m in 0..1u32 << nodes.len() {
        let env: HashMap<u32, bool> = nodes
            .iter()
            .enumerate()
            .map(|(i, n)| (*n, (m >> i) & 1 == 1))
            .collect();
        let mut memo = HashMap::new();
        let mut val = |l: Lit| eval(bit, l, &env, &mut memo);
        let (a, b, cc) = (val(c.a), val(c.b), val(c.c));
        let (s, cy) = (val(c.sum), val(c.carry));
        let (Some(a), Some(b), Some(cc), Some(s), Some(cy)) = (a, b, cc, s, cy) else {
            return Err("the cone of an adder leaves its inputs".into());
        };
        if usize::from(s) + 2 * usize::from(cy) != usize::from(a) + usize::from(b) + usize::from(cc)
        {
            return Err(format!("row {m} of the truth table differs"));
        }
    }
    Ok(())
}

// ---- the rewrite -----------------------------------------------------------------------------

/// The sum of the two rows, rewritten backwards through the cells to the operand bits.
fn rewrite(t: &TreeLog) -> Form<u32> {
    let mut p = form(t.width);
    for i in 0..t.width {
        let weight = Co::ONE.wrapping_shl(u32::try_from(i).unwrap_or(u32::MAX));
        add_lit(&mut p, t.a[i], weight);
        add_lit(&mut p, t.b[i], weight);
    }
    for c in t.cells.iter().rev() {
        let sconst = c.sum.node().raw() == 0;
        let cconst = c.carry.node().raw() == 0;
        if !sconst {
            // sum = a + b + c - 2 carry.
            let k = take_lit(&mut p, c.sum);
            add_lit(&mut p, c.a, k);
            add_lit(&mut p, c.b, k);
            add_lit(&mut p, c.c, k);
            add_lit(&mut p, c.carry, k.wrapping_neg().wrapping_mul(Co::TWO));
        } else if !cconst {
            // 2 carry = a + b + c - sum, with the sum a constant: an even coefficient is needed.
            let k = take_lit(&mut p, c.carry);
            if k.is_odd() {
                add_lit(&mut p, c.carry, k);
                continue;
            }
            let h = k.shr1();
            add_lit(&mut p, c.a, h);
            add_lit(&mut p, c.b, h);
            add_lit(&mut p, c.c, h);
            if c.sum == Lit::TRUE {
                p.add_constant(h.wrapping_neg());
            }
        }
    }
    p
}

// ---- the final adder -------------------------------------------------------------------------

/// The literal of `l` in the circuit, built iteratively over the cone of its node; the nodes of
/// `free` are variables. `map` holds the literal of the positive node of every node built.
fn lit_of(
    bit: &BitIr,
    c: &mut Circuit,
    map: &mut HashMap<u32, craft_sat::Lit>,
    free: &HashSet<u32>,
    l: Lit,
) -> Result<craft_sat::Lit, String> {
    let mut stack = vec![l.node()];
    // The nodes whose fanins are being built: a fanin that is one of them closes a loop.
    let mut open: HashSet<u32> = HashSet::new();
    while let Some(&n) = stack.last() {
        if map.contains_key(&n.raw()) {
            stack.pop();
            continue;
        }
        if n.raw() == 0 {
            map.insert(0, c.fals());
        } else if free.contains(&n.raw()) {
            let v = c.fresh();
            map.insert(n.raw(), v);
        } else {
            match bit.node_kind(n) {
                kind @ (NodeKind::And | NodeKind::Xor) => {
                    let fanins = bit.fanins(n);
                    open.insert(n.raw());
                    let mut ready = true;
                    for f in fanins {
                        if open.contains(&f.node().raw()) {
                            return Err("the sum reaches a loop".to_string());
                        }
                        if !map.contains_key(&f.node().raw()) {
                            stack.push(f.node());
                            ready = false;
                        }
                    }
                    if !ready {
                        continue;
                    }
                    open.remove(&n.raw());
                    let [x, y] = fanins.map(|f| {
                        let v = map[&f.node().raw()];
                        if f.is_compl() { !v } else { v }
                    });
                    let z = if kind == NodeKind::And {
                        c.and(x, y)
                    } else {
                        c.xor(x, y)
                    };
                    map.insert(n.raw(), z);
                }
                k => return Err(format!("the sum reaches a {k:?} outside the two rows")),
            }
        }
        stack.pop();
    }
    let v = map[&l.node().raw()];
    Ok(if l.is_compl() { !v } else { v })
}

/// `sum == a + b` modulo `2^w`, by SAT against a ripple adder. The cone of `sum` stops at the
/// nodes of `a` and `b`, which are free variables.
fn check_adder(bit: &BitIr, t: &TreeLog, budget: TreeProof, job: &Job) -> Verdict {
    let mut c = Circuit::new(BatSolver::new());
    let mut map: HashMap<u32, craft_sat::Lit> = HashMap::new();
    let free: HashSet<u32> = t.a.iter().chain(&t.b).map(|l| l.node().raw()).collect();
    let mut sums = Vec::with_capacity(t.width);
    let mut ripple = Vec::with_capacity(t.width);
    let mut carry = c.fals();
    for i in 0..t.width {
        let mut get = |l: Lit| lit_of(bit, &mut c, &mut map, &free, l);
        let (a, b, su) = match (get(t.a[i]), get(t.b[i]), get(t.sum[i])) {
            (Ok(a), Ok(b), Ok(su)) => (a, b, su),
            (Err(m), _, _) | (_, Err(m), _) | (_, _, Err(m)) => return Verdict::Unproved(m),
        };
        let (r, cout) = if i + 1 < t.width {
            c.full_add(a, b, carry)
        } else {
            let p = c.xor(a, b);
            (c.xor(p, carry), carry)
        };
        carry = cout;
        sums.push(su);
        ripple.push(r);
    }
    c.any_differs(&sums, &ripple);
    let s = c.solver_mut();
    let mut ladder = craft_sat::Ladder::new(budget.conflicts, budget.escalation);
    let mut call = budget.conflicts;
    let mut spent = 0;
    loop {
        match s.solve(&[], Budget::conflicts(call), job) {
            Ok(SatResult::Unsat(_)) => return Verdict::Proved,
            Ok(SatResult::Sat(_)) => {
                return Verdict::Unproved("the final adder is not the sum of its rows".into());
            }
            Ok(SatResult::Exhausted) => {
                // The escalation of the check: the budget of a call doubles while the call fits
                // in the conflicts left.
                ladder.charge(s.stats().conflicts - spent);
                spent = s.stats().conflicts;
                call = ladder.double();
                if call == 0 || !ladder.fits(1) {
                    return Verdict::Unproved(format!(
                        "the final adder is not decided within {} conflicts",
                        s.stats().conflicts
                    ));
                }
            }
            Err(d) => return Verdict::Unproved(format!("the solver stopped: {}", d.message)),
        }
    }
}

/// Proves one tree against the Word ops it was lowered from. `bit` is the Bit IR the log refers
/// to. Memory: the log of the tree and the solver of its final adder.
#[must_use]
pub fn prove_tree(
    word: &WordIr,
    bit: &BitIr,
    t: &TreeLog,
    budget: TreeProof,
    job: &Job,
) -> Verdict {
    // A tree with a product is out of scope, unless its counters come from a plan of the
    // record: the plan is a claim, so its counters and final adder are proved against the
    // matrix of the tree (the rows of the product are placed as for the Dadda tree).
    if t.product && t.plan.is_none() {
        return Verdict::OutOfScope("the tree has a product".into());
    }
    if !walk_reads(u32::try_from(t.width).unwrap_or(u32::MAX)) {
        return Verdict::Unproved(format!(
            "the width {} is not in 1 to {MAX_WALK_WIDTH}",
            t.width
        ));
    }
    if t.a.len() != t.width || t.b.len() != t.width || t.sum.len() != t.width {
        return Verdict::Unproved("the rows and the sum are not as wide as the root".into());
    }
    let spec = if t.product {
        matrix_spec(t)
    } else {
        spec_of(word, t)
    };
    let spec = match spec {
        Ok(s) => s,
        Err(e) => return Verdict::Unproved(format!("the spec cannot be read: {e}")),
    };
    for c in &t.cells {
        if let Err(e) = check_cell(bit, c) {
            return Verdict::Unproved(format!("an adder of the counter tree: {e}"));
        }
    }
    let p = rewrite(t);
    if p != spec {
        return Verdict::Unproved(if t.product {
            "the rewrite of the counter tree is not the sum of its matrix".into()
        } else {
            "the rewrite of the counter tree is not the sum of its operands".into()
        });
    }
    match check_adder(bit, t, budget, job) {
        // The sum of the matrix is not the spec of the `macc`: the tree stays out of scope, with
        // its counters and final adder proved.
        Verdict::Proved if t.product => Verdict::OutOfScope(
            "the tree has a product; the counters and the final adder of its plan are proved against its matrix"
                .into(),
        ),
        v => v,
    }
}

/// The proofs of all the trees of one lowering.
#[derive(Debug, Default)]
pub struct Proofs {
    /// The trees proved.
    pub proved: u64,
    /// The trees with a product (not covered).
    pub out_of_scope: u64,
    /// The trees not proved: the root and its note (`SYN0132`), in lowering order.
    pub unproved: Vec<(OpId, Diagnostic)>,
    /// The regions of the plans whose trees are among `unproved` (`TreeLog::plan`), in the same
    /// order.
    pub unproved_plans: Vec<craft_core::id::DpRegionId>,
}

/// Proves every tree of `lowered` (`Lowered::tree_log`) in parallel, in tree order, so the
/// verdicts and the diagnostics are the same at any thread count. Each tree has a child of `job`
/// (the cancel flag is shared). Memory: the logs of the lowering and, per thread, one solver over
/// the final adder of one tree.
#[must_use]
pub fn prove_lowered(
    word: &WordIr,
    lowered: &super::Lowered,
    budget: TreeProof,
    job: &Job,
) -> Proofs {
    let logs = &lowered.tree_log;
    let verdicts = craft_kernel::map_range(logs.len(), |i| {
        prove_tree(word, &lowered.bit, &logs[i], budget, &job.child(None))
    });
    let named = |t: &TreeLog, v: &Verdict| {
        let plan = t.plan.map_or_else(String::new, |r| {
            format!(" (the counters of the plan of region {})", r.raw())
        });
        format!(
            "the sum {} of width {} in module {}{plan}: {}",
            t.root,
            t.width,
            word.module_name(word.op_module(t.root)),
            v.reason()
        )
    };
    let mut out = Proofs::default();
    for (t, v) in logs.iter().zip(&verdicts) {
        match v {
            Verdict::Proved => out.proved += 1,
            Verdict::OutOfScope(_) => out.out_of_scope += 1,
            Verdict::Unproved(_) => {
                let code = if t.plan.is_some() { SYN1736 } else { SYN0132 };
                out.unproved
                    .push((t.root, Diagnostic::new(code, named(t, v))));
                out.unproved_plans.extend(t.plan);
            }
        }
    }
    out
}

/// Puts the roots of the unproved trees into `chain` and their notes into `notes`, so the next
/// lowering makes them chained adders.
///
/// # Errors
/// `SYN0133` when no root is new: a root that is chained cannot come back as a tree, so the
/// lowering would repeat itself and the loop of the caller would not end.
pub fn chain_unproved(
    chain: &mut BTreeSet<OpId>,
    unproved: Vec<(OpId, Diagnostic)>,
    notes: &mut Vec<Diagnostic>,
) -> Result<(), Diagnostic> {
    let before = chain.len();
    for (root, note) in unproved {
        chain.insert(root);
        notes.push(note);
    }
    if chain.len() == before {
        return Err(Diagnostic::new(
            SYN0133,
            "a sum that is lowered as chained adders is a counter tree again",
        ));
    }
    Ok(())
}

// ---- the macc against its snapshot -------------------------------------------------------------

/// A variable of the sum: an operand value read with an extension.
type Var = (u32, u8);

/// A sum of monomials (the variables, sorted) with coefficients exact modulo `2^w`: the shift of
/// a term is part of its coefficient (`c * 2^shift`), so two forms of one sum have equal keys and
/// coefficients when the ops compute the same function of the operands, and a monomial that
/// vanishes modulo `2^w` is left out. `w` is at most `MAX_WALK_WIDTH`, so a coefficient is a `Co`.
type Poly = BTreeMap<Vec<Var>, Co>;

/// The most monomials of one form and the most ops one walk visits.
const MAX_MONOS: usize = 1 << 12;
const MAX_STEPS: usize = 1 << 16;

/// The widest root the walk reads (the width of `Co`). `csa_merge` rewrites
/// no root with a product that is wider, on either side, so the two sides agree on which roots
/// are `macc`.
const MAX_WALK_WIDTH: u32 = 256;

/// Whether the proofs of the golden side read a root of `width` bits: the walk of a `macc` and the
/// proof of its counter tree both ask this, and `csa_merge` asks it too, so a root is rewritten
/// on both sides or on neither.
#[must_use]
pub(crate) fn walk_reads(width: u32) -> bool {
    (1..=MAX_WALK_WIDTH).contains(&width)
}
const _: () = assert!(MAX_WALK_WIDTH == Co::BITS);

fn ext_code(e: craft_word::Ext) -> u8 {
    match e {
        craft_word::Ext::None => 0,
        craft_word::Ext::Zext => 1,
        craft_word::Ext::Sext => 2,
    }
}

/// The mask of the `w` low bits.
fn mask_of(w: u32) -> Co {
    Co::low_bits(w)
}

fn add_mono(p: &mut Poly, key: Vec<Var>, c: Co, mask: Co) {
    let e = p.entry(key).or_insert(Co::ZERO);
    *e = e.wrapping_add(c) & mask;
}

/// The walk of the ops of the snapshot below one value: the sum of the value, as a polynomial
/// over the operands of the `macc` (`stop`), modulo `2^w`. The ops it expands are `inner`.
struct SnapWalk<'a> {
    word: &'a WordIr,
    w: u32,
    mask: Co,
    stop: &'a BTreeSet<u32>,
    steps: usize,
    inner: BTreeSet<OpId>,
    /// Whether the ops that the walk expands are kept in `inner` (the walk of the ops of the
    /// root; the reading of the terms keeps none).
    record: bool,
    /// The bounds of the values read with an extension (`bound`), kept for the walk.
    bounds: HashMap<(u32, u8), Bound>,
    /// The work left to the bound of the current extension, and the steps of its polynomial.
    budget: usize,
    psteps: usize,
}

/// The two ranges of an op combined by `f`, `None` when either has no bound.
fn combine(
    a: Option<(i128, i128)>,
    b: Option<(i128, i128)>,
    f: impl Fn((i128, i128), (i128, i128)) -> Option<(i128, i128)>,
) -> Option<(i128, i128)> {
    f(a?, b?)
}

/// The value of an extension of a narrower value as a polynomial, and the ops of the snapshot
/// that it reads through (expanded, or looked through).
struct ExtPoly {
    poly: Poly,
    ops: Vec<OpId>,
}

/// What the bound says of a value read with an extension: its integer range (`None`: no bound;
/// the range of its width when it is not exact), whether its integer value provably lies in the
/// range of its width (then its polynomial is the expansion of its ops), and the ops the bound
/// visited below it (the work, charged again when the entry is read from the memo).
#[derive(Clone, Copy)]
struct Bound {
    iv: Option<(i128, i128)>,
    exact: bool,
    cost: usize,
}

/// The widest narrower value that the exactness bound of the golden side reads (`i128` holds
/// `2^126`; every sum and product is checked).
const MAX_EXACT: u32 = 126;

/// The integer range of the values of width `n` read with the extension code `e` (1: zero, 2:
/// sign).
fn range_of(n: u32, e: u8) -> Option<(i128, i128)> {
    if n == 0 || n > MAX_EXACT {
        return None;
    }
    Some(if e == 2 {
        (-(1i128 << (n - 1)), (1i128 << (n - 1)) - 1)
    } else {
        (0, (1i128 << n) - 1)
    })
}

impl SnapWalk<'_> {
    /// The constant `op` of width `n` read with the extension code `e`, as an integer.
    fn const_value(&self, op: OpId, n: u32, e: u8) -> Option<i128> {
        let mut v: u128 = 0;
        for (i, x) in self.word.const_bits(op).words().iter().enumerate() {
            if i < 4 {
                v |= u128::from(*x) << (32 * i);
            } else if *x != 0 {
                return None;
            }
        }
        let v = i128::try_from(v).ok()?;
        Some(if e == 2 && n > 0 && (v >> (n - 1)) & 1 == 1 {
            v - (1i128 << n)
        } else {
            v
        })
    }

    /// The value `v` read with the extension code `e` looked through its chain of extensions:
    /// a zero extension of a narrower value read with either extension is that value read as
    /// zero extended (its top bit is 0), a sign extension read as sign extended is that value
    /// read so. Gives the value and extension at the end of the chain and the ops passed.
    fn look(&self, v: ValueId, e: u8) -> (ValueId, u8, Vec<OpId>) {
        let (mut cur, mut e, mut ops) = (v, e, Vec::new());
        loop {
            let op = self.word.value_op(cur);
            let args = self.word.op_args(op);
            let kind = self.word.op_kind(op);
            if !(matches!(kind, OpKind::Zext | OpKind::Sext) && args.len() == 1) {
                break;
            }
            let e2 = if kind == OpKind::Zext { 1 } else { 2 };
            if self.word.value_width(args[0]) >= self.word.value_width(cur) || !(e2 == 1 || e == 2)
            {
                break;
            }
            ops.push(op);
            cur = args[0];
            e = e2;
        }
        (cur, e, ops)
    }

    /// The bound of the value `v` read with the extension `e`, first: the signed interval of the
    /// integer value of its tree (leaves read with the extension, constants by value, the four
    /// corners of a product, every sum and product checked in `i128`), and whether it lies in
    /// the range of the width of `v`, so that the truncation at that width does nothing. It
    /// builds no polynomial. The entries are kept, shared values cost once in the memo and are
    /// charged each time they are read, so the budget follows the work of the cone and not the
    /// order of the calls; `Err` when the budget of the call is spent.
    fn bound(&mut self, v: ValueId, e: u8) -> Result<Bound, ()> {
        if let Some(b) = self.bounds.get(&(v.raw(), e)) {
            let b = *b;
            self.budget = self.budget.checked_sub(b.cost).ok_or(())?;
            return Ok(b);
        }
        self.budget = self.budget.checked_sub(1).ok_or(())?;
        let n = self.word.value_width(v);
        let full = range_of(n, e);
        let op = self.word.value_op(v);
        let args = self.word.op_args(op);
        let before = self.budget;
        let leaf = Bound {
            iv: full,
            exact: false,
            cost: 1,
        };
        let (iv, exact) = match self.word.op_kind(op) {
            OpKind::Const => match self.const_value(op, n, e) {
                Some(c) => (Some((c, c)), true),
                None => (full, false),
            },
            kind @ (OpKind::Zext | OpKind::Sext) if args.len() == 1 => {
                let e2 = if kind == OpKind::Zext { 1 } else { 2 };
                if self.word.value_width(args[0]) < n && (e2 == 1 || e == 2) {
                    let c = self.bound(args[0], e2)?;
                    (c.iv, c.exact)
                } else {
                    return Ok(self.keep(v, e, leaf));
                }
            }
            OpKind::Add => {
                let mut iv = Some((0i128, 0i128));
                for a in &args {
                    let c = self.bound(*a, e)?;
                    iv = combine(iv, c.iv, |(l, h), (cl, ch)| {
                        l.checked_add(cl).zip(h.checked_add(ch))
                    });
                }
                (iv, true)
            }
            OpKind::Sub if args.len() == 2 => {
                let (a, b) = (self.bound(args[0], e)?, self.bound(args[1], e)?);
                let iv = combine(a.iv, b.iv, |(l0, h0), (l1, h1)| {
                    l0.checked_sub(h1).zip(h0.checked_sub(l1))
                });
                (iv, true)
            }
            OpKind::Neg if args.len() == 1 => {
                let c = self.bound(args[0], e)?;
                let iv = c.iv.and_then(|(l, h)| h.checked_neg().zip(l.checked_neg()));
                (iv, true)
            }
            OpKind::Shl => {
                let Some(k) = self.const_amount(args.get(1)).filter(|k| *k < n) else {
                    return Ok(self.keep(v, e, leaf));
                };
                let c = self.bound(args[0], e)?;
                let f = 1i128 << k;
                let iv =
                    c.iv.and_then(|(l, h)| l.checked_mul(f).zip(h.checked_mul(f)));
                (iv, true)
            }
            OpKind::Mul if args.len() == 2 => {
                let (a, b) = (self.bound(args[0], e)?, self.bound(args[1], e)?);
                let iv = combine(a.iv, b.iv, |(l0, h0), (l1, h1)| {
                    let m = [
                        l0.checked_mul(l1)?,
                        l0.checked_mul(h1)?,
                        h0.checked_mul(l1)?,
                        h0.checked_mul(h1)?,
                    ];
                    Some((*m.iter().min()?, *m.iter().max()?))
                });
                (iv, true)
            }
            _ => return Ok(self.keep(v, e, leaf)),
        };
        let cost = 1 + before.saturating_sub(self.budget);
        let is_ext = matches!(self.word.op_kind(op), OpKind::Zext | OpKind::Sext);
        Ok(self.settle((v, e), full, (iv, exact, is_ext), cost))
    }

    /// The entry of a value from the range of its tree: an extension is the value of its
    /// operand (looked through), any other op is exact when its range lies in the range of its
    /// width, else it is one variable with the range of its width.
    fn settle(
        &mut self,
        (v, e): (ValueId, u8),
        full: Option<(i128, i128)>,
        (iv, exact, is_ext): (Option<(i128, i128)>, bool, bool),
        cost: usize,
    ) -> Bound {
        let inside = match (iv, full) {
            (Some((l, h)), Some((fl, fh))) => l >= fl && h <= fh,
            _ => false,
        };
        let b = if is_ext {
            Bound { iv, exact, cost }
        } else if inside && exact {
            Bound {
                iv,
                exact: true,
                cost,
            }
        } else {
            Bound {
                iv: full,
                exact: false,
                cost,
            }
        };
        self.keep(v, e, b)
    }

    fn keep(&mut self, v: ValueId, e: u8, b: Bound) -> Bound {
        self.bounds.insert((v.raw(), e), b);
        b
    }

    /// The polynomial of the value `v` read with `e`, when `bound` says it is exact; else one
    /// variable at the end of its chain of extensions. The ops it passes are added to `ops`.
    fn build(&mut self, v: ValueId, e: u8, ops: &mut Vec<OpId>) -> Result<Poly, String> {
        self.psteps += 1;
        if self.psteps > MAX_STEPS {
            return Err("the walk is longer than its bound".into());
        }
        let b = self.bounds.get(&(v.raw(), e)).copied();
        let (cur, e2, through) = self.look(v, e);
        ops.extend(through);
        if !b.is_some_and(|b| b.exact) {
            return Ok(Self::var(cur, e2));
        }
        if cur != v {
            return self.build(cur, e2, ops);
        }
        let (n, mask) = (self.word.value_width(v), self.mask);
        let op = self.word.value_op(v);
        let args = self.word.op_args(op);
        let mut p = Poly::new();
        match self.word.op_kind(op) {
            OpKind::Const => {
                let c = self.const_value(op, n, e).unwrap_or(0);
                p.insert(Vec::new(), Co::from_i128(c) & mask);
            }
            OpKind::Add => {
                for a in &args {
                    for (k, x) in self.build(*a, e, ops)? {
                        add_mono(&mut p, k, x, mask);
                    }
                }
            }
            OpKind::Sub => {
                p = self.build(args[0], e, ops)?;
                for (k, x) in self.build(args[1], e, ops)? {
                    add_mono(&mut p, k, x.wrapping_neg() & mask, mask);
                }
            }
            OpKind::Neg => {
                for (k, x) in self.build(args[0], e, ops)? {
                    add_mono(&mut p, k, x.wrapping_neg() & mask, mask);
                }
            }
            OpKind::Shl => {
                let k = self.const_amount(args.get(1)).unwrap_or(0);
                for (k2, x) in self.build(args[0], e, ops)? {
                    add_mono(&mut p, k2, x.wrapping_shl(k) & mask, mask);
                }
            }
            OpKind::Mul => {
                let (pa, pb) = (self.build(args[0], e, ops)?, self.build(args[1], e, ops)?);
                if pa.len().saturating_mul(pb.len()) > MAX_MONOS {
                    return Err("a product with too many monomials".into());
                }
                for (va, ca) in &pa {
                    for (vb, cb) in &pb {
                        let mut vars = va.clone();
                        vars.extend(vb.iter().copied());
                        vars.sort_unstable();
                        add_mono(&mut p, vars, ca.wrapping_mul(*cb) & mask, mask);
                    }
                }
            }
            _ => return Ok(Self::var(v, e)),
        }
        if p.len() > MAX_MONOS {
            return Err("a sum with too many monomials".into());
        }
        ops.push(op);
        Ok(p)
    }

    /// The extension `e` of the narrower value `v`, as a polynomial over the operands, modulo
    /// `2^w`. The bound comes first and builds nothing; the polynomial is built only for a
    /// value inside its bound. A spent budget (or too many monomials) gives the one variable of
    /// the value, the form of an extension that is not exact, so the walk never fails here and
    /// its cost follows the work of the cone.
    fn ext_poly(&mut self, v: ValueId, e: u8) -> ExtPoly {
        self.budget = MAX_STEPS;
        let fallback = |this: &Self| {
            let (cur, e2, ops) = this.look(v, e);
            ExtPoly {
                poly: Self::var(cur, e2),
                ops,
            }
        };
        if self.bound(v, e).is_err() {
            return fallback(self);
        }
        self.psteps = 0;
        let mut ops = Vec::new();
        match self.build(v, e, &mut ops) {
            Ok(poly) => ExtPoly { poly, ops },
            Err(_) => fallback(self),
        }
    }

    /// The amount of a `shl` whose amount operand `a` is a constant below `2^32`.
    fn const_amount(&self, a: Option<&ValueId>) -> Option<u32> {
        let amount = self.word.value_op(*a?);
        if self.word.op_kind(amount) != OpKind::Const {
            return None;
        }
        match self.word.const_bits(amount).words() {
            [] => Some(0),
            [x, rest @ ..] if rest.iter().all(|r| *r == 0) => Some(*x),
            _ => None,
        }
    }

    fn var(v: ValueId, e: u8) -> Poly {
        let mut p = Poly::new();
        p.insert(vec![(v.raw(), e)], Co::ONE);
        p
    }

    /// The value is read as an operand of the `macc` when it is one and `top` is not set (the
    /// root's own op is expanded).
    fn poly(&mut self, v: ValueId, top: bool) -> Result<Poly, String> {
        self.steps += 1;
        if self.steps > MAX_STEPS {
            return Err("the walk is longer than its bound".into());
        }
        if !top && self.stop.contains(&v.raw()) {
            return Ok(Self::var(v, 0));
        }
        let op = self.word.value_op(v);
        let args = self.word.op_args(op);
        let (w, mask) = (self.w, self.mask);
        let out = match self.word.op_kind(op) {
            OpKind::Add => {
                let mut p = Poly::new();
                for a in args {
                    for (k, c) in self.poly(a, false)? {
                        add_mono(&mut p, k, c, mask);
                    }
                }
                p
            }
            OpKind::Sub if args.len() == 2 => {
                let mut p = self.poly(args[0], false)?;
                for (k, c) in self.poly(args[1], false)? {
                    add_mono(&mut p, k, c.wrapping_neg() & mask, mask);
                }
                p
            }
            OpKind::Neg if args.len() == 1 => self
                .poly(args[0], false)?
                .into_iter()
                .map(|(k, c)| (k, c.wrapping_neg() & mask))
                .collect(),
            OpKind::Shl => {
                let amount = self
                    .word
                    .value_op(*args.get(1).ok_or("a shl without an amount")?);
                if self.word.op_kind(amount) != OpKind::Const {
                    return Err("a shift by a value that is no constant".into());
                }
                let bits = self.word.const_bits(amount);
                let k = match bits.words() {
                    [] => 0,
                    [x, rest @ ..] if rest.iter().all(|r| *r == 0) => *x,
                    _ => u32::MAX,
                };
                let mut p = Poly::new();
                if k < w {
                    for (vars, c) in self.poly(args[0], false)? {
                        add_mono(&mut p, vars, c.wrapping_shl(k) & mask, mask);
                    }
                }
                p
            }
            kind @ (OpKind::Zext | OpKind::Sext) if args.len() == 1 => {
                if self.word.value_width(args[0]) >= w {
                    return Err("an extension that is no extension".into());
                }
                let e = if kind == OpKind::Zext { 1 } else { 2 };
                let x = self.ext_poly(args[0], e);
                if self.record {
                    self.inner.extend(x.ops.iter().copied());
                }
                x.poly
            }
            OpKind::Mul if args.len() == 2 => {
                let (pa, pb) = (self.poly(args[0], false)?, self.poly(args[1], false)?);
                if pa.len().saturating_mul(pb.len()) > MAX_MONOS {
                    return Err("a product with too many monomials".into());
                }
                let mut p = Poly::new();
                for (va, ca) in &pa {
                    for (vb, cb) in &pb {
                        let mut vars = va.clone();
                        vars.extend(vb.iter().copied());
                        vars.sort_unstable();
                        add_mono(&mut p, vars, ca.wrapping_mul(*cb) & mask, mask);
                    }
                }
                p
            }
            // Not an op the pass reads: a variable that the `macc` must name itself.
            _ => return Ok(Self::var(v, 0)),
        };
        if self.record {
            self.inner.insert(op);
        }
        if out.len() > MAX_MONOS {
            return Err("a sum with too many monomials".into());
        }
        Ok(out)
    }
}

/// The polynomial of the terms of a `macc`, exact modulo `2^w`. The operands of a term with an
/// extension are read from the snapshot with `walk`, so an extension of a narrower value that
/// is exact is its expansion, as in the walk of the ops: the two sides have one form.
fn terms_poly(
    walk: &mut SnapWalk<'_>,
    merged: &WordIr,
    op: OpId,
    (w, mask): (u32, Co),
) -> Result<Poly, String> {
    let mut p = Poly::new();
    for t in merged.macc_terms_checked(op)? {
        if t.shift >= w {
            continue;
        }
        let c: Co = if t.sub { Co::MAX } else { Co::ONE };
        let coef = c.wrapping_shl(t.shift) & mask;
        if t.ext == craft_word::Ext::None {
            let mut vars = vec![(t.a.raw(), 0)];
            if let Some(b) = t.b {
                vars.push((b.raw(), 0));
            }
            vars.sort_unstable();
            add_mono(&mut p, vars, coef, mask);
            continue;
        }
        let e = ext_code(t.ext);
        let pa = walk.ext_poly(t.a, e).poly;
        let q = match t.b {
            None => pa,
            Some(b) => {
                let pb = walk.ext_poly(b, e).poly;
                if pa.len().saturating_mul(pb.len()) > MAX_MONOS {
                    return Err("a product with too many monomials".into());
                }
                let mut q = Poly::new();
                for (va, ca) in &pa {
                    for (vb, cb) in &pb {
                        let mut vars = va.clone();
                        vars.extend(vb.iter().copied());
                        vars.sort_unstable();
                        add_mono(&mut q, vars, ca.wrapping_mul(*cb) & mask, mask);
                    }
                }
                q
            }
        };
        for (vars, x) in q {
            add_mono(&mut p, vars, x.wrapping_mul(coef) & mask, mask);
        }
    }
    Ok(p)
}

/// The proof of one root: the ops of the snapshot that the walk reached.
fn prove_root(snapshot: &WordIr, merged: &WordIr, root: OpId) -> Result<BTreeSet<OpId>, String> {
    if merged.op_kind(root) != OpKind::Macc {
        return Err("the root is no macc".into());
    }
    if !matches!(
        snapshot.op_kind(root),
        OpKind::Add | OpKind::Sub | OpKind::Neg
    ) {
        return Err(format!("the root was a {:?}", snapshot.op_kind(root)));
    }
    let res = ValueId::new(merged.op_results(root).start);
    let w = merged.value_width(res);
    if !walk_reads(w) {
        return Err(format!("the width {w} is not in 1 to {MAX_WALK_WIDTH}"));
    }
    let mask = mask_of(w);
    let stop: BTreeSet<u32> = merged
        .macc_terms_checked(root)?
        .iter()
        .filter(|t| t.ext == craft_word::Ext::None)
        .flat_map(|t| std::iter::once(t.a.raw()).chain(t.b.map(ValueId::raw)))
        .collect();
    let mut walk = SnapWalk {
        word: snapshot,
        w,
        mask,
        stop: &stop,
        steps: 0,
        inner: BTreeSet::new(),
        record: true,
        bounds: HashMap::new(),
        budget: 0,
        psteps: 0,
    };
    let mut want = walk.poly(res, true)?;
    let mut reader = SnapWalk {
        word: snapshot,
        w,
        mask,
        stop: &stop,
        steps: 0,
        inner: BTreeSet::new(),
        record: false,
        bounds: HashMap::new(),
        budget: 0,
        psteps: 0,
    };
    let mut have = terms_poly(&mut reader, merged, root, (w, mask))?;
    want.retain(|_, c| *c != Co::ZERO);
    have.retain(|_, c| *c != Co::ZERO);
    if want != have {
        return Err("the sum of the ops is not the sum of the terms".into());
    }
    Ok(walk.inner)
}

/// The proofs of the roots `csa_merge` rewrote.
#[derive(Debug, Default)]
pub struct MaccProofs {
    /// The roots proved by the walk.
    pub walked: u64,
    /// The roots not proved, with the reason, in root order.
    pub unproved: Vec<(OpId, String)>,
    /// The ops of the snapshot that the walks of the proved roots reached: the ops a root may
    /// have killed.
    pub reached: BTreeSet<OpId>,
}

/// Proves each root (a `macc` of `merged`) equal to the ops of `snapshot` it replaced, in
/// parallel, in root order. It never refutes: a root it cannot prove (a width above 128 bits
/// included) is returned in `unproved`. Memory: one polynomial of at most `MAX_MONOS`
/// monomials for each thread.
#[must_use]
pub fn prove_macc(snapshot: &WordIr, merged: &WordIr, roots: &[OpId]) -> MaccProofs {
    let verdicts = craft_kernel::map_range(roots.len(), |i| prove_root(snapshot, merged, roots[i]));
    let mut out = MaccProofs::default();
    for (root, v) in roots.iter().zip(verdicts) {
        match v {
            Ok(inner) => {
                out.walked += 1;
                out.reached.extend(inner);
            }
            Err(why) => out.unproved.push((*root, why)),
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::{lit_of, walk_reads};
    use craft_bit::BitIr;
    use craft_sat::Circuit;
    use std::collections::{HashMap, HashSet};

    /// The literal of `l` and the leaf `a` of a one-input module `m`, with `a` free.
    fn built(
        build: impl FnOnce(&mut BitIr, craft_bit::BModuleId, craft_bit::Lit) -> craft_bit::Lit,
    ) -> (Circuit, craft_sat::Lit, craft_sat::Lit) {
        let mut bit = BitIr::new();
        let m = bit.add_module("m");
        let a = bit.add_input(m, "a", 0).unwrap();
        let l = build(&mut bit, m, a);
        let free: HashSet<u32> = [a.node().raw()].into();
        let mut c = Circuit::new(craft_sat::BatSolver::new());
        let mut map = HashMap::new();
        let r = lit_of(&bit, &mut c, &mut map, &free, l).unwrap();
        let leaf = map[&a.node().raw()];
        (c, r, leaf)
    }

    /// Whether the circuit allows all of `assume` at once.
    fn possible(c: &mut Circuit, assume: &[craft_sat::Lit]) -> bool {
        use craft_sat::{Budget, SatResult, SatSolver};
        match c
            .solver_mut()
            .solve(assume, Budget::UNLIMITED, &craft_kernel::Job::default())
            .unwrap()
        {
            SatResult::Sat(_) => true,
            SatResult::Unsat(_) => false,
            SatResult::Exhausted => panic!("exhausted"),
        }
    }

    /// An `and` with a constant 1 input is the other input and an `xor` of equal inputs is 0
    /// (folds of the circuit builder, on the cones that the proof of a counter tree reads).
    #[test]
    fn the_folds_of_the_builder_give_the_function_of_the_cone() {
        let (mut c, r, a) = built(|bit, m, a| bit.and(m, a, craft_bit::Lit::TRUE, None).unwrap());
        assert!(!possible(&mut c, &[r, !a]), "a & 1 is 1 only when a is");
        assert!(!possible(&mut c, &[!r, a]), "a & 1 is 0 only when a is");
        let (mut c, r, _) = built(|bit, m, a| bit.xor(m, a, a, None).unwrap());
        assert!(!possible(&mut c, &[r]), "a ^ a is 0");
    }

    /// A cone that reads itself ends with an error and no panic or endless walk.
    #[test]
    fn a_cyclic_cone_is_reported_as_a_loop() {
        let mut bit = BitIr::new();
        let m = bit.add_module("m");
        let a = bit.add_input(m, "a", 0).unwrap();
        let g = bit.and(m, a, a.not(), None).unwrap();
        let h = bit.and(m, g, a, None).unwrap();
        bit.set_fanin(g.node(), 1, h).unwrap();
        let free: HashSet<u32> = [a.node().raw()].into();
        let mut c = Circuit::new(craft_sat::BatSolver::new());
        let r = lit_of(&bit, &mut c, &mut HashMap::new(), &free, h);
        assert_eq!(r, Err("the sum reaches a loop".to_string()));
    }

    #[test]
    fn the_walk_reads_a_root_of_1_to_256_bits() {
        assert!(walk_reads(1) && walk_reads(256));
        assert!(!walk_reads(0) && !walk_reads(257));
    }
}
