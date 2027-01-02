//! The blocking phase: the bad state, the predecessor of an obligation, and the loop that
//! blocks the obligations.
//!
//! Source: `src/ic3/block.rs` and `src/ic3/solver.rs` of rIC3 (BSD-3-Clause, see
//! `LICENSE-RIC3`), without the restart by a limit, the time limit, the bandit and the
//! abstractions.

use sc_sat::{Lit, SatSolver};

use crate::config::Fault;
use crate::frame::FrameAt;
use crate::ic3::Ic3;
use crate::litvec::LitOrdVec;
use crate::mic::{DropVarParameter, MicType};
use crate::predprop::BadState;
use crate::proofoblig::{InputBits, PoId, ProofObligation};
use crate::solver::{Base, R};

pub(crate) enum BlockResult {
    Success,
    Failure(PoId),
    Proved,
}

impl<S: SatSolver + 'static> Ic3<S> {
    /// Is `cube` relative inductive to frame `frame - 1`? True when no state of the frame
    /// that is not in the cube goes into it (`strengthen`: the cube is excluded for the
    /// current state), so the cube can be blocked at `frame`.
    pub(crate) fn blocked(
        &mut self,
        frame: usize,
        cube: &[Lit],
        strengthen: bool,
        constraint: Vec<Vec<Lit>>,
    ) -> R<bool> {
        let mut ordered = cube.to_vec();
        self.activity
            .sort_by_activity(&self.ctx, &mut ordered, false);
        self.solvers[frame - 1].inductive_with_constrain(&ordered, strengthen, constraint)
    }

    /// The lifted state of the last satisfiable call of the solver of `frame - 1` and the
    /// inputs of the cycle. The target of the lift is what the call assumed and the
    /// assumptions of the system.
    pub(crate) fn get_pred(&mut self, frame: usize, strengthen: bool) -> R<(Vec<Lit>, Vec<Lit>)> {
        let ignore_assumptions = self.fault(Fault::LiftIgnoresAssumptions);
        let solver = &mut self.solvers[frame - 1];
        // With a local abstraction only the refined part of the transition relation and of the
        // assumptions is in the target.
        let mut assump = solver.get_assump().to_vec();
        let mut assumptions = self.ctx.assumptions.clone();
        if let Some(la) = &self.localabs {
            assump.retain(|l| la.refine_has(l.var()));
            assumptions.retain(|l| la.refine_has(l.var()));
        }
        let mut target = assump.clone();
        if !ignore_assumptions {
            target.extend_from_slice(&assumptions);
        }
        let ctx = &self.ctx;
        let activity = &self.activity;
        let rng = &mut self.rng;
        let mut order = |mut i: usize, cube: &mut [Lit]| -> bool {
            if !ctx.level.is_empty() {
                // Internal signals: the highest gates first, then by activity.
                if i == 0 {
                    cube.sort_by(|a, b| {
                        ctx.level[b.var().0 as usize]
                            .cmp(&ctx.level[a.var().0 as usize])
                            .then_with(|| activity.cmp(ctx, *b, *a))
                    });
                    return true;
                }
                i -= 1;
            }
            match i {
                0 => activity.sort_by_activity(ctx, cube, false),
                1 => {
                    if !strengthen {
                        return false;
                    }
                    cube.reverse();
                }
                _ => rng.shuffle(cube),
            }
            true
        };
        let (state, input) = self.lift.lift(&mut **solver, &target, &mut order)?;
        if self.cfg.self_check {
            let solver = &self.solvers[frame - 1];
            assert!(
                state.iter().chain(&input).all(|l| solver.reads(l.var())),
                "a lifted state has a variable that the query did not decide on: {state:?} {input:?}, assumptions {:?}, outside {:?}",
                solver.get_assump(),
                state
                    .iter()
                    .chain(&input)
                    .filter(|l| !solver.reads(l.var()))
                    .collect::<Vec<_>>()
            );
            self.check_lift(&state, &input, &assump, &assumptions)?;
        }
        Ok((state, input))
    }

    /// The self-check of a lift, on a fresh solver with the gates only: every state of the
    /// cube, with the inputs, has the assumptions of the system true and goes into the target
    /// `assump`. The target is built here, not taken from the lift.
    fn check_lift(
        &self,
        state: &[Lit],
        input: &[Lit],
        assump: &[Lit],
        assumptions: &[Lit],
    ) -> R<()> {
        let mut sat = self.sh.solver()?;
        self.ctx.load_trans(&mut sat);
        let mut target = assump.to_vec();
        target.extend_from_slice(assumptions);
        sat.add_clause(&crate::litvec::negated(&target));
        let mut given = input.to_vec();
        given.extend_from_slice(state);
        let res = sat.solve(&given, sc_sat::Budget::UNLIMITED, &self.sh.job);
        assert!(
            !matches!(res, Ok(sc_sat::SatResult::Sat(_))),
            "a lifted state has a completion that is not allowed or misses the target"
        );
        Ok(())
    }

    /// A state of the last frame where the property is bad, and the inputs of each cycle
    /// (one, or more with the predicate property, which looks one cycle ahead).
    pub(crate) fn get_bad(&mut self) -> R<Option<BadState>> {
        if self.predprop.is_some() {
            return self.pred_prop_get_bad();
        }
        let bad = self.ctx.bad;
        if self.fault(Fault::BadWithoutAssumptions) {
            return Ok(self.get_bad_unassumed(bad)?.map(|(s, i)| (s, vec![i])));
        }
        let last = self.level();
        if self.solvers[last].solve(&[bad])? {
            let (state, input) = self.get_pred(last + 1, true)?;
            Ok(Some((state, vec![input])))
        } else {
            Ok(None)
        }
    }

    /// A planted mistake: the query for the bad state on a solver without the assumptions.
    fn get_bad_unassumed(&mut self, bad: Lit) -> R<Option<(Vec<Lit>, Vec<Lit>)>> {
        let last = self.level();
        let mut clauses = self.inf_clauses.clone();
        if last > 0 {
            for i in last..self.frame.len() {
                for l in &self.frame.frames[i] {
                    clauses.push(crate::litvec::negated(l.lemma.as_lits()));
                }
            }
        }
        let base = if last == 0 { Base::Init } else { Base::Plain };
        let mut s = self.sh.frame_solver(&self.ctx, base, clauses, false)?;
        if !s.solve(&[bad])? {
            return Ok(None);
        }
        // The lift reads the model and the assumptions of the last solver of the frames.
        let kept = std::mem::replace(&mut self.solvers[last], s);
        let pred = self.get_pred(last + 1, true);
        self.solvers[last] = kept;
        Ok(Some(pred?))
    }

    /// The first frame above `frame` where `cube` is not inductive (or the level plus one),
    /// and the smaller cube that the last inductive call gave.
    pub(crate) fn push_lemma(&mut self, frame: usize, mut cube: Vec<Lit>) -> R<(usize, Vec<Lit>)> {
        for i in frame + 1..=self.level() {
            if self.solvers[i - 1].inductive(&cube, true)? {
                cube = self.solvers[i - 1].inductive_core();
            } else {
                return Ok((i, cube));
            }
        }
        Ok((self.level() + 1, cube))
    }

    fn generalize(&mut self, id: PoId, mic_type: MicType) -> R<bool> {
        let frame = self.pos.get(id).frame;
        let mut mic = self.solvers[frame - 1].inductive_core();
        mic = self.mic(frame, mic, &[], mic_type)?;
        let (frame, mic) = match self.push_lemma(frame, mic.clone()) {
            Ok(pushed) => pushed,
            Err(stop) => {
                // Lemmas of the generalisation stand on this one (`mic_by_drop_var`).
                self.add_lemma(frame, mic, false, None);
                return Err(stop);
            }
        };
        self.pos.get_mut(id).push_to(frame);
        self.add_obligation(id);
        Ok(self.add_lemma(frame - 1, mic, false, Some(id)))
    }

    /// Blocks the obligations of the queue up to the current level. Each obligation that comes
    /// off the queue is held by this loop until its turn is done (`PoArena::release`), except
    /// the one of a failure, which the trace is built from.
    pub(crate) fn block(&mut self) -> R<BlockResult> {
        while let Some(id) = self.obligations.pop(self.level()) {
            let step = self.block_one(id);
            if !matches!(step, Ok(Some(BlockResult::Failure(_)))) {
                self.pos.release(id);
            }
            if let Some(done) = step? {
                return Ok(done);
            }
        }
        Ok(BlockResult::Success)
    }

    /// One obligation of the queue: `Some` when the run has its answer for this phase.
    fn block_one(&mut self, id: PoId) -> R<Option<BlockResult>> {
        let state = self.pos.get(id).state.to_vec();
        if self.intersects_init(&state)? {
            if self.localabs.is_none() || self.fault(Fault::LocalAbsTrustsCex) {
                return Ok(Some(BlockResult::Failure(id)));
            }
            // The path is one of the abstraction: a real counterexample, or a refinement.
            if self.check_cex_by_bmc(self.pos.get(id).depth)? {
                return Ok(Some(BlockResult::Failure(id)));
            }
            self.obligations.clear(&mut self.pos);
            self.frame.clear_po(&mut self.pos);
            return Ok(None);
        }
        let po_frame = self.pos.get(id).frame;
        assert!(
            po_frame > 0,
            "an obligation at frame 0 has no initial state"
        );
        if let Some(bf) = self
            .frame
            .trivial_contained(Some(po_frame), &self.pos.get(id).state.clone())
        {
            if let FrameAt::Delta(bf) = bf {
                self.pos.get_mut(id).push_to(bf + 1);
                self.add_obligation(id);
            }
            return Ok(None);
        }
        self.pos.get_mut(id).bump_act();
        if self.cfg.drop_po && self.pos.get(id).act > 20.0 {
            return Ok(None);
        }
        if self.blocked(po_frame, &state, false, Vec::new())? {
            let mic_type = if self.cfg.dynamic {
                self.dynamic_mic_type(id)
            } else {
                MicType::from_config(&self.cfg)
            };
            if self.generalize(id, mic_type)? {
                return Ok(Some(BlockResult::Proved));
            }
        } else {
            let (model, inputs) = self.get_pred(po_frame, true)?;
            let depth = self.pos.get(id).depth + 1;
            let po = ProofObligation::new(
                po_frame - 1,
                LitOrdVec::new(model),
                InputBits::from_lits(&self.ctx.inputs, &inputs),
                depth,
                Some(id),
            );
            let new = self.pos.alloc(po);
            self.add_obligation(new);
            self.pos.release(new);
            self.add_obligation(id);
        }
        Ok(None)
    }

    /// The generalisation of dynamic IC3: how hard to look for counterexamples to
    /// generalisation follows the activity of the successor obligation.
    fn dynamic_mic_type(&self, id: PoId) -> MicType {
        const CTG_THRESHOLD: f64 = 10.0;
        const EXCTG_THRESHOLD: f64 = 40.0;
        let Some(next) = self.pos.get(id).next else {
            return MicType::DropVar(DropVarParameter::default());
        };
        let act = self.pos.get(next).act;
        let (limit, max, level) = if act >= EXCTG_THRESHOLD {
            #[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
            let limit = ((act - EXCTG_THRESHOLD).powf(0.45) * 2.0 + 5.0).round() as usize;
            (limit, 5, 1)
        } else if act >= CTG_THRESHOLD {
            #[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
            let max = (act - CTG_THRESHOLD) as usize / 10 + 2;
            (1, max, 1)
        } else {
            (0, 0, 0)
        };
        MicType::DropVar(DropVarParameter::new(limit, max, level))
    }

    /// Blocks `lemma` at `frame` by blocking its predecessors one level down, as far as
    /// `parameter.limit` queries allow. Used by the generalisation.
    fn trivial_block_rec(
        &mut self,
        frame: usize,
        lemma: &[Lit],
        constraint: &[Vec<Lit>],
        limit: &mut usize,
        parameter: DropVarParameter,
    ) -> R<bool> {
        if frame == 0 {
            return Ok(false);
        }
        if self.intersects_init(lemma)? {
            return Ok(false);
        }
        if *limit == 0 {
            return Ok(false);
        }
        *limit -= 1;
        loop {
            if self.blocked(frame, lemma, true, constraint.to_vec())? {
                let mut mic = self.solvers[frame - 1].inductive_core();
                mic = self.mic(frame, mic, constraint, MicType::DropVar(parameter))?;
                let (frame, mic) = self.push_lemma(frame, mic)?;
                self.add_lemma(frame - 1, mic, false, None);
                return Ok(true);
            }
            if *limit == 0 {
                return Ok(false);
            }
            let model = self.get_pred(frame, false)?.0;
            if !self.trivial_block_rec(frame - 1, &model, constraint, limit, parameter)? {
                return Ok(false);
            }
        }
    }

    pub(crate) fn trivial_block(
        &mut self,
        frame: usize,
        lemma: &[Lit],
        constraint: &[Vec<Lit>],
        parameter: DropVarParameter,
    ) -> R<bool> {
        let mut limit = parameter.limit;
        self.trivial_block_rec(frame, lemma, constraint, &mut limit, parameter)
    }
}
