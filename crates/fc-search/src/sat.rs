//! The SAT side of the search: the Tseitin encoding of the miter AIG over `craft_sat`.
//!
//! The solver, its budgets and its results are `craft_sat`'s ([`SatSolver`], [`BatSolver`],
//! [`Budget`], [`SatResult`]); this module owns only the encoding, because the encoder of
//! `sc_check` takes Bit IR. The search is untrusted: every answer is checked by the
//! certificate, so no proof is produced here.
//!
//! [`Cnf`] encodes the cone of each literal asked for, once per frame, in time linear in the
//! cone. A frame is one time step: the latches of frame `f + 1` are the next-state literals of
//! frame `f`, so unrolling adds no clauses for latches.

use craft_model_aig::aig::Node;
use craft_model_aig::{Aig, Init, Lit as AigLit};
use craft_sat::Lit;
pub(crate) use craft_sat::{BatSolver, Budget, SatResult, SatSolver};

/// The Tseitin encoding of an [`Aig`] over several frames, built on demand, together with the
/// solver it adds the clauses to.
///
/// The encoding caches solver literals, so it owns its solver: a literal from one solver is
/// meaningless in another. Reach the solver with [`Cnf::solver_mut`] (to solve) and take it
/// back with [`Cnf::into_solver`].
///
/// Frame 0 starts from the reset values when `reset` is set (a free latch gets a fresh
/// variable) and from fresh variables otherwise (the start of an inductive step).
#[derive(Debug)]
pub struct Cnf<'a, S: SatSolver> {
    aig: &'a Aig,
    solver: S,
    reset: bool,
    /// The literal that is true.
    truth: Option<Lit>,
    /// Per frame, per AIG variable: the solver literal, once encoded.
    frames: Vec<Vec<Option<Lit>>>,
}

impl<'a, S: SatSolver> Cnf<'a, S> {
    /// A new encoding of `aig` over `solver`. Nothing is added until a literal is asked for.
    #[must_use]
    pub fn new(aig: &'a Aig, reset: bool, solver: S) -> Cnf<'a, S> {
        Cnf {
            aig,
            solver,
            reset,
            truth: None,
            frames: Vec::new(),
        }
    }

    /// The solver, to solve under assumptions or read its statistics.
    pub fn solver_mut(&mut self) -> &mut S {
        &mut self.solver
    }

    /// The solver, with every clause added so far.
    #[must_use]
    pub fn into_solver(self) -> S {
        self.solver
    }

    fn truth(&mut self) -> Lit {
        if let Some(t) = self.truth {
            return t;
        }
        let t = Lit::pos(self.solver.new_var());
        self.solver.add_clause(&[t]);
        self.truth = Some(t);
        t
    }

    /// The solver literal of `lit` in `frame`, adding the clauses of its cone that are not
    /// there yet. Linear in the new part of the cone; no recursion, so a deep cone is safe.
    pub fn lit(&mut self, frame: usize, lit: AigLit) -> Lit {
        let n = self.aig.num_vars() as usize + 1;
        while self.frames.len() <= frame {
            self.frames.push(vec![None; n]);
        }
        let truth = self.truth();
        let mut stack = vec![(frame, lit.var())];
        while let Some(&(f, v)) = stack.last() {
            if self.frames[f][v as usize].is_some() {
                stack.pop();
                continue;
            }
            let out = match self.aig.node(v) {
                None => Some(!truth),
                Some(Node::Input(_)) => Some(Lit::pos(self.solver.new_var())),
                Some(Node::Latch(id)) => {
                    let Some(l) = self.aig.latch(id) else {
                        unreachable!("a latch node has a latch")
                    };
                    if f > 0 {
                        let next = l.next;
                        if let Some(s) = self.frames[f - 1][next.var() as usize] {
                            Some(flip(s, next))
                        } else {
                            stack.push((f - 1, next.var()));
                            None
                        }
                    } else if self.reset {
                        Some(match l.init {
                            Init::Zero => !truth,
                            Init::One => truth,
                            Init::Free => Lit::pos(self.solver.new_var()),
                        })
                    } else {
                        Some(Lit::pos(self.solver.new_var()))
                    }
                }
                Some(Node::And(a, b)) => {
                    let sa = self.frames[f][a.var() as usize];
                    let sb = self.frames[f][b.var() as usize];
                    if let (Some(sa), Some(sb)) = (sa, sb) {
                        let (sa, sb) = (flip(sa, a), flip(sb, b));
                        let g = Lit::pos(self.solver.new_var());
                        self.solver.add_clause(&[!g, sa]);
                        self.solver.add_clause(&[!g, sb]);
                        self.solver.add_clause(&[g, !sa, !sb]);
                        Some(g)
                    } else {
                        for c in [a, b] {
                            if self.frames[f][c.var() as usize].is_none() {
                                stack.push((f, c.var()));
                            }
                        }
                        None
                    }
                }
            };
            if let Some(s) = out {
                self.frames[f][v as usize] = Some(s);
                stack.pop();
            }
        }
        let Some(s) = self.frames[frame][lit.var() as usize] else {
            unreachable!("the cone was encoded")
        };
        flip(s, lit)
    }

    /// A fresh literal `d` with `d -> (a != b)` for the AIG literals `a` and `b` in `frame`.
    /// Assume `d` to ask for a difference: the call is unsatisfiable exactly when the two
    /// literals are equal in every state of the frame that the clauses allow.
    pub fn differ(&mut self, frame: usize, a: AigLit, b: AigLit) -> Lit {
        let (sa, sb) = (self.lit(frame, a), self.lit(frame, b));
        let d = Lit::pos(self.solver.new_var());
        self.solver.add_clause(&[!d, sa, sb]);
        self.solver.add_clause(&[!d, !sa, !sb]);
        d
    }
}

fn flip(s: Lit, a: AigLit) -> Lit {
    if a.is_negated() { !s } else { s }
}

#[cfg(test)]
#[allow(clippy::many_single_char_names, reason = "small test designs")]
mod tests {
    use super::*;
    use craft_kernel::Job;
    use craft_model_aig::{Aig, Trace};

    fn xor_two_ways() -> (Aig, AigLit, AigLit, AigLit) {
        let mut b = Aig::builder();
        let (x, y) = (b.input("x"), b.input("y"));
        let p = b.and(x, !y);
        let q = b.and(!x, y);
        let x1 = !b.and(!p, !q);
        let o = b.and(x, y);
        let n = b.and(!x, !y);
        let x2 = b.and(!o, !n);
        b.output("a", x1);
        b.output("b", x2);
        (b.finish().unwrap_or_else(|e| panic!("{e}")), x1, x2, o)
    }

    /// Four-input cones of several shapes, with a constant and an input.
    fn small() -> (Aig, Vec<AigLit>) {
        let mut b = Aig::builder();
        let i: Vec<AigLit> = (0..4).map(|k| b.input(format!("i{k}"))).collect();
        let ab = b.and(i[0], i[1]);
        let cd = b.and(!i[2], i[3]);
        let or = !cd;
        let nab = b.and(!ab, or);
        let nba = b.and(ab, !or);
        let xor = !b.and(!nab, !nba);
        let k = b.and(i[0], !i[0]);
        let outs = vec![ab, or, xor, k, !i[3], AigLit::TRUE];
        for (n, o) in outs.iter().enumerate() {
            b.output(format!("o{n}"), *o);
        }
        (b.finish().unwrap_or_else(|e| panic!("{e}")), outs)
    }

    fn unsat(r: &SatResult) -> bool {
        matches!(r, SatResult::Unsat(_))
    }

    #[test]
    fn tseitin_agrees_with_exhaustive_evaluation() {
        let (aig, outs) = small();
        let job = Job::new(None);
        for pattern in 0u32..16 {
            let bits: Vec<bool> = (0..4).map(|k| pattern >> k & 1 == 1).collect();
            let trace = Trace {
                init: vec![],
                steps: vec![bits.clone()],
            };
            let ev = craft_model_aig::eval(&aig, &trace);
            for &o in &outs {
                let expect = ev.value(0, o);
                let mut cnf = Cnf::new(&aig, true, BatSolver::new());
                let so = cnf.lit(0, o);
                let mut assume = Vec::new();
                for ((_, v), &val) in aig.inputs().zip(&bits) {
                    let l = cnf.lit(0, AigLit::new(v, false));
                    assume.push(if val { l } else { !l });
                }
                // The wrong value of the output is impossible, the right one is possible.
                let mut wrong = assume.clone();
                wrong.push(if expect { !so } else { so });
                let r = cnf
                    .solver_mut()
                    .solve(&wrong, Budget::UNLIMITED, &job)
                    .unwrap();
                assert!(unsat(&r), "{o:?} {bits:?}");
                let mut right = assume;
                right.push(if expect { so } else { !so });
                let r = cnf
                    .solver_mut()
                    .solve(&right, Budget::UNLIMITED, &job)
                    .unwrap();
                assert!(matches!(r, SatResult::Sat(_)), "{o:?} {bits:?}");
            }
        }
    }

    #[test]
    fn solver_unsat_on_equal_cones() {
        let (aig, x1, x2, o) = xor_two_ways();
        let mut cnf = Cnf::new(&aig, true, BatSolver::new());
        let job = Job::new(None);
        let d = cnf.differ(0, x1, x2);
        assert!(unsat(
            &cnf.solver_mut()
                .solve(&[d], Budget::UNLIMITED, &job)
                .unwrap()
        ));
        let d = cnf.differ(0, x1, o);
        assert!(matches!(
            cnf.solver_mut()
                .solve(&[d], Budget::UNLIMITED, &job)
                .unwrap(),
            SatResult::Sat(_)
        ));
    }

    #[test]
    fn conflict_limit_gives_unknown() {
        let (aig, x1, x2, _) = xor_two_ways();
        let mut cnf = Cnf::new(&aig, true, BatSolver::new());
        let d = cnf.differ(0, x1, x2);
        let job = Job::new(None);
        assert_eq!(
            cnf.solver_mut()
                .solve(&[d], Budget::conflicts(0), &job)
                .unwrap(),
            SatResult::Exhausted
        );
        assert!(unsat(
            &cnf.solver_mut()
                .solve(&[d], Budget::UNLIMITED, &job)
                .unwrap()
        ));
    }

    #[test]
    fn frames_follow_next_state_and_reset() {
        // q' = !q from reset 0: q is 0, 1, 0, 1 in frames 0 to 3.
        let mut b = Aig::builder();
        let q = b.latch("q", Init::Zero);
        let l = b.latch_lit(q);
        b.set_next(q, !l);
        b.output("q", l);
        let r = b.latch("r", Init::One);
        let rl = b.latch_lit(r);
        b.set_next(r, rl);
        b.output("r", rl);
        let aig = b.finish().unwrap_or_else(|e| panic!("{e}"));
        let job = Job::new(None);
        for (frame, expect) in [(0, false), (1, true), (2, false), (3, true)] {
            let mut cnf = Cnf::new(&aig, true, BatSolver::new());
            let v = cnf.lit(frame, l);
            let wrong = if expect { !v } else { v };
            assert!(unsat(
                &cnf.solver_mut()
                    .solve(&[wrong], Budget::UNLIMITED, &job)
                    .unwrap()
            ));
        }
        // A latch that resets to 1 and holds is 1 in every frame.
        for frame in [0, 2] {
            let mut cnf = Cnf::new(&aig, true, BatSolver::new());
            let v = cnf.lit(frame, rl);
            assert!(unsat(
                &cnf.solver_mut()
                    .solve(&[!v], Budget::UNLIMITED, &job)
                    .unwrap()
            ));
        }
        // Without reset, frame 0 is free.
        let mut cnf = Cnf::new(&aig, false, BatSolver::new());
        let v = cnf.lit(0, l);
        assert!(matches!(
            cnf.solver_mut()
                .solve(&[v], Budget::UNLIMITED, &job)
                .unwrap(),
            SatResult::Sat(_)
        ));
    }
}
