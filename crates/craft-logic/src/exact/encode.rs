//! The SAT encoding of "a circuit of `r` gates computes this table" over the XAG basis.
//!
//! The encoding is the single-selection-variable one of Kojevnikov, Kulikov and Yaroslavtsev
//! (`kojevnikov09`): for each step `i` (signal `n + i`) a selection variable `sel[i][j][k]` for
//! each pair of earlier signals `j < k`, three function variables `f[i]` for the rows `(0,1)`,
//! `(1,0)` and `(1,1)` of the step's two-input function (the row `(0,0)` is 0, so every step is
//! a normal function and the table is the normal form of the target), and a simulation variable
//! `x[i][t]` for each row `t >= 1` of the table. The last step is the output.
//!
//! The functions that are not degenerate and have a free complement are the AND of two edges
//! (four: `a&b`, `~a&b`, `a&~b`, `a|b` = the complement of `~a&~b`) and the XOR; the three
//! function bit patterns for `0`, `a` and `b` are forbidden, so five remain, each a gate of
//! cost 1 in the XAG.
//!
//! Symmetry breaks, in the order of [`Breaks`]. Each family is a set of clauses that removes
//! circuits from the search that have an equal circuit of the same size that stays, so the
//! optimum does not change; the tests check this by a brute force and by switching each family
//! off alone.
//!
//! - `inputs_used` (the all-inputs-used break of `haaswijk20`, here for a function that
//!   depends on all its inputs): every input is the fanin of some step.
//! - `all_used` (no dead steps, `haaswijk20`): every step but the last is a fanin of a later
//!   step. A circuit of `r` steps with a dead step is a circuit of fewer steps with an extra
//!   gate, and the smaller size was asked before.
//! - `colex` (ordered steps, `haaswijk20`): two neighbouring steps where the later does not
//!   read the earlier are in co-lexicographic order of their fanin pairs; swapping two
//!   independent neighbours is a renumbering.
//! - `reapply` (no reapplication of an operand, `haaswijk20`): a step does not read a step and
//!   one of that step's fanins. The two gates compute a function of two signals, which is one
//!   gate of the basis, so the step can be replaced by one on the two signals, and the circuit
//!   does not get larger.

use craft_sat::{BatSolver, Lit, Model, SatSolver, Var};

use super::{Gate, GateKind, XLit, XOut, Xag, input_table};

/// The symmetry-break families in force.
#[allow(
    clippy::struct_excessive_bools,
    reason = "one flag per family, read by name"
)]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Breaks {
    /// Every input is a fanin of some step.
    pub inputs_used: bool,
    /// Every step but the last is a fanin of a later step.
    pub all_used: bool,
    /// Neighbouring independent steps are in co-lexicographic order.
    pub colex: bool,
    /// No step reads a step and one of that step's fanins.
    pub reapply: bool,
    /// Test only, and unsound: every step but the first reads the step before it, so only
    /// chains are found. A brute force catches it; it is the proof that the test can fail.
    pub force_chain: bool,
}

impl Breaks {
    /// Every sound family on, the unsound one off.
    #[must_use]
    pub fn all() -> Breaks {
        Breaks {
            inputs_used: true,
            all_used: true,
            colex: true,
            reapply: true,
            force_chain: false,
        }
    }

    /// No family: only the order `j < k` of the fanins of a step.
    #[must_use]
    pub fn none() -> Breaks {
        Breaks {
            inputs_used: false,
            all_used: false,
            colex: false,
            reapply: false,
            force_chain: false,
        }
    }
}

/// A simulation value: a constant (an input at a row) or a variable.
#[derive(Clone, Copy)]
enum Sig {
    Const(bool),
    Var(Var),
}

/// The clauses of one question and its solver.
pub struct Encoding {
    /// The solver that holds the clauses.
    pub solver: BatSolver,
    n: usize,
    r: usize,
    /// `sel[i]`: the pairs `(j, k)` and their variables of step `i`.
    sel: Vec<Vec<(usize, usize, Var)>>,
    /// `f[i]`: the bits for the rows `(0,1)`, `(1,0)` and `(1,1)`.
    f: Vec<[Var; 3]>,
}

impl Encoding {
    /// The clauses for a circuit of `gates >= 1` steps over `n` inputs computing the normal
    /// table `tt` (bit 0 clear). The function must depend on every input.
    ///
    /// # Panics
    /// When `gates` is 0.
    #[must_use]
    pub fn new(n: u8, gates: u32, tt: u64, breaks: Breaks) -> Encoding {
        assert!(gates >= 1, "at least one step");
        let (n, r) = (usize::from(n), gates as usize);
        let rows = (1usize << n) - 1;
        let mut s = BatSolver::new();
        let mut sel: Vec<Vec<(usize, usize, Var)>> = Vec::with_capacity(r);
        let mut f: Vec<[Var; 3]> = Vec::with_capacity(r);
        let mut x: Vec<Vec<Var>> = Vec::with_capacity(r);
        for i in 0..r {
            let mut v = Vec::new();
            for k in 1..n + i {
                for j in 0..k {
                    v.push((j, k, s.new_var()));
                }
            }
            sel.push(v);
            f.push([s.new_var(), s.new_var(), s.new_var()]);
            x.push((0..rows).map(|_| s.new_var()).collect());
        }
        let sig = |x: &Vec<Vec<Var>>, sg: usize, t: usize| -> Sig {
            if sg < n {
                Sig::Const((t >> sg) & 1 == 1)
            } else {
                Sig::Var(x[sg - n][t - 1])
            }
        };
        for i in 0..r {
            // One selection per step.
            let all: Vec<Lit> = sel[i].iter().map(|&(_, _, v)| Lit::pos(v)).collect();
            s.add_clause(&all);
            for a in 0..sel[i].len() {
                for b in a + 1..sel[i].len() {
                    s.add_clause(&[Lit::neg(sel[i][a].2), Lit::neg(sel[i][b].2)]);
                }
            }
            // The function of a step is one of the five: not 0, not `a`, not `b`.
            let [u, v, w] = f[i];
            s.add_clause(&[Lit::pos(u), Lit::pos(v), Lit::pos(w)]);
            s.add_clause(&[Lit::neg(u), Lit::pos(v), Lit::neg(w)]);
            s.add_clause(&[Lit::pos(u), Lit::neg(v), Lit::neg(w)]);
            // Simulation: sel and the values of the fanins and of the step fix f.
            for &(j, k, sv) in &sel[i] {
                for t in 1..=rows {
                    for a in [false, true] {
                        for b in [false, true] {
                            for p in [false, true] {
                                // (a, b) = (0, 0) gives 0: only p = 1 is a conflict.
                                if !a && !b && !p {
                                    continue;
                                }
                                let mut c = vec![Lit::neg(sv)];
                                let mut skip = false;
                                for (sg, val) in [(j, a), (k, b)] {
                                    match sig(&x, sg, t) {
                                        Sig::Const(cv) => {
                                            if cv != val {
                                                skip = true;
                                            }
                                        }
                                        Sig::Var(var) => c.push(Lit::new(var, !val)),
                                    }
                                }
                                if skip {
                                    continue;
                                }
                                c.push(Lit::new(x[i][t - 1], !p));
                                let fv = match (a, b) {
                                    (false, true) => Some(f[i][0]),
                                    (true, false) => Some(f[i][1]),
                                    (true, true) => Some(f[i][2]),
                                    (false, false) => None,
                                };
                                if let Some(fv) = fv {
                                    c.push(Lit::new(fv, p));
                                }
                                s.add_clause(&c);
                            }
                        }
                    }
                }
            }
        }
        // The last step is the output.
        for t in 1..=rows {
            s.add_clause(&[Lit::new(x[r - 1][t - 1], (tt >> t) & 1 == 1)]);
        }
        let mut enc = Encoding {
            solver: s,
            n,
            r,
            sel,
            f,
        };
        enc.breaks(breaks);
        enc
    }

    /// The selection variables of the steps that read signal `sg`, step by step after `from`.
    fn readers(&self, sg: usize, from: usize) -> Vec<Lit> {
        let mut out = Vec::new();
        for i in from..self.r {
            for &(j, k, v) in &self.sel[i] {
                if j == sg || k == sg {
                    out.push(Lit::pos(v));
                }
            }
        }
        out
    }

    fn breaks(&mut self, b: Breaks) {
        let (n, r) = (self.n, self.r);
        if b.inputs_used {
            for v in 0..n {
                let c = self.readers(v, 0);
                self.solver.add_clause(&c);
            }
        }
        if b.all_used {
            for i in 0..r.saturating_sub(1) {
                let c = self.readers(n + i, i + 1);
                self.solver.add_clause(&c);
            }
        }
        if b.colex {
            for i in 0..r.saturating_sub(1) {
                let s_i = n + i;
                let (cur, next) = (self.sel[i].clone(), self.sel[i + 1].clone());
                for &(j, k, v) in &cur {
                    for &(j2, k2, v2) in &next {
                        if j2 == s_i || k2 == s_i {
                            continue;
                        }
                        // The pair of step i is after the pair of step i+1 in colex order.
                        if (k, j) > (k2, j2) {
                            self.solver.add_clause(&[Lit::neg(v), Lit::neg(v2)]);
                        }
                    }
                }
            }
        }
        if b.reapply {
            for i in 0..r {
                for i2 in 0..i {
                    let s2 = n + i2;
                    let (cur, prev) = (self.sel[i].clone(), self.sel[i2].clone());
                    for &(j, k, v) in &cur {
                        let other = if j == s2 {
                            k
                        } else if k == s2 {
                            j
                        } else {
                            continue;
                        };
                        for &(pj, pk, pv) in &prev {
                            if pj == other || pk == other {
                                self.solver.add_clause(&[Lit::neg(v), Lit::neg(pv)]);
                            }
                        }
                    }
                }
            }
        }
        if b.force_chain {
            for i in 1..r {
                let s_prev = n + i - 1;
                for &(j, k, v) in &self.sel[i].clone() {
                    if j != s_prev && k != s_prev {
                        self.solver.add_clause(&[Lit::neg(v)]);
                    }
                }
            }
        }
    }

    /// The circuit of a model. `flip` says the table asked for was the complement of the one
    /// the clauses fix, so the output edge is complemented.
    ///
    /// # Panics
    /// When the model selects no pair for a step or a function that is not one of the five
    /// (the clauses forbid both).
    #[must_use]
    pub fn decode(&self, model: &Model, flip: bool) -> Xag {
        let n = self.n;
        // `oc[s]`: the gate value is the normal value complemented.
        let mut oc: Vec<bool> = vec![false; n + self.r];
        let mut gates = Vec::with_capacity(self.r);
        for i in 0..self.r {
            let Some(&(j, k, _)) = self.sel[i].iter().find(|&&(_, _, v)| model.value(v)) else {
                panic!("step {i} selects a pair");
            };
            let bits = self.f[i].map(|v| model.value(v));
            let (kind, ca, cb, out_c) = match bits {
                [false, false, true] => (GateKind::And, false, false, false),
                [true, false, false] => (GateKind::And, true, false, false),
                [false, true, false] => (GateKind::And, false, true, false),
                [true, true, true] => (GateKind::And, true, true, true),
                [true, true, false] => (GateKind::Xor, false, false, oc[j] ^ oc[k]),
                other => panic!("step {i} has the function {other:?}"),
            };
            // The fanin edge value is the gate value, so a fanin whose gate value is the
            // complement of its normal value is read complemented to give the normal one.
            let (ea, eb) = if kind == GateKind::Xor {
                (false, false)
            } else {
                (ca ^ oc[j], cb ^ oc[k])
            };
            oc[n + i] = out_c;
            gates.push(Gate {
                kind,
                a: XLit {
                    sig: j as u8,
                    compl: ea,
                },
                b: XLit {
                    sig: k as u8,
                    compl: eb,
                },
            });
        }
        let last = n + self.r - 1;
        Xag {
            n: n as u8,
            gates,
            out: XOut::Lit(XLit {
                sig: last as u8,
                compl: oc[last] ^ flip,
            }),
        }
    }
}

/// The table of input `i` over `n` inputs, kept here so that the encoding and its tests agree.
#[must_use]
pub fn input(i: u8, n: u8) -> u64 {
    input_table(i, n)
}
