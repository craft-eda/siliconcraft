//! The tests of `src/proved.rs`. They name the checker as `crate::proved`, so that `mutants.rs`
//! can build them around a changed copy of it too.

use crate::proved::{Checker, Error, MAX_VARS};

pub(crate) type Test = fn() -> Result<(), String>;

pub(crate) const ALL: &[(&str, Test)] = &[
    ("accepts", accepts),
    ("literals", literals),
    ("identifiers", identifiers),
    ("hints", hints),
    ("deletions", deletions),
    ("empty_clause", empty_clause),
    ("refused_clauses_stay_out", refused_clauses_stay_out),
    ("compaction", compaction),
    ("queries", queries),
    ("random_steps", random_steps),
    ("random_refutations", random_refutations),
];

/// Fails with the line of the call when the two values differ.
macro_rules! same {
    ($a:expr, $b:expr) => {
        let (a, b) = ($a, $b);
        if a != b {
            return Err(format!("line {}: {a:?} is not {b:?}", line!()));
        }
    };
}

/// A checker that holds `clauses`.
fn with(vars: u32, clauses: &[&[i32]]) -> Result<Checker, String> {
    let mut c = Checker::new(vars).map_err(|e| format!("{e:?}"))?;
    for clause in clauses {
        c.add_problem(clause).map_err(|e| format!("{e:?}"))?;
    }
    Ok(c)
}

/// All four clauses over two variables.
const SQUARE: [&[i32]; 4] = [&[1, 2], &[1, -2], &[-1, 2], &[-1, -2]];

fn accepts() -> Result<(), String> {
    let mut c = with(2, &SQUARE)?;
    same!(c.next_id(), 5);
    same!(c.add_derived(5, &[1], &[1, 2]), Ok(()));
    same!(c.is_refuted(), false);
    same!(c.add_derived(6, &[], &[5, 3, 4]), Ok(()));
    same!(c.is_refuted(), true);
    // A hint that is unit on a literal that is true already, and one after the conflict.
    let mut c = with(2, &SQUARE)?;
    same!(c.add_derived(5, &[2, 1], &[2, 1]), Ok(()));
    same!(c.add_derived(6, &[1], &[1, 1, 2, 99]), Ok(()));
    // A clause with a repeated literal is unit on it.
    let mut c = with(2, &[&[1, 1], &[-1, -1]])?;
    same!(c.add_derived(3, &[], &[1, 2]), Ok(()));
    Ok(())
}

fn literals() -> Result<(), String> {
    for bad in [0, 3, -3, i32::MAX, i32::MIN, -i32::MAX] {
        let mut c = with(2, &SQUARE)?;
        same!(c.add_problem(&[1, bad]), Err(Error::Literal));
        same!(c.add_derived(5, &[1, bad], &[1, 2]), Err(Error::Literal));
        same!(c.next_id(), 5);
    }
    same!(with(MAX_VARS + 1, &[]).err(), Some("Limit".to_owned()));
    Ok(())
}

fn identifiers() -> Result<(), String> {
    let mut c = with(2, &SQUARE)?;
    for id in [0, 1, 4, 6, u64::MAX, (1 << 32) + 5] {
        same!(c.add_derived(id, &[1], &[1, 2]), Err(Error::Order));
    }
    same!(c.add_derived(5, &[1], &[1, 2]), Ok(()));
    same!(c.add_derived(5, &[1], &[1, 2]), Err(Error::Order));
    Ok(())
}

fn hints() -> Result<(), String> {
    let mut c = with(3, &SQUARE)?;
    // No hint, one that is left out, and a clause that does not follow.
    same!(c.add_derived(5, &[1], &[]), Err(Error::NotImplied));
    same!(c.add_derived(5, &[1], &[1]), Err(Error::NotImplied));
    same!(c.add_derived(5, &[3], &[1]), Err(Error::NotUnit));
    same!(c.add_derived(5, &[1], &[3, 4]), Err(Error::NotUnit));
    same!(c.add_derived(5, &[-1], &[1, 2]), Err(Error::NotUnit));
    same!(c.add_derived(5, &[], &[1, 2, 3, 4]), Err(Error::NotUnit));
    for id in [0, 5, 6, u64::MAX, (1 << 32) + 1] {
        same!(c.add_derived(5, &[1], &[id, 1, 2]), Err(Error::Unknown));
    }
    same!(c.next_id(), 5);
    same!(c.is_refuted(), false);
    // What the refused steps assumed is gone.
    same!(c.add_derived(5, &[1], &[1, 2]), Ok(()));
    Ok(())
}

fn deletions() -> Result<(), String> {
    let mut c = with(2, &SQUARE)?;
    for id in [0, 5, u64::MAX, (1 << 32) + 1] {
        same!(c.delete(&[id]), Err(Error::Unknown));
    }
    same!(c.delete(&[1, 1]), Err(Error::Unknown));
    same!(c.add_derived(5, &[1], &[1, 2]), Err(Error::Unknown));
    same!(c.add_derived(5, &[-1], &[3, 4]), Ok(()));
    same!(c.delete(&[]), Ok(()));
    same!(c.delete(&[5, 2]), Ok(()));
    same!(c.add_derived(6, &[], &[5]), Err(Error::Unknown));
    same!(c.next_id(), 6);
    Ok(())
}

fn empty_clause() -> Result<(), String> {
    let mut c = with(1, &[])?;
    same!(c.is_refuted(), false);
    same!(c.add_derived(1, &[], &[]), Err(Error::NotImplied));
    same!(c.is_refuted(), false);
    same!(c.add_problem(&[]), Ok(()));
    same!(c.is_refuted(), true);
    // Deleting the empty clause takes nothing back.
    same!(c.delete(&[1]), Ok(()));
    same!(c.is_refuted(), true);
    Ok(())
}

fn refused_clauses_stay_out() -> Result<(), String> {
    // The clause `1` is refused, so it does not help to refute the problem.
    let mut c = with(1, &[&[-1]])?;
    same!(c.add_derived(2, &[1], &[1]), Err(Error::NotImplied));
    same!(c.add_derived(2, &[], &[1, 2]), Err(Error::Unknown));
    same!(c.add_problem(&[1, 2]), Err(Error::Literal));
    same!(c.add_derived(2, &[], &[1]), Err(Error::NotImplied));
    Ok(())
}

fn compaction() -> Result<(), String> {
    // Long clauses between those that stay make the checker move the latter many times.
    const VARS: i32 = 40;
    let mut c = with(2 + VARS as u32, &SQUARE)?;
    let mut long = vec![1, 2];
    long.extend(3..VARS);
    for round in 0..200 {
        let id = c.next_id();
        same!(c.add_derived(id, &long, &[1]), Ok(()));
        same!(c.delete(&[id]), Ok(()));
        same!(c.add_derived(id + 1, &[1], &[id, 2]), Err(Error::Unknown));
        if round % 50 == 0 {
            same!(c.add_derived(id + 1, &[2, 1, 3], &[1]), Ok(()));
        }
    }
    let id = c.next_id();
    same!(c.add_derived(id, &[1], &[1, 2]), Ok(()));
    same!(c.add_derived(id + 1, &[], &[id, 3, 4]), Ok(()));
    same!(c.is_refuted(), true);
    Ok(())
}

fn queries() -> Result<(), String> {
    let mut c = with(3, &SQUARE)?;
    same!(c.add_derived(5, &[1], &[1, 2]), Ok(()));
    // The clause 5 is contained in these, and not in those.
    same!(c.follows(&[1], &[5]), Ok(()));
    same!(c.follows(&[-3, 1], &[5]), Ok(()));
    same!(c.follows(&[], &[5]), Err(Error::NotImplied));
    same!(c.follows(&[3], &[5]), Err(Error::NotImplied));
    same!(c.follows(&[-1], &[5]), Err(Error::NotImplied));
    same!(c.follows(&[4], &[5]), Err(Error::Literal));
    // With more hints, and without an effect on the clauses.
    same!(c.follows(&[2], &[5, 3]), Ok(()));
    same!(c.follows(&[], &[5, 3, 4]), Ok(()));
    same!(c.next_id(), 6);
    same!(c.is_refuted(), false);
    same!(c.delete(&[5]), Ok(()));
    same!(c.follows(&[1], &[5]), Err(Error::Unknown));
    // Queries leave nothing behind that grows.
    for _ in 0..1000 {
        same!(c.follows(&[1, 2, 3], &[1]), Ok(()));
    }
    same!(c.follows(&[1, 2], &[1]), Ok(()));
    Ok(())
}

/// A xorshift generator: the tests run the same steps each time.
pub(crate) struct Random(u64);

impl Random {
    pub(crate) fn below(&mut self, n: usize) -> usize {
        self.0 ^= self.0 << 13;
        self.0 ^= self.0 >> 7;
        self.0 ^= self.0 << 17;
        (self.0 >> 20) as usize % n
    }

    fn clause(&mut self, vars: usize, longest: usize) -> Vec<i32> {
        (0..self.below(longest + 1))
            .map(|_| {
                let v = 1 + self.below(vars) as i32;
                if self.below(2) == 0 { v } else { -v }
            })
            .collect()
    }
}

/// Whether the assignment (bit `v - 1` for the variable `v`) satisfies the clause.
fn holds(assignment: u32, clause: &[i32]) -> bool {
    clause
        .iter()
        .any(|&l| (assignment >> (l.unsigned_abs() - 1) & 1 == 1) == (l > 0))
}

/// The assignments over `vars` variables that satisfy every clause.
fn models(vars: usize, clauses: &[Vec<i32>]) -> Vec<u32> {
    (0..1 << vars)
        .filter(|&a| clauses.iter().all(|c| holds(a, c)))
        .collect()
}

/// Random steps with random hints on random problems. Each clause that the checker takes has to
/// hold in every model of the problem, and a refuted problem has none.
fn random_steps() -> Result<(), String> {
    let mut r = Random(0x9e37_79b9_7f4a_7c15);
    let (mut taken, mut refuted) = (0, 0);
    for _ in 0..1500 {
        let vars = 1 + r.below(4);
        let problem: Vec<_> = (0..r.below(12)).map(|_| r.clause(vars, 3)).collect();
        let mut c = with(
            vars as u32,
            &problem.iter().map(Vec::as_slice).collect::<Vec<_>>(),
        )?;
        let models = models(vars, &problem);
        for _ in 0..40 {
            let next = c.next_id();
            if r.below(6) == 0 {
                let _ = c.delete(&[r.below(next as usize + 1) as u64]);
                continue;
            }
            let clause = r.clause(vars, 2);
            let hints: Vec<u64> = (0..r.below(5))
                .map(|_| r.below(next as usize + 1) as u64)
                .collect();
            if c.add_derived(next, &clause, &hints).is_ok() {
                taken += 1;
                if let Some(&a) = models.iter().find(|&&a| !holds(a, &clause)) {
                    return Err(format!("{problem:?} does not imply {clause:?} ({a:b})"));
                }
            }
        }
        if c.is_refuted() {
            refuted += 1;
            same!(models.len(), 0);
        }
    }
    if taken < 1000 || refuted < 100 {
        return Err(format!("only {taken} steps and {refuted} refutations"));
    }
    Ok(())
}

/// Refutes the problem by cases and returns the identifier of a clause that is false when every
/// literal of `path` is true, or `None` when `path` is a model.
fn refute(
    c: &mut Checker,
    clauses: &mut Vec<Vec<i32>>,
    path: &mut Vec<i32>,
    vars: usize,
) -> Result<Option<u64>, String> {
    let falsified = |k: &Vec<i32>| k.iter().all(|l| path.contains(&-l));
    if let Some(i) = clauses.iter().position(falsified) {
        return Ok(Some(i as u64 + 1));
    }
    if path.len() == vars {
        return Ok(None);
    }
    let v = path.len() as i32 + 1;
    let mut hints = Vec::new();
    for l in [v, -v] {
        path.push(l);
        let id = refute(c, clauses, path, vars)?;
        path.pop();
        match id {
            Some(id) => hints.push(id),
            None => return Ok(None),
        }
    }
    let clause: Vec<i32> = path.iter().map(|l| -l).collect();
    let id = c.next_id();
    if let Err(e) = c.add_derived(id, &clause, &hints) {
        return Err(format!("{clauses:?}: {clause:?} by {hints:?}: {e:?}"));
    }
    clauses.push(clause);
    Ok(Some(id))
}

/// Each random problem without a model is refuted with a proof by cases, and no other one is.
fn random_refutations() -> Result<(), String> {
    let mut r = Random(0xd1b5_4a32_d192_ed03);
    let mut refuted = 0;
    for _ in 0..1000 {
        let vars = 1 + r.below(5);
        let mut clauses: Vec<_> = (0..r.below(30)).map(|_| r.clause(vars, 4)).collect();
        clauses.retain(|k| !k.is_empty());
        let none = models(vars, &clauses).is_empty();
        let mut c = with(
            vars as u32,
            &clauses.iter().map(Vec::as_slice).collect::<Vec<_>>(),
        )?;
        let found = refute(&mut c, &mut clauses, &mut Vec::new(), vars)?;
        same!(found.is_some(), none);
        same!(c.is_refuted(), none);
        refuted += usize::from(none);
    }
    if refuted < 100 {
        return Err(format!("only {refuted} refutations"));
    }
    Ok(())
}
