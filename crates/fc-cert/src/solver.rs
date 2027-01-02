//! The SAT calls of the own checker: `CaDiCaL` as a process with an LRAT proof \[@lrat17\], checked
//! by `craft-lrat` in this process.
//!
//! An answer `Unsat` counts only when the solver exits with 20 and the checker refuted the clauses
//! of the [`Cnf`]. It gets them from memory, so neither the CNF file nor its reader in the solver
//! takes part in the verdict. The proof comes through a pipe and is checked while the solver
//! writes it, so no proof is held in memory or on disk.

use std::fmt;
use std::fs::File;
use std::io::{BufWriter, Read, Write};
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::time::Instant;

use craft_lrat::proved::Checker;
use craft_lrat::reader::{ReadError, check_proof};

/// A CNF in memory: clauses as literals, each clause ended by 0.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Cnf {
    /// The number of variables (`1..=vars`).
    pub vars: u32,
    /// The clauses, each ended by `0`.
    pub lits: Vec<i32>,
    /// The number of clauses.
    pub clauses: u32,
}

impl Cnf {
    /// Adds one clause.
    pub fn clause(&mut self, c: &[i32]) {
        self.lits.extend_from_slice(c);
        self.lits.push(0);
        self.clauses += 1;
    }

    /// Writes the CNF in DIMACS form.
    ///
    /// # Errors
    ///
    /// The error of the writer.
    pub fn write_dimacs(&self, w: &mut impl Write) -> std::io::Result<()> {
        writeln!(w, "p cnf {} {}", self.vars, self.clauses)?;
        let mut first = true;
        for &l in &self.lits {
            if l == 0 {
                w.write_all(b" 0\n")?;
                first = true;
            } else {
                if !first {
                    w.write_all(b" ")?;
                }
                write!(w, "{l}")?;
                first = false;
            }
        }
        Ok(())
    }
}

/// The answer of a checked SAT call.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Answer {
    /// Unsatisfiable with a verified proof.
    Unsat,
    /// Satisfiable: the claim fails.
    Sat,
}

/// Why a SAT call gave no answer.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SolveError {
    /// The deadline passed, or the solver stopped without an answer.
    Stopped,
    /// A tool failed: it could not be started, exited in an unknown way, or the proof was
    /// not verified.
    Tool(String),
}

impl fmt::Display for SolveError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Stopped => write!(f, "stopped at the deadline"),
            Self::Tool(w) => write!(f, "{w}"),
        }
    }
}

/// Answers SAT calls. `slot` is the worker index, so an implementation can keep one set of
/// work files per worker.
pub trait Solver: Sync {
    /// Solves one CNF.
    ///
    /// # Errors
    ///
    /// [`SolveError`] when there is no checked answer.
    fn solve(&self, cnf: &Cnf, slot: usize) -> Result<Answer, SolveError>;

    /// Solves one CNF and, when it is satisfiable, may give the values of the literals
    /// `wanted` in the solver's assignment, one per literal (any other count is not used).
    /// The values are not checked: they only choose the next call. By default there are
    /// none.
    ///
    /// # Errors
    ///
    /// [`SolveError`] when there is no checked answer.
    fn solve_values(
        &self,
        cnf: &Cnf,
        slot: usize,
        wanted: &[i32],
    ) -> Result<(Answer, Option<Vec<bool>>), SolveError> {
        let _ = wanted;
        self.solve(cnf, slot).map(|a| (a, None))
    }
}

/// The values of `wanted` in the `v` lines of a solver's output, or `None` when the output
/// does not give a value to each of them. Sized by the CNF; the output is held whole by the
/// caller.
fn values(out: &str, vars: u32, wanted: &[i32]) -> Option<Vec<bool>> {
    let mut val = vec![0i8; vars as usize + 1];
    for line in out.lines() {
        let Some(rest) = line.strip_prefix("v ") else {
            continue;
        };
        for t in rest.split_ascii_whitespace() {
            let l: i64 = t.parse().ok()?;
            let v = usize::try_from(l.unsigned_abs()).ok()?;
            if let Some(x) = val.get_mut(v) {
                *x = if l > 0 { 1 } else { -1 };
            }
        }
    }
    wanted
        .iter()
        .map(|&l| {
            let x = *val.get(l.unsigned_abs() as usize)?;
            (x != 0).then_some((x > 0) == (l > 0))
        })
        .collect()
}

/// `CaDiCaL` as a process, with each proof checked.
#[derive(Debug, Clone)]
pub struct ProcessSolver {
    /// The `cadical` binary.
    pub cadical: PathBuf,
    /// A directory for the CNF file and the output of the solver of each worker.
    pub dir: PathBuf,
    /// No call starts after this instant; the solver gets the time that is left.
    pub deadline: Option<Instant>,
}

impl ProcessSolver {
    /// The solver next to the pinned certifaiger `check` script (its `bin/` directory links
    /// it, see `nix/certifaiger.nix`).
    #[must_use]
    pub fn beside(check: &Path, dir: PathBuf) -> Self {
        let bin = check.parent().unwrap_or(Path::new("."));
        Self {
            cadical: bin.join("cadical"),
            dir,
            deadline: None,
        }
    }
}

fn tool_err(what: &str, e: &std::io::Error) -> SolveError {
    SolveError::Tool(format!("{what}: {e}"))
}

/// A checker that holds the clauses of `cnf` as its problem.
///
/// # Errors
///
/// The last clause has no `0` at its end, or the checker refuses one.
fn problem(cnf: &Cnf) -> Result<Checker, String> {
    let mut checker = Checker::new(cnf.vars).map_err(|e| e.to_string())?;
    for clause in cnf.lits.split_inclusive(|&l| l == 0) {
        let Some((0, lits)) = clause.split_last() else {
            return Err("the last clause has no end".to_owned());
        };
        checker.add_problem(lits).map_err(|e| e.to_string())?;
    }
    Ok(checker)
}

/// Checks the proof to its end. After an error it reads the rest, so that the solver can finish.
fn check(checker: &mut Checker, mut proof: impl Read) -> Result<(), ReadError> {
    let verdict = check_proof(checker, &mut proof);
    if verdict.is_err() {
        let _ = std::io::copy(&mut proof, &mut std::io::sink());
    }
    verdict
}

impl Solver for ProcessSolver {
    fn solve(&self, cnf: &Cnf, slot: usize) -> Result<Answer, SolveError> {
        self.call(cnf, slot, None).map(|(a, _)| a)
    }

    fn solve_values(
        &self,
        cnf: &Cnf,
        slot: usize,
        wanted: &[i32],
    ) -> Result<(Answer, Option<Vec<bool>>), SolveError> {
        self.call(cnf, slot, Some(wanted))
    }
}

impl ProcessSolver {
    /// One call; with `wanted`, the solver prints its assignment and the values of `wanted`
    /// are read from it.
    fn call(
        &self,
        cnf: &Cnf,
        slot: usize,
        wanted: Option<&[i32]>,
    ) -> Result<(Answer, Option<Vec<bool>>), SolveError> {
        let mut seconds = None;
        if let Some(d) = self.deadline {
            #[allow(
                clippy::disallowed_methods,
                reason = "the deadline only stops the check, it never reaches a verdict"
            )]
            let left = d.saturating_duration_since(Instant::now());
            if left.is_zero() {
                return Err(SolveError::Stopped);
            }
            seconds = Some(left.as_secs().max(1));
        }
        let cnf_path = self.dir.join(format!("w{slot}.cnf"));
        let out_path = self.dir.join(format!("w{slot}.out"));
        {
            let f = File::create(&cnf_path).map_err(|e| tool_err("cannot write the CNF", &e))?;
            let mut w = BufWriter::new(f);
            cnf.write_dimacs(&mut w)
                .and_then(|()| w.flush())
                .map_err(|e| tool_err("cannot write the CNF", &e))?;
        }
        let mut checker =
            problem(cnf).map_err(|e| SolveError::Tool(format!("the CNF is refused: {e}")))?;

        let mut sat = Command::new(&self.cadical);
        sat.env_clear().env("LC_ALL", "C");
        sat.args(["--quiet", "--unsat", "--lrat"]);
        if wanted.is_none() {
            sat.arg("-n");
        }
        if let Some(s) = seconds {
            sat.arg("-t").arg(s.to_string());
        }
        // The proof goes to the standard error output, which the quiet solver does not use. The
        // assignment goes to a file: one thread reads one pipe, so neither side waits for the other.
        sat.arg(&cnf_path).arg("/dev/fd/2");
        sat.stdin(Stdio::null())
            .stdout(if wanted.is_some() {
                Stdio::from(
                    File::create(&out_path)
                        .map_err(|e| tool_err("cannot write the output of cadical", &e))?,
                )
            } else {
                Stdio::null()
            })
            .stderr(Stdio::piped());
        let mut solver = sat
            .spawn()
            .map_err(|e| tool_err("cannot start cadical", &e))?;
        let verdict = match solver.stderr.take() {
            Some(proof) => check(&mut checker, proof),
            None => Err(ReadError::Incomplete),
        };
        let s = solver.wait().map_err(|e| tool_err("cadical", &e))?;
        match s.code() {
            Some(20) => match verdict {
                Ok(()) if checker.is_refuted() => Ok((Answer::Unsat, None)),
                Ok(()) => Err(SolveError::Tool("the proof refutes nothing".to_owned())),
                Err(e) => Err(SolveError::Tool(format!("the proof is not verified: {e}"))),
            },
            Some(10) => Ok((
                Answer::Sat,
                wanted.and_then(|w| {
                    let out = std::fs::read_to_string(&out_path).ok()?;
                    values(&out, cnf.vars, w)
                }),
            )),
            Some(0) if seconds.is_some() => Err(SolveError::Stopped),
            other => Err(SolveError::Tool(format!("cadical exited with {other:?}"))),
        }
    }
}
