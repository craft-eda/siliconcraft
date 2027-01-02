//! Lifting of a state found by a solver: the fewest literals of the state that still force the
//! target, by the core of one more call.
//!
//! Source: `src/transys/lift.rs` (`TsLift`) of rIC3 (BSD-3-Clause, see `LICENSE-RIC3`), for one
//! cycle. The solver of the lift has the gates only. The assumptions are the inputs and the
//! literals of the state of the model; the clause is the negation of the target. It is
//! unsatisfiable (the inputs and the state fix the cycle) and the core has the literals of the
//! state that matter. The target has the assumptions of the system too: every state of the
//! lifted cube must be allowed under the inputs.
//!
//! With an unrolling (`with_unroll`) the solver has every cycle of it, the state is that of
//! cycle 0 and the inputs are those of every cycle (`complex_lift` of rIC3 with `num_unroll`
//! above 0).

use std::rc::Rc;

use sc_sat::{Lit, Model, SatResult, SatSolver};

use crate::ctx::Ctx;
use crate::solver::{R, Shared, Stop};
use crate::unroll::Unroll;

pub(crate) struct Lifter<S: SatSolver> {
    sat: S,
    ctx: Rc<Ctx>,
    sh: Rc<Shared<S>>,
    acts: u32,
    unroll: Option<Unroll>,
}

impl<S: SatSolver> Lifter<S> {
    pub(crate) fn new(ctx: &Rc<Ctx>, sh: &Rc<Shared<S>>) -> R<Self> {
        Self::build(ctx, sh, None)
    }

    /// A lifter over every cycle of `unroll` (of the same system).
    pub(crate) fn with_unroll(ctx: &Rc<Ctx>, sh: &Rc<Shared<S>>, unroll: Unroll) -> R<Self> {
        Self::build(ctx, sh, Some(unroll))
    }

    fn build(ctx: &Rc<Ctx>, sh: &Rc<Shared<S>>, unroll: Option<Unroll>) -> R<Self> {
        let mut s = Self {
            sat: sh.solver()?,
            ctx: ctx.clone(),
            sh: sh.clone(),
            acts: 0,
            unroll,
        };
        s.load();
        Ok(s)
    }

    fn load(&mut self) {
        if let Some(u) = &self.unroll {
            for k in 0..=u.num_unroll {
                u.load_trans(&mut self.sat, k, false);
            }
        } else {
            self.ctx.load_trans(&mut self.sat);
        }
    }

    fn renew(&mut self) {
        self.sat.reset();
        self.load();
        self.acts = 0;
    }

    /// The literal of `l` in cycle `k`.
    fn at(&self, l: Lit, k: usize) -> Lit {
        self.unroll.as_ref().map_or(l, |u| u.lit_next(l, k))
    }

    /// The fewest literals of the state of `model` that force `target`, and the inputs of
    /// `model`. `order(i, state)` reorders the state before the `i`-th call and says whether
    /// to go on.
    pub(crate) fn lift(
        &mut self,
        model: &Model,
        target: &[Lit],
        order: impl FnMut(usize, &mut [Lit]) -> bool,
    ) -> R<(Vec<Lit>, Vec<Lit>)> {
        let (state, inputs) = self.lift_cycles(model, target, order)?;
        Ok((state, inputs.into_iter().next().unwrap_or_default()))
    }

    /// `lift` with the inputs of every cycle. An empty target gives an empty state and no
    /// inputs.
    pub(crate) fn lift_cycles(
        &mut self,
        model: &Model,
        target: &[Lit],
        mut order: impl FnMut(usize, &mut [Lit]) -> bool,
    ) -> R<(Vec<Lit>, Vec<Vec<Lit>>)> {
        if target.is_empty() {
            return Ok((Vec::new(), Vec::new()));
        }
        self.sh.lifted.set(self.sh.lifted.get() + 1);
        let cycles = self.unroll.as_ref().map_or(1, |u| u.num_unroll + 1);
        let mut inputs: Vec<Vec<Lit>> = Vec::with_capacity(cycles);
        let mut given: Vec<Lit> = Vec::new();
        for k in 0..cycles {
            let mut cycle = Vec::with_capacity(self.ctx.inputs.len());
            for &v in &self.ctx.inputs {
                let at = self.at(Lit::pos(v), k);
                let value = model.lit_value(at);
                cycle.push(Lit::new(v, value));
                given.push(if value { at } else { !at });
            }
            inputs.push(cycle);
        }
        let mut state: Vec<Lit> = self
            .ctx
            .regs
            .iter()
            .map(|&v| Lit::new(v, model.value(v)))
            .collect();
        let clause: Vec<Lit> = target.iter().map(|&l| !l).collect();
        for i in 0.. {
            if state.is_empty() || !order(i, &mut state) {
                break;
            }
            let olen = state.len();
            if self.acts >= self.sh.limits.renew_after {
                self.renew();
            }
            let a = Lit::pos(self.sat.new_var());
            self.acts += 1;
            let mut c = clause.clone();
            c.push(!a);
            self.sat.add_clause(&c);
            let mut assumps = given.clone();
            assumps.extend_from_slice(&state);
            assumps.push(a);
            let res = self.sh.solve(&mut self.sat, &assumps);
            self.sat.add_clause(&[!a]);
            match res? {
                SatResult::Unsat(core) => {
                    state.retain(|l| core.binary_search(l).is_ok());
                }
                SatResult::Sat(_) => {
                    // The inputs and the state fix the cycle, so this cannot happen for a
                    // target that the model meets.
                    panic!("the lift of a model is satisfiable: the target does not hold");
                }
                SatResult::Exhausted => return Err(Stop::Limit),
            }
            if state.len() == olen {
                break;
            }
        }
        Ok((state, inputs))
    }
}
