//! The solver with the logic loaded so far, and the merges.

use craft_api::diag::Diagnostic;
use craft_kernel::Job;
use craft_sat::gates::{add_and, add_xor};
use craft_sat::{Budget, Model, SatResult, SatSolver};

use crate::cnf::Encoder;
use crate::cone::{Cone, Lit};
use crate::hash::Strash;
use crate::local::Cut;
use crate::parity::Parity;
use crate::proof::{Proof, Rule};
use crate::rolling::Pattern;
use crate::task::Assignment;

/// The solver is restarted, and the logic is loaded again as it is asked for, when it holds more
/// than this many variables and has answered [`RESTART_CALLS`] calls since its last restart. A
/// call costs about the size of the loaded clauses, not of its cones, so the bound keeps the cost
/// of a call near the size of the cones it asks about, which keeps the sweep linear while those
/// cones stay small. A cone is loaded again after each restart. Measured on the jobs of the stage
/// `logic_opt`, see the design page `equivalence`.
const RESTART_VARS: u32 = 2_000;

/// The calls a solver answers at least between two restarts, so that cones shared by the
/// queries that follow each other are loaded once.
const RESTART_CALLS: u32 = 50;

/// Maximum calls before resetting a solver whose loaded variables match the active cone size,
/// bounding learnt-clause and query-variable accumulation across thousands of queries on large
/// cones (matches `fraig.rs` `recycle_calls`).
const RECYCLE_CALLS: u32 = 500;

/// Ties the solver literals `x` and `y` of two nodes that were just proved equal: the two
/// clauses of the equivalence.
///
/// The decisions of a call are restricted to the variables of its cones ([`Miter::differ`]), and
/// the soundness of that rests on this function: a node that is replaced by another keeps its
/// old variable `y` in the solver, no cone reads it any more, and `y` is assigned only because
/// these two clauses make it follow `x`, which is in the cones. Every replacement of a node that
/// already has a variable must therefore call this before it is aliased. All replacements are
/// made in this module ([`Miter::take`], [`Miter::merge`], [`Miter::merge_proved`] and
/// [`Miter::merge_parity`], both by [`Miter::replace_proved`]);
/// [`Miter::tie_goal`] calls it without a replacement. A replacement of a node that has no
/// variable needs no clause, since there is no variable to fix. The solver cannot check this (it
/// does not give the clauses back), so a new site is checked by reading this note; the test
/// `restricting_the_decisions_does_not_change_a_verdict` of `sc-check` runs the sweeps with the
/// restriction and without and compares them.
fn tie(s: &mut dyn SatSolver, x: craft_sat::Lit, y: craft_sat::Lit) {
    s.add_clause(&[!x, y]);
    s.add_clause(&[x, !y]);
}

/// The solver with the cones loaded so far, the replacements, and the merges in order.
pub(crate) struct Miter<'a> {
    pub(crate) cone: &'a Cone,
    pub(crate) enc: Encoder,
    pub(crate) solver: &'a mut dyn SatSolver,
    job: &'a Job,
    /// The merges so far.
    pub(crate) proof: Proof,
    /// Calls since the last restart.
    calls: u32,
    /// Largest active cone size (variables) observed since the last restart.
    max_cone: u32,
    /// The restarts so far.
    pub(crate) restarts: u32,
    /// The variables of the cones of the last call, a scratch list.
    vars: Vec<craft_sat::Var>,
    /// The leaves reached by the cones of the last call.
    leaves: Vec<u32>,
    /// The gates by their structure.
    hash: Strash,
}

impl<'a> Miter<'a> {
    /// A miter that has merged nothing. The solver is reset.
    pub(crate) fn new(cone: &'a Cone, solver: &'a mut dyn SatSolver, job: &'a Job) -> Miter<'a> {
        solver.reset();
        Miter {
            cone,
            enc: Encoder::new(cone),
            solver,
            job,
            proof: Proof::default(),
            calls: 0,
            max_cone: 0,
            restarts: 0,
            vars: Vec::new(),
            leaves: Vec::new(),
            hash: Strash::default(),
        }
    }

    /// Hashes gate `n`, which is not replaced, and merges it with the literal of the same
    /// structure, if there is one (`crate::hash`). A gate is only merged onto an earlier node
    /// (the whole first side is before the second), so the replacements stay acyclic.
    pub(crate) fn hash(&mut self, n: u32) -> bool {
        let Some((to, by)) = self.hash.find(self.cone, &self.enc, n) else {
            return false;
        };
        let ok = to.node() < n;
        if ok {
            self.take(n, to, by);
            if n >= self.cone.split() {
                self.enc.mark_hashed(n);
            }
        }
        ok
    }

    /// Replaces node `n` by `to`, the literal of gate `by`, whose structure it has. A variable that `n` already has is tied
    /// to the variable of `to`.
    fn take(&mut self, n: u32, to: Lit, by: u32) {
        let old = self.enc.var(n);
        self.enc.replace(n, to);
        self.step(Lit::new(n, false), to, Rule::Hash(by));
        if let Some(y) = old {
            let x = self.lit(to);
            tie(self.solver, x, y);
            self.enc.alias(n, x);
        }
    }

    /// Replaces node `n` by `to` after a solver call proved the literal `n` complemented by
    /// `flip` equal to `to`; `x` and `y` are the solver literals that were compared.
    pub(crate) fn merge(
        &mut self,
        (n, flip): (u32, bool),
        to: Lit,
        (x, y): (craft_sat::Lit, craft_sat::Lit),
    ) {
        tie(self.solver, x, y);
        self.enc.replace(n, to.flip(flip));
        self.enc.alias(n, if flip { !x } else { x });
        self.step(Lit::new(n, flip), to, Rule::Sat);
    }

    /// Replaces node `n` by `to`, which a truth table over `by` proved equal to it.
    pub(crate) fn merge_proved(&mut self, n: u32, to: Lit, by: Cut) {
        self.replace_proved(n, to);
        self.proof.push_table(Lit::new(n, false), to, by);
    }

    /// Replaces node `n` by `to`, the same parity by the equations `by`.
    pub(crate) fn merge_parity(&mut self, n: u32, to: Lit, by: Parity) {
        self.replace_proved(n, to);
        self.proof.push_parity(Lit::new(n, false), to, by);
    }

    /// Replaces node `n` by `to`, which is proved equal to it, and ties the variable of `n` to it
    /// when a loaded cone reads it.
    fn replace_proved(&mut self, n: u32, to: Lit) {
        if let Some(y) = self.enc.var(n) {
            // Cones already loaded read the variable of `n`: tie it to its partner.
            let x = self.lit(to);
            tie(self.solver, x, y);
            self.enc.replace(n, to);
            self.enc.alias(n, x);
        } else {
            self.enc.replace(n, to);
        }
    }

    /// Records that a solver call proved the two literals of a goal equal, and gives the solver
    /// the equality.
    pub(crate) fn tie_goal(
        &mut self,
        (a, b): (Lit, Lit),
        (x, y): (craft_sat::Lit, craft_sat::Lit),
    ) {
        tie(self.solver, x, y);
        self.step(a, b, Rule::Sat);
    }

    pub(crate) fn step(&mut self, a: Lit, b: Lit, by: Rule) {
        self.proof.push(a, b, by);
    }

    /// The solver literal of `l`, with its logic loaded.
    pub(crate) fn lit(&mut self, l: Lit) -> craft_sat::Lit {
        self.enc.lit(self.solver, self.cone, l)
    }

    /// Restarts the solver when it is due. Called before a query, never between encoding a
    /// query and asking it.
    pub(crate) fn restart_if_due(&mut self) {
        let var_limit = RESTART_VARS.max(self.max_cone.saturating_mul(2));
        let vars = self.solver.num_vars();
        let too_many_vars = vars > var_limit && self.calls >= RESTART_CALLS;
        let too_many_calls = vars > RESTART_VARS && self.calls >= RECYCLE_CALLS;
        if too_many_vars || too_many_calls {
            self.restart();
        }
    }

    /// Restarts the solver: what it learnt is gone, and the logic is loaded again as it is asked for.
    pub(crate) fn restart(&mut self) {
        self.solver.reset();
        self.enc.forget();
        self.calls = 0;
        self.max_cone = 0;
        self.restarts += 1;
    }

    /// Records a call about the literals `roots`, whose cones are loaded, before it is asked:
    /// the search may decide on the variables of those cones only (Mishchenko et al. 2006,
    /// section 3.3), so a call costs the cones it asks about and not what the solver holds.
    fn call(&mut self, roots: &[Lit]) {
        self.calls += 1;
        self.vars.clear();
        self.leaves.clear();
        self.enc
            .cone_vars(self.cone, roots, &mut self.vars, &mut self.leaves);
        self.max_cone = self
            .max_cone
            .max(u32::try_from(self.vars.len()).unwrap_or(u32::MAX));
        self.solver.restrict_decisions(&self.vars);
    }

    /// Asks whether `a` and `b`, whose solver literals are `x` and `y`, can differ. The query
    /// variable is fixed false afterwards, so the query leaves no assumption behind. A comparison
    /// with the constant needs no query variable.
    pub(crate) fn differ(
        &mut self,
        (a, b): (Lit, Lit),
        (x, y): (craft_sat::Lit, craft_sat::Lit),
        budget: Budget,
    ) -> Result<SatResult, Diagnostic> {
        self.call(&[a, b]);
        if let Some(k) = self.enc.konst() {
            for (p, q) in [(x, y), (y, x)] {
                if p == k {
                    return self.solver.solve(&[q], budget, self.job);
                }
                if p == !k {
                    return self.solver.solve(&[!q], budget, self.job);
                }
            }
        }
        self.query(&[&[x, y], &[!x, !y]], budget)
    }

    /// Asks whether `a` or `b`, whose solver literals are `x` and `y`, can be 1.
    pub(crate) fn fire(
        &mut self,
        (a, b): (Lit, Lit),
        (x, y): (craft_sat::Lit, craft_sat::Lit),
        budget: Budget,
    ) -> Result<SatResult, Diagnostic> {
        self.call(&[a, b]);
        self.query(&[&[x, y]], budget)
    }

    /// Asks whether the sum over GF(2) of the products `terms` can be 1. The variables of the
    /// products and sums follow from those of the cones, so the search need not decide on them.
    pub(crate) fn odd(
        &mut self,
        terms: &[[Lit; 2]],
        budget: Budget,
    ) -> Result<SatResult, Diagnostic> {
        let mut sum: Option<craft_sat::Lit> = None;
        for t in terms {
            let [x, y] = t.map(|l| self.lit(l));
            let p = craft_sat::Lit::pos(self.solver.new_var());
            add_and(self.solver, p, x, y);
            sum = Some(match sum {
                None => p,
                Some(s) => {
                    let o = craft_sat::Lit::pos(self.solver.new_var());
                    add_xor(self.solver, o, s, p);
                    o
                }
            });
        }
        self.call(&terms.concat());
        let sum: Vec<craft_sat::Lit> = sum.into_iter().collect();
        self.solver.solve(&sum, budget, self.job)
    }

    /// Solves with `clauses` on, under a query variable that is fixed false afterwards.
    fn query(
        &mut self,
        clauses: &[&[craft_sat::Lit; 2]],
        budget: Budget,
    ) -> Result<SatResult, Diagnostic> {
        let q = craft_sat::Lit::pos(self.solver.new_var());
        for &&[x, y] in clauses {
            self.solver.add_clause(&[!q, x, y]);
        }
        let r = self.solver.solve(&[q], budget, self.job);
        self.solver.add_clause(&[!q]);
        r
    }

    fn leaf_value(&self, n: u32, model: &Model) -> bool {
        self.enc.var(n).is_some_and(|v| model.lit_value(v))
    }

    /// The value under `model` of each leaf that the cones of the last call read.
    pub(crate) fn pattern(&self, model: &Model, out: &mut Pattern) {
        out.clear();
        let nodes = self.cone.leaf_nodes();
        out.extend(
            self.leaves
                .iter()
                .map(|&i| (i, self.leaf_value(nodes[i as usize], model))),
        );
    }

    /// The value of each leaf under `model`. A leaf that no loaded cone reads is 0: no queried
    /// literal depends on it.
    pub(crate) fn assignment(&self, model: &Model) -> Assignment {
        let nodes = self.cone.leaf_nodes().iter();
        nodes
            .map(|&n| n != 0 && self.leaf_value(n, model))
            .collect()
    }
}
