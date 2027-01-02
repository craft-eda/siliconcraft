//! Lifting of a state found by a solver: the fewest literals of the state that still force the
//! target, by the core of one more call.
//!
//! Source: `src/transys/lift.rs` (`TsLift`) of rIC3 (BSD-3-Clause, see `LICENSE-RIC3`), for one
//! cycle. The solver of the lift has the gates only. The assumptions are the inputs and the
//! literals of the state of the model; the clause is the negation of the target. It is
//! unsatisfiable (the inputs and the state fix the cycle) and the core has the literals of the
//! state that matter. The target has the assumptions of the system too: every state of the
//! lifted cube must be allowed under the inputs.

use std::rc::Rc;

use sc_sat::{Lit, Model, SatResult, SatSolver};

use crate::ctx::Ctx;
use crate::solver::{R, Shared, Stop};

pub(crate) struct Lifter<S: SatSolver> {
    sat: S,
    ctx: Rc<Ctx>,
    sh: Rc<Shared<S>>,
    acts: u32,
}

impl<S: SatSolver> Lifter<S> {
    pub(crate) fn new(ctx: &Rc<Ctx>, sh: &Rc<Shared<S>>) -> R<Self> {
        let mut sat = sh.solver()?;
        ctx.load_trans(&mut sat);
        Ok(Self {
            sat,
            ctx: ctx.clone(),
            sh: sh.clone(),
            acts: 0,
        })
    }

    fn renew(&mut self) {
        self.sat.reset();
        self.ctx.load_trans(&mut self.sat);
        self.acts = 0;
    }

    /// The fewest literals of the state of `model` that force `target`, and the inputs of
    /// `model`. `order(i, state)` reorders the state before the `i`-th call and says whether
    /// to go on.
    pub(crate) fn lift(
        &mut self,
        model: &Model,
        target: &[Lit],
        mut order: impl FnMut(usize, &mut [Lit]) -> bool,
    ) -> R<(Vec<Lit>, Vec<Lit>)> {
        self.sh.lifted.set(self.sh.lifted.get() + 1);
        let inputs: Vec<Lit> = self
            .ctx
            .inputs
            .iter()
            .map(|&v| Lit::new(v, model.value(v)))
            .collect();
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
            let mut assumps = inputs.clone();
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
