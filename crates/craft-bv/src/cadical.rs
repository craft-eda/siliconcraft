//! `CaDiCaL` as a process behind [`SatSolver`], with an LRAT proof that the formally proved
//! checker `craft-lrat` checks \[@lrat17\].
//!
//! This is the one place that knows the solver and the checker. The solver reads the clauses from
//! a file and writes its binary LRAT proof to a pipe. A thread of this process, named
//! [`CHECK_THREAD`], reads the pipe and gives the steps to the checker while the solver runs, so
//! that the CPU seconds of the check are known apart from those of the solver. The problem of the
//! checker is the clauses of the file in their order, the assumptions last. The proof has RUP
//! steps only, as `craft_lrat` takes no others: `CaDiCaL` 3.0.1 writes no other step with the options
//! that this module gives it, and a step that the checker refuses is the error [`PROOF`].

use std::fs::File;
use std::io::{BufWriter, Read, Write};
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::mpsc::{Receiver, Sender, channel};

use craft_api::diag::{Code, CodeInfo, Diagnostic};
use craft_blast::proved::{BlastError, Gates, Sink};
use craft_kernel::Job;
use craft_lrat::proved::Checker;
use craft_lrat::reader::check_proof;
use craft_sat::{Budget, Lit, Model, SatResult, SatSolver, SatStats, Var};
use nix::sys::resource::{UsageWho, getrusage};
use nix::time::{ClockId, clock_gettime};

/// A solver process failed.
pub const TOOL: Code = Code::error("SBV0001");
/// The proof of an unsatisfiable answer was refused.
pub const PROOF: Code = Code::error("SBV0002");

/// A store of `craft-blast` refused its clauses.
pub const STORE: Code = Code::error("SBV0005");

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
    CodeInfo {
        code: STORE,
        summary: "store refused its clauses",
        explanation: "The bit-blaster of `craft-blast` refused to give the clauses of a store: a \
                      clause was not taken, or there are more variables than a proof can name. \
                      There is no result. Severity: error.",
    },
];

/// What a solver says about its last unsatisfiable answer: the hook through which an engine with
/// proofs joins [`SatSolver`], which has none.
pub trait Certified: SatSolver {
    /// True when the last answer was unsatisfiable and a checker accepted its proof.
    fn proof_checked(&self) -> bool;

    /// Solves the clauses of a store of `craft-blast` and the unit clause of each of `roots`, and
    /// nothing else; clauses that were added before are not part of this call. The number of
    /// clauses is given with the answer.
    ///
    /// For `Proof::Formula` to be true an engine must make the problem of its proof checker
    /// from the same `gates.write` that gives the solver its clauses, in the same order, and
    /// then the units of the roots, and from no other source; see [`check_store`]. An engine
    /// that cannot do this has no business here and returns an error.
    ///
    /// # Errors
    ///
    /// As [`SatSolver::solve`], and a diagnostic for a store that `write` refuses.
    fn solve_store(
        &mut self,
        gates: Gates,
        roots: &[i32],
        budget: Budget,
        job: &Job,
    ) -> Result<(SatResult, u64), Diagnostic>;

    /// CPU seconds of the solver and of the proof check, summed over all calls so far.
    fn cpu(&self) -> (f64, f64) {
        (0.0, 0.0)
    }
}

/// A clause of the store as a clause of a solver: the variable `v` is the variable `v - 1`.
fn lit(l: i32) -> Lit {
    Lit::new(Var(l.unsigned_abs() - 1), l > 0)
}

/// Gives clauses to a solver and counts them.
pub(crate) struct ToSolver<'a, S: SatSolver + ?Sized>(pub(crate) &'a mut S, pub(crate) u64);

impl<S: SatSolver + ?Sized> Sink for ToSolver<'_, S> {
    fn clause(&mut self, clause: &[i32]) -> bool {
        let lits: Vec<Lit> = clause.iter().map(|&l| lit(l)).collect();
        self.0.add_clause(&lits);
        self.1 += 1;
        true
    }
}

fn store_refused(e: BlastError) -> Diagnostic {
    Diagnostic::new(STORE, format!("the store refused its clauses: {e}"))
}

/// The name of the thread that checks proofs. The benchmark leaves its CPU time out of the
/// scored time by this name.
pub const CHECK_THREAD: &str = "sc-lrat-check";

/// What the checker thread gets for one proof.
struct Proof {
    problem: Problem,
    steps: Box<dyn Read + Send>,
}

/// The clauses that a proof refutes.
enum Problem {
    /// The clauses of a DIMACS file, in order, and then the units.
    Text {
        text: Vec<u8>,
        vars: u32,
        units: Vec<i32>,
    },
    /// A store: its clauses in the order of `write`, and then the unit of each root. The
    /// checker is filled from the store and from nothing else.
    Store { gates: Gates, roots: Vec<i32> },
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
pub(crate) fn thread_cpu() -> f64 {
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
                    let verdict = match &job.problem {
                        Problem::Text { text, vars, units } => {
                            check(text, *vars, units, &mut job.steps)
                        }
                        Problem::Store { gates, roots } => {
                            check_store(gates, roots, &mut job.steps)
                        }
                    }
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
    /// The clauses of the last store that was solved, the units of its roots included.
    pub store_clauses: u64,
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
            store_clauses: 0,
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

    /// The clauses that were added.
    #[must_use]
    pub fn clauses(&self) -> u64 {
        self.clauses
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
}

/// Writes a DIMACS file: the header, the clauses of `text`, and the units.
fn write_file(
    path: &Path,
    vars: u32,
    clauses: u64,
    text: &[u8],
    units: &[i32],
) -> std::io::Result<()> {
    let mut w = BufWriter::new(File::create(path)?);
    writeln!(w, "p cnf {vars} {}", clauses + units.len() as u64)?;
    w.write_all(text)?;
    for &l in units {
        writeln!(w, "{l} 0")?;
    }
    w.flush()
}

/// Gives clauses to the text of a DIMACS file, and counts them.
struct ToText {
    text: Vec<u8>,
    clauses: u64,
}

impl Sink for ToText {
    fn clause(&mut self, clause: &[i32]) -> bool {
        for &l in clause {
            self.text.extend_from_slice(l.to_string().as_bytes());
            self.text.push(b' ');
        }
        self.text.extend_from_slice(b"0\n");
        self.clauses += 1;
        true
    }
}

/// Gives clauses to a checker. The first refusal is kept.
struct ToChecker<'a> {
    checker: &'a mut Checker,
    refused: Option<craft_lrat::proved::Error>,
}

impl Sink for ToChecker<'_> {
    fn clause(&mut self, clause: &[i32]) -> bool {
        match self.checker.add_problem(clause) {
            Ok(()) => true,
            Err(e) => {
                self.refused = Some(e);
                false
            }
        }
    }
}

/// Checks that the binary LRAT `proof` refutes the clauses that `gates.write` gives (all
/// variables, in order) and then the unit clause of each of `roots`. The checker is `craft-lrat`
/// and it gets the clauses from the store directly.
///
/// # Errors
///
/// [`PROOF`] with the reason, as for [`check`].
pub fn check_store(gates: &Gates, roots: &[i32], proof: impl Read) -> Result<(), Diagnostic> {
    let refused = |why: String| Diagnostic::new(PROOF, format!("the proof is refused: {why}"));
    let mut checker = Checker::new(gates.vars()).map_err(|e| refused(e.to_string()))?;
    let vars: Vec<u32> = (1..=gates.vars()).collect();
    let mut sink = ToChecker {
        checker: &mut checker,
        refused: None,
    };
    if let Err(e) = gates.write(&vars, &mut sink) {
        return Err(refused(
            sink.refused
                .map_or_else(|| e.to_string(), |r| r.to_string()),
        ));
    }
    for &r in roots {
        checker
            .add_problem(&[r])
            .map_err(|e| refused(e.to_string()))?;
    }
    check_proof(&mut checker, proof).map_err(|e| refused(e.to_string()))?;
    if checker.is_refuted() {
        Ok(())
    } else {
        Err(refused(
            "the checker does not refute the clauses".to_owned(),
        ))
    }
}

/// A checker that holds the clauses of `text` (`l1 l2 ... 0` for each clause, in the order of the
/// DIMACS file) and then the unit clauses `units`.
fn problem(text: &[u8], vars: u32, units: &[i32]) -> Result<Checker, String> {
    let refused = |e: craft_lrat::proved::Error| e.to_string();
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
/// clauses `units`. The checker is `craft-lrat`.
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

/// What one call of the solver is about.
enum Input<'a> {
    /// The clauses that were added, and the assumptions as clauses after them.
    Clauses(&'a [Lit]),
    /// The clauses of a store and the units of its roots, and nothing that was added.
    Store(Gates, &'a [i32]),
}

impl Cadical {
    /// Writes the clauses of `input` to `cnf`. The number of variables, what the checker gets as
    /// its problem and the core of an unsatisfiable answer.
    fn prepare(
        &mut self,
        input: Input<'_>,
        cnf: &Path,
    ) -> Result<(u32, Problem, Vec<Lit>), Diagnostic> {
        let mut core = Vec::new();
        let (vars, problem) = match input {
            Input::Clauses(assumptions) => {
                let units: Vec<i32> = assumptions.iter().map(|&l| dimacs_i32(l)).collect();
                write_file(cnf, self.vars, self.clauses, &self.text, &units)
                    .map_err(|e| tool("cannot write the clauses", e))?;
                core = assumptions.to_vec();
                core.sort_unstable();
                core.dedup();
                let text = if self.check {
                    self.text.clone()
                } else {
                    Vec::new()
                };
                let problem = Problem::Text {
                    text,
                    vars: self.vars,
                    units,
                };
                (self.vars, problem)
            }
            Input::Store(gates, roots) => {
                let mut sink = ToText {
                    text: Vec::new(),
                    clauses: 0,
                };
                let all: Vec<u32> = (1..=gates.vars()).collect();
                gates.write(&all, &mut sink).map_err(store_refused)?;
                write_file(cnf, gates.vars(), sink.clauses, &sink.text, roots)
                    .map_err(|e| tool("cannot write the clauses", e))?;
                self.store_clauses = sink.clauses + roots.len() as u64;
                let vars = gates.vars();
                (
                    vars,
                    Problem::Store {
                        gates,
                        roots: roots.to_vec(),
                    },
                )
            }
        };
        Ok((vars, problem, core))
    }
}

impl Cadical {
    fn call(
        &mut self,
        input: Input<'_>,
        budget: Budget,
        job: &Job,
    ) -> Result<SatResult, Diagnostic> {
        job.check()?;
        self.checked = false;
        self.stats.calls += 1;
        let dir = tempfile::tempdir().map_err(|e| tool("cannot make a folder", e))?;
        let (cnf, out) = (dir.path().join("f.cnf"), dir.path().join("f.out"));
        let (vars, problem, core) = self.prepare(input, &cnf)?;
        if let Some(path) = &self.dump {
            std::fs::copy(&cnf, path).map_err(|e| tool("cannot write the clauses", e))?;
            return Ok(SatResult::Exhausted);
        }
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
            let sent_job = self.worker.as_ref().map(|w| {
                w.jobs.send(Proof {
                    problem,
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
                let m = model(&text, vars)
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
                Ok(SatResult::Unsat(core))
            }
            Some(0) if limit.is_some() => Ok(SatResult::Exhausted),
            _ => Err(tool("cadical ended with", status)),
        }
    }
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
        self.call(Input::Clauses(assumptions), budget, job)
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

    fn solve_store(
        &mut self,
        gates: Gates,
        roots: &[i32],
        budget: Budget,
        job: &Job,
    ) -> Result<(SatResult, u64), Diagnostic> {
        let r = self.call(Input::Store(gates, roots), budget, job)?;
        Ok((r, self.store_clauses))
    }

    fn cpu(&self) -> (f64, f64) {
        (self.solver_cpu, self.checker_cpu)
    }
}
