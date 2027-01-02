//! The check of an invariant by three queries on a fresh solver, written apart from the
//! engine: it does not use `Ctx`, the cone or any solver of the run.
//!
//! An invariant `I` (clauses over registers) is accepted when
//!
//! 1. every initial state is in `I` (no assumption is used: an initial state that no input
//!    allows is still in `I`),
//! 2. `I`, the assumptions and one cycle give `I` in the next state,
//! 3. `I` and the assumptions exclude the bad literal, for every input.
//!
//! Then every allowed reachable state is in `I` and no allowed cycle in `I` is bad.
//! The role of `src/transys/certify.rs` of rIC3 (BSD-3-Clause, see `LICENSE-RIC3`).

use fc_ts::{Init, Invariant, Lit as TsLit, NodeKind, Ts};
use sc_api::diag::Diagnostic;
use sc_kernel::Job;
use sc_sat::{Budget, Lit, SatResult, SatSolver, Var, gates};

use crate::ctx::{sat_lit, ts_lit};

/// Why an invariant is refused.
#[derive(Debug, PartialEq, Eq)]
pub enum InvariantError {
    /// A literal of a clause is not a register of the system.
    NotARegister,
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
/// solver of `make`.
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
    let mut cur: Vec<Vec<Lit>> = Vec::new();
    let mut nxt: Vec<Vec<Lit>> = Vec::new();
    for clause in &inv.clauses {
        let mut c = Vec::new();
        let mut n = Vec::new();
        for &l in clause {
            let Some(NodeKind::Reg(r)) = ts.kind(l.node()) else {
                return Err(InvariantError::NotARegister);
            };
            c.push(sat_lit(l));
            let next: TsLit = ts.reg_nexts()[r as usize];
            n.push(sat_lit(next.not_if(l.is_compl())));
        }
        cur.push(c);
        nxt.push(n);
    }
    // 1. init and not clause j, for some j.
    {
        let mut sat = make();
        load_nodes(ts, &mut sat);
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
        let violated: Vec<Vec<Lit>> = cur
            .iter()
            .map(|c| c.iter().map(|&l| !l).collect())
            .collect();
        any_of(&mut sat, &violated);
        if solve(&mut sat, &[], job)? {
            return Err(InvariantError::InitNotIncluded);
        }
    }
    // 2. the invariant and the assumptions, and not clause j in the next state.
    {
        let mut sat = make();
        load_nodes(ts, &mut sat);
        for &a in ts.assumptions() {
            sat.add_clause(&[sat_lit(a)]);
        }
        for c in &cur {
            sat.add_clause(c);
        }
        let violated: Vec<Vec<Lit>> = nxt
            .iter()
            .map(|c| c.iter().map(|&l| !l).collect())
            .collect();
        any_of(&mut sat, &violated);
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
/// A diagnostic when `ts` has no such property, a clause is over something that is not a
/// register, or the system cannot be built (an initial value that is a literal has no AIGER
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
            if !matches!(ts.kind(l.node()), Some(NodeKind::Reg(_))) {
                return Err(err("a clause is over something that is not a register"));
            }
            cube = b.and(cube, !l);
        }
        any = b.or(any, cube);
    }
    b.safety(any);
    b.build()
        .map_err(|ds| ds.into_iter().next().unwrap_or_else(|| err("bad witness")))
}
