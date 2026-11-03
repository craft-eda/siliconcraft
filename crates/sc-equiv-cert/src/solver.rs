//! The SAT calls of the own checker: `CaDiCaL` with an LRAT proof, checked by lrat-trim, both
//! as processes \[@lrat17\] \[@lrat-trim23\].
//!
//! An answer `Unsat` counts only when the solver exits with 20 and lrat-trim, reading the
//! same CNF file and the proof, exits with 20 (`s VERIFIED`), as in the `check` script of the
//! reference checker. The proof goes through a named pipe: lrat-trim reads it while the solver
//! writes it, so no proof is held in memory or on disk.

use std::fmt;
use std::fs::File;
use std::io::{BufWriter, Write};
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::time::Instant;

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

/// `CaDiCaL` and lrat-trim as processes.
#[derive(Debug, Clone)]
pub struct ProcessSolver {
    /// The `cadical` binary.
    pub cadical: PathBuf,
    /// The `lrat-trim` binary.
    pub lrat_trim: PathBuf,
    /// A directory for the CNF file and the proof pipe of each worker.
    pub dir: PathBuf,
    /// No call starts after this instant; the solver gets the time that is left.
    pub deadline: Option<Instant>,
}

impl ProcessSolver {
    /// The tools next to the pinned certifaiger `check` script (its `bin/` directory links
    /// them, see `nix/certifaiger.nix`).
    #[must_use]
    pub fn beside(check: &Path, dir: PathBuf) -> Self {
        let bin = check.parent().unwrap_or(Path::new("."));
        Self {
            cadical: bin.join("cadical"),
            lrat_trim: bin.join("lrat-trim"),
            dir,
            deadline: None,
        }
    }
}

fn tool_err(what: &str, e: &std::io::Error) -> SolveError {
    SolveError::Tool(format!("{what}: {e}"))
}

#[cfg(target_os = "macos")]
fn make_proof_pipe(proof: &Path) -> Result<(), SolveError> {
    // rustix does not expose FIFO creation on macOS. The system utility creates
    // the same named pipe without requiring unsafe code or a shell.
    let status = Command::new("/usr/bin/mkfifo")
        .env_clear()
        .env("LC_ALL", "C")
        .args(["-m", "600"])
        // A relative name beginning with '-' must remain a path argument.
        .arg(Path::new(".").join(proof))
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .status()
        .map_err(|e| tool_err("cannot make the proof pipe", &e))?;
    if status.success() {
        Ok(())
    } else {
        Err(SolveError::Tool(format!(
            "cannot make the proof pipe: mkfifo exited with {status}"
        )))
    }
}

#[cfg(not(target_os = "macos"))]
fn make_proof_pipe(proof: &Path) -> Result<(), SolveError> {
    rustix::fs::mkfifoat(
        rustix::fs::CWD,
        proof,
        rustix::fs::Mode::RUSR | rustix::fs::Mode::WUSR,
    )
    .map_err(|e| SolveError::Tool(format!("cannot make the proof pipe: {e}")))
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
        let proof = self.dir.join(format!("w{slot}.lrat"));
        {
            let f = File::create(&cnf_path).map_err(|e| tool_err("cannot write the CNF", &e))?;
            let mut w = BufWriter::new(f);
            cnf.write_dimacs(&mut w)
                .and_then(|()| w.flush())
                .map_err(|e| tool_err("cannot write the CNF", &e))?;
        }
        let _ = std::fs::remove_file(&proof);
        make_proof_pipe(&proof)?;

        let mut sat = Command::new(&self.cadical);
        sat.env_clear().env("LC_ALL", "C");
        sat.args(["--quiet", "--unsat", "--lrat"]);
        if wanted.is_none() {
            sat.arg("-n");
        }
        if let Some(s) = seconds {
            sat.arg("-t").arg(s.to_string());
        }
        sat.arg(&cnf_path).arg(&proof);
        sat.stdin(Stdio::null())
            .stdout(if wanted.is_some() {
                Stdio::piped()
            } else {
                Stdio::null()
            })
            .stderr(Stdio::null());
        let mut solver = sat
            .spawn()
            .map_err(|e| tool_err("cannot start cadical", &e))?;
        let mut checker = match Command::new(&self.lrat_trim)
            .env_clear()
            .env("LC_ALL", "C")
            .arg("--quiet")
            .arg(&cnf_path)
            .arg(&proof)
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .spawn()
        {
            Ok(c) => c,
            Err(e) => {
                let _ = solver.kill();
                let _ = solver.wait();
                return Err(tool_err("cannot start lrat-trim", &e));
            }
        };
        // The assignment comes at the end; read it to the end before waiting.
        let mut out = String::new();
        if let Some(mut o) = solver.stdout.take() {
            use std::io::Read as _;
            let _ = o.read_to_string(&mut out);
        }
        let s = solver.wait().map_err(|e| tool_err("cadical", &e))?;
        let answer = match s.code() {
            Some(20) => None,
            Some(10) => Some(Ok((
                Answer::Sat,
                wanted.and_then(|w| values(&out, cnf.vars, w)),
            ))),
            Some(0) if seconds.is_some() => Some(Err(SolveError::Stopped)),
            other => Some(Err(SolveError::Tool(format!(
                "cadical exited with {other:?}"
            )))),
        };
        if let Some(a) = answer {
            // The checker may still wait for the pipe to open; it is our own child.
            let _ = checker.kill();
            let _ = checker.wait();
            let _ = std::fs::remove_file(&proof);
            return a;
        }
        let c = checker.wait().map_err(|e| tool_err("lrat-trim", &e))?;
        let _ = std::fs::remove_file(&proof);
        match c.code() {
            Some(20) => Ok((Answer::Unsat, None)),
            other => Err(SolveError::Tool(format!(
                "lrat-trim did not verify the proof (exit {other:?})"
            ))),
        }
    }
}
