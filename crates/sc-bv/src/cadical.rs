//! `CaDiCaL` as a process behind [`SatSolver`], with an LRAT proof that the formally proved
//! checker `sc-lrat` checks \[@lrat17\].
//!
//! This is the one place that knows the solver and the checker. The solver reads the clauses from
//! a file and writes its binary LRAT proof to a pipe. A thread of this process, named
//! [`CHECK_THREAD`], reads the pipe and gives the steps to the checker while the solver runs, so
//! that the CPU seconds of the check are known apart from those of the solver. The problem of the
//! checker is the clauses of the file in their order, the assumptions last. The proof has RUP
//! steps only, as `sc_lrat` takes no others: `CaDiCaL` 3.0.1 writes no other step with the options
//! that this module gives it, and a step that the checker refuses is the error [`PROOF`].

use std::fs::File;
use std::io::{BufWriter, Read, Write};
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::mpsc::{Receiver, Sender, channel};

use nix::sys::resource::{UsageWho, getrusage};
use nix::time::{ClockId, clock_gettime};
use sc_api::diag::{Code, CodeInfo, Diagnostic};
use sc_kernel::Job;
use sc_lrat::proved::Checker;
use sc_lrat::reader::check_proof;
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
        explanation: "The SAT solver could not be started, could not write its files or ended \
                      in a way that is no answer, or the checker thread of the proof failed. \
                      There is no result. Severity: error.",
    },
    CodeInfo {
        code: PROOF,
        summary: "unsatisfiability proof refused",
        explanation: "The SAT solver said that the clauses are unsatisfiable, but the proof \
                      checker did not refute the clauses with its proof: a step is refused, the \
                      proof is not in the binary LRAT form, is not RUP steps only or ends \
                      without the empty clause. The answer is not used. Severity: error.",
    },
];

/// What a solver says about its last unsatisfiable answer: the hook through which an engine with
/// proofs joins [`SatSolver`], which has none.
pub trait Certified: SatSolver {
    /// True when the last answer was unsatisfiable and a checker accepted its proof.
    fn proof_checked(&self) -> bool;
}

/// The name of the thread that checks proofs. The benchmark leaves its CPU time out of the
/// scored time by this name.
pub const CHECK_THREAD: &str = "sc-lrat-check";

/// What the checker thread gets for one proof.
struct Proof {
    text: Vec<u8>,
    vars: u32,
    units: Vec<i32>,
    steps: Box<dyn Read + Send>,
}

/// The checker thread. It lives as long as its engine, so that its CPU time stays in the process
/// counters of the operating system under its own name.
struct Worker {
    jobs: Sender<Proof>,
    answers: Receiver<(Result<(), String>, f64)>,
}

/// CPU seconds of the calling thread.
#[allow(
    clippy::cast_precision_loss,
    reason = "seconds of CPU time, far below 2^52"
)]
fn thread_cpu() -> f64 {
    clock_gettime(ClockId::CLOCK_THREAD_CPUTIME_ID)
        .map_or(0.0, |t| t.tv_sec() as f64 + t.tv_nsec() as f64 * 1e-9)
}

impl Worker {
    fn start() -> std::io::Result<Self> {
        let (jobs, job_rx) = channel::<Proof>();
        let (answer_tx, answers) = channel();
        std::thread::Builder::new()
            .name(CHECK_THREAD.to_owned())
            .spawn(move || {
                for mut job in job_rx {
                    let start = thread_cpu();
                    let verdict = check(&job.text, job.vars, &job.units, &mut job.steps)
                        .map_err(|d| d.message);
                    // The proof is read to its end, so that the solver can finish.
                    let _ = std::io::copy(&mut job.steps, &mut std::io::sink());
                    if answer_tx.send((verdict, thread_cpu() - start)).is_err() {
                        break;
                    }
                }
            })?;
        Ok(Self { jobs, answers })
    }
}

/// The engine.
pub struct Cadical {
    program: PathBuf,
    /// Whether an unsatisfiable answer gets a proof and a check.
    check: bool,
    worker: Option<Worker>,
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
    /// CPU seconds of the checker thread.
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
    /// The engine with the given solver program; with `check` an unsatisfiable answer comes with
    /// a checked proof.
    #[must_use]
    pub fn new(cadical: PathBuf, check: bool) -> Self {
        Self {
            program: cadical,
            check,
            worker: None,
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

    /// The solver that the variable `SC_CADICAL` of the `smt` shell names.
    #[must_use]
    pub fn from_env(check: bool) -> Option<Self> {
        Some(Self::new(
            std::env::var_os("SC_CADICAL").map(PathBuf::from)?,
            check,
        ))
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

/// A checker that holds the clauses of `text` (`l1 l2 ... 0` for each clause, in the order of the
/// DIMACS file) and then the unit clauses `units`.
fn problem(text: &[u8], vars: u32, units: &[i32]) -> Result<Checker, String> {
    let refused = |e: sc_lrat::proved::Error| e.to_string();
    let mut checker = Checker::new(vars).map_err(refused)?;
    let mut clause = Vec::new();
    for word in text
        .split(u8::is_ascii_whitespace)
        .filter(|w| !w.is_empty())
    {
        let lit: i32 = std::str::from_utf8(word)
            .ok()
            .and_then(|w| w.parse().ok())
            .ok_or("the clauses are not a DIMACS body")?;
        if lit == 0 {
            checker.add_problem(&clause).map_err(refused)?;
            clause.clear();
        } else {
            clause.push(lit);
        }
    }
    if !clause.is_empty() {
        return Err("the last clause has no end".to_owned());
    }
    for &u in units {
        checker.add_problem(&[u]).map_err(refused)?;
    }
    Ok(checker)
}

/// Checks that the binary LRAT `proof` refutes the clauses of `text` (`l1 l2 ... 0` for each
/// clause, in the order of the DIMACS file, over the variables `1..=vars`) and then the unit
/// clauses `units`. The checker is `sc-lrat`.
///
/// # Errors
///
/// [`PROOF`] with the reason when the proof does not refute the clauses: a step that the checker
/// refuses (a RAT step included), bytes that are not binary LRAT, a proof without the empty
/// clause, or clauses that the checker refuses.
pub fn check(text: &[u8], vars: u32, units: &[i32], proof: impl Read) -> Result<(), Diagnostic> {
    let refused = |why: String| Diagnostic::new(PROOF, format!("the proof is refused: {why}"));
    let mut checker = problem(text, vars, units).map_err(refused)?;
    check_proof(&mut checker, proof).map_err(|e| refused(e.to_string()))?;
    if checker.is_refuted() {
        Ok(())
    } else {
        Err(refused(
            "the checker does not refute the clauses".to_owned(),
        ))
    }
}

fn dimacs_i32(l: Lit) -> i32 {
    i32::try_from(dimacs(l)).unwrap_or(0)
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
        let (cnf, out) = (dir.path().join("f.cnf"), dir.path().join("f.out"));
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
        if self.check {
            // The proof goes to the standard error output, which the quiet solver does not use.
            // The assignment goes to a file, so that no pipe waits for the other.
            c.arg("--lrat").arg("/dev/fd/2").stderr(Stdio::piped());
        } else {
            c.stderr(Stdio::null());
        }
        let file = File::create(&out).map_err(|e| tool("cannot write the output of cadical", e))?;
        let mut child = c
            .stdin(Stdio::null())
            .stdout(file)
            .spawn()
            .map_err(|e| tool("cannot start cadical", e))?;
        let mut sent = false;
        if let Some(proof) = child.stderr.take() {
            if self.worker.is_none() {
                self.worker =
                    Some(Worker::start().map_err(|e| tool("cannot start the checker thread", e))?);
            }
            let units = assumptions.iter().map(|&l| dimacs_i32(l)).collect();
            let sent_job = self.worker.as_ref().map(|w| {
                w.jobs.send(Proof {
                    text: self.text.clone(),
                    vars: self.vars,
                    units,
                    steps: Box::new(proof),
                })
            });
            sent = matches!(sent_job, Some(Ok(())));
        }
        let status = child
            .wait()
            .map_err(|e| tool("cannot wait for cadical", e))?;
        self.solver_cpu += children_cpu() - before;
        let verdict = if sent {
            let answer = self.worker.as_ref().map(|w| w.answers.recv());
            match answer {
                Some(Ok((v, cpu))) => {
                    self.checker_cpu += cpu;
                    Some(v)
                }
                _ => return Err(tool("the checker thread", "it ended")),
            }
        } else {
            None
        };
        job.charge(1)?;
        match status.code() {
            Some(10) => {
                if let Some(f) = self.on_answer {
                    f(true);
                }
                let text = std::fs::read(&out).map_err(|e| tool("cannot read cadical", e))?;
                let m = model(&text, self.vars)
                    .ok_or_else(|| tool("cadical", "the assignment cannot be read"))?;
                Ok(SatResult::Sat(Model::new(m)))
            }
            Some(20) => {
                if let Some(f) = self.on_answer {
                    f(false);
                }
                if self.check {
                    match verdict {
                        Some(Ok(())) => self.checked = true,
                        Some(Err(why)) => return Err(Diagnostic::new(PROOF, why)),
                        None => return Err(tool("the checker thread", "it got no proof")),
                    }
                }
                let mut core = assumptions.to_vec();
                core.sort_unstable();
                core.dedup();
                Ok(SatResult::Unsat(core))
            }
            Some(0) if limit.is_some() => Ok(SatResult::Exhausted),
            _ => Err(tool("cadical ended with", status)),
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
