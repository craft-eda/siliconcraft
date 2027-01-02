//! `CaDiCaL` as a process behind [`SatSolver`], with an LRAT proof that `lrat-trim` checks
//! \[@lrat17\] \[@lrat-trim23\].
//!
//! This is the one place that knows the two tools. A call runs them on files, one after the
//! other, so that the cost of each is known.

use std::fs::File;
use std::io::{BufWriter, Write};
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};

use nix::sys::resource::{UsageWho, getrusage};
use sc_api::diag::{Code, CodeInfo, Diagnostic};
use sc_kernel::Job;
use sc_sat::{Budget, Lit, Model, SatResult, SatSolver, SatStats, Var};

/// A solver process failed.
pub const TOOL: Code = Code::error("SBV0001");
/// The proof of an unsatisfiable answer was refused.
pub const PROOF: Code = Code::error("SBV0002");

/// The codes of this crate.
pub const CODES: &[CodeInfo] = &[
    CodeInfo {
        code: TOOL,
        summary: "SAT solver process failed",
        explanation: "The SAT solver or the proof checker could not be started, could not write \
                      its files or ended in a way that is no answer. There is no result. \
                      Severity: error.",
    },
    CodeInfo {
        code: PROOF,
        summary: "unsatisfiability proof refused",
        explanation: "The SAT solver said that the clauses are unsatisfiable, but the proof \
                      checker did not accept its proof. The answer is not used. Severity: error.",
    },
];

/// What a solver says about its last unsatisfiable answer: the hook through which an engine with
/// proofs joins [`SatSolver`], which has none.
pub trait Certified: SatSolver {
    /// True when the last answer was unsatisfiable and a checker accepted its proof.
    fn proof_checked(&self) -> bool;
}

/// The engine.
pub struct Cadical {
    program: PathBuf,
    /// The proof checker; without it no proof is written.
    checker: Option<PathBuf>,
    /// Called between the answer of the solver and the check of the proof.
    on_answer: Option<fn(bool)>,
    /// Where the clauses of a call are written instead of solved.
    dump: Option<PathBuf>,
    vars: u32,
    /// The clauses in the form of a DIMACS file.
    text: Vec<u8>,
    clauses: u64,
    checked: bool,
    stats: SatStats,
    /// CPU seconds of the solver processes.
    pub solver_cpu: f64,
    /// CPU seconds of the checker processes.
    pub checker_cpu: f64,
}

fn tool(what: &str, e: impl std::fmt::Display) -> Diagnostic {
    Diagnostic::new(TOOL, format!("{what}: {e}"))
}

/// The CPU seconds of the child processes that ended.
#[must_use]
pub fn children_cpu() -> f64 {
    getrusage(UsageWho::RUSAGE_CHILDREN).map_or(0.0, |u| {
        let seconds = |t: nix::sys::time::TimeVal| {
            let whole = u64::try_from(t.tv_sec()).unwrap_or(0);
            let micros = u64::try_from(t.tv_usec()).unwrap_or(0);
            (std::time::Duration::from_secs(whole) + std::time::Duration::from_micros(micros))
                .as_secs_f64()
        };
        seconds(u.user_time()) + seconds(u.system_time())
    })
}

impl Cadical {
    /// The engine with the given programs.
    #[must_use]
    pub fn new(cadical: PathBuf, checker: Option<PathBuf>) -> Self {
        Self {
            program: cadical,
            checker,
            on_answer: None,
            dump: None,
            vars: 0,
            text: Vec::new(),
            clauses: 0,
            checked: false,
            stats: SatStats::default(),
            solver_cpu: 0.0,
            checker_cpu: 0.0,
        }
    }

    /// The programs that the variables `SC_CADICAL` and `SC_LRAT_TRIM` of the `smt` shell name.
    #[must_use]
    pub fn from_env(check: bool) -> Option<Self> {
        let path = |k| std::env::var_os(k).map(PathBuf::from);
        let checker = if check {
            Some(path("SC_LRAT_TRIM")?)
        } else {
            None
        };
        Some(Self::new(path("SC_CADICAL")?, checker))
    }

    /// Sets a function that is called with the answer (true for satisfiable) before the proof is
    /// checked.
    pub fn on_answer(&mut self, f: fn(bool)) {
        self.on_answer = Some(f);
    }

    /// Makes the next call write its clauses to `path` in the form of a DIMACS file and answer
    /// [`SatResult::Exhausted`], without a solver.
    pub fn dump_to(&mut self, path: PathBuf) {
        self.dump = Some(path);
    }

    fn write(&self, path: &Path, units: &[Lit]) -> std::io::Result<()> {
        let mut w = BufWriter::new(File::create(path)?);
        writeln!(
            w,
            "p cnf {} {}",
            self.vars,
            self.clauses + units.len() as u64
        )?;
        w.write_all(&self.text)?;
        for &l in units {
            writeln!(w, "{} 0", dimacs(l))?;
        }
        w.flush()
    }
}

fn dimacs(l: Lit) -> i64 {
    let v = i64::from(l.var().0) + 1;
    if l.is_neg() { -v } else { v }
}

/// The assignment in the `v` lines of the output.
fn model(out: &[u8], vars: u32) -> Option<Vec<bool>> {
    let mut m = vec![false; vars as usize];
    for line in std::str::from_utf8(out)
        .ok()?
        .lines()
        .filter_map(|l| l.strip_prefix("v "))
    {
        for t in line.split_ascii_whitespace() {
            let l: i64 = t.parse().ok()?;
            if l > 0 {
                *m.get_mut(usize::try_from(l - 1).ok()?)? = true;
            }
        }
    }
    Some(m)
}

impl SatSolver for Cadical {
    fn name(&self) -> &'static str {
        "cadical"
    }

    fn new_var(&mut self) -> Var {
        self.vars += 1;
        Var(self.vars - 1)
    }

    fn num_vars(&self) -> u32 {
        self.vars
    }

    fn add_clause(&mut self, lits: &[Lit]) {
        for &l in lits {
            self.vars = self.vars.max(l.var().0 + 1);
            let mut digits = [0u8; 20];
            let (mut n, mut at) = (dimacs(l).unsigned_abs(), digits.len());
            while n > 0 {
                at -= 1;
                digits[at] = b'0' + (n % 10) as u8;
                n /= 10;
            }
            if l.is_neg() {
                self.text.push(b'-');
            }
            self.text.extend_from_slice(&digits[at..]);
            self.text.push(b' ');
        }
        self.text.extend_from_slice(b"0\n");
        self.clauses += 1;
    }

    /// The assumptions are clauses of the call, so a core is all of them.
    fn solve(
        &mut self,
        assumptions: &[Lit],
        budget: Budget,
        job: &Job,
    ) -> Result<SatResult, Diagnostic> {
        job.check()?;
        self.checked = false;
        self.stats.calls += 1;
        if let Some(path) = &self.dump {
            self.write(path, assumptions)
                .map_err(|e| tool("cannot write the clauses", e))?;
            return Ok(SatResult::Exhausted);
        }
        let dir = tempfile::tempdir().map_err(|e| tool("cannot make a folder", e))?;
        let (cnf, proof) = (dir.path().join("f.cnf"), dir.path().join("f.lrat"));
        self.write(&cnf, assumptions)
            .map_err(|e| tool("cannot write the clauses", e))?;
        let before = children_cpu();
        let mut c = Command::new(&self.program);
        // Bitwuzla 0.9.1 sets this option too (`src/sat/cadical.cpp`): the shrinking of learnt
        // clauses costs conflicts on circuits.
        c.env_clear().args(["--quiet", "--shrink=0"]);
        let limit = match (budget.conflicts, job.remaining()) {
            (Some(a), Some(b)) => Some(a.min(b)),
            (a, b) => a.or(b),
        };
        if let Some(n) = limit {
            c.arg("-c").arg(n.min(i32::MAX as u64).to_string());
        }
        c.arg(&cnf);
        if self.checker.is_some() {
            c.arg("--lrat").arg(&proof);
        }
        let out = c
            .stdin(Stdio::null())
            .stderr(Stdio::null())
            .output()
            .map_err(|e| tool("cannot start cadical", e))?;
        self.solver_cpu += children_cpu() - before;
        job.charge(1)?;
        match out.status.code() {
            Some(10) => {
                if let Some(f) = self.on_answer {
                    f(true);
                }
                let m = model(&out.stdout, self.vars)
                    .ok_or_else(|| tool("cadical", "the assignment cannot be read"))?;
                Ok(SatResult::Sat(Model::new(m)))
            }
            Some(20) => {
                if let Some(f) = self.on_answer {
                    f(false);
                }
                if let Some(t) = &self.checker {
                    let before = children_cpu();
                    let s = Command::new(t)
                        .env_clear()
                        .arg("--quiet")
                        .args([&cnf, &proof])
                        .stdin(Stdio::null())
                        .stdout(Stdio::null())
                        .stderr(Stdio::null())
                        .status()
                        .map_err(|e| tool("cannot start lrat-trim", e))?;
                    self.checker_cpu += children_cpu() - before;
                    if s.code() != Some(20) {
                        return Err(Diagnostic::new(PROOF, format!("lrat-trim ended with {s}")));
                    }
                    self.checked = true;
                }
                let mut core = assumptions.to_vec();
                core.sort_unstable();
                core.dedup();
                Ok(SatResult::Unsat(core))
            }
            Some(0) if limit.is_some() => Ok(SatResult::Exhausted),
            _ => Err(tool("cadical ended with", out.status)),
        }
    }

    fn reset(&mut self) {
        self.vars = 0;
        self.clauses = 0;
        self.text.clear();
    }

    fn stats(&self) -> SatStats {
        self.stats
    }
}

impl Certified for Cadical {
    fn proof_checked(&self) -> bool {
        self.checked
    }
}
