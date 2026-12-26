//! Integration tests of `sc-equiv-cert`.
#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::many_single_char_names,
    reason = "test code"
)]
#![allow(
    unreachable_pub,
    reason = "ratchet in xtask/ratchet.toml: make the item pub(crate) or re-export it"
)]

mod agree;
mod cones;
mod cones_between;
mod cones_clocks;
mod cones_facts;
mod cones_fuzz;
mod judge;
mod measure;
mod own;
#[cfg(target_os = "macos")]
mod proof_pipe;
mod reader;
mod sweep;

use std::path::PathBuf;
use std::sync::atomic::{AtomicU64, Ordering};

use sc_equiv_cert::solver::{Answer, Cnf, SolveError, Solver};

/// A file of the repository, by its path from the repository root.
#[must_use]
pub fn repo(path: &str) -> PathBuf {
    manifest_dir().join("../..").join(path)
}

/// A fixture of this crate.
#[must_use]
pub fn fixture(name: &str) -> PathBuf {
    manifest_dir().join("tests/fixtures").join(name)
}

/// The crate folder, read at run time: a test binary cloned into another worktree keeps the
/// folder it was compiled in.
fn manifest_dir() -> PathBuf {
    PathBuf::from(std::env::var("CARGO_MANIFEST_DIR").unwrap_or_else(|_| {
        panic!("CARGO_MANIFEST_DIR is not set: run the tests with cargo test or nextest")
    }))
}

/// A small DPLL solver in process, for tests without the pinned tools. It counts its calls.
#[derive(Default)]
pub struct Dpll {
    pub calls: AtomicU64,
}

fn dpll(clauses: &[Vec<i32>], assign: &mut Vec<i8>) -> bool {
    // Unit propagation to a fixed point.
    let mut trail = Vec::new();
    loop {
        let mut changed = false;
        for c in clauses {
            let mut free = None;
            let mut n_free = 0;
            let mut sat = false;
            for &l in c {
                let v = assign[l.unsigned_abs() as usize];
                let want = if l > 0 { 1 } else { -1 };
                if v == want {
                    sat = true;
                    break;
                }
                if v == 0 {
                    n_free += 1;
                    free = Some(l);
                }
            }
            if sat {
                continue;
            }
            if n_free == 0 {
                for v in trail {
                    assign[v] = 0;
                }
                return false;
            }
            if n_free == 1 {
                let l = free.unwrap();
                assign[l.unsigned_abs() as usize] = if l > 0 { 1 } else { -1 };
                trail.push(l.unsigned_abs() as usize);
                changed = true;
            }
        }
        if !changed {
            break;
        }
    }
    let Some(v) = (1..assign.len()).find(|&v| assign[v] == 0) else {
        return true;
    };
    for val in [1, -1] {
        assign[v] = val;
        if dpll(clauses, assign) {
            return true;
        }
    }
    assign[v] = 0;
    for v in trail {
        assign[v] = 0;
    }
    false
}

impl Dpll {
    /// The assignment of a satisfiable CNF.
    fn run(&self, cnf: &Cnf) -> Option<Vec<i8>> {
        self.calls.fetch_add(1, Ordering::Relaxed);
        let clauses: Vec<Vec<i32>> = cnf
            .lits
            .split(|&l| l == 0)
            .take(cnf.clauses as usize)
            .map(<[i32]>::to_vec)
            .collect();
        let mut assign = vec![0i8; cnf.vars as usize + 1];
        dpll(&clauses, &mut assign).then_some(assign)
    }
}

impl Solver for Dpll {
    fn solve(&self, cnf: &Cnf, _slot: usize) -> Result<Answer, SolveError> {
        Ok(if self.run(cnf).is_some() {
            Answer::Sat
        } else {
            Answer::Unsat
        })
    }

    fn solve_values(
        &self,
        cnf: &Cnf,
        _slot: usize,
        wanted: &[i32],
    ) -> Result<(Answer, Option<Vec<bool>>), SolveError> {
        Ok(match self.run(cnf) {
            Some(a) => (
                Answer::Sat,
                Some(
                    wanted
                        .iter()
                        .map(|&l| (a[l.unsigned_abs() as usize] > 0) == (l > 0))
                        .collect(),
                ),
            ),
            None => (Answer::Unsat, None),
        })
    }
}

/// The in-process solver without values: the sweep splits its points in halves.
#[derive(Default)]
pub struct NoValues(pub Dpll);

/// The in-process solver that gives the value of the first wanted literal only.
#[derive(Default)]
pub struct ShortValues(pub Dpll);

impl Solver for ShortValues {
    fn solve(&self, cnf: &Cnf, slot: usize) -> Result<Answer, SolveError> {
        self.0.solve(cnf, slot)
    }

    fn solve_values(
        &self,
        cnf: &Cnf,
        slot: usize,
        wanted: &[i32],
    ) -> Result<(Answer, Option<Vec<bool>>), SolveError> {
        let (a, v) = self.0.solve_values(cnf, slot, wanted)?;
        Ok((
            a,
            v.map(|mut v| {
                v.truncate(1);
                v
            }),
        ))
    }
}

impl Solver for NoValues {
    fn solve(&self, cnf: &Cnf, slot: usize) -> Result<Answer, SolveError> {
        self.0.solve(cnf, slot)
    }
}
