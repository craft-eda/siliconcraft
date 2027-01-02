//! The proof that two activation conditions never hold together.
//!
//! The atoms of a condition are values of the module. The prover encodes the cone of each atom
//! to CNF with the Word semantics of `and`, `or`, `xor`, `not`, `extract`, `concat`, extensions,
//! `replicate`, `mux`, the reductions, `icmp`, `add`, `sub` and `neg`. Every other value (an
//! input, a register, an instance output, an `undef`, a division, a shifter, a product, a
//! `onehot_mux`) is a fresh vector of variables, which allows every behaviour that it can have,
//! free values included, so a proof of exclusion over it holds for every choice. Past the budget
//! of variables a value is fresh too. The same value always has the same literals.

use std::collections::BTreeMap;

use craft_api::diag::Diagnostic;
use craft_kernel::Job;
use craft_sat::{BatSolver, Budget, Circuit, Lit, SatResult, SatSolver};
use craft_word::{OpKind, Pred, ValueId, WordIr};

use super::cond::{Arena, Cond, CondId};
use super::graph::ModGraph;

/// The answer of [`Prover::exclusive`].
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Excl {
    /// The two conditions are never true together.
    Yes,
    /// There is an input that makes both true.
    No,
    /// The solver stopped at its conflict budget.
    Open,
}

pub(super) struct Prover<'a> {
    ir: &'a WordIr,
    g: &'a ModGraph,
    c: Circuit,
    memo: BTreeMap<ValueId, Vec<Lit>>,
    conds: BTreeMap<CondId, Lit>,
    var_cap: u32,
    conflicts: u64,
    job: Job,
    /// Solver calls made.
    pub(super) calls: u32,
}

impl<'a> Prover<'a> {
    pub(super) fn new(
        ir: &'a WordIr,
        g: &'a ModGraph,
        var_cap: u32,
        conflicts: u64,
        job: Job,
    ) -> Prover<'a> {
        Prover {
            ir,
            g,
            c: Circuit::new(BatSolver::new()),
            memo: BTreeMap::new(),
            conds: BTreeMap::new(),
            var_cap,
            conflicts,
            job,
            calls: 0,
        }
    }

    /// Whether `a` and `b` can both be true.
    pub(super) fn exclusive(
        &mut self,
        arena: &Arena,
        a: CondId,
        b: CondId,
    ) -> Result<Excl, Diagnostic> {
        let la = self.cond(arena, a);
        let lb = self.cond(arena, b);
        self.calls += 1;
        let r =
            self.c
                .solver_mut()
                .solve(&[la, lb], Budget::conflicts(self.conflicts), &self.job)?;
        Ok(match r {
            SatResult::Unsat(_) => Excl::Yes,
            SatResult::Sat(_) => Excl::No,
            SatResult::Exhausted => Excl::Open,
        })
    }

    /// The literal of a condition, found without recursion: the arena makes a node after its
    /// operands, so a stack of ids is enough.
    fn cond(&mut self, arena: &Arena, c: CondId) -> Lit {
        let mut stack = vec![c];
        while let Some(x) = stack.last().copied() {
            if self.conds.contains_key(&x) {
                stack.pop();
                continue;
            }
            let kids: Vec<CondId> = match arena.get(x) {
                Cond::Not(y) => vec![y],
                Cond::And(y, z) | Cond::Or(y, z) => vec![y, z],
                _ => Vec::new(),
            };
            let todo: Vec<CondId> = kids
                .iter()
                .copied()
                .filter(|k| !self.conds.contains_key(k))
                .collect();
            if !todo.is_empty() {
                stack.extend(todo);
                continue;
            }
            let l = match arena.get(x) {
                Cond::True => self.c.tru(),
                Cond::False => self.c.fals(),
                Cond::Atom(v, bit) => {
                    let lits = self.value(v);
                    // The verifier gives a one-hot select as many bits as it has arms
                    // (`WRD0101`), and the other selects are one bit.
                    lits.get(bit as usize).copied().unwrap_or_else(|| {
                        debug_assert!(false, "an atom bit past the width of its value");
                        self.c.fals()
                    })
                }
                Cond::Not(y) => !self.conds[&y],
                Cond::And(y, z) => {
                    let (a, b) = (self.conds[&y], self.conds[&z]);
                    self.c.and(a, b)
                }
                Cond::Or(y, z) => {
                    let (a, b) = (self.conds[&y], self.conds[&z]);
                    self.c.or(a, b)
                }
            };
            self.conds.insert(x, l);
            stack.pop();
        }
        self.conds[&c]
    }

    fn free(&mut self, v: ValueId) -> Vec<Lit> {
        let w = self.ir.value_width(v);
        (0..w).map(|_| self.c.fresh()).collect()
    }

    /// The literals of a value, least significant bit first.
    fn value(&mut self, v: ValueId) -> Vec<Lit> {
        let mut stack = vec![v];
        while let Some(x) = stack.last().copied() {
            if self.memo.contains_key(&x) {
                stack.pop();
                continue;
            }
            let node = self.g.node_of(x);
            let Some(n) = node else {
                let l = self.free(x);
                self.memo.insert(x, l);
                stack.pop();
                continue;
            };
            let kind = self.g.kinds[n as usize];
            let args = self.g.args[n as usize].clone();
            let encodable = is_encoded(kind) && !self.g.cyclic[n as usize];
            if !encodable || self.c.solver_mut().num_vars() >= self.var_cap {
                let l = self.free(x);
                self.memo.insert(x, l);
                stack.pop();
                continue;
            }
            let todo: Vec<ValueId> = args
                .iter()
                .copied()
                .filter(|a| !self.memo.contains_key(a))
                .collect();
            if !todo.is_empty() {
                stack.extend(todo);
                continue;
            }
            let l = self.encode(n, x, &args);
            self.memo.insert(x, l);
            stack.pop();
        }
        self.memo[&v].clone()
    }

    fn encode(&mut self, n: u32, v: ValueId, args: &[ValueId]) -> Vec<Lit> {
        let kind = self.g.kinds[n as usize];
        let ops: Vec<Vec<Lit>> = args.iter().map(|a| self.memo[a].clone()).collect();
        let w = self.ir.value_width(v) as usize;
        let op = self.g.ops[n as usize];
        let ff = self.c.fals();
        let tru = self.c.tru();
        match kind {
            OpKind::Const => {
                let bits = self.ir.const_bits(op);
                (0..w)
                    .map(|i| {
                        if bits.bit(u32::try_from(i).unwrap_or(0)) {
                            tru
                        } else {
                            ff
                        }
                    })
                    .collect()
            }
            OpKind::Not => ops[0].iter().map(|l| !*l).collect(),
            OpKind::And | OpKind::Or | OpKind::Xor => (0..w)
                .map(|i| {
                    let mut acc = ops[0][i];
                    for o in &ops[1..] {
                        acc = match kind {
                            OpKind::And => self.c.and(acc, o[i]),
                            OpKind::Or => self.c.or(acc, o[i]),
                            _ => self.c.xor(acc, o[i]),
                        };
                    }
                    acc
                })
                .collect(),
            OpKind::AndR | OpKind::OrR | OpKind::XorR => {
                let mut acc = ops[0][0];
                for l in &ops[0][1..] {
                    acc = match kind {
                        OpKind::AndR => self.c.and(acc, *l),
                        OpKind::OrR => self.c.or(acc, *l),
                        _ => self.c.xor(acc, *l),
                    };
                }
                vec![acc]
            }
            OpKind::Extract => {
                let low = self.ir.op_attr(op)[0] as usize;
                ops[0][low..low + w].to_vec()
            }
            OpKind::Concat => {
                // The first operand is the most significant.
                let mut out = Vec::with_capacity(w);
                for o in ops.iter().rev() {
                    out.extend(o.iter().copied());
                }
                out
            }
            OpKind::Replicate => {
                let mut out = Vec::with_capacity(w);
                while out.len() < w {
                    out.extend(ops[0].iter().copied());
                }
                out
            }
            OpKind::Zext => {
                let mut out = ops[0].clone();
                out.resize(w, ff);
                out
            }
            OpKind::Sext => {
                let mut out = ops[0].clone();
                let top = *out.last().unwrap_or(&ff);
                out.resize(w, top);
                out
            }
            OpKind::Mux => (0..w)
                .map(|i| self.c.mux(ops[0][0], ops[1][i], ops[2][i]))
                .collect(),
            OpKind::Icmp => {
                let pred = self.ir.icmp_pred(op).unwrap_or(Pred::Eq);
                vec![self.icmp(pred, &ops[0], &ops[1])]
            }
            OpKind::Add => {
                let mut acc = ops[0].clone();
                for o in &ops[1..] {
                    acc = self.c.add(&acc, o, ff);
                }
                acc
            }
            OpKind::Sub => {
                let nb: Vec<Lit> = ops[1].iter().map(|l| !*l).collect();
                self.c.add(&ops[0], &nb, tru)
            }
            OpKind::Neg => {
                let na: Vec<Lit> = ops[0].iter().map(|l| !*l).collect();
                let zero = vec![ff; w];
                self.c.add(&na, &zero, tru)
            }
            _ => self.free(v),
        }
    }

    /// `a < b` unsigned, from the least significant bit up.
    fn ult(&mut self, a: &[Lit], b: &[Lit]) -> Lit {
        let mut lt = self.c.fals();
        for (x, y) in a.iter().zip(b) {
            let d = self.c.xor(*x, *y);
            lt = self.c.mux(d, *y, lt);
        }
        lt
    }

    fn eq(&mut self, a: &[Lit], b: &[Lit]) -> Lit {
        let mut acc = self.c.tru();
        for (x, y) in a.iter().zip(b) {
            let d = self.c.xor(*x, *y);
            acc = self.c.and(acc, !d);
        }
        acc
    }

    fn icmp(&mut self, pred: Pred, a: &[Lit], b: &[Lit]) -> Lit {
        // Signed order is the unsigned order with the sign bits flipped.
        let flip = |v: &[Lit]| -> Vec<Lit> {
            let mut o = v.to_vec();
            if let Some(l) = o.last_mut() {
                *l = !*l;
            }
            o
        };
        match pred {
            Pred::Eq => self.eq(a, b),
            Pred::Ne => !self.eq(a, b),
            Pred::Ult => self.ult(a, b),
            Pred::Ugt => self.ult(b, a),
            Pred::Ule => !self.ult(b, a),
            Pred::Uge => !self.ult(a, b),
            Pred::Slt => self.ult(&flip(a), &flip(b)),
            Pred::Sgt => self.ult(&flip(b), &flip(a)),
            Pred::Sle => !self.ult(&flip(b), &flip(a)),
            Pred::Sge => !self.ult(&flip(a), &flip(b)),
        }
    }
}

fn is_encoded(k: OpKind) -> bool {
    matches!(
        k,
        OpKind::Const
            | OpKind::Not
            | OpKind::And
            | OpKind::Or
            | OpKind::Xor
            | OpKind::AndR
            | OpKind::OrR
            | OpKind::XorR
            | OpKind::Extract
            | OpKind::Concat
            | OpKind::Replicate
            | OpKind::Zext
            | OpKind::Sext
            | OpKind::Mux
            | OpKind::Icmp
            | OpKind::Add
            | OpKind::Sub
            | OpKind::Neg
    )
}
