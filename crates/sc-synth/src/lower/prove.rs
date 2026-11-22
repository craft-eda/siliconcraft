//! The proof of a counter tree of the golden side of `synth.check`.
//!
//! The golden side of the check lowers a sum of plain addends as one counter tree and one final
//! adder, the shape the netlist has (`Trees::All`). So that a fault of the tree lowering is not
//! shared by both sides unseen, each tree is proved, when the golden side is made, equal to the
//! Word IR sum it replaces. The method is the one of the algebraic checkers for adder circuits
//! (Ritirc, Biere and Kauers, FMCAD 2017; Kaufmann, Biere and Kauers, FMCAD 2019), cut down to
//! what a counter tree needs:
//!
//! 1. The spec: an independent walk of the Word ops of the tree (`add`, `sub`, `neg`, `shl` by a
//!    constant, `zext`, `sext`), which gives the sum as a linear form over the bits of the
//!    operands, modulo `2^w`. It uses neither `Lowerer::collect` nor the record of the tree.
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
//! has it). A tree wider than 127 bits (the coefficients are `u128`) is never planned as a tree
//! when the proof is asked for. A tree whose proof does not finish within its conflict budget, or
//! whose shape the proof does not read, is unproved and its root is lowered as chained adders. No
//! polynomial crate is needed: the form is a `BTreeMap` from nodes to coefficients.
//!
//! A difference is reported only when it is confirmed on the Bit IR: a model of the final-adder
//! SAT call is replayed on the circuit, and a linear-form mismatch must show on a concrete
//! assignment of the sources of the operands. An unconfirmed refutation is unproved.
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

use sc_api::diag::Diagnostic;
use sc_bit::{BitIr, Lit, NodeKind};
use sc_kernel::Job;
use sc_sat::{BatSolver, Budget, SatResult, SatSolver};
use sc_word::{OpId, OpKind, ValueId, WordIr};

use super::mul::Matrix;
use super::{Lowerer, R};
use crate::codes::{SYN0131, SYN0132, SYN0133};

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
    pub fn from_knobs(sat: &sc_sat::SatKnobs, check: &sc_check::CheckKnobs) -> TreeProof {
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
            &sc_sat::SatKnobs::default(),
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
}

/// The verdict on one tree.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Verdict {
    /// The tree is the sum of its Word IR ops.
    Proved,
    /// The tree is out of scope (it has a product): neither proved nor refuted, and the lowering
    /// of its root does not change.
    OutOfScope(String),
    /// The proof did not finish or does not apply (budget, a shape it does not read, a
    /// difference that no assignment confirms); the root is lowered as chained adders.
    Unproved(String),
    /// The tree differs from the sum of its Word IR ops, shown by a concrete assignment or by a
    /// replayed model.
    Refuted(String),
}

impl Verdict {
    /// The reason of a verdict that is not a proof.
    #[must_use]
    pub fn reason(&self) -> &str {
        match self {
            Verdict::Proved => "",
            Verdict::OutOfScope(m) | Verdict::Unproved(m) | Verdict::Refuted(m) => m,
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

    /// Sums `mat` as [`Lowerer::sum_matrix`] does, for a tree the log of which is wanted.
    pub(crate) fn sum_logged(
        &mut self,
        m: sc_bit::BModuleId,
        mat: Matrix,
        dp: Option<sc_core::id::DpRegionId>,
    ) -> R<(Vec<Lit>, Option<Logged>)> {
        self.begin_cells();
        let sum = self.sum_matrix(m, mat, dp);
        let (cells, rows) = self.end_cells();
        Ok((sum?, rows.map(|r| (cells, r))))
    }
}

// ---- the spec --------------------------------------------------------------------------------

/// A linear form over nodes and a constant, modulo `2^w` (`w <= 127`).
#[derive(Debug)]
struct Form {
    mask: u128,
    k: u128,
    c: BTreeMap<u32, u128>,
}

impl Form {
    fn new(w: usize) -> Form {
        Form {
            mask: (1u128 << w) - 1,
            k: 0,
            c: BTreeMap::new(),
        }
    }

    /// Adds `coef` times the value of the literal `l`.
    fn add_lit(&mut self, l: Lit, coef: u128) {
        let coef = coef & self.mask;
        let n = l.node().raw();
        if n == 0 {
            if l == Lit::TRUE {
                self.k = self.k.wrapping_add(coef) & self.mask;
            }
            return;
        }
        let e = self.c.entry(n).or_insert(0);
        if l.is_compl() {
            self.k = self.k.wrapping_add(coef) & self.mask;
            *e = e.wrapping_sub(coef) & self.mask;
        } else {
            *e = e.wrapping_add(coef) & self.mask;
        }
    }

    fn clean(&mut self) {
        self.c.retain(|_, v| *v != 0);
    }

    /// Removes the node of `l` and returns the coefficient of the value of `l`.
    fn take_lit(&mut self, l: Lit) -> u128 {
        let n = l.node().raw();
        if n == 0 {
            return 0;
        }
        let c = self.c.remove(&n).unwrap_or(0);
        if l.is_compl() {
            self.k = self.k.wrapping_add(c) & self.mask;
            c.wrapping_neg() & self.mask
        } else {
            c
        }
    }
}

/// The shift of a `shl` whose amount is a constant (`u32::MAX` for a huge one).
fn const_shift(word: &WordIr, op: OpId) -> Option<u32> {
    let args = word.op_args(op);
    let amount = word.value_op(*args.get(1)?);
    if word.op_kind(amount) != OpKind::Const {
        return None;
    }
    let bits = word.const_bits(amount);
    Some(match bits.words() {
        [] => 0,
        [x, rest @ ..] if rest.iter().all(|r| *r == 0) => *x,
        _ => u32::MAX,
    })
}

/// The independent walk of the Word ops of a tree: adds `scale` times the value `v` to `out`.
fn walk(word: &WordIr, t: &TreeLog, v: ValueId, scale: u128, out: &mut Form) -> Result<(), String> {
    let w = t.width;
    let scale = scale & out.mask;
    if word.value_width(v) as usize == w
        && let Some(lits) = t.leaves.get(&v)
    {
        for (i, l) in lits.iter().enumerate() {
            out.add_lit(*l, scale << i);
        }
        return Ok(());
    }
    let op = word.value_op(v);
    let args = word.op_args(op);
    match word.op_kind(op) {
        OpKind::Add => {
            for a in args {
                walk(word, t, a, scale, out)?;
            }
        }
        OpKind::Sub if args.len() == 2 => {
            walk(word, t, args[0], scale, out)?;
            walk(word, t, args[1], scale.wrapping_neg(), out)?;
        }
        OpKind::Neg if args.len() == 1 => walk(word, t, args[0], scale.wrapping_neg(), out)?,
        OpKind::Shl => match const_shift(word, op) {
            Some(k) if (k as usize) < w => walk(word, t, args[0], scale << k, out)?,
            Some(_) => {}
            None => return Err("a shift by a value that is no constant".into()),
        },
        k @ (OpKind::Zext | OpKind::Sext) if args.len() == 1 => {
            let x = args[0];
            let n = word.value_width(x) as usize;
            let lits = t
                .leaves
                .get(&x)
                .ok_or_else(|| "an extension of a value that is no operand".to_string())?;
            if n >= w || lits.len() != n {
                return Err("the width of an extension".into());
            }
            for (i, l) in lits.iter().enumerate() {
                let c = if k == OpKind::Sext && i + 1 == n {
                    scale.wrapping_neg() << i
                } else {
                    scale << i
                };
                out.add_lit(*l, c);
            }
        }
        k => return Err(format!("the op {k:?} in a tree of plain addends")),
    }
    Ok(())
}

/// The spec of the root: its own op is walked, not taken as an operand.
fn spec_of(word: &WordIr, t: &TreeLog) -> Result<Form, String> {
    let mut out = Form::new(t.width);
    let root = ValueId::new(word.op_results(t.root).start);
    let op = word.value_op(root);
    let args = word.op_args(op);
    match word.op_kind(op) {
        OpKind::Add => args
            .iter()
            .try_for_each(|a| walk(word, t, *a, 1, &mut out))?,
        OpKind::Sub if args.len() == 2 => {
            walk(word, t, args[0], 1, &mut out)?;
            walk(word, t, args[1], u128::MAX, &mut out)?;
        }
        OpKind::Neg if args.len() == 1 => walk(word, t, args[0], u128::MAX, &mut out)?,
        k => return Err(format!("the root op {k:?}")),
    }
    out.clean();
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

/// Why a cell is not as logged.
enum Cell {
    /// A row of the truth table differs.
    Differs(String),
    /// The cone of an output reaches a node outside the inputs: the log does not describe the
    /// cell, which is no difference.
    Leaves,
}

/// The table of a cell: `sum + 2 carry == a + b + c` for every value of the distinct nodes of
/// its inputs (at most 3, so at most 8 rows).
fn check_cell(bit: &BitIr, c: &CellLog) -> Result<(), Cell> {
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
            return Err(Cell::Leaves);
        };
        if usize::from(s) + 2 * usize::from(cy) != usize::from(a) + usize::from(b) + usize::from(cc)
        {
            return Err(Cell::Differs(format!("row {m} of the truth table differs")));
        }
    }
    Ok(())
}

/// The non-gate nodes (sources) that the cones of `lits` reach.
fn sources_of(bit: &BitIr, lits: impl Iterator<Item = Lit>) -> Vec<u32> {
    let mut seen: HashSet<u32> = HashSet::new();
    let mut stack: Vec<u32> = lits.map(|l| l.node().raw()).collect();
    let mut out = Vec::new();
    while let Some(n) = stack.pop() {
        if n == 0 || !seen.insert(n) {
            continue;
        }
        match bit.node_kind(sc_bit::NodeId::new(n)) {
            NodeKind::And | NodeKind::Xor => {
                let [x, y] = bit.fanins(sc_bit::NodeId::new(n));
                stack.push(x.node().raw());
                stack.push(y.node().raw());
            }
            _ => out.push(n),
        }
    }
    out.sort_unstable();
    out
}

/// Whether a concrete assignment of the sources of the operands shows that the sum of the Bit
/// IR is not the spec. The assignments are all 0, all 1, and each source alone at 1 or alone at 0:
/// a linear form that is not zero modulo `2^w` is not zero at all 0 (its constant) or at one
/// source alone, so a mismatch of the forms is found whenever the operands are free. The sum
/// and the operands are evaluated on the Bit IR itself, the cones down to the sources.
fn confirm_tree(bit: &BitIr, t: &TreeLog, spec: &Form) -> bool {
    let sources = sources_of(bit, t.leaves.values().flatten().copied());
    let mask = spec.mask;
    let patterns = 2 + 2 * sources.len();
    for k in 0..patterns {
        let env: HashMap<u32, bool> = sources
            .iter()
            .enumerate()
            .map(|(i, n)| {
                let v = match k {
                    0 => false,
                    1 => true,
                    _ if k < 2 + sources.len() => k - 2 == i,
                    _ => k - 2 - sources.len() != i,
                };
                (*n, v)
            })
            .collect();
        let mut memo = HashMap::new();
        let mut want = spec.k;
        let mut ok = true;
        for (n, coef) in &spec.c {
            match eval(bit, Lit::from_raw(n << 1), &env, &mut memo) {
                Some(true) => want = want.wrapping_add(*coef) & mask,
                Some(false) => {}
                None => ok = false,
            }
        }
        let mut got = 0u128;
        for (i, l) in t.sum.iter().enumerate() {
            match eval(bit, *l, &env, &mut memo) {
                Some(true) => got |= 1u128 << i,
                Some(false) => {}
                None => ok = false,
            }
        }
        if ok && (want ^ got) & mask != 0 {
            return true;
        }
    }
    false
}

// ---- the rewrite -----------------------------------------------------------------------------

/// The sum of the two rows, rewritten backwards through the cells to the operand bits.
fn rewrite(t: &TreeLog) -> Form {
    let mut p = Form::new(t.width);
    for i in 0..t.width {
        p.add_lit(t.a[i], 1u128 << i);
        p.add_lit(t.b[i], 1u128 << i);
    }
    for c in t.cells.iter().rev() {
        let sconst = c.sum.node().raw() == 0;
        let cconst = c.carry.node().raw() == 0;
        if !sconst {
            // sum = a + b + c - 2 carry.
            let k = p.take_lit(c.sum);
            p.add_lit(c.a, k);
            p.add_lit(c.b, k);
            p.add_lit(c.c, k);
            p.add_lit(c.carry, k.wrapping_neg().wrapping_mul(2));
        } else if !cconst {
            // 2 carry = a + b + c - sum, with the sum a constant: an even coefficient is needed.
            let k = p.take_lit(c.carry);
            if k & 1 == 1 {
                p.add_lit(c.carry, k);
                continue;
            }
            let h = k >> 1;
            p.add_lit(c.a, h);
            p.add_lit(c.b, h);
            p.add_lit(c.c, h);
            if c.sum == Lit::TRUE {
                p.k = p.k.wrapping_sub(h) & p.mask;
            }
        }
    }
    p.clean();
    p
}

// ---- the final adder -------------------------------------------------------------------------

/// The literal of `l` in the solver, with the clauses of its cone; the nodes of `free` are
/// variables.
fn lit_of(
    bit: &BitIr,
    s: &mut BatSolver,
    var: &mut HashMap<u32, sc_sat::Var>,
    free: &HashSet<u32>,
    l: Lit,
) -> Result<sc_sat::Lit, String> {
    let n = l.node();
    let v = if let Some(v) = var.get(&n.raw()) {
        *v
    } else {
        let v = s.new_var();
        var.insert(n.raw(), v);
        if n.raw() == 0 {
            s.add_clause(&[sc_sat::Lit::neg(v)]);
        } else if !free.contains(&n.raw()) {
            match bit.node_kind(n) {
                kind @ (NodeKind::And | NodeKind::Xor) => {
                    let [x, y] = bit.fanins(n);
                    let x = lit_of(bit, s, var, free, x)?;
                    let y = lit_of(bit, s, var, free, y)?;
                    let z = sc_sat::Lit::pos(v);
                    let nz = sc_sat::Lit::neg(v);
                    if kind == NodeKind::And {
                        s.add_clause(&[nz, x]);
                        s.add_clause(&[nz, y]);
                        s.add_clause(&[z, !x, !y]);
                    } else {
                        s.add_clause(&[nz, x, y]);
                        s.add_clause(&[nz, !x, !y]);
                        s.add_clause(&[z, !x, y]);
                        s.add_clause(&[z, x, !y]);
                    }
                }
                k => return Err(format!("the sum reaches a {k:?} outside the two rows")),
            }
        }
        v
    };
    Ok(if l.is_compl() {
        sc_sat::Lit::neg(v)
    } else {
        sc_sat::Lit::pos(v)
    })
}

fn xor_gate(s: &mut BatSolver, x: sc_sat::Lit, y: sc_sat::Lit) -> sc_sat::Lit {
    let z = sc_sat::Lit::pos(s.new_var());
    s.add_clause(&[!z, x, y]);
    s.add_clause(&[!z, !x, !y]);
    s.add_clause(&[z, !x, y]);
    s.add_clause(&[z, x, !y]);
    z
}

/// The model of the solver for the final adder, replayed on the Bit IR: the rows take the values
/// of the model, and the sum bits and the row bits are evaluated on the circuit. The adder is a
/// difference only when `sum != a + b` there; a model that does not replay is the solver's or the
/// encoding's fault and leaves the tree unproved.
fn replay_model(
    bit: &BitIr,
    t: &TreeLog,
    free: &HashSet<u32>,
    var: &HashMap<u32, sc_sat::Var>,
    model: &sc_sat::Model,
) -> Verdict {
    let env: HashMap<u32, bool> = free
        .iter()
        .map(|n| (*n, var.get(n).is_some_and(|v| model.value(*v))))
        .collect();
    let mut memo = HashMap::new();
    let mut word = |lits: &[Lit]| -> Option<u128> {
        let mut x = 0u128;
        for (i, l) in lits.iter().enumerate() {
            x |= u128::from(eval(bit, *l, &env, &mut memo)?) << i;
        }
        Some(x)
    };
    let mask = (1u128 << t.width) - 1;
    match (word(&t.a), word(&t.b), word(&t.sum)) {
        (Some(a), Some(b), Some(s)) if a.wrapping_add(b) & mask != s => Verdict::Refuted(format!(
            "the final adder gives {s:#x} for the rows {a:#x} and {b:#x}"
        )),
        _ => Verdict::Unproved("the model of the solver does not replay on the circuit".into()),
    }
}

/// `sum == a + b` modulo `2^w`, by SAT against a ripple adder. The cone of `sum` stops at the
/// nodes of `a` and `b`, which are free variables.
fn check_adder(bit: &BitIr, t: &TreeLog, budget: TreeProof, job: &Job) -> Verdict {
    let mut s = BatSolver::new();
    let mut var: HashMap<u32, sc_sat::Var> = HashMap::new();
    let free: HashSet<u32> = t.a.iter().chain(&t.b).map(|l| l.node().raw()).collect();
    let mut diffs = Vec::new();
    let mut carry: Option<sc_sat::Lit> = None;
    for i in 0..t.width {
        let mut get = |l: Lit| lit_of(bit, &mut s, &mut var, &free, l);
        let (a, b, su) = match (get(t.a[i]), get(t.b[i]), get(t.sum[i])) {
            (Ok(a), Ok(b), Ok(su)) => (a, b, su),
            (Err(m), _, _) | (_, Err(m), _) | (_, _, Err(m)) => return Verdict::Unproved(m),
        };
        let p = xor_gate(&mut s, a, b);
        let r = match carry {
            Some(c) => xor_gate(&mut s, p, c),
            None => p,
        };
        if i + 1 < t.width {
            let n = sc_sat::Lit::pos(s.new_var());
            if let Some(c) = carry {
                s.add_clause(&[!a, !b, n]);
                s.add_clause(&[!a, !c, n]);
                s.add_clause(&[!b, !c, n]);
                s.add_clause(&[a, b, !n]);
                s.add_clause(&[a, c, !n]);
                s.add_clause(&[b, c, !n]);
            } else {
                s.add_clause(&[!n, a]);
                s.add_clause(&[!n, b]);
                s.add_clause(&[n, !a, !b]);
            }
            carry = Some(n);
        }
        diffs.push(xor_gate(&mut s, su, r));
    }
    s.add_clause(&diffs);
    let mut call = budget.conflicts;
    loop {
        match s.solve(&[], Budget::conflicts(call), job) {
            Ok(SatResult::Unsat(_)) => return Verdict::Proved,
            Ok(SatResult::Sat(model)) => return replay_model(bit, t, &free, &var, &model),
            Ok(SatResult::Exhausted) => {
                // The escalation of the check: the budget of a call doubles while the call fits
                // in the conflicts left.
                let left = budget.escalation.saturating_sub(s.stats().conflicts);
                call = call.saturating_mul(2);
                if call == 0 || call > left {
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
    if t.product {
        return Verdict::OutOfScope("the tree has a product".into());
    }
    if t.width == 0 || t.width > 127 {
        return Verdict::Unproved(format!("the width {} is not in 1 to 127", t.width));
    }
    if t.a.len() != t.width || t.b.len() != t.width || t.sum.len() != t.width {
        return Verdict::Unproved("the rows and the sum are not as wide as the root".into());
    }
    let spec = match spec_of(word, t) {
        Ok(s) => s,
        Err(e) => return Verdict::Unproved(format!("the spec cannot be read: {e}")),
    };
    for c in &t.cells {
        match check_cell(bit, c) {
            Ok(()) => {}
            Err(Cell::Leaves) => {
                return Verdict::Unproved("the cone of an adder leaves its inputs".into());
            }
            Err(Cell::Differs(e)) => {
                return Verdict::Refuted(format!("an adder of the counter tree: {e}"));
            }
        }
    }
    let p = rewrite(t);
    if p.k != spec.k || p.c != spec.c {
        let operands: HashSet<u32> = spec.c.keys().copied().collect();
        return if p.c.keys().any(|n| !operands.contains(n)) {
            Verdict::Unproved("the rewrite leaves a node of the counter tree".into())
        } else if confirm_tree(bit, t, &spec) {
            Verdict::Refuted("the counter tree differs from the sum over the operand bits".into())
        } else {
            Verdict::Unproved(
                "the counter tree differs from the sum as a linear form but no assignment of the operand sources shows it on the circuit".into(),
            )
        };
    }
    check_adder(bit, t, budget, job)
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
}

/// Proves every tree of `lowered` (`Lowered::tree_log`) in parallel, in tree order, so the
/// verdicts and the diagnostics are the same at any thread count. Each tree has a child of `job`
/// (the cancel flag is shared). Memory: the logs of the lowering and, per thread, one solver over
/// the final adder of one tree.
///
/// # Errors
/// `SYN0131` for each refuted tree, in lowering order.
pub fn prove_lowered(
    word: &WordIr,
    lowered: &super::Lowered,
    budget: TreeProof,
    job: &Job,
) -> Result<Proofs, Vec<Diagnostic>> {
    let logs = &lowered.tree_log;
    let verdicts = sc_kernel::map_range(logs.len(), |i| {
        prove_tree(word, &lowered.bit, &logs[i], budget, &job.child(None))
    });
    let named = |t: &TreeLog, v: &Verdict| {
        format!(
            "the sum {} of width {} in module {}: {}",
            t.root,
            t.width,
            word.module_name(word.op_module(t.root)),
            v.reason()
        )
    };
    let refuted: Vec<Diagnostic> = logs
        .iter()
        .zip(&verdicts)
        .filter(|(_, v)| matches!(v, Verdict::Refuted(_)))
        .map(|(t, v)| Diagnostic::new(SYN0131, named(t, v)))
        .collect();
    if !refuted.is_empty() {
        return Err(refuted);
    }
    let mut out = Proofs::default();
    for (t, v) in logs.iter().zip(&verdicts) {
        match v {
            Verdict::Proved => out.proved += 1,
            Verdict::OutOfScope(_) => out.out_of_scope += 1,
            Verdict::Unproved(_) => out
                .unproved
                .push((t.root, Diagnostic::new(SYN0132, named(t, v)))),
            Verdict::Refuted(_) => {}
        }
    }
    Ok(out)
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
