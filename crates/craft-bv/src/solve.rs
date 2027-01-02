//! The whole procedure: rewrite, bit-blast, solve, and check a model on the formula as read.

use std::time::Duration;

use craft_api::diag::{Code, CodeInfo, Diagnostic};
use craft_kernel::Job;
use craft_sat::{Budget, SatResult, SatSolver, Var};

use crate::abstraction::{Config, RefineStats, Refiner};
use crate::aig::{Cnf, TRUE};
use crate::blast::Blaster;
use crate::cadical::Certified;
use crate::eval::eval;
use crate::limits::{Caps, TooLarge};
use crate::simplify::{Simplified, simplify_with};
use crate::sls::{self, Limits};
use crate::store;
use crate::term::{Arena, Op, TermId};
use crate::value::Bv;

/// A model does not satisfy the formula.
pub const MODEL: Code = Code::error("SBV0003");

/// A count of the formula or of its circuits does not fit its 32-bit number.
pub const TOO_LARGE: Code = Code::error("SBV0004");

/// The proved clauses and the abstraction were asked for together.
pub const ABSTRACTION: Code = Code::error("SBV0006");

/// An encoding with proofs was asked for, and the solver has none.
pub const NOT_CERTIFIED: Code = Code::error("SBV0007");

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
    CodeInfo {
        code: ABSTRACTION,
        summary: "proved clauses and abstraction together",
        explanation: "`Options::encoding` asks for the proved clauses of `craft-blast`, and \
                      `Options::abstraction` asks for the refinement of wide operators. The \
                      lemmas of the refinement are not proved, so the two do not go together \
                      and nothing was solved. Turn the abstraction off. Severity: error.",
    },
    CodeInfo {
        code: NOT_CERTIFIED,
        summary: "solver without proofs asked for proofs",
        explanation: "`Options::encoding` asks for the proved clauses of `craft-blast`, and the \
                      solver given is not a `Certified` engine, so its answer could not be \
                      checked. Use `solve_certified`. Severity: error.",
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

/// What backs an answer `unsat`. A report says the weakest of what holds: never more.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Proof {
    /// The answer is not `unsat`.
    None,
    /// The rewriting alone refuted the formula. Nothing was proved.
    Rewriting,
    /// The solver said `unsat` and no checker looked at it.
    Unchecked,
    /// A proof of the formally proved checker of `craft-lrat` refutes the clauses of `blast.rs`
    /// and `aig.rs`. Those circuits are not proved.
    Clauses,
    /// A proof of `craft-lrat` refutes the clauses of `craft-blast` for the simplified formula, which
    /// are written from a walk over its terms (`store.rs`). The circuits and the clauses are
    /// proved. The simplifier before and the walk are not.
    Formula,
}

impl Proof {
    /// The words of a report.
    #[must_use]
    pub fn words(self) -> &'static str {
        match self {
            Self::None => "no unsat",
            Self::Rewriting => "by rewriting, no proof",
            Self::Unchecked => "proof not checked",
            Self::Clauses => "proof checked from the clauses",
            Self::Formula => "proof checked from the simplified formula",
        }
    }
}

/// Which clauses the solver gets.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Encoding {
    /// The circuits of `blast.rs` and `aig.rs`. An `unsat` is checked from the clauses on.
    #[default]
    Own,
    /// The proved clauses of `craft-blast`, from a walk over the simplified formula. An `unsat` is
    /// checked from the simplified formula on. Needs [`solve_certified`] and no abstraction.
    Proved,
}

/// The work of the proved clauses.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct ProvedStats {
    /// Variables of the store.
    pub vars: u32,
    /// Clauses that the solver and the checker got, the units of the roots included.
    pub clauses: u64,
    /// The CPU time of the walk over the terms.
    pub build: Duration,
    /// CPU time of the solver process of the call.
    pub solver: Duration,
    /// CPU time of the proof check of the call, the fill of the checker included.
    pub check: Duration,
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
    /// The call on the proved clauses, when there was one.
    pub proved: Option<ProvedStats>,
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
    /// Which clauses the solver gets.
    pub encoding: Encoding,
}

impl Default for Options {
    fn default() -> Self {
        Self {
            // A round is a call of the solver, and the process engine starts each call from
            // nothing. The refinement needs an engine that keeps its state.
            abstraction: None,
            prop: Some(PREPROP),
            caps: Caps::default(),
            encoding: Encoding::Own,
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
            encoding: Encoding::Own,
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
    /// What backs an `unsat`.
    pub proof: Proof,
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
/// `budget` is the limit of each call. A solver that is not `Certified` takes [`Encoding::Own`]
/// only.
///
/// # Errors
///
/// The errors of `sat`, `SBV0003` for a model that the evaluation refuses, `SBV0004` for a
/// formula that is too large and `SBV0007` for another encoding.
pub fn solve_with(
    a: &Arena,
    assertions: &[TermId],
    sat: &mut dyn SatSolver,
    budget: Budget,
    job: &Job,
    options: &Options,
) -> Result<Outcome, Diagnostic> {
    solve_in(a, assertions, Engine::Plain(sat), budget, job, options)
}

/// As [`solve_with`] for a solver with proofs, which can also take the proved clauses of
/// `Options::encoding`. The `Outcome::proof` of an `unsat` says what was checked.
///
/// # Errors
///
/// The errors of [`solve_with`] and `SBV0006` for the proved clauses with the abstraction.
pub fn solve_certified(
    a: &Arena,
    assertions: &[TermId],
    sat: &mut dyn Certified,
    budget: Budget,
    job: &Job,
    options: &Options,
) -> Result<Outcome, Diagnostic> {
    solve_in(a, assertions, Engine::Certified(sat), budget, job, options)
}

/// The solver of a call.
enum Engine<'a> {
    Plain(&'a mut dyn SatSolver),
    Certified(&'a mut dyn Certified),
}

impl Engine<'_> {
    fn sat(&mut self) -> &mut dyn SatSolver {
        match self {
            Self::Plain(s) => &mut **s,
            Self::Certified(s) => &mut **s,
        }
    }
}

fn solve_in(
    a: &Arena,
    assertions: &[TermId],
    engine: Engine<'_>,
    budget: Budget,
    job: &Job,
    options: &Options,
) -> Result<Outcome, Diagnostic> {
    if options.encoding != Encoding::Own {
        if options.abstraction.is_some() {
            return Err(Diagnostic::new(
                ABSTRACTION,
                "the proved clauses do not go with the abstraction of wide operators",
            ));
        }
        if matches!(engine, Engine::Plain(_)) {
            return Err(Diagnostic::new(
                NOT_CERTIFIED,
                "the proved clauses need a solver with proofs",
            ));
        }
    }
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
            engine,
            budget,
            job,
            cfg: options.abstraction,
            caps: options.caps,
            proof: Proof::None,
        };
        let calls = ctx.engine.sat().stats().calls;
        let answer = match options.encoding {
            Encoding::Own => ctx.own(&mut s, &cone, &mut stats, &mut values)?,
            Encoding::Proved => ctx.proved(&s, &mut stats, &mut values)?.map(|(answer, p)| {
                ctx.proof = p;
                answer
            }),
        };
        stats.runs = ctx.engine.sat().stats().calls - calls;
        if let Some(answer) = answer {
            return Ok(Outcome {
                answer,
                stats,
                proof: ctx.proof,
            });
        }
    }
    s.complete(&mut values);
    if let Some(i) = eval(a, assertions, &values).iter().position(Bv::is_zero) {
        return Err(Diagnostic::new(MODEL, format!("assertion {i} is false")));
    }
    Ok(Outcome {
        answer: Answer::Sat(values),
        stats,
        proof: Proof::None,
    })
}

/// What the circuits need besides the formula.
struct Circuits<'a, 'e> {
    engine: Engine<'e>,
    budget: Budget,
    job: &'a Job,
    cfg: Option<Config>,
    caps: Caps,
    /// What backs the last `unsat` of the own circuits.
    proof: Proof,
}

/// The diagnostic of a count over its limit.
fn too_large(e: TooLarge) -> Diagnostic {
    Diagnostic::new(TOO_LARGE, e.to_string())
}

impl Circuits<'_, '_> {
    /// The proof of an `unsat` of the own clauses.
    fn clauses_proof(&self) -> Proof {
        match &self.engine {
            Engine::Certified(c) if c.proof_checked() => Proof::Clauses,
            _ => Proof::Unchecked,
        }
    }

    /// The proved clauses of the simplified formula, solved on their own. `None` when they have
    /// a model, and `values` then has it.
    fn proved(
        &mut self,
        s: &Simplified,
        stats: &mut Stats,
        values: &mut [Bv],
    ) -> Result<Option<(Answer, Proof)>, Diagnostic> {
        // A constant 0 among the assertions: the rewriting refuted the formula, and there is
        // nothing to prove.
        if s.assertions
            .iter()
            .any(|&t| s.arena.value(t).is_some_and(|v| v.is_zero()))
        {
            return Ok(Some((
                Answer::Unsat { by_rewriting: true },
                Proof::Rewriting,
            )));
        }
        let refused = |e: craft_blast::proved::BlastError| {
            Diagnostic::new(crate::cadical::STORE, format!("the store was refused: {e}"))
        };
        let store::Store {
            gates,
            roots,
            inputs,
            build,
            ..
        } = store::blast(&s.arena, &s.assertions).map_err(refused)?;
        let Engine::Certified(cert) = &mut self.engine else {
            return Err(Diagnostic::new(NOT_CERTIFIED, "the solver has no proofs"));
        };
        let (solver0, checker0) = cert.cpu();
        let vars = gates.vars();
        let (result, clauses) = cert.solve_store(gates, &roots, self.budget, self.job)?;
        let (solver1, checker1) = cert.cpu();
        stats.proved = Some(ProvedStats {
            vars,
            clauses,
            build,
            solver: Duration::from_secs_f64((solver1 - solver0).max(0.0)),
            check: Duration::from_secs_f64((checker1 - checker0).max(0.0)),
        });
        Ok(match result {
            SatResult::Unsat(_) => {
                let p = if cert.proof_checked() {
                    Proof::Formula
                } else {
                    Proof::Unchecked
                };
                Some((
                    Answer::Unsat {
                        by_rewriting: false,
                    },
                    p,
                ))
            }
            SatResult::Exhausted => Some((Answer::Unknown, Proof::None)),
            SatResult::Sat(m) => {
                for (var, v) in store::model(&inputs, |x| m.value(Var(x - 1))) {
                    values[var as usize] = v;
                }
                None
            }
        })
    }

    /// Bit-blasts the rewritten formula and solves it, in rounds when operators are abstracted.
    /// `None` when it is satisfiable, and `values` then has the model of the variables.
    fn own(
        &mut self,
        s: &mut Simplified,
        cone: &[TermId],
        stats: &mut Stats,
        values: &mut [Bv],
    ) -> Result<Option<Answer>, Diagnostic> {
        let calls = self.engine.sat().stats().calls;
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
        if !cnf.add_roots(&b.aig, &roots, self.engine.sat()) {
            self.proof = Proof::Rewriting;
            return Ok(Some(Answer::Unsat { by_rewriting: true }));
        }
        let mut refiner = Refiner::new(self.cfg.unwrap_or_default());
        let (answer, model) = loop {
            match self.engine.sat().solve(&[], self.budget, self.job)? {
                SatResult::Unsat(_) => {
                    self.proof = self.clauses_proof();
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
                    if !cnf.add_roots(&b.aig, &new, self.engine.sat()) {
                        // A refinement that is the constant 0: the clauses are unsatisfiable.
                        self.engine.sat().add_clause(&[]);
                    }
                }
            }
        };
        stats.nodes = b.aig.len();
        stats.vars = self.engine.sat().num_vars();
        stats.runs = self.engine.sat().stats().calls - calls;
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
