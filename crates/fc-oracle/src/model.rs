//! The evaluation of the oracle: plain code of its own, not the evaluator of `fc-ts`.

use crate::OracleError;
use fc_ts::{Init, Ts};
use sc_aiger::{Aig, Reset};
use std::collections::HashMap;

/// A system flattened for search: gates by node with the operand polarity.
pub(crate) struct Model {
    pub(crate) n_in: usize,
    pub(crate) n_reg: usize,
    /// Per AND node (index `node - 1 - n_in - n_reg`): operand nodes and inversions.
    gates: Vec<(usize, bool, usize, bool)>,
    first_and: usize,
    /// Next-state literals as (node, invert).
    next: Vec<(usize, bool)>,
    pub(crate) init: Vec<Init>,
    init_lits: Vec<Option<(usize, bool)>>,
    pub(crate) assumptions: Vec<(usize, bool)>,
    pub(crate) bad: Vec<(usize, bool)>,
    pub(crate) justice: Vec<Vec<(usize, bool)>>,
    pub(crate) fairness: Vec<(usize, bool)>,
}

fn split(raw: u32) -> (usize, bool) {
    ((raw >> 1) as usize, raw & 1 == 1)
}

impl Model {
    pub(crate) fn new(ts: &Ts) -> Model {
        let n_in = ts.num_inputs() as usize;
        let n_reg = ts.num_regs() as usize;
        let first_and = 1 + n_in + n_reg;
        let gates = (0..ts.num_ands() as usize)
            .map(|k| {
                let f = ts
                    .and_fanins((first_and + k) as u32)
                    .unwrap_or([fc_ts::Lit::FALSE; 2]);
                let (a, an) = split(f[0].raw());
                let (b, bn) = split(f[1].raw());
                (a, an, b, bn)
            })
            .collect();
        let lits = |v: &[fc_ts::Lit]| v.iter().map(|l| split(l.raw())).collect::<Vec<_>>();
        Model {
            n_in,
            n_reg,
            gates,
            first_and,
            next: lits(ts.reg_nexts()),
            init: ts.reg_inits().to_vec(),
            init_lits: ts
                .reg_inits()
                .iter()
                .map(|i| match i {
                    Init::Lit(l) => Some(split(l.raw())),
                    _ => None,
                })
                .collect(),
            assumptions: lits(ts.assumptions()),
            bad: lits(ts.safety()),
            justice: (0..ts.num_justice())
                .map(|k| lits(ts.justice(k).unwrap_or(&[])))
                .collect(),
            fairness: lits(ts.fairness()),
        }
    }

    /// The values of all nodes for a state and an input vector (bit `r` of `state` is register `r`).
    pub(crate) fn frame(&self, state: u32, input: u32, v: &mut Vec<bool>) {
        v.clear();
        v.resize(self.first_and + self.gates.len(), false);
        for i in 0..self.n_in {
            v[1 + i] = input >> i & 1 == 1;
        }
        for r in 0..self.n_reg {
            v[1 + self.n_in + r] = state >> r & 1 == 1;
        }
        for (k, &(a, an, b, bn)) in self.gates.iter().enumerate() {
            v[self.first_and + k] = (v[a] ^ an) && (v[b] ^ bn);
        }
    }

    pub(crate) fn val(v: &[bool], lit: (usize, bool)) -> bool {
        v[lit.0] ^ lit.1
    }

    pub(crate) fn allowed(&self, v: &[bool]) -> bool {
        self.assumptions.iter().all(|&l| Self::val(v, l))
    }

    pub(crate) fn next_state(&self, v: &[bool]) -> u32 {
        let mut s = 0;
        for (r, &l) in self.next.iter().enumerate() {
            if Self::val(v, l) {
                s |= 1 << r;
            }
        }
        s
    }

    /// All initial states, ascending.
    pub(crate) fn initial_states(&self) -> Vec<u32> {
        let free: Vec<usize> = (0..self.n_reg)
            .filter(|&r| matches!(self.init[r], Init::Free))
            .collect();
        let mut out = Vec::new();
        let mut v = Vec::new();
        for pick in 0..1u32 << free.len() {
            let mut s = 0u32;
            for (j, &r) in free.iter().enumerate() {
                if pick >> j & 1 == 1 {
                    s |= 1 << r;
                }
            }
            for r in 0..self.n_reg {
                if matches!(self.init[r], Init::One) {
                    s |= 1 << r;
                }
            }
            // A literal initial value reads the other registers at their initial values.
            if self.init_lits.iter().any(Option::is_some) {
                self.frame(s, 0, &mut v);
                for (r, l) in self.init_lits.iter().enumerate() {
                    if let Some(&l) = l.as_ref()
                        && Self::val(&v, l)
                    {
                        s |= 1 << r;
                    }
                }
            }
            out.push(s);
        }
        out.sort_unstable();
        out.dedup();
        out
    }
}

/// The registers and inputs that a property reads, found by a walk of its own.
pub(crate) struct Cone {
    pub(crate) regs: Vec<bool>,
    pub(crate) inputs: Vec<bool>,
}

impl Model {
    /// A model straight from an AIGER model, with code of its own (not `fc_ts::Ts::from_aig`).
    /// Inputs are nodes `1..`, latches follow, then the ANDs in an order that the operands
    /// allow. Semantics: AIGER 1.9 and Beyond: reset (section 1), constraints (section 3),
    /// justice and fairness (section 4), outputs as bad states only in a model with neither
    /// bad-state nor justice properties (section 2).
    pub(crate) fn from_aig(aig: &Aig) -> Result<Model, OracleError> {
        let (ni, nl) = (aig.inputs.len(), aig.latches.len());
        if ni > 64 || nl > 64 || aig.ands.len() > 4096 {
            return Err(OracleError::BadAig);
        }
        let mut node: HashMap<u32, usize> = HashMap::new();
        for (i, &l) in aig.inputs.iter().enumerate() {
            node.insert(l >> 1, 1 + i);
        }
        for (r, l) in aig.latches.iter().enumerate() {
            node.insert(l.lit >> 1, 1 + ni + r);
        }
        // ANDs in rounds: a gate is placed when both operands have a node.
        let first_and = 1 + ni + nl;
        let mut todo: Vec<usize> = (0..aig.ands.len()).collect();
        let mut gates: Vec<(usize, bool, usize, bool)> = Vec::new();
        while !todo.is_empty() {
            let before = todo.len();
            let mut rest = Vec::new();
            for &k in &todo {
                let g = aig.ands[k];
                let op = |l: u32| {
                    if l < 2 {
                        Some(0)
                    } else {
                        node.get(&(l >> 1)).copied()
                    }
                };
                match (op(g.rhs0), op(g.rhs1)) {
                    (Some(a), Some(b)) => {
                        node.insert(g.lhs >> 1, first_and + gates.len());
                        gates.push((a, g.rhs0 & 1 == 1, b, g.rhs1 & 1 == 1));
                    }
                    _ => rest.push(k),
                }
            }
            todo = rest;
            if todo.len() == before {
                return Err(OracleError::BadAig);
            }
        }
        let lit = |l: u32| -> Result<(usize, bool), OracleError> {
            if l < 2 {
                return Ok((0, l == 1));
            }
            node.get(&(l >> 1))
                .map(|&n| (n, l & 1 == 1))
                .ok_or(OracleError::BadAig)
        };
        let lits = |v: &[u32]| v.iter().map(|&l| lit(l)).collect::<Result<Vec<_>, _>>();
        let bad_src: &[u32] = if aig.bad.is_empty() && aig.justice.is_empty() {
            &aig.outputs
        } else {
            &aig.bad
        };
        let mut next = Vec::new();
        let mut init = Vec::new();
        for l in &aig.latches {
            next.push(lit(l.next)?);
            init.push(match l.reset {
                Reset::Zero => Init::Zero,
                Reset::One => Init::One,
                Reset::Uninit => Init::Free,
            });
        }
        Ok(Model {
            n_in: ni,
            n_reg: nl,
            gates,
            first_and,
            next,
            init_lits: vec![None; nl],
            init,
            assumptions: lits(&aig.constraints)?,
            bad: lits(bad_src)?,
            justice: aig
                .justice
                .iter()
                .map(|j| lits(j))
                .collect::<Result<_, _>>()?,
            fairness: lits(&aig.fairness)?,
        })
    }

    /// The registers and inputs that the property `target` reads: through the gates, the next
    /// state and the initial literal of each register, with the assumptions, and the
    /// fairness literals for justice. `None` when the property does not exist.
    pub(crate) fn cone(&self, target: fc_ts::Target) -> Option<Cone> {
        let mut stack: Vec<usize> = self.assumptions.iter().map(|l| l.0).collect();
        match target {
            fc_ts::Target::Safety(k) => stack.push(self.bad.get(k as usize)?.0),
            fc_ts::Target::Justice(k) => {
                stack.extend(self.justice.get(k as usize)?.iter().map(|l| l.0));
                stack.extend(self.fairness.iter().map(|l| l.0));
            }
        }
        let total = self.first_and + self.gates.len();
        let mut seen = vec![false; total];
        let mut cone = Cone {
            regs: vec![false; self.n_reg],
            inputs: vec![false; self.n_in],
        };
        while let Some(n) = stack.pop() {
            if n == 0 || seen[n] {
                continue;
            }
            seen[n] = true;
            if n >= self.first_and {
                let (a, _, b, _) = self.gates[n - self.first_and];
                stack.push(a);
                stack.push(b);
            } else if n > self.n_in {
                let r = n - 1 - self.n_in;
                cone.regs[r] = true;
                stack.push(self.next[r].0);
                if let Some(l) = self.init_lits[r] {
                    stack.push(l.0);
                }
            } else {
                cone.inputs[n - 1] = true;
            }
        }
        Some(cone)
    }

    /// The initial value rule of register `r`, for a checker that reads a frame.
    pub(crate) fn init_rule(&self, r: usize) -> (&Init, Option<(usize, bool)>) {
        (&self.init[r], self.init_lits[r])
    }
}
