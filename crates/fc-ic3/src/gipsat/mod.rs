//! GipSAT: the SAT solver of rIC3 for the queries of IC3 on a transition system.
//!
//! Source: `src/gipsat/` of rIC3 (BSD-3-Clause, commit `2c23284`, see `LICENSE-RIC3`), with the
//! parts of `deps/logicrs` and `deps/giputils` that it needs. One file for each file there:
//!
//! | here | rIC3 |
//! |---|---|
//! | `mod.rs` | `src/gipsat/mod.rs` (`DagCnfSolver`) |
//! | `ts.rs` | `src/gipsat/ts.rs` (`TranSysSolver`) |
//! | `domain.rs` | `src/gipsat/domain.rs` |
//! | `cdb.rs` | `src/gipsat/cdb.rs` |
//! | `propagate.rs` | `src/gipsat/propagate.rs`, in the form before commit 0f3f08334 |
//! | `search.rs`, `analyze.rs`, `simplify.rs`, `eq.rs`, `vsids.rs`, `statistic.rs` | the same names |
//! | `lit.rs`, `lbool.rs`, `utils.rs`, `litvec.rs`, `dagcnf.rs` | `deps/logicrs/src` |
//!
//! The layout of the data is that of the original: the clauses in one arena of words, two
//! watchers for each clause, the decisions from a bucket queue, the domain as the cone of the
//! query through the dependencies of the DAG, the temporary clauses of a call (the constraint)
//! with one shared activation variable that is the last variable of the solver, the phase
//! saved, the restarts of Luby, the learnt clauses reduced by activity, and a simplification
//! every 100 calls. Where Rust forbids the original (pointers, unchecked access, arrays that
//! alias) the access is checked and the arrays are split by field. Not ported: the random
//! seed (`set_rseed`, the stream is that of the crate), the solving with a limit of restarts
//! that the preprocessing of rIC3 uses, and the queries `imply`, `assert_value`,
//! `sat_value_bitvet` and `sat_value_iter`, which no engine call reaches. What the original
//! does with a clock does not exist here.

#![allow(
    clippy::cast_possible_truncation,
    clippy::cast_sign_loss,
    clippy::cast_precision_loss,
    clippy::cast_lossless,
    clippy::inline_always,
    clippy::similar_names,
    clippy::many_single_char_names,
    clippy::too_many_lines,
    clippy::needless_pass_by_value,
    clippy::struct_field_names,
    clippy::module_name_repetitions,
    clippy::doc_markdown,
    clippy::missing_panics_doc,
    clippy::must_use_candidate,
    clippy::if_not_else,
    clippy::struct_excessive_bools,
    clippy::return_self_not_must_use,
    reason = "the code is that of rIC3 in the checked form; the counts are far below 2^32"
)]

mod analyze;
mod cdb;
mod dagcnf;
mod domain;
mod eq;
mod lbool;
mod lit;
mod litvec;
mod propagate;
mod search;
mod simplify;
mod statistic;
#[cfg(test)]
mod tests;
mod ts;
mod utils;
mod vsids;

use std::rc::Rc;

use sc_kernel::Job;

use crate::utils::Rng;

use analyze::Analyze;
use cdb::{CREF_NONE, CRef, ClauseDB, ClauseKind};
pub(crate) use dagcnf::DagCnf;
use domain::Domain;
use eq::Eqc;
use lbool::{Lbool, VarAssign};
pub(crate) use lit::{Lit, Var};
use propagate::Watchers;
use simplify::Simplify;
pub(crate) use statistic::SolverStatistic;
pub(crate) use ts::{GipModel, Numbering, TranSysSolver};
use utils::{LitSet, VarMap};
use vsids::Vsids;

#[derive(Clone)]
pub(crate) struct DagCnfSolver {
    cdb: ClauseDB,
    watchers: Watchers,
    value: VarAssign,
    trail: Vec<Lit>,
    pos_in_trail: Vec<u32>,
    level: VarMap<u32>,
    reason: VarMap<CRef>,
    propagated: u32,
    vsids: Vsids,
    phase_saving: VarMap<Lbool>,
    analyze: Analyze,
    simplify: Simplify,
    eqc: Eqc,
    unsat_core: LitSet,
    domain: Domain,
    temporary_domain: bool,
    prepared_vsids: bool,
    constrain_act: Var,
    dc: Rc<DagCnf>,
    trivial_unsat: bool,
    rng: Rng,
    cfg: Config,
    assump: Vec<Lit>,
    constraint: Vec<Vec<Lit>>,
    statistic: SolverStatistic,
    /// The most conflicts of the call that is running, and the conflicts when it began.
    conflict_limit: Option<u64>,
    call_conflicts: u64,
    /// The last call was stopped by its limit or by the job.
    stopped: bool,
    cancel: Option<Job>,
    /// The planted mistake `Fault::DomainMissesRegisters`: the variables that a domain leaves
    /// out, whatever their cone.
    hidden: Option<VarMap<bool>>,
    /// A planted mistake of the search, for the tests of the solver.
    #[cfg(test)]
    mistake: tests::Mistake,
    /// Steps of the search that a test allows: a planted mistake may make it loop.
    #[cfg(test)]
    fuel: u64,
}

#[derive(Debug, Clone)]
pub(crate) struct Config {
    pub(crate) phase_saving: bool,
    /// The simplification runs when more than this many calls were made since the last one.
    pub(crate) simplify_calls: usize,
    /// The subsumption runs when more than this many lemmas came since the last one.
    pub(crate) subsume_lemmas: usize,
    /// A call begins with a reduction when it has more learnt clauses than the clauses of the
    /// circuit over this number.
    pub(crate) reduce_share: usize,
    /// The arena is collected when the wasted words times this are more than its length.
    pub(crate) collect_share: usize,
    /// The conflicts of the first run of the search; the others are its multiples (Luby).
    pub(crate) restart_conflicts: f64,
}

impl Default for Config {
    fn default() -> Self {
        Self {
            phase_saving: true,
            simplify_calls: 100,
            subsume_lemmas: 1000,
            reduce_share: 15,
            collect_share: 3,
            restart_conflicts: 100.0,
        }
    }
}

impl DagCnfSolver {
    pub(crate) fn new(dc: &Rc<DagCnf>) -> Self {
        let constrain_act = Var::CONST;
        let mut solver = Self {
            dc: dc.clone(),
            cdb: ClauseDB::default(),
            watchers: Watchers::default(),
            value: VarAssign::new_with(constrain_act),
            trail: Vec::new(),
            pos_in_trail: Vec::new(),
            level: VarMap::new(),
            reason: VarMap::new(),
            propagated: 0,
            vsids: Vsids::default(),
            phase_saving: VarMap::new(),
            analyze: Analyze::default(),
            simplify: Simplify::default(),
            eqc: Eqc::default(),
            unsat_core: LitSet::default(),
            domain: Domain::new(),
            temporary_domain: false,
            prepared_vsids: false,
            constrain_act,
            assump: Vec::new(),
            constraint: Vec::new(),
            statistic: SolverStatistic::default(),
            trivial_unsat: false,
            rng: Rng::new(0),
            cfg: Config::default(),
            conflict_limit: None,
            call_conflicts: 0,
            stopped: false,
            cancel: None,
            hidden: None,
            #[cfg(test)]
            mistake: tests::Mistake::None,
            #[cfg(test)]
            fuel: 30_000_000,
        };
        solver.level.extend_to(constrain_act);
        solver.reason.extend_to(constrain_act);
        while solver.num_var() < solver.dc.num_var() {
            solver.new_var();
        }
        let dc = solver.dc.clone();
        for cls in dc.clause() {
            solver.add_clause_inner(cls, ClauseKind::Trans);
        }
        assert_eq!(solver.propagate(), CREF_NONE);
        solver
    }

    /// The limit of conflicts of each call, and the job that may cancel it.
    pub(crate) fn set_limit(&mut self, conflicts: Option<u64>, cancel: Option<Job>) {
        self.conflict_limit = conflicts;
        self.cancel = cancel;
    }

    /// A planted mistake: the variables marked in `hidden` are never in the domain of a call.
    pub(crate) fn hide_from_domain(&mut self, hidden: VarMap<bool>) {
        self.hidden = Some(hidden);
    }

    /// The variables of the circuit in the domain of the next calls (not the variable that
    /// the temporary clauses use).
    pub(crate) fn domain_vars(&self) -> impl Iterator<Item = Var> + '_ {
        self.domain.iter().filter(|v| v.idx() < self.dc.num_var())
    }

    /// Whether the last call ended at its limit of conflicts or by the job.
    pub(crate) fn stopped(&self) -> bool {
        self.stopped
    }

    fn simplify_clause(&mut self, clause: &[Lit]) -> Option<Vec<Lit>> {
        assert_eq!(self.highest_level(), 0);
        let mut clause = clause.to_vec();
        clause.sort_unstable();
        let clause = litvec::ordered_simp(clause, &self.value)?;
        if clause.is_empty() {
            self.trivial_unsat = true;
            return None;
        }
        Some(clause)
    }

    pub(crate) fn add_clause_inner(&mut self, clause: &[Lit], mut kind: ClauseKind) -> CRef {
        if let Some(clause) = self.simplify_clause(clause) {
            if clause.iter().any(|l| l.var() == self.constrain_act) {
                kind = ClauseKind::Temporary;
            }
            if clause.len() == 1 {
                assert_ne!(clause[0].var(), self.constrain_act);
                // `ordered_simp` leaves only literals that have no value.
                debug_assert!(self.value.v(clause[0]).is_none());
                self.assign(clause[0], CREF_NONE);
                if self.propagate() != CREF_NONE {
                    self.trivial_unsat = true;
                }
                CREF_NONE
            } else {
                self.attach_clause(&clause, kind)
            }
        } else {
            CREF_NONE
        }
    }

    #[allow(
        dead_code,
        reason = "rIC3 calls it from the preprocessing; the tests do"
    )]
    pub(crate) fn add_eq(&mut self, x: Lit, y: Lit) {
        self.eqc.add_eq(x, y);
    }

    fn reset(&mut self) {
        self.backtrack(0, false);
        self.clean_temporary();
        self.prepared_vsids = false;
        self.domain.reset();
        assert!(!self.temporary_domain);
    }

    fn new_round(
        &mut self,
        domain: impl Iterator<Item = Var>,
        constraint: Vec<Vec<Lit>>,
        bucket: bool,
    ) -> bool {
        self.backtrack(0, self.temporary_domain);
        self.clean_temporary();
        self.prepared_vsids = false;

        for mut c in constraint {
            c.push(!self.constrain_act.lit());
            if let Some(c) = self.simplify_clause(&c) {
                assert_ne!(c.len(), 0);
                if c.len() == 1 {
                    return false;
                }
                self.add_clause_inner(&c, ClauseKind::Temporary);
            }
        }

        if !self.temporary_domain {
            self.domain.enable_local(domain, &self.dc);
            self.hide();
            assert!(!self.domain.has(self.constrain_act));
            self.domain.insert(self.constrain_act);
            if bucket {
                self.vsids.enable_bucket = true;
                self.vsids.bucket.clear();
            } else {
                self.vsids.enable_bucket = false;
                self.vsids.heap.clear();
            }
        }
        self.statistic.avg_decide_var +=
            f64::from(self.domain.len()) / (self.dc.num_var() - self.trail.len()) as f64;
        true
    }

    /// One call. `None` when the limit of restarts, the limit of conflicts or the job stopped
    /// it.
    pub(crate) fn solve_with_param(
        &mut self,
        assump: &[Lit],
        constraint: Vec<Vec<Lit>>,
        domain: impl Iterator<Item = Var>,
        limit: Option<usize>,
    ) -> Option<bool> {
        self.assump = assump.to_vec();
        self.constraint.clone_from(&constraint);
        self.stopped = false;
        self.call_conflicts = self.statistic.conflicts;
        if self.trivial_unsat {
            self.unsat_core.clear();
            return Some(false);
        }
        self.statistic.num_solve += 1;
        if self.propagate() != CREF_NONE {
            self.trivial_unsat = true;
            self.unsat_core.clear();
            return Some(false);
        }
        let assumption;
        let assump = if constraint.is_empty() {
            assert!(self.new_round(
                domain.chain(assump.iter().map(|l| l.var())),
                Vec::new(),
                true
            ));
            assump
        } else {
            let mut a = vec![self.constrain_act.lit()];
            a.extend_from_slice(assump);
            assumption = a;
            let cc: Vec<Lit> = constraint.iter().flatten().copied().collect();
            if !self.new_round(
                domain.chain(assump.iter().chain(cc.iter()).map(|l| l.var())),
                constraint,
                true,
            ) {
                self.unsat_core.clear();
                return Some(false);
            }
            &assumption[..]
        };
        self.clean_learnt(true);
        self.simplify();
        self.search_with_restart(assump, limit)
    }

    /// Solves under `assumps` and, for this call only, the clauses of `constraint`.
    pub(crate) fn solve_with_constraint(
        &mut self,
        assumps: &[Lit],
        constraint: Vec<Vec<Lit>>,
    ) -> Option<bool> {
        self.solve_with_param(assumps, constraint, std::iter::empty(), None)
    }

    pub(crate) fn statistic(&self) -> &SolverStatistic {
        &self.statistic
    }

    /// The assumptions that the premise needs to imply the consequent: the literals of
    /// `premise` that are in the core of the call with `consequent` as a clause. `None` when the
    /// call is satisfiable, or stopped by its limit.
    pub(crate) fn minimal_premise(
        &mut self,
        assump: &[Lit],
        premise: &[Lit],
        consequent: &[Lit],
    ) -> Option<Vec<Lit>> {
        let assump: Vec<Lit> = assump.iter().chain(premise.iter()).copied().collect();
        if self.solve_with_constraint(&assump, vec![consequent.to_vec()])? {
            return None;
        }
        Some(
            premise
                .iter()
                .filter(|l| self.unsat_has(**l))
                .copied()
                .collect(),
        )
    }

    pub(crate) fn new_var(&mut self) -> Var {
        self.reset();
        let v = self.constrain_act;
        let var = Var::new(self.num_var() + 1);
        self.value.extend_to(var);
        self.level.extend_to(var);
        self.reason.extend_to(var);
        self.watchers.extend_to(var);
        self.vsids.extend_to(var);
        self.phase_saving.extend_to(var);
        self.eqc.extend_to(var);
        self.analyze.extend_to(var);
        self.unsat_core.extend_to(var);
        self.domain.extend_to(var);
        self.constrain_act = var;
        v
    }

    pub(crate) fn num_var(&self) -> usize {
        self.constrain_act.idx()
    }

    /// Adds a lemma: a clause that holds for every later call.
    pub(crate) fn add_clause(&mut self, clause: &[Lit]) {
        self.reset();
        for l in clause {
            self.add_domain(l.var(), true);
        }
        self.add_clause_inner(clause, ClauseKind::Lemma);
    }

    #[inline]
    pub(crate) fn sat_value(&self, lit: Lit) -> Option<bool> {
        self.value.v(lit).to_option()
    }

    #[inline]
    pub(crate) fn unsat_has(&self, lit: Lit) -> bool {
        self.unsat_core.has(lit)
    }

    #[inline]
    pub(crate) fn flip_to_none(&mut self, var: Var) -> bool {
        self.flip_to_none_inner(var)
    }
}
