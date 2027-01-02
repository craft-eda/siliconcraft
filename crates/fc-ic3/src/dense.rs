//! A solver with a dense numbering: a variable is made when a query first names the node.
//!
//! Source of the idea: the solvers of PDR in ABC (`src/proof/pdr/pdrCnf.c`: `Pdr_ObjSatVar`
//! gives a node its variable in the solver of a frame when a query first needs it, and a solver
//! that is recycled starts empty; `pdrSat.c`) and Een, Mishchenko and Brayton, "Efficient
//! Implementation of Property Directed Reachability" (FMCAD 2011). A solver of a frame then has a
//! variable for each node that its queries have read, not for each node of the system.
//!
//! The border is this type. Everything outside it speaks of nodes: clauses, assumptions,
//! domains, cores and models are over the variables of the system (`ctx::sat_lit`), and only
//! `Dense` knows the numbers of the solver. It translates
//!
//! - clauses and assumptions on the way in, making the variable of a node that has none,
//! - the set of decision variables (`restrict`),
//! - a core on the way out, by the assumptions of the call (no map from solver variables to
//!   nodes is read), and
//! - a model on the way out, into `NodeValues` (a variable of the solver that is not a node, as
//!   an activation variable is, has no value there).
//!
//! The map from a node to its variable is one array of `u32` for the nodes of the system; the
//! memory of the solver for a node that no query reads is the four bytes of its entry, and the
//! pages of the array that no entry of a used node is on are never written (the array is made
//! zeroed). The top bit of an entry says that the node is a gate whose clauses are in the solver.

use sc_sat::gates::Clauses;
use sc_sat::{Lit, Model, SatResult, SatSolver, Var};

use crate::solver::{R, Shared, Stop};

/// `node` of a variable of the solver that is no node (an activation variable).
const NO_NODE: u32 = u32::MAX;
/// The top bit of an entry of `slot`: the node is a gate whose clauses are in the solver.
const LOADED: u32 = 1 << 31;

/// The values of a model, for the nodes of the system. A node that the solver had no variable
/// for, or that the search left unassigned, is false, as in `sc_sat::Model`.
#[derive(Clone, Default)]
pub(crate) struct NodeValues {
    bits: Vec<u64>,
    /// The nodes that are true.
    set: Vec<u32>,
}

impl NodeValues {
    fn set(&mut self, node: u32, nodes: usize) {
        if self.bits.is_empty() {
            self.bits = vec![0; nodes.div_ceil(64)];
        }
        self.bits[node as usize / 64] |= 1 << (node % 64);
        self.set.push(node);
    }

    fn clear(&mut self) {
        for &n in &self.set {
            self.bits[n as usize / 64] = 0;
        }
        self.set.clear();
    }

    /// Takes the values of `other`, in proportion to the nodes that are true.
    pub(crate) fn assign(&mut self, other: &Self) {
        self.clear();
        if self.bits.len() < other.bits.len() {
            self.bits.resize(other.bits.len(), 0);
        }
        for &n in &other.set {
            self.bits[n as usize / 64] |= 1 << (n % 64);
            self.set.push(n);
        }
    }

    /// The value of the node `v`.
    pub(crate) fn value(&self, v: Var) -> bool {
        self.bits
            .get(v.0 as usize / 64)
            .is_some_and(|w| w >> (v.0 % 64) & 1 == 1)
    }

    /// The value of the literal `l` over a node.
    pub(crate) fn lit_value(&self, l: Lit) -> bool {
        self.value(l.var()) != l.is_neg()
    }
}

/// What the lift reads of a model: the value of a variable of the system.
pub(crate) trait Values {
    fn value(&self, v: Var) -> bool;
}

impl Values for Model {
    fn value(&self, v: Var) -> bool {
        Model::value(self, v)
    }
}

impl Values for NodeValues {
    fn value(&self, v: Var) -> bool {
        NodeValues::value(self, v)
    }
}

/// The activation literal of the temporary clauses of one call: a literal of the solver, not
/// of a node.
#[derive(Clone, Copy)]
pub(crate) struct Act(Lit);

/// The planted mistakes of the border (`Fault::NodesShareVariable`, `Fault::CoreOfAnotherMap`).
#[derive(Clone, Copy, Default)]
pub(crate) struct Faults {
    /// A node whose number is 3 more than a multiple of 4 takes the variable of the node before
    /// it, when that one has one.
    pub(crate) share_variables: bool,
    /// A core is read with the map of the solver of the call before.
    pub(crate) core_of_another_map: bool,
}

pub(crate) struct Dense<S: SatSolver> {
    sat: S,
    /// For each node: 0 when it has no variable, else the variable plus one, with `LOADED`.
    slot: Vec<u32>,
    /// For each variable of the solver: its node, or `NO_NODE`.
    node: Vec<u32>,
    values: NodeValues,
    faults: Faults,
    /// Scratch for the literals and variables handed to the solver.
    lits: Vec<Lit>,
    vars: Vec<Var>,
}

impl<S: SatSolver> Dense<S> {
    /// A solver for the nodes `0..nodes` of a system, from the factory of the run.
    pub(crate) fn new(sh: &Shared<S>, nodes: u32) -> R<Self> {
        Ok(Self {
            sat: sh.solver()?,
            slot: vec![0; nodes as usize],
            node: Vec::new(),
            values: NodeValues::default(),
            faults: sh.border_faults(),
            lits: Vec::new(),
            vars: Vec::new(),
        })
    }

    /// The solver is empty again: no variable, no clause, no mark.
    pub(crate) fn reset(&mut self) {
        self.sat.reset();
        for &n in &self.node {
            if n != NO_NODE {
                self.slot[n as usize] = 0;
            }
        }
        self.node.clear();
    }

    /// The variable of the solver for `v`, made when it has none. The constant has its unit
    /// clause when it is made.
    fn var(&mut self, v: Var) -> Var {
        let entry = self.slot[v.0 as usize];
        if entry & !LOADED != 0 {
            return Var((entry & !LOADED) - 1);
        }
        if self.faults.share_variables
            && v.0 % 4 == 3
            && let before @ 1.. = self.slot[v.0 as usize - 1] & !LOADED
        {
            self.slot[v.0 as usize] |= before;
            return Var(before - 1);
        }
        let x = self.sat.new_var();
        debug_assert_eq!(x.0 as usize, self.node.len());
        self.node.push(v.0);
        self.slot[v.0 as usize] |= x.0 + 1;
        if v.0 == 0 {
            self.sat.add_clause(&[Lit::neg(x)]);
        }
        x
    }

    /// The literal of the solver for the literal `l` over a node.
    fn lit(&mut self, l: Lit) -> Lit {
        let x = self.var(l.var());
        Lit::new(x, !l.is_neg())
    }

    /// Adds a clause over nodes.
    pub(crate) fn add_clause(&mut self, clause: &[Lit]) {
        let mut lits = std::mem::take(&mut self.lits);
        lits.clear();
        for &l in clause {
            lits.push(self.lit(l));
        }
        self.sat.add_clause(&lits);
        self.lits = lits;
    }

    /// Whether the clauses of the gate `v` were not in the solver: marks them as loaded.
    pub(crate) fn first_load(&mut self, v: Var) -> bool {
        self.var(v);
        let entry = &mut self.slot[v.0 as usize];
        let first = *entry & LOADED == 0;
        *entry |= LOADED;
        first
    }

    /// The search decides on the nodes `nodes` only (`SatSolver::restrict_decisions`).
    pub(crate) fn restrict(&mut self, nodes: &[Var]) {
        let mut vars = std::mem::take(&mut self.vars);
        vars.clear();
        for &v in nodes {
            vars.push(self.var(v));
        }
        self.sat.restrict_decisions(&vars);
        self.vars = vars;
    }

    /// A new activation literal.
    pub(crate) fn activation(&mut self) -> Act {
        let v = self.sat.new_var();
        debug_assert_eq!(v.0 as usize, self.node.len());
        self.node.push(NO_NODE);
        Act(Lit::pos(v))
    }

    /// Adds a clause over nodes that holds when `act` is assumed.
    pub(crate) fn add_temporary(&mut self, act: Act, clause: &[Lit]) {
        let mut lits = std::mem::take(&mut self.lits);
        lits.clear();
        lits.push(!act.0);
        for &l in clause {
            lits.push(self.lit(l));
        }
        self.sat.add_clause(&lits);
        self.lits = lits;
    }

    /// Solves under `assumps` (literals over nodes) and `act`, and makes `act` false after the
    /// call. `None` is satisfiable, with the values in `values`. `Some` is unsatisfiable, with
    /// the core: the assumptions that are in it, sorted, without `act`.
    pub(crate) fn solve(
        &mut self,
        sh: &Shared<S>,
        assumps: &[Lit],
        act: Option<Act>,
    ) -> R<Option<Vec<Lit>>> {
        let mut lits = std::mem::take(&mut self.lits);
        lits.clear();
        for &l in assumps {
            lits.push(self.lit(l));
        }
        if let Some(a) = act {
            lits.push(a.0);
        }
        let other_map = self
            .faults
            .core_of_another_map
            .then(|| sh.swap_last_map(&self.node));
        let res = sh.solve(&mut self.sat, &lits);
        if let Some(a) = act {
            self.sat.add_clause(&[!a.0]);
        }
        let out = match res? {
            SatResult::Sat(m) => {
                self.values.clear();
                let nodes = self.slot.len();
                for (x, &n) in self.node.iter().enumerate() {
                    if n != NO_NODE && m.value(Var(x as u32)) {
                        self.values.set(n, nodes);
                    }
                }
                None
            }
            SatResult::Unsat(core) => {
                let mut out: Vec<Lit> = if let Some(map) = other_map {
                    // The planted mistake: the numbers of the core are read in another map.
                    let map = if map.is_empty() { &self.node } else { &map };
                    core.iter()
                        .filter_map(|s| match map.get(s.var().0 as usize) {
                            Some(&n) if n != NO_NODE => Some(Lit::new(Var(n), !s.is_neg())),
                            _ => None,
                        })
                        .collect()
                } else {
                    assumps
                        .iter()
                        .zip(&lits)
                        .filter(|(_, s)| core.binary_search(s).is_ok())
                        .map(|(&l, _)| l)
                        .collect()
                };
                out.sort_unstable();
                out.dedup();
                Some(out)
            }
            SatResult::Exhausted => return Err(Stop::Limit),
        };
        self.lits = lits;
        Ok(out)
    }

    /// The values of the last satisfiable call.
    pub(crate) fn values(&self) -> &NodeValues {
        &self.values
    }

    /// Takes the values of the last satisfiable call of `other`.
    pub(crate) fn assign_values(&mut self, other: &Self) {
        self.values.assign(&other.values);
    }

    /// The variables of the solver.
    pub(crate) fn num_vars(&self) -> u32 {
        self.sat.num_vars()
    }

    /// The variables that the search may decide on.
    #[cfg(test)]
    pub(crate) fn decision_vars(&self) -> u32 {
        self.sat.decision_vars()
    }

    /// Drops the parts one after the other and says what each held (`Ic3::into_heap_parts`).
    pub(crate) fn heap_parts(self, live: &dyn Fn() -> isize, h: &mut crate::heap::HeapParts) {
        let Self {
            sat,
            slot,
            node,
            values,
            ..
        } = self;
        h.count("solver variables", u64::from(sat.num_vars()));
        h.count("nodes of the system", slot.len() as u64);
        h.count("nodes with a variable", node.len() as u64);
        h.drop_part("sat solver", live, sat);
        h.drop_part("node numbering", live, (slot, node));
        h.drop_part("model, core, assumptions", live, values);
    }
}

/// The view of a solver that the clauses of gates are written to: nodes, not variables.
impl<S: SatSolver> Clauses for Dense<S> {
    fn clause(&mut self, lits: &[Lit]) {
        self.add_clause(lits);
    }
}
