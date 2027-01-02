//! The whole procedure: rewrite, bit-blast, solve, and check a model on the formula as read.

use sc_api::diag::{Code, CodeInfo, Diagnostic};
use sc_kernel::Job;
use sc_sat::{Budget, SatResult, SatSolver};

use crate::abstraction::{Config, RefineStats, Refiner};
use crate::aig::{Cnf, TRUE};
use crate::blast::Blaster;
use crate::eval::eval;
use crate::limits::{Caps, TooLarge};
use crate::simplify::{Simplified, simplify_with};
use crate::sls::{self, Limits};
use crate::term::{Arena, Op, TermId};
use crate::value::Bv;

/// A model does not satisfy the formula.
pub const MODEL: Code = Code::error("SBV0003");

/// A count of the formula or of its circuits does not fit its 32-bit number.
pub const TOO_LARGE: Code = Code::error("SBV0004");

/// The codes of this module.
pub const CODES: &[CodeInfo] = &[
    CodeInfo {
        code: MODEL,
        summary: "assignment does not satisfy the formula",
        explanation: "The assignment that was found makes an assertion of the formula false when \
                      it is evaluated on the formula as it was read. This is an error of the \
                      solver, and the answer is not used. Severity: error.",
    },
    CodeInfo {
        code: TOO_LARGE,
        summary: "formula too large",
        explanation: "The terms of the formula, the limbs of its constants, the nodes of the \
                      and-inverter graph or the bits of the terms in the graph went over the \
                      number that fits 32 bits (or over the limit of `Options::caps`). The work \
                      stops at the next term and there is no answer. The message names the count \
                      and its limit. Split the formula or narrow its widths. Severity: error.",
    },
];

/// The answer.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Answer {
    /// Satisfiable, with a value for each variable. The assertions were evaluated with it.
    Sat(Vec<Bv>),
    /// Unsatisfiable.
    Unsat {
        /// True when the rewriting alone gave the answer, so there were no clauses to prove.
        by_rewriting: bool,
    },
    /// The budget was used up.
    Unknown,
}

/// Counts of the work.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Stats {
    /// Terms of the formula as read.
    pub terms_in: usize,
    /// Terms that the rewritten assertions reach.
    pub terms: usize,
    /// Rounds of the rewriting.
    pub rounds: u32,
    /// Nodes of the graph.
    pub nodes: usize,
    /// Variables of the clauses.
    pub vars: u32,
    /// Calls of the solver.
    pub runs: u64,
    /// The work of the abstraction of products, quotients and remainders.
    pub refined: RefineStats,
}

/// The settings of [`solve_with`].
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Options {
    /// The refinement of wide products, quotients and remainders, or `None` to bit-blast them
    /// at once.
    pub abstraction: Option<Config>,
    /// The limits of the local search before the circuits, or `None` for no search.
    pub prop: Option<Limits>,
    /// The limits of the counts that must fit 32 bits.
    pub caps: Caps,
}

impl Default for Options {
    fn default() -> Self {
        Self {
            // A round is a call of the solver, and the process engine starts each call from
            // nothing. The refinement needs an engine that keeps its state.
            abstraction: None,
            prop: Some(PREPROP),
            caps: Caps::default(),
        }
    }
}

impl Options {
    /// The circuits only, without the local search; `abstraction` says how the wide operators
    /// are handled.
    #[must_use]
    pub const fn circuits(abstraction: Option<Config>) -> Self {
        Self {
            abstraction,
            prop: None,
            caps: Caps::DEFAULT,
        }
    }
}

/// The limits of the local search before the circuits.
pub const PREPROP: Limits = Limits {
    props: 10_000,
    updates: 2_000_000,
};

/// The seed of the local search.
const SEED: u64 = 1;

/// The answer with the counts.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Outcome {
    /// The answer.
    pub answer: Answer,
    /// The counts.
    pub stats: Stats,
}

/// Decides whether all `assertions` can be 1 together, with the default [`Options`]: the local
/// search of [`PREPROP`] first, then the circuits.
///
/// # Errors
///
/// The errors of `sat`, `SBV0003` for a model that the evaluation refuses and `SBV0004` for a
/// formula that is too large.
pub fn solve(
    a: &Arena,
    assertions: &[TermId],
    sat: &mut dyn SatSolver,
    budget: Budget,
    job: &Job,
) -> Result<Outcome, Diagnostic> {
    solve_with(a, assertions, sat, budget, job, &Options::default())
}

/// Decides whether all `assertions` can be 1 together.
///
/// The solver is called once for the clauses of the rewritten formula, and once more for each
/// round of the refinement of the abstracted operators. The clauses stay in it between the calls.
/// `budget` is the limit of each call.
///
/// # Errors
///
/// The errors of `sat`, `SBV0003` for a model that the evaluation refuses and `SBV0004` for a
/// formula that is too large.
pub fn solve_with(
    a: &Arena,
    assertions: &[TermId],
    sat: &mut dyn SatSolver,
    budget: Budget,
    job: &Job,
    options: &Options,
) -> Result<Outcome, Diagnostic> {
    let mut s = simplify_with(a, assertions, options.caps);
    if let Some(e) = s.arena.too_large() {
        return Err(too_large(e));
    }
    let cone = s.arena.cone(&s.assertions);
    let mut stats = Stats {
        terms_in: a.len(),
        terms: cone.len(),
        rounds: s.rounds,
        ..Stats::default()
    };
    let found = options
        .prop
        .filter(|_| !s.assertions.is_empty())
        .and_then(|l| sls::search(&s.arena, &s.assertions, l, SEED));
    let mut values: Vec<Bv> = found
        .clone()
        .unwrap_or_else(|| a.vars().iter().map(|&(_, w)| Bv::zero(w)).collect());
    if found.is_none() && !s.assertions.is_empty() {
        let mut ctx = Circuits {
            sat: &mut *sat,
            budget,
            job,
            cfg: options.abstraction,
            caps: options.caps,
        };
        if let Some(answer) = ctx.run(&mut s, &cone, &mut stats, &mut values)? {
            return Ok(Outcome { answer, stats });
        }
    }
    s.complete(&mut values);
    if let Some(i) = eval(a, assertions, &values).iter().position(Bv::is_zero) {
        return Err(Diagnostic::new(MODEL, format!("assertion {i} is false")));
    }
    Ok(Outcome {
        answer: Answer::Sat(values),
        stats,
    })
}

/// What the circuits need besides the formula.
struct Circuits<'a> {
    sat: &'a mut dyn SatSolver,
    budget: Budget,
    job: &'a Job,
    cfg: Option<Config>,
    caps: Caps,
}

/// The diagnostic of a count over its limit.
fn too_large(e: TooLarge) -> Diagnostic {
    Diagnostic::new(TOO_LARGE, e.to_string())
}

impl Circuits<'_> {
    /// Bit-blasts the rewritten formula and solves it, in rounds when operators are abstracted.
    /// `None` when it is satisfiable, and `values` then has the model of the variables.
    fn run(
        &mut self,
        s: &mut Simplified,
        cone: &[TermId],
        stats: &mut Stats,
        values: &mut [Bv],
    ) -> Result<Option<Answer>, Diagnostic> {
        let calls = self.sat.stats().calls;
        let mut b = Blaster::abstracting(self.cfg.map(|c| c.min_width.max(3)));
        b.set_caps(self.caps);
        b.blast(&s.arena, &s.assertions);
        if let Some(e) = b.too_large() {
            return Err(too_large(e));
        }
        stats.nodes = b.aig.len();
        let roots: Vec<_> = s
            .assertions
            .iter()
            .map(|&t| b.bits(&s.arena, t).map_or(TRUE, |x| x[0]))
            .collect();
        let mut cnf = Cnf::default();
        if !cnf.add_roots(&b.aig, &roots, self.sat) {
            return Ok(Some(Answer::Unsat { by_rewriting: true }));
        }
        let mut refiner = Refiner::new(self.cfg.unwrap_or_default());
        let (answer, model) = loop {
            match self.sat.solve(&[], self.budget, self.job)? {
                SatResult::Unsat(_) => {
                    break (
                        Some(Answer::Unsat {
                            by_rewriting: false,
                        }),
                        None,
                    );
                }
                SatResult::Exhausted => break (Some(Answer::Unknown), None),
                SatResult::Sat(m) => {
                    if b.abstracted.is_empty() {
                        break (None, Some(m));
                    }
                    let nodes = b
                        .aig
                        .node_values(|e| cnf.var_of(e).is_some_and(|x| m.value(x)));
                    let new = refiner.refine(&mut s.arena, &mut b, &nodes);
                    if let Some(e) = s.arena.too_large().or_else(|| b.too_large()) {
                        return Err(too_large(e));
                    }
                    if new.is_empty() {
                        break (None, Some(m));
                    }
                    if !cnf.add_roots(&b.aig, &new, self.sat) {
                        // A refinement that is the constant 0: the clauses are unsatisfiable.
                        self.sat.add_clause(&[]);
                    }
                }
            }
        };
        stats.nodes = b.aig.len();
        stats.vars = self.sat.num_vars();
        stats.runs = self.sat.stats().calls - calls;
        stats.refined = refiner.stats;
        stats.refined.abstracted = b.abstracted.len() as u64;
        let Some(model) = model else {
            return Ok(answer);
        };
        for &t in cone {
            let n = s.arena.node(t);
            if n.op == Op::Var
                && let Some(bits) = b.bits(&s.arena, t)
            {
                let mut v = Bv::zero(n.width);
                for (i, &e) in bits.iter().enumerate() {
                    if cnf.var_of(e).is_some_and(|x| model.value(x)) {
                        v.set(i as u32);
                    }
                }
                values[n.args[0] as usize] = v;
            }
        }
        Ok(None)
    }
}
