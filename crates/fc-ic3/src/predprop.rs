//! The predicate property.
//!
//! Source: `src/ic3/predprop.rs` of rIC3 (BSD-3-Clause, see `LICENSE-RIC3`). The bad literal is
//! taken as an assumption of every frame (`prep_prop_base`, after a query that the initial
//! states have no bad cycle), so a frame has no state that is bad. A bad state of the last
//! frame is then a state with a successor where the bad literal is true: the query runs on the
//! system unrolled by one cycle (`PredProp`), has the lemmas of the last frame, and its model is
//! lifted over both cycles. The obligation has the inputs of both cycles; depth 1.
//!
//! The solver of the query has no initial values above frame 0 and the lemmas that are added
//! at the last frame (`add_lemma`), with the infinite frame, as the solver of the last frame has.

use std::rc::Rc;

use sc_sat::{Lit, SatResult, SatSolver, Var};

use crate::config::Fault;
use crate::ctx::Ctx;
use crate::domain::Domain;
use crate::ic3::Ic3;
use crate::lift::{Lifting, lifting, lifting_with_unroll};
use crate::litvec::LitOrdVec;
use crate::proofoblig::{InputBits, PoId, ProofObligation};
use crate::solver::{Base, ModelSource, R, Shared};
use crate::unroll::Unroll;

/// The model of a `SatSolver` call, as the lift reads it: it has a value for every variable.
struct RawModel(sc_sat::Model);

impl ModelSource for RawModel {
    fn sat_value(&self, l: Lit) -> Option<bool> {
        Some(self.0.lit_value(l))
    }
}

/// A bad state (a cube) and the inputs of each cycle that it takes to the bad literal.
pub(crate) type BadState = (Vec<Lit>, Vec<Vec<Lit>>);

pub(crate) struct PredProp<S: SatSolver> {
    /// The system before the bad literal is an assumption.
    ctx: Rc<Ctx>,
    unroll: Unroll,
    sat: S,
    /// The cone of the bad literal of the second cycle and, as the fixed part, those of the
    /// assumptions of both cycles, of the bad literal of the first and of the lemmas.
    domain: Domain,
    lift: Box<dyn Lifting>,
    sh: Rc<Shared<S>>,
    /// The second cycle has no assumption: only a planted mistake.
    free_second_cycle: bool,
}

impl<S: SatSolver + 'static> PredProp<S> {
    pub(crate) fn new(ctx: &Rc<Ctx>, sh: &Rc<Shared<S>>, fault: Option<Fault>) -> R<Self> {
        let mut unroll = Unroll::new(ctx);
        unroll.unroll();
        let free_second_cycle = fault == Some(Fault::PredPropSecondCycleFree);
        let mut s = Self {
            ctx: ctx.clone(),
            lift: lifting_with_unroll(ctx, sh, unroll.clone())?,
            domain: Domain::new(unroll.max_var + 1),
            unroll,
            sat: sh.solver()?,
            sh: sh.clone(),
            free_second_cycle,
        };
        s.load(true, &[]);
        Ok(s)
    }

    /// The two cycles, the assumptions of both and the bad literal false in the first, the
    /// initial values at frame 0, and the clauses.
    fn load(&mut self, frame0: bool, clauses: &[Vec<Lit>]) {
        self.unroll.load_trans(&mut self.sat, 0, true);
        self.unroll
            .load_trans(&mut self.sat, 1, !self.free_second_cycle);
        self.sat.add_clause(&[!self.ctx.bad]);
        self.domain = Domain::new(self.unroll.max_var + 1);
        let held = self.target().into_iter().skip(1).map(Lit::var);
        self.domain.fix(&self.unroll, held);
        if frame0 {
            self.domain.fix(&self.unroll, self.ctx.init_roots());
            self.ctx.load_init(&mut self.sat);
        }
        for c in clauses {
            self.add_lemma(c);
        }
    }

    /// A new solver for the next frame: the clauses of the infinite frame.
    pub(crate) fn extend(&mut self, frame0: bool, clauses: &[Vec<Lit>]) -> R<()> {
        self.sat = self.sh.solver()?;
        self.load(frame0, clauses);
        Ok(())
    }

    pub(crate) fn add_lemma(&mut self, clause: &[Lit]) {
        self.domain
            .fix(&self.unroll, clause.iter().map(|l| l.var()));
        self.sat.add_clause(clause);
    }

    /// The variables of the next query: the bad literal of the second cycle.
    fn enter(&mut self, bad: Lit) {
        self.domain.reset();
        self.domain.extend(&self.unroll, [bad.var()]);
        self.sat.restrict_decisions(self.domain.vars());
    }

    /// The target of the lift and of its check: the bad literal in the second cycle, the
    /// assumptions of both cycles and the bad literal false in the first.
    fn target(&self) -> Vec<Lit> {
        let mut t = vec![self.unroll.lit_next(self.ctx.bad, 1)];
        for &a in &self.ctx.assumptions {
            t.push(a);
            if !self.free_second_cycle {
                t.push(self.unroll.lit_next(a, 1));
            }
        }
        t.push(!self.ctx.bad);
        t
    }
}

impl<S: SatSolver + 'static> Ic3<S> {
    /// The base case: a query on the initial states. Gives the obligation of a bad initial
    /// state, or makes the bad literal an assumption of the system and of the solvers.
    pub(crate) fn prep_prop_base(&mut self) -> R<Option<PoId>> {
        assert!(self.solvers.is_empty());
        if !self.fault(Fault::PredPropNoBase) {
            let mut slv = self
                .sh
                .frame_solver(&self.ctx, Base::Init, Vec::new(), true)?;
            if slv.solve(&[self.ctx.bad])? {
                // The state is a cube: the registers that the query does not need are not in it.
                let value = |v: Var| slv.sat_value(Lit::pos(v));
                let state = self
                    .ctx
                    .regs
                    .iter()
                    .filter(|&&v| slv.reads(v))
                    .filter_map(|&v| value(v).map(|x| Lit::new(v, x)))
                    .collect();
                let input = InputBits::from_lits(
                    &self.ctx.inputs,
                    &self
                        .ctx
                        .inputs
                        .iter()
                        .map(|&v| Lit::new(v, value(v).unwrap_or(false)))
                        .collect::<Vec<_>>(),
                );
                let po = ProofObligation::new(0, LitOrdVec::new(state), input, 0, None);
                return Ok(Some(self.pos.alloc(po)));
            }
        }
        let mut ctx = (*self.ctx).clone();
        ctx.assume(!ctx.bad);
        self.ctx = Rc::new(ctx);
        let assume = !self.fault(Fault::TransitionWithoutAssumptions);
        self.inf_solver = self
            .sh
            .frame_solver(&self.ctx, Base::Plain, Vec::new(), assume)?;
        self.lift = lifting(&self.ctx, &self.sh)?;
        Ok(None)
    }

    /// The clause of a lemma added at `frame` goes to the solver of the query when the frame is
    /// the last one.
    pub(crate) fn pred_prop_lemma(&mut self, frame: usize, clause: &[Lit]) {
        if frame == self.level()
            && !self.fault(Fault::PredPropBadLemmasIgnored)
            && let Some(pp) = self.predprop.as_mut()
        {
            pp.add_lemma(clause);
        }
    }

    /// A state of the last frame with a successor where the bad literal is true, lifted, and the
    /// inputs of both cycles.
    pub(crate) fn pred_prop_get_bad(&mut self) -> R<Option<BadState>> {
        let Some(pp) = self.predprop.as_mut() else {
            panic!("no predicate property");
        };
        let bad = pp.unroll.lit_next(pp.ctx.bad, 1);
        pp.enter(bad);
        let SatResult::Sat(model) = self.sh.solve(&mut pp.sat, &[bad])? else {
            return Ok(None);
        };
        let target = pp.target();
        let ctx = &self.ctx;
        let activity = &self.activity;
        let rng = &mut self.rng;
        let mut order = |i: usize, cube: &mut [Lit]| -> bool {
            match i {
                0 => activity.sort_by_activity(ctx, cube, false),
                1 => cube.reverse(),
                _ => rng.shuffle(cube),
            }
            true
        };
        let mut from = RawModel(model);
        let (state, inputs) = pp.lift.lift_cycles(&mut from, &target, &mut order)?;
        self.statistic.pred_bad += 1;
        if self.cfg.self_check {
            pp.check_lift(&state, &inputs, &target)?;
        }
        Ok(Some((state, inputs)))
    }
}

impl<S: SatSolver> PredProp<S> {
    /// The self-check of a lift over both cycles, on a fresh solver with the gates only: every
    /// state of the cube, with the inputs of both cycles, is in the target.
    fn check_lift(&self, state: &[Lit], inputs: &[Vec<Lit>], target: &[Lit]) -> R<()> {
        let mut sat = self.sh.solver()?;
        for k in 0..=self.unroll.num_unroll {
            self.unroll.load_trans(&mut sat, k, false);
        }
        sat.add_clause(&crate::litvec::negated(target));
        let mut given = state.to_vec();
        for (k, cycle) in inputs.iter().enumerate() {
            for &l in cycle {
                let at = self.unroll.lit_next(Lit::pos(l.var()), k);
                given.push(if l.is_neg() { !at } else { at });
            }
        }
        let res = sat.solve(&given, sc_sat::Budget::UNLIMITED, &self.sh.job);
        assert!(
            !matches!(res, Ok(SatResult::Sat(_))),
            "a lifted state has a completion that is not allowed or misses the target"
        );
        Ok(())
    }
}

#[cfg(test)]
#[allow(clippy::unwrap_used, reason = "a failed expectation is the failure")]
mod tests {
    use sc_kernel::Job;
    use sc_sat::BatSolver;

    use super::*;
    use crate::Config;

    /// The lemmas of the last frame, those that the solver was made with too, hold in the model of
    /// the query, over registers that the bad literal does not read.
    #[test]
    fn a_bad_state_satisfies_the_lemmas_that_the_bad_literal_does_not_read() {
        let mut b = fc_ts::TsBuilder::new(1, 5);
        let bad = b.reg(0);
        let input = b.input(0);
        b.set_next(0, input);
        for r in 1..5 {
            let keep = b.reg(r);
            b.set_next(r, keep);
        }
        // The other registers are in the cone by an initial value only.
        let x = b.reg(1);
        let y = b.reg(2);
        let z = b.reg(3);
        let w = b.reg(4);
        let xy = b.and(x, y);
        let zw = b.and(z, w);
        let all = b.and(xy, zw);
        for r in 1..5 {
            b.set_init(r, fc_ts::Init::Free);
        }
        b.set_init(0, fc_ts::Init::Lit(all));
        b.safety(bad);
        let ctx = Rc::new(Ctx::new(&b.build().unwrap(), 0).unwrap());
        let make = Rc::new(BatSolver::new);
        let sh = Rc::new(Shared::new(make, Job::default(), &Config::default()).unwrap());
        let [x, y, z, w] = [x, y, z, w].map(crate::ctx::sat_lit);
        let mut pp = PredProp::new(&ctx, &sh, None).unwrap();
        pp.extend(false, &[vec![x, y]]).unwrap();
        pp.add_lemma(&[z, w]);
        let bad = pp.unroll.lit_next(ctx.bad, 1);
        pp.enter(bad);
        let SatResult::Sat(m) = sh.solve(&mut pp.sat, &[bad]).unwrap() else {
            panic!("the input sets the register");
        };
        assert!(m.lit_value(x) || m.lit_value(y));
        assert!(m.lit_value(z) || m.lit_value(w));
    }
}
