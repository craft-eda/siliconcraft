//! The minimal inductive clause: dropping the literals of a cube one by one (`down`), with
//! counterexamples to generalisation (`ctg_down`).
//!
//! Source: `src/ic3/mic.rs` of rIC3 (BSD-3-Clause, see `LICENSE-RIC3`). Differences: the
//! test for the initial states is a call of `intersects_init`. With a solver that cannot free a
//! variable of its model (`ModelSource::flips`) the literals of a counterexample state are all
//! those of the cube that are true in the model.

use std::collections::BTreeSet;

use sc_sat::{Lit, SatSolver};

use crate::config::{Config, Fault};
use crate::ic3::Ic3;
use crate::litvec::LitOrdVec;
use crate::solver::R;

#[derive(Clone, Copy, Debug, Default)]
pub(crate) struct DropVarParameter {
    pub(crate) limit: usize,
    max: usize,
    level: usize,
}

impl DropVarParameter {
    pub(crate) fn new(limit: usize, max: usize, level: usize) -> Self {
        Self { limit, max, level }
    }

    fn sub_level(self) -> Self {
        Self {
            limit: self.limit,
            max: self.max,
            level: self.level.saturating_sub(1),
        }
    }
}

#[derive(Clone, Copy, Debug)]
pub(crate) enum MicType {
    DropVar(DropVarParameter),
}

impl MicType {
    pub(crate) fn from_config(cfg: &Config) -> Self {
        let p = if cfg.ctg {
            DropVarParameter {
                limit: cfg.ctg_limit,
                max: cfg.ctg_max,
                level: 1,
            }
        } else {
            DropVarParameter::default()
        };
        MicType::DropVar(p)
    }
}

impl<S: SatSolver + 'static> Ic3<S> {
    /// The cube has an initial state, unless a planted mistake says it has not.
    fn cube_hits_init(&mut self, cube: &[Lit]) -> R<bool> {
        if self.fault(Fault::NoInitCheckInMic) {
            return Ok(false);
        }
        self.intersects_init(cube)
    }

    /// The frame that the generalisation asks, unless a planted mistake asks frame 1.
    fn query_frame(&self, frame: usize) -> usize {
        if self.fault(Fault::GeneraliseAtWrongFrame) {
            1
        } else {
            frame
        }
    }

    fn down(
        &mut self,
        frame: usize,
        cube: &[Lit],
        keep: &BTreeSet<Lit>,
        full: &[Lit],
        constraint: &[Vec<Lit>],
        cex: &mut Vec<(LitOrdVec, LitOrdVec)>,
    ) -> R<Option<Vec<Lit>>> {
        let mut cube = cube.to_vec();
        self.statistic.num_down += 1;
        loop {
            if self.cube_hits_init(&cube)? {
                return Ok(None);
            }
            let lemma = LitOrdVec::new(cube.clone());
            if cex
                .iter()
                .any(|(s, t)| !lemma.subsume(s) && lemma.subsume(t))
            {
                return Ok(None);
            }
            self.statistic.num_down_sat += 1;
            if self.fault(Fault::GeneraliseWithoutRelativeCheck) {
                return Ok(Some(cube));
            }
            let qf = self.query_frame(frame);
            if self.blocked(qf, &cube, true, constraint.to_vec())? {
                return Ok(Some(self.solvers[qf - 1].inductive_core()));
            }
            let ctx = &self.ctx;
            let solver = &mut self.solvers[qf - 1];
            let flips = solver.flips();
            let mut ret = false;
            let mut cube_new = Vec::new();
            for &lit in &cube {
                let is_true = solver.sat_value(lit) == Some(true);
                if keep.contains(&lit) {
                    if is_true {
                        cube_new.push(lit);
                    } else {
                        ret = true;
                        break;
                    }
                } else if is_true && !solver.flip_to_none(lit.var()) {
                    cube_new.push(lit);
                }
            }
            cube = cube_new;
            let mut s = Vec::new();
            let mut t = Vec::new();
            for &l in full {
                if flips {
                    // A literal of the counterexample state is one that the model can free.
                    if let Some(v) = solver.sat_value(l)
                        && solver.flip_to_none(l.var())
                    {
                        s.push(if v { l } else { !l });
                    }
                    if let Some(v) = solver.sat_value(ctx.next(l)) {
                        t.push(if v { l } else { !l });
                    }
                } else {
                    s.push(if solver.sat_value(l) == Some(true) {
                        l
                    } else {
                        !l
                    });
                    t.push(if solver.sat_value(ctx.next(l)) == Some(true) {
                        l
                    } else {
                        !l
                    });
                }
            }
            cex.push((LitOrdVec::new(s), LitOrdVec::new(t)));
            if ret {
                return Ok(None);
            }
        }
    }

    fn ctg_down(
        &mut self,
        frame: usize,
        cube: &[Lit],
        keep: &BTreeSet<Lit>,
        full: &[Lit],
        parameter: DropVarParameter,
    ) -> R<Option<Vec<Lit>>> {
        let mut cube = cube.to_vec();
        self.statistic.num_down += 1;
        let mut ctg = 0;
        loop {
            if self.cube_hits_init(&cube)? {
                return Ok(None);
            }
            self.statistic.num_down_sat += 1;
            if self.fault(Fault::GeneraliseWithoutRelativeCheck) {
                return Ok(Some(cube));
            }
            let qf = self.query_frame(frame);
            if self.blocked(qf, &cube, true, Vec::new())? {
                return Ok(Some(self.solvers[qf - 1].inductive_core()));
            }
            for lit in &cube {
                if keep.contains(lit) && self.solvers[qf - 1].sat_value(*lit) != Some(true) {
                    return Ok(None);
                }
            }
            let (model, _) = self.get_pred(qf, false)?;
            let cex_set: BTreeSet<Lit> = model.iter().copied().collect();
            if ctg < parameter.max
                && frame > 1
                && !self.intersects_init(&model)?
                && self.trivial_block(
                    frame - 1,
                    &model,
                    &[crate::litvec::negated(full)],
                    parameter.sub_level(),
                )?
            {
                ctg += 1;
                continue;
            }
            ctg = 0;
            let mut cube_new = Vec::new();
            for &lit in &cube {
                if cex_set.contains(&lit) {
                    cube_new.push(lit);
                } else if keep.contains(&lit) {
                    return Ok(None);
                }
            }
            cube = cube_new;
        }
    }

    /// The cube after a successful drop, in the order of `cube`, and the position to go on at:
    /// the first literal of the new cube that was not seen before.
    fn handle_down_success(cube: &[Lit], i: usize, new_cube: &[Lit]) -> (Vec<Lit>, usize) {
        let new_cube: Vec<Lit> = cube
            .iter()
            .copied()
            .filter(|l| new_cube.contains(l))
            .collect();
        let new_i = new_cube
            .iter()
            .position(|l| !cube[0..i].contains(l))
            .unwrap_or(new_cube.len());
        (new_cube, new_i)
    }

    fn set_cube_domain(&mut self, frame: usize, cube: &[Lit]) {
        let mut lits = self.ctx.lits_next(cube);
        lits.extend_from_slice(cube);
        self.solvers[frame - 1].set_domain(&lits);
    }

    fn mic_by_drop_var(
        &mut self,
        frame: usize,
        mut cube: Vec<Lit>,
        constraint: &[Vec<Lit>],
        parameter: DropVarParameter,
    ) -> R<Vec<Lit>> {
        if parameter.level == 0 {
            self.set_cube_domain(frame, &cube);
        }
        self.statistic.num_mic += 1;
        let mut cex = Vec::new();
        if self.rng.chance(0.2) {
            self.rng.shuffle(&mut cube);
        } else {
            self.activity.sort_by_activity(&self.ctx, &mut cube, true);
        }
        if self.cfg.parent_lemma
            && let Some(parent) = self.frame.parent_lemma(&cube, frame)
        {
            cube.sort_by_key(|x| parent.as_lits().contains(x));
        }
        let mut keep = BTreeSet::new();
        let mut i = 0;
        let res = loop {
            if i >= cube.len() {
                break Ok(());
            }
            if keep.contains(&cube[i]) {
                i += 1;
                continue;
            }
            let mut removed_cube = cube.clone();
            removed_cube.remove(i);
            let mic = if parameter.level == 0 {
                self.down(frame, &removed_cube, &keep, &cube, constraint, &mut cex)
            } else {
                self.ctg_down(frame, &removed_cube, &keep, &cube, parameter)
            };
            match mic {
                Err(e) => break Err(e),
                Ok(Some(new_cube)) => {
                    self.statistic.mic_drop_success += 1;
                    (cube, i) = Self::handle_down_success(&cube, i, &new_cube);
                    if parameter.level == 0 {
                        self.solvers[frame - 1].unset_domain();
                        self.set_cube_domain(frame, &cube);
                    }
                }
                Ok(None) => {
                    self.statistic.mic_drop_fail += 1;
                    keep.insert(cube[i]);
                    i += 1;
                }
            }
        };
        if parameter.level == 0 {
            self.solvers[frame - 1].unset_domain();
        }
        if let Err(stop) = res {
            // The lemmas that blocked the counterexamples to generalisation were found with the
            // clause of a cube that is at least this one (`ctg_down`). They are inductive to the
            // frame below only with a lemma that has this clause, and a later call of `check`
            // goes on with them: the cube as it is becomes that lemma.
            if parameter.level > 0 {
                self.add_lemma(frame, cube, false, None);
            }
            return Err(stop);
        }
        self.activity.bump_cube_activity(&self.ctx, &cube);
        Ok(cube)
    }

    pub(crate) fn mic(
        &mut self,
        frame: usize,
        cube: Vec<Lit>,
        constraint: &[Vec<Lit>],
        mic_type: MicType,
    ) -> R<Vec<Lit>> {
        match mic_type {
            MicType::DropVar(parameter) => self.mic_by_drop_var(frame, cube, constraint, parameter),
        }
    }
}
