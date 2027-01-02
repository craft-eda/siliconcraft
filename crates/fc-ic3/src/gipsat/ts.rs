//! The solver of one frame on GipSAT: the transition relation, the lemmas of the frame, and the
//! queries of IC3.
//!
//! Source: `src/gipsat/ts.rs` (`TranSysSolver`) of rIC3 (BSD-3-Clause, see `LICENSE-RIC3`).
//! The solver is a `DagCnfSolver` over the whole circuit of the cone, with the assumptions of the
//! system as unit clauses. Relative induction, the core and the temporary clause are those of the
//! original (`TsSolver` in `solver.rs`). Departures:
//!
//! - the literals of the engine are over the nodes of the system; the solver has its own dense
//!   numbers, in the order of the nodes (`Numbering`, one for the cone, shared by every solver),
//!   as the transition system of rIC3 is numbered. The translation is at the border of this file;
//! - the limits of the run (counted calls, conflicts, the job) are those of `Shared::gip_call`;
//! - the planted mistakes of the engine (`Fault::ExhaustedIsUnsat`, `DomainMissesRegisters`,
//!   `DomainCoreWithoutAssumptions`) are read here.

use std::rc::Rc;

use sc_sat::gates::Clauses;

use super::DagCnfSolver;
use super::dagcnf::DagCnf;
use super::lit::{Lit, Var};
use super::utils::VarMap;
use crate::ctx::Ctx;
use crate::domain::Gates;
use crate::heap::HeapParts;
use crate::solver::{Base, ModelSource, R, Shared, TsSolver};

/// `to_gip` of a node that has no variable in the solver.
const ABSENT: u32 = u32::MAX;

/// The variables of the solver for the nodes of a cone: the nodes that the cone has, in their
/// order, from 0 on.
#[derive(Clone)]
pub(crate) struct Numbering {
    to_gip: Vec<u32>,
    to_node: Vec<u32>,
}

impl Numbering {
    /// One variable for each node `n` with `used[n]`, and for the constant.
    pub(crate) fn new(used: &[bool], shares: bool) -> Self {
        let mut to_gip = vec![ABSENT; used.len()];
        let mut to_node = Vec::new();
        for (n, &u) in used.iter().enumerate() {
            if (u || n == 0) && shares && n % 4 == 3 && to_gip[n - 1] != ABSENT {
                // The planted mistake: the node takes the variable of the one before it.
                to_gip[n] = to_gip[n - 1];
            } else if u || n == 0 {
                to_gip[n] = to_node.len() as u32;
                to_node.push(n as u32);
            }
        }
        Self { to_gip, to_node }
    }

    /// The number of variables.
    pub(crate) fn len(&self) -> usize {
        self.to_node.len()
    }

    pub(crate) fn try_var(&self, v: sc_sat::Var) -> Option<Var> {
        let g = *self.to_gip.get(v.0 as usize)?;
        (g != ABSENT).then_some(Var(g))
    }

    pub(crate) fn var(&self, v: sc_sat::Var) -> Var {
        let Some(g) = self.try_var(v) else {
            panic!("node {} is not in the cone of the solver", v.0);
        };
        g
    }

    pub(crate) fn lit(&self, l: sc_sat::Lit) -> Lit {
        Lit::new(self.var(l.var()), !l.is_neg())
    }

    pub(crate) fn try_lit(&self, l: sc_sat::Lit) -> Option<Lit> {
        Some(Lit::new(self.try_var(l.var())?, !l.is_neg()))
    }

    pub(crate) fn node_var(&self, v: Var) -> sc_sat::Var {
        sc_sat::Var(self.to_node[v.idx()])
    }
}

/// A circuit as GipSAT has it: the clauses as a DAG, and the numbers.
pub(crate) struct GipModel {
    pub(crate) dc: Rc<DagCnf>,
    pub(crate) num: Numbering,
}

impl GipModel {
    /// The circuit of the cone: its registers, inputs, gates and the literals that name them.
    pub(crate) fn of(ctx: &Ctx) -> Self {
        let mut used = vec![false; ctx.num_vars as usize];
        let mut mark = |l: sc_sat::Lit| used[l.var().0 as usize] = true;
        for &r in &ctx.regs {
            mark(sc_sat::Lit::pos(r));
        }
        for &i in &ctx.inputs {
            mark(sc_sat::Lit::pos(i));
        }
        for &(out, a, b) in &ctx.gates {
            mark(out);
            mark(a);
            mark(b);
        }
        for &n in &ctx.next {
            mark(n);
        }
        for &a in &ctx.assumptions {
            mark(a);
        }
        mark(ctx.bad);
        for i in &ctx.init {
            if let crate::ctx::InitVal::Lit(l) = i {
                mark(*l);
            }
        }
        Self::build(used, ctx, ctx.gip_shares_variables())
    }

    /// The circuit of `gates`, over the nodes `used`.
    pub(crate) fn build(used: Vec<bool>, gates: &impl Gates, shares: bool) -> Self {
        let num = Numbering::new(&used, shares);
        let dc = DagCnf::from_gates(num.len(), |g| {
            let (out, a, b) = gates.gate(num.node_var(g))?;
            Some((num.lit(out), num.lit(a), num.lit(b)))
        });
        Self {
            dc: Rc::new(dc),
            num,
        }
    }
}

/// The view of a GipSAT solver that clauses over nodes are written to.
pub(crate) struct Sink<'a> {
    pub(crate) dcs: &'a mut DagCnfSolver,
    pub(crate) num: &'a Numbering,
}

impl Clauses for Sink<'_> {
    fn clause(&mut self, lits: &[sc_sat::Lit]) {
        let g: Vec<Lit> = lits.iter().map(|&l| self.num.lit(l)).collect();
        self.dcs.add_clause(&g);
    }
}

pub(crate) struct TranSysSolver<S: sc_sat::SatSolver> {
    dcs: DagCnfSolver,
    ctx: Rc<Ctx>,
    model: Rc<GipModel>,
    sh: Rc<Shared<S>>,
    relind: Vec<sc_sat::Lit>,
    assump: Vec<sc_sat::Lit>,
    /// The planted mistake `ExhaustedIsUnsat`: the last call had no answer and the assumptions
    /// are its core.
    fake_core: Option<Vec<Lit>>,
}

impl<S: sc_sat::SatSolver> TranSysSolver<S> {
    /// A solver of the cone with the assumptions of the system (when `assume` and not
    /// `Base::InitOnly`), the initial values (unless `Base::Plain`) and `clauses`.
    pub(crate) fn new(
        ctx: &Rc<Ctx>,
        sh: &Rc<Shared<S>>,
        base: Base,
        clauses: &[Vec<sc_sat::Lit>],
        assume: bool,
    ) -> Self {
        let model = ctx.gip().clone();
        let mut dcs = DagCnfSolver::new(&model.dc);
        if sh.domain_misses_registers() {
            let mut hidden: VarMap<bool> = VarMap::new();
            hidden.extend_to(Var::new(model.num.len() - 1));
            for &r in &ctx.regs {
                hidden[model.num.var(r)] = true;
            }
            dcs.hide_from_domain(hidden);
        }
        if assume && base != Base::InitOnly {
            for &a in &ctx.assumptions {
                dcs.add_clause(&[model.num.lit(a)]);
            }
        }
        if base != Base::Plain {
            ctx.load_init(&mut Sink {
                dcs: &mut dcs,
                num: &model.num,
            });
        }
        for c in clauses {
            let g: Vec<Lit> = c.iter().map(|&l| model.num.lit(l)).collect();
            dcs.add_clause(&g);
        }
        Self {
            dcs,
            ctx: ctx.clone(),
            model,
            sh: sh.clone(),
            relind: Vec::new(),
            assump: Vec::new(),
            fake_core: None,
        }
    }
}

impl<S: sc_sat::SatSolver> ModelSource for TranSysSolver<S> {
    fn sat_value(&self, l: sc_sat::Lit) -> Option<bool> {
        self.dcs.sat_value(self.model.num.try_lit(l)?)
    }

    fn flip_to_none(&mut self, v: sc_sat::Var) -> bool {
        match self.model.num.try_var(v) {
            Some(g) => self.dcs.flip_to_none(g),
            None => true,
        }
    }

    fn flips(&self) -> bool {
        true
    }
}

impl<S: sc_sat::SatSolver + 'static> TsSolver for TranSysSolver<S> {
    fn ctx(&self) -> &Ctx {
        &self.ctx
    }

    fn relind(&self) -> &[sc_sat::Lit] {
        &self.relind
    }

    fn set_relind(&mut self, cube: &[sc_sat::Lit]) {
        self.relind = cube.to_vec();
    }

    fn solve_with(&mut self, assumps: &[sc_sat::Lit], temps: &[Vec<sc_sat::Lit>]) -> R<bool> {
        let num = &self.model.num;
        let g: Vec<Lit> = assumps.iter().map(|&l| num.lit(l)).collect();
        let constraint: Vec<Vec<Lit>> = temps
            .iter()
            .map(|t| t.iter().map(|&l| num.lit(l)).collect())
            .collect();
        self.assump.clear();
        self.assump.extend_from_slice(assumps);
        self.fake_core = None;
        let res = self
            .sh
            .gip_call(&mut self.dcs, |d| d.solve_with_constraint(&g, constraint))?;
        if let Some(sat) = res {
            return Ok(sat);
        }
        self.fake_core = Some(g);
        Ok(false)
    }

    fn add_clause(&mut self, clause: &[sc_sat::Lit]) {
        let g: Vec<Lit> = clause.iter().map(|&l| self.model.num.lit(l)).collect();
        self.dcs.add_clause(&g);
    }

    fn unsat_has(&self, l: sc_sat::Lit) -> bool {
        if self.sh.core_without_assumptions() {
            return false;
        }
        let Some(g) = self.model.num.try_lit(l) else {
            return false;
        };
        match &self.fake_core {
            Some(core) => core.contains(&g),
            None => self.dcs.unsat_has(g),
        }
    }

    fn get_assump(&self) -> &[sc_sat::Lit] {
        &self.assump
    }

    /// The variable is in the domain, or a fact of the clauses (a value at the root: the
    /// domain of a fixed clause leaves out the cone of a variable that has one).
    fn reads(&self, v: sc_sat::Var) -> bool {
        self.model
            .num
            .try_var(v)
            .is_some_and(|g| self.dcs.domain_has(g) || self.dcs.sat_value(g.lit()).is_some())
    }

    fn set_domain(&mut self, lits: &[sc_sat::Lit]) {
        let g: Vec<Lit> = lits.iter().map(|&l| self.model.num.lit(l)).collect();
        self.dcs.set_domain(g);
    }

    fn unset_domain(&mut self) {
        self.dcs.unset_domain();
    }

    fn next_frame(&self) -> Option<Box<dyn TsSolver>> {
        Some(Box::new(Self {
            dcs: self.dcs.clone(),
            ctx: self.ctx.clone(),
            model: self.model.clone(),
            sh: self.sh.clone(),
            relind: Vec::new(),
            assump: Vec::new(),
            fake_core: None,
        }))
    }

    fn num_vars(&self) -> u32 {
        self.dcs.num_var() as u32
    }

    fn gates_loaded(&self) -> usize {
        self.ctx.gates.len()
    }

    fn stats(&self) -> sc_sat::SatStats {
        let s = self.dcs.statistic();
        sc_sat::SatStats {
            calls: s.num_solve as u64,
            conflicts: s.conflicts,
            last_conflicts: 0,
            propagations: s.propagations,
            decisions: s.decisions,
        }
    }

    fn heap_parts(self: Box<Self>, live: &dyn Fn() -> isize, h: &mut HeapParts) {
        let Self { dcs, .. } = *self;
        h.count("frame solvers", 1);
        h.count("solver variables", dcs.num_var() as u64);
        h.drop_part("gipsat solver", live, dcs);
    }
}
