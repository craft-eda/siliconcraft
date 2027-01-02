//! The frames: the lemmas of each delta frame and of the infinite frame, and the one place that
//! adds a lemma.
//!
//! Source: `src/ic3/frame.rs` of rIC3 (BSD-3-Clause, see `LICENSE-RIC3`). A lemma is a cube
//! that holds in no state of the frame; its clause is the negation. Frame `i` holds the lemmas
//! that are not in frame `i + 1`, and the solver of frame `k` has the clauses of the frames
//! `k..` and of the infinite frame. Frame 0 holds the cubes that the initial values exclude,
//! and no solver of a frame above 0 has a clause of it.

use sc_sat::Lit;

use crate::config::Fault;
use crate::ctx::Ctx;
use crate::ic3::Ic3;
use crate::litvec::{LitOrdVec, lit_index, negated};
use crate::proofoblig::PoId;
use crate::solver::{R, Stop};

/// Where a lemma was found.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum FrameAt {
    Delta(usize),
    Inf,
}

#[derive(Clone)]
pub(crate) struct FrameLemma {
    pub(crate) lemma: LitOrdVec,
    pub(crate) po: Option<PoId>,
}

#[allow(clippy::struct_field_names, reason = "the names of rIC3")]
pub(crate) struct Frames {
    pub(crate) frames: Vec<Vec<FrameLemma>>,
    pub(crate) inf: Vec<FrameLemma>,
    pub(crate) early: usize,
    marks: Vec<bool>,
}

impl Frames {
    pub(crate) fn new(ctx: &Ctx) -> Self {
        Self {
            frames: Vec::new(),
            inf: Vec::new(),
            early: 1,
            marks: vec![false; ctx.num_vars as usize * 2 + 2],
        }
    }

    pub(crate) fn len(&self) -> usize {
        self.frames.len()
    }

    pub(crate) fn last(&self) -> &[FrameLemma] {
        self.frames.last().map_or(&[], Vec::as_slice)
    }

    pub(crate) fn extend(&mut self) {
        self.frames.push(Vec::new());
    }

    /// Whether an existing lemma of the frames from `frame` on, or of the infinite frame,
    /// subsumes `lemma`. With `frame` `None` only the infinite frame is searched. The result is
    /// the place of the lemma.
    pub(crate) fn trivial_contained(
        &mut self,
        frame: Option<usize>,
        lemma: &LitOrdVec,
    ) -> Option<FrameAt> {
        for &l in lemma.as_lits() {
            self.marks[lit_index(l)] = true;
        }
        let mut found = None;
        if let Some(frame) = frame {
            'outer: for (i, fi) in self.frames.iter().enumerate().skip(frame) {
                for fl in fi {
                    if fl.lemma.subsume_set(lemma, &self.marks) {
                        found = Some(FrameAt::Delta(i));
                        break 'outer;
                    }
                }
            }
        }
        if found.is_none() {
            for fl in &self.inf {
                if fl.lemma.subsume_set(lemma, &self.marks) {
                    found = Some(FrameAt::Inf);
                    break;
                }
            }
        }
        for &l in lemma.as_lits() {
            self.marks[lit_index(l)] = false;
        }
        found
    }

    /// The lemmas forget their obligations (the queue was cleared).
    pub(crate) fn clear_po(&mut self) {
        for f in &mut self.frames {
            for l in f {
                l.po = None;
            }
        }
    }

    /// The lemma of frame `frame - 1` that subsumes `lemma`, the parent of the lemma.
    pub(crate) fn parent_lemma(&self, lemma: &[Lit], frame: usize) -> Option<LitOrdVec> {
        if frame == 1 {
            return None;
        }
        let lemma = LitOrdVec::new(lemma.to_vec());
        self.frames[frame - 1]
            .iter()
            .find(|c| c.lemma.subsume(&lemma))
            .map(|c| c.lemma.clone())
    }
}

impl<S: sc_sat::SatSolver + 'static> Ic3<S> {
    /// Adds the lemma `lemma` (a cube that no state of the frame is in) at `frame`: removes the
    /// lemmas it subsumes, and the clause goes to the solvers below the frame that has an
    /// equal or smaller lemma. The result is true when a frame below `frame` is empty, which
    /// makes the frames from there an inductive invariant. Every lemma of the engine comes
    /// here.
    pub(crate) fn add_lemma(
        &mut self,
        frame: usize,
        lemma: Vec<Lit>,
        contained_check: bool,
        po: Option<PoId>,
    ) -> bool {
        let lemma = LitOrdVec::new(lemma);
        self.statistic.inn_lits += lemma
            .iter()
            .filter(|l| self.ctx.is_internal(l.var()))
            .count() as u64;
        if frame == 0 {
            // The cubes that the initial values exclude: the solver of frame 0 has them.
            self.frame.frames[0].push(FrameLemma { lemma, po });
            return false;
        }
        if contained_check && self.frame.trivial_contained(Some(frame), &lemma).is_some() {
            return false;
        }
        let mut begin = None;
        let mut inv_found = false;
        'fl: for i in (1..=frame).rev() {
            let mut j = 0;
            while j < self.frame.frames[i].len() {
                let l = &self.frame.frames[i][j];
                if begin.is_none() && l.lemma.subsume(&lemma) {
                    if l.lemma == lemma {
                        self.frame.frames[i].swap_remove(j);
                        let clause = negated(lemma.as_lits());
                        for k in i + 1..=frame {
                            self.solvers[k].add_clause(&clause);
                        }
                        self.pred_prop_lemma(frame, &clause);
                        self.frame.frames[frame].push(FrameLemma { lemma, po });
                        self.frame.early = self.frame.early.min(i + 1);
                        return self.frame.frames[i].is_empty();
                    }
                    begin = Some(i + 1);
                    break 'fl;
                }
                if lemma.subsume(&self.frame.frames[i][j].lemma) {
                    self.frame.frames[i].swap_remove(j);
                    continue;
                }
                j += 1;
            }
            if i != frame && self.frame.frames[i].is_empty() {
                inv_found = true;
            }
        }
        let clause = negated(lemma.as_lits());
        let begin = begin.unwrap_or(1);
        for i in begin..=frame {
            self.solvers[i].add_clause(&clause);
        }
        if self.fault(Fault::LemmaInFrameAbove) && frame + 1 < self.solvers.len() {
            // A planted mistake: the lemma is taken for a fact of the frame above.
            self.solvers[frame + 1].add_clause(&clause);
        }
        self.pred_prop_lemma(frame, &clause);
        self.frame.frames[frame].push(FrameLemma { lemma, po });
        self.frame.early = self.frame.early.min(begin);
        inv_found
    }

    /// Moves a lemma of the last frame to the infinite frame.
    pub(crate) fn add_inf_lemma(&mut self, lemma: Vec<Lit>) {
        let lemma = LitOrdVec::new(lemma);
        assert!(
            self.frame.trivial_contained(None, &lemma).is_none(),
            "a lemma of the infinite frame is added twice"
        );
        let Some(lastf) = self.frame.frames.last_mut() else {
            return;
        };
        let olen = lastf.len();
        lastf.retain(|l| l.lemma != lemma);
        assert_eq!(lastf.len() + 1, olen, "the lemma is not in the last frame");
        let clause = negated(lemma.as_lits());
        self.inf_clauses.push(clause.clone());
        self.inf_solver.add_clause(&clause);
        self.frame.inf.push(FrameLemma { lemma, po: None });
    }

    /// Takes a clause over registers that was found elsewhere (a lemma of another engine). It is
    /// taken as any lemma is: its cube must have no initial state and be relative inductive, and
    /// it goes to the highest frame that the queries allow. So every frame stays relative
    /// inductive to the one below, which a clause that is only true does not give, and a clause
    /// that is not true does no harm. The result is false when the clause is not taken: a literal
    /// is not over a register of the cone, a state after at most one cycle is outside the clause,
    /// a limit is reached, or the run has no frame above 0 yet. Every lemma that comes from
    /// outside comes here.
    ///
    /// # Errors
    ///
    /// `Ic3Error::Job` when the job stops a query.
    pub fn import_lemma(&mut self, clause: &[fc_ts::Lit]) -> Result<bool, crate::Ic3Error> {
        let mut cube = Vec::with_capacity(clause.len());
        for &l in clause {
            let sl = crate::ctx::sat_lit(l);
            if self.ctx.reg_index(sl.var()).is_none() {
                return Ok(false);
            }
            cube.push(!sl);
        }
        if self.frame.len() < 2 {
            return Ok(false);
        }
        match self.import_cube(&cube) {
            Ok(taken) => Ok(taken),
            Err(Stop::Limit) => Ok(false),
            Err(Stop::Job(d)) => Err(crate::Ic3Error::Job(d)),
            Err(Stop::Solver) => Err(crate::Ic3Error::SolverNotEmpty),
        }
    }

    fn import_cube(&mut self, cube: &[Lit]) -> R<bool> {
        if self.intersects_init(cube)? || !self.solvers[0].inductive(cube, true)? {
            return Ok(false);
        }
        let core = self.solvers[0].inductive_core();
        let (frame, cube) = self.push_lemma(1, core)?;
        self.add_lemma(frame - 1, cube, true, None);
        Ok(true)
    }

    /// The lemmas of the infinite frame and, from the first empty frame on, of the frames: the
    /// clauses of the invariant, as cubes.
    pub(crate) fn inner_invariant(&mut self) -> R<Vec<Vec<Lit>>> {
        let mut invariants: Vec<Vec<Lit>> =
            self.frame.inf.iter().map(|c| c.lemma.to_vec()).collect();
        if let Some(first) = (1..self.frame.len()).find(|&i| self.frame.frames[i].is_empty()) {
            for i in first..self.frame.len() {
                for c in &self.frame.frames[i] {
                    invariants.push(c.lemma.to_vec());
                }
            }
            Ok(invariants)
        } else {
            self.propagate_to_inf2()?;
            Ok(self.frame.inf.iter().map(|c| c.lemma.to_vec()).collect())
        }
    }
}
