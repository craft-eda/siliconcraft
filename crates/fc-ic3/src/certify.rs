//! The check of an invariant by three queries on a fresh solver, written apart from the
//! engine: it does not use `Ctx`, the cone or any solver of the run.
//!
//! An invariant `I` (clauses over the nodes of the system, registers, inputs and gates) is
//! accepted when
//!
//! 1. an allowed first cycle from an initial state is in `I`,
//! 2. an allowed cycle in `I`, followed by any allowed cycle, gives a cycle in `I`,
//! 3. an allowed cycle in `I` has the bad literal false.
//!
//! Then every allowed reachable cycle, state and inputs, is in `I` and no allowed cycle in `I`
//! is bad.
//! The role of `src/transys/certify.rs` of rIC3 (BSD-3-Clause, see `LICENSE-RIC3`).

use fc_ts::{Init, Invariant, Lit as TsLit, NodeKind, Ts};
use sc_api::diag::Diagnostic;
use sc_kernel::Job;
use sc_sat::{Budget, Lit, SatResult, SatSolver, Var, gates};

use crate::ctx::{sat_lit, ts_lit};

/// Why an invariant is refused.
#[derive(Debug, PartialEq, Eq)]
pub enum InvariantError {
    /// A literal of a clause is not a node of the system.
    NoSuchNode,
    /// The safety property does not exist.
    NoProperty,
    /// An initial state is not in the invariant.
    InitNotIncluded,
    /// A cycle leaves the invariant.
    NotInductive,
    /// An allowed cycle in the invariant has the bad literal true.
    NotSafe,
    /// The job stopped the check.
    Job(String),
}

/// The clauses of the invariant that the cubes of the lemmas give.
pub(crate) fn clauses_of_cubes(cubes: &[Vec<Lit>]) -> Invariant {
    Invariant {
        clauses: cubes
            .iter()
            .map(|c| c.iter().map(|&l| ts_lit(!l)).collect())
            .collect(),
    }
}

/// Loads the nodes of `ts` (all of them) as clauses.
fn load_nodes<S: SatSolver>(ts: &Ts, sat: &mut S) {
    while sat.num_vars() < ts.num_nodes() {
        sat.new_var();
    }
    sat.add_clause(&[Lit::neg(Var(0))]);
    for node in 1 + ts.num_inputs() + ts.num_regs()..ts.num_nodes() {
        if let Some([a, b]) = ts.and_fanins(node) {
            gates::add_and(sat, Lit::pos(Var(node)), sat_lit(a), sat_lit(b));
        }
    }
}

fn solve<S: SatSolver>(sat: &mut S, assumps: &[Lit], job: &Job) -> Result<bool, InvariantError> {
    let r: Result<SatResult, Diagnostic> = sat.solve(assumps, Budget::UNLIMITED, job);
    match r {
        Ok(SatResult::Sat(_)) => Ok(true),
        Ok(_) => Ok(false),
        Err(d) => Err(InvariantError::Job(d.message)),
    }
}

/// The selectors: `sel_j` implies every literal of `lits_j` is true, and one selector holds.
fn any_of<S: SatSolver>(sat: &mut S, sets: &[Vec<Lit>]) {
    let mut sels = Vec::new();
    for set in sets {
        let sel = Lit::pos(sat.new_var());
        for &l in set {
            sat.add_clause(&[!sel, l]);
        }
        sels.push(sel);
    }
    sat.add_clause(&sels);
}

/// Checks `inv` for safety property `property` of `ts` by three queries, each on a fresh
/// solver of `make`. A literal of a clause may name any node of `ts`; the rule is that of
/// `fc_ts::Invariant`:
///
/// 1. an allowed first cycle from an initial state satisfies every clause,
/// 2. an allowed cycle that satisfies every clause, followed by any allowed cycle, gives a cycle
///    that satisfies every clause (the assumptions of the second cycle hold),
/// 3. an allowed cycle that satisfies every clause has the bad literal false.
///
/// By induction over the cycles of an allowed path, every clause holds in every allowed
/// reachable cycle, state and inputs, and no such cycle is bad.
///
/// # Errors
///
/// The first query that fails.
pub fn check_invariant<S: SatSolver>(
    ts: &Ts,
    property: u32,
    inv: &Invariant,
    make: &dyn Fn() -> S,
    job: &Job,
) -> Result<(), InvariantError> {
    let bad = sat_lit(
        *ts.safety()
            .get(property as usize)
            .ok_or(InvariantError::NoProperty)?,
    );
    if inv.clauses.iter().flatten().any(|l| l.node() >= ts.num_nodes()) {
        return Err(InvariantError::NoSuchNode);
    }
    let cur: Vec<Vec<Lit>> = inv
        .clauses
        .iter()
        .map(|c| c.iter().map(|&l| sat_lit(l)).collect())
        .collect();
    let violated = |clauses: &[Vec<Lit>]| -> Vec<Vec<Lit>> {
        clauses.iter().map(|c| c.iter().map(|&l| !l).collect()).collect()
    };
    // 1. init, the assumptions, and not clause j, for some j.
    {
        let mut sat = make();
        load_nodes(ts, &mut sat);
        for &a in ts.assumptions() {
            sat.add_clause(&[sat_lit(a)]);
        }
        for r in 0..ts.num_regs() {
            let reg = Lit::pos(Var(ts.reg_node(r)));
            match ts.reg_inits()[r as usize] {
                Init::Zero => sat.add_clause(&[!reg]),
                Init::One => sat.add_clause(&[reg]),
                Init::Free => {}
                Init::Lit(l) => {
                    sat.add_clause(&[!reg, sat_lit(l)]);
                    sat.add_clause(&[reg, !sat_lit(l)]);
                }
            }
        }
        any_of(&mut sat, &violated(&cur));
        if solve(&mut sat, &[], job)? {
            return Err(InvariantError::InitNotIncluded);
        }
    }
    // 2. the invariant and the assumptions in a cycle, the assumptions in the next cycle, and
    // not clause j in the next cycle.
    {
        let mut sat = make();
        load_nodes(ts, &mut sat);
        for &a in ts.assumptions() {
            sat.add_clause(&[sat_lit(a)]);
        }
        for c in &cur {
            sat.add_clause(c);
        }
        // The next cycle: a register is its next-state literal, an input and an AND are new.
        let mut next: Vec<Lit> = Vec::with_capacity(ts.num_nodes() as usize);
        let first_and = 1 + ts.num_inputs() + ts.num_regs();
        for node in 0..ts.num_nodes() {
            let l = if node == 0 {
                Lit::pos(Var(0))
            } else if let Some(NodeKind::Reg(r)) = ts.kind(node) {
                sat_lit(ts.reg_nexts()[r as usize])
            } else {
                Lit::pos(sat.new_var())
            };
            next.push(l);
        }
        let map = |l: TsLit| -> Lit {
            let n = next[l.node() as usize];
            if l.is_compl() { !n } else { n }
        };
        for node in first_and..ts.num_nodes() {
            if let Some([a, b]) = ts.and_fanins(node) {
                gates::add_and(&mut sat, next[node as usize], map(a), map(b));
            }
        }
        for &a in ts.assumptions() {
            sat.add_clause(&[map(a)]);
        }
        let nxt: Vec<Vec<Lit>> = inv
            .clauses
            .iter()
            .map(|c| c.iter().map(|&l| map(l)).collect())
            .collect();
        any_of(&mut sat, &violated(&nxt));
        if solve(&mut sat, &[], job)? {
            return Err(InvariantError::NotInductive);
        }
    }
    // 3. the invariant and the assumptions, and bad.
    {
        let mut sat = make();
        load_nodes(ts, &mut sat);
        for &a in ts.assumptions() {
            sat.add_clause(&[sat_lit(a)]);
        }
        for c in &cur {
            sat.add_clause(c);
        }
        if solve(&mut sat, &[bad], job)? {
            return Err(InvariantError::NotSafe);
        }
    }
    Ok(())
}

/// The witness system of a certificate for `certifaiger` (Yu, Biere and Heljanko), as rIC3
/// writes it (`Ic3::proof`): the system itself, with one property that is true in a cycle
/// where the bad literal is true, or an assumption is false, or the invariant is false. The
/// model is `ts` and the witness is this system; the witness has the property `0` only.
///
/// `Proof` of the system: when the invariant is right, no allowed reachable cycle makes this
/// property true.
///
/// # Errors
///
/// A diagnostic when `ts` has no such property, a clause is over a node that `ts` does not have, or the system cannot be built (an initial value that is a literal has no AIGER
/// form).
pub fn witness(ts: &Ts, property: u32, inv: &Invariant) -> Result<Ts, Diagnostic> {
    use fc_ts::TsBuilder;
    let err = |m: &str| Diagnostic::new(fc_ts::codes::FCT0001, m.to_owned());
    let bad = *ts
        .safety()
        .get(property as usize)
        .ok_or_else(|| err("no such property"))?;
    let mut b = TsBuilder::new(ts.num_inputs(), ts.num_regs());
    for node in 1 + ts.num_inputs() + ts.num_regs()..ts.num_nodes() {
        if let Some([x, y]) = ts.and_fanins(node) {
            b.and(x, y);
        }
    }
    for r in 0..ts.num_regs() {
        b.set_next(r, ts.reg_nexts()[r as usize]);
        b.set_init(r, ts.reg_inits()[r as usize]);
    }
    for &a in ts.assumptions() {
        b.assume(a);
    }
    let mut any = bad;
    for &a in ts.assumptions() {
        any = b.or(any, !a);
    }
    for clause in &inv.clauses {
        let mut cube = fc_ts::Lit::TRUE;
        for &l in clause {
            if l.node() >= ts.num_nodes() {
                return Err(err("a clause is over a node that the system does not have"));
            }
            cube = b.and(cube, !l);
        }
        any = b.or(any, cube);
    }
    b.safety(any);
    b.build()
        .map_err(|ds| ds.into_iter().next().unwrap_or_else(|| err("bad witness")))
}
