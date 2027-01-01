//! The evaluation of the oracle: plain code of its own, not the evaluator of `fc-ts`.

use fc_ts::{Init, Ts};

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
            justice: (0..ts.num_justice()).map(|k| lits(ts.justice(k))).collect(),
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
