//! Propagation of the lemmas to the next frame, and to the infinite frame.
//!
//! Source: `src/ic3/propagate.rs` of rIC3 (BSD-3-Clause, see `LICENSE-RIC3`).

use sc_sat::{Lit, SatSolver};

use crate::config::Fault;
use crate::frame::FrameLemma;
use crate::ic3::Ic3;
use crate::litvec::{LitOrdVec, negated};
use crate::mic::{DropVarParameter, MicType};
use crate::proofoblig::PoId;
use crate::solver::{Base, R};

impl<S: SatSolver + 'static> Ic3<S> {
    /// Pushes the lemmas of each frame from `from` (by default the lowest frame with a lemma
    /// that changed) as far as they go. True when a frame is empty afterwards: the frames from
    /// there on are an inductive invariant.
    pub(crate) fn propagate(&mut self, from: Option<usize>) -> R<bool> {
        let level = self.level();
        let from = from.unwrap_or(self.frame.early).max(1);
        for frame_idx in from..level {
            let mut frame = self.frame.frames[frame_idx].clone();
            frame.sort_by_key(|x| x.lemma.len());
            // The copies hold the obligations of the lemmas while the lemmas move.
            let held = self.hold_lemmas(&frame);
            let done = self.propagate_frame(frame_idx, &frame);
            self.release_all(held);
            if done? {
                return Ok(true);
            }
            let empty = if self.fault(Fault::EarlyConvergence) {
                self.frame.frames[frame_idx].len() <= 1
            } else {
                self.frame.frames[frame_idx].is_empty()
            };
            if empty {
                return Ok(true);
            }
        }
        self.frame.early = self.level();
        Ok(false)
    }

    /// Tries to push each lemma of the copy `frame` of frame `frame_idx` to the next frame.
    /// True when a lemma found on the way makes a frame empty.
    fn propagate_frame(&mut self, frame_idx: usize, frame: &[FrameLemma]) -> R<bool> {
        for lemma in frame {
            if self.frame.frames[frame_idx]
                .iter()
                .all(|l| l.lemma != lemma.lemma)
            {
                continue;
            }
            for ctp in 0..3 {
                let pushed = if self.fault(Fault::PushWithoutCheck) {
                    true
                } else {
                    self.blocked(frame_idx + 1, lemma.lemma.as_lits(), false, Vec::new())?
                };
                if pushed {
                    let core = if self.fault(Fault::PushWithoutCheck) {
                        lemma.lemma.to_vec()
                    } else {
                        self.solvers[frame_idx].inductive_core()
                    };
                    if let Some(po) = lemma.po
                        && self.pos.get(po).frame < frame_idx + 2
                        && self.obligations.remove(&mut self.pos, po)
                    {
                        self.pos.get_mut(po).push_to(frame_idx + 2);
                        self.obligations.add(&mut self.pos, po);
                    }
                    self.add_lemma(frame_idx + 1, core, true, lemma.po);
                    if ctp > 0 {
                        self.statistic.ctp_success += 1;
                    }
                    break;
                }
                if !self.cfg.ctp {
                    break;
                }
                let (ctp_state, _) = self.get_pred(frame_idx + 1, false)?;
                if !self.intersects_init(&ctp_state)?
                    && self.solvers[frame_idx - 1].inductive(&ctp_state, true)?
                {
                    let core = self.solvers[frame_idx - 1].inductive_core();
                    let mic = self.mic(
                        frame_idx,
                        core,
                        &[],
                        MicType::DropVar(DropVarParameter::default()),
                    )?;
                    if self.add_lemma(frame_idx, mic, false, None) {
                        return Ok(true);
                    }
                } else {
                    break;
                }
            }
        }
        Ok(false)
    }

    /// One more holder for the obligation of each lemma of `lemmas`; the ids, to give back.
    fn hold_lemmas(&mut self, lemmas: &[FrameLemma]) -> Vec<PoId> {
        let held: Vec<PoId> = lemmas.iter().filter_map(|l| l.po).collect();
        for &po in &held {
            self.pos.retain(po);
        }
        held
    }

    fn release_all(&mut self, held: Vec<PoId>) {
        for po in held {
            self.pos.release(po);
        }
    }

    /// The lifted state of the last model of the infinite solver, that goes into `lemma`.
    fn inf_ctp(&mut self, lemma: &[Lit]) -> R<Vec<Lit>> {
        let mut target = self.ctx.lits_next(lemma);
        target.extend_from_slice(&self.ctx.assumptions);
        let (ctp, _) = self
            .lift
            .lift(&mut *self.inf_solver, &target, &mut |i, _| i == 0)?;
        Ok(ctp)
    }

    /// Moves lemmas of the last frame that are inductive with the infinite frame alone to it. A
    /// lemma that is not may need another one: the counterexample is lifted, a lemma that
    /// excludes it is tried first, and so on. The lemmas that wait for the one under trial are on
    /// a stack of their own, since a chain can be as long as the frame.
    pub(crate) fn propagate_to_inf(&mut self) -> R<()> {
        let mut lastf: Vec<FrameLemma> = self.frame.last().to_vec();
        self.rng.shuffle(&mut lastf);
        // The copies hold the obligations of the lemmas while the lemmas move.
        let held = self.hold_lemmas(&lastf);
        let done = self.move_to_inf(lastf);
        self.release_all(held);
        done
    }

    fn move_to_inf(&mut self, mut lastf: Vec<FrameLemma>) -> R<()> {
        while let Some(lemma) = lastf.pop() {
            let mut waiting = vec![lemma];
            while let Some(lemma) = waiting.last() {
                if self.inf_solver.inductive(lemma.lemma.as_lits(), true)? {
                    if let Some(po) = lemma.po {
                        self.obligations.remove(&mut self.pos, po);
                    }
                    self.add_inf_lemma(lemma.lemma.to_vec());
                    waiting.pop();
                    continue;
                }
                let ctp = LitOrdVec::new(self.inf_ctp(lemma.lemma.as_lits())?);
                match lastf.iter().position(|l| l.lemma.subsume(&ctp)) {
                    Some(needed) => waiting.push(lastf.swap_remove(needed)),
                    // Nothing excludes the state: no lemma that waits can move.
                    None => waiting.clear(),
                }
            }
        }
        Ok(())
    }

    /// The largest subset of the lemmas of the last frame that is inductive together with the
    /// infinite frame, found by removing what is not, at most seven times.
    pub(crate) fn propagate_to_inf2(&mut self) -> R<()> {
        const ITER_MAX: usize = 7;
        let mut cand: Vec<Vec<Lit>> = self.frame.last().iter().map(|l| l.lemma.to_vec()).collect();
        if cand.is_empty() {
            return Ok(());
        }
        for k in 0..=ITER_MAX {
            if k == ITER_MAX {
                return Ok(());
            }
            let mut clauses: Vec<Vec<Lit>> = self
                .frame
                .inf
                .iter()
                .map(|i| negated(i.lemma.as_lits()))
                .collect();
            clauses.extend(cand.iter().map(|c| negated(c)));
            let mut slv = self
                .sh
                .frame_solver(&self.ctx, Base::Plain, clauses, true)?;
            let mut new_cand = Vec::new();
            for c in &cand {
                if slv.inductive(c, false)? {
                    new_cand.push(c.clone());
                }
            }
            if new_cand.len() == cand.len() {
                break;
            }
            cand = new_cand;
        }
        for c in cand {
            self.add_inf_lemma(c);
        }
        Ok(())
    }
}
