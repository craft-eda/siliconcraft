//! The domain of a query: the variables that the search may decide on.
//!
//! Source: `src/gipsat/domain.rs` and `src/gipsat/ts.rs` of rIC3 (BSD-3-Clause, see
//! `LICENSE-RIC3`), on `SatSolver::restrict_decisions`. A domain is the cone, through the gates,
//! of two kinds of roots:
//!
//! - the variables of the clauses that are not gates (the assumptions of the system, the
//!   lemmas, the initial values): the fixed part, which only grows;
//! - the variables of the query (its assumptions and its temporary clauses).
//!
//! # Why a satisfiable answer is one of the whole system
//!
//! The search ends with every variable of the domain assigned and no clause falsified. The
//! registers and the inputs outside the domain are in no clause but those of gates. Give them
//! any value and compute the gates outside the domain (internal signals of the state too) from
//! their operands: this changes nothing in the domain, because the operands of a gate in the
//! domain are in it, and it satisfies the clauses of every gate. So each completion of the
//! domain is a model of all clauses, and a register outside the domain is one that the query
//! does not need. No lemma is left unsatisfied. An unsatisfiable answer comes from all clauses,
//! whatever is decided.
//!
//! One clause may leave the domain: with `FrameSolver::set_domain` the temporary clause of a
//! counterexample to generalisation may have literals outside, and a model may leave it
//! unsatisfied when they are over internal signals. Such a call comes only from `Ic3::down`,
//! where a satisfiable answer does no more than keep a literal in a lemma or choose the next cube
//! to ask about. It gives no obligation, no lemma and no trace.

use sc_sat::{Lit, SatSolver, Var, gates};

/// The gates that a cone goes through.
pub(crate) trait Gates {
    /// The gate with the output `v`: the output and the two operands.
    fn gate(&self, v: Var) -> Option<(Lit, Lit, Lit)>;

    /// Adds the clauses of the gates in the cones of `roots` that `loaded` does not have yet, and
    /// marks them. A gate is marked only with the gates below it, so a marked variable has its
    /// whole cone in the solver. Returns how many gates were added. The order is that of a
    /// depth first walk from the roots in the order given.
    fn load_cone<S: SatSolver + ?Sized>(
        &self,
        sat: &mut S,
        loaded: &mut [bool],
        roots: impl IntoIterator<Item = Var>,
    ) -> usize {
        let mut added = 0;
        let mut stack: Vec<Var> = roots.into_iter().collect();
        stack.reverse();
        while let Some(v) = stack.pop() {
            let Some(done) = loaded.get_mut(v.0 as usize) else {
                continue;
            };
            if std::mem::replace(done, true) {
                continue;
            }
            if let Some((out, a, b)) = self.gate(v) {
                gates::add_and(sat, out, a, b);
                added += 1;
                stack.push(b.var());
                stack.push(a.var());
            }
        }
        added
    }
}

/// A set of variables that is closed under the operands of gates. The first `fixed` are in
/// every domain; `reset` takes the others out. All work is in proportion to the variables that
/// go in or out, never to the system.
pub(crate) struct Domain {
    has: Vec<bool>,
    vars: Vec<Var>,
    fixed: usize,
}

impl Domain {
    pub(crate) fn new(num_vars: u32) -> Self {
        Self {
            has: vec![false; num_vars as usize],
            vars: Vec::new(),
            fixed: 0,
        }
    }

    /// Back to the fixed part.
    pub(crate) fn reset(&mut self) {
        for v in self.vars.drain(self.fixed..) {
            self.has[v.0 as usize] = false;
        }
    }

    /// Takes the cones of `roots` in.
    pub(crate) fn extend(&mut self, gates: &impl Gates, roots: impl IntoIterator<Item = Var>) {
        let mut next = self.vars.len();
        for v in roots {
            self.insert(v);
        }
        while let Some(&v) = self.vars.get(next) {
            next += 1;
            if let Some((_, a, b)) = gates.gate(v) {
                self.insert(a.var());
                self.insert(b.var());
            }
        }
    }

    /// Takes the cones of `roots` into the fixed part; the rest of the domain goes.
    pub(crate) fn fix(&mut self, gates: &impl Gates, roots: impl IntoIterator<Item = Var>) {
        self.reset();
        self.extend(gates, roots);
        self.fixed = self.vars.len();
    }

    fn insert(&mut self, v: Var) {
        if !std::mem::replace(&mut self.has[v.0 as usize], true) {
            self.vars.push(v);
        }
    }

    pub(crate) fn has(&self, v: Var) -> bool {
        self.has[v.0 as usize]
    }

    pub(crate) fn vars(&self) -> &[Var] {
        &self.vars
    }
}
