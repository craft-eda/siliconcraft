//! Fakes for tests of this and other crates (feature `testing`).

use std::collections::BTreeMap;
use std::ffi::OsString;
use std::sync::Mutex;
use std::sync::atomic::{AtomicU64, Ordering};

use sc_api::diag::Diagnostic;
use sc_equiv_cert::solver::{Answer, Cnf, SolveError, Solver};

use crate::budget::Meter;
use crate::codes::{EQV0004, EQV0008};
use crate::runner::{Capture, Invocation, Limits, ProcessResult, Runner, Tool, ToolIdentity};

/// The files a fake call writes: path and bytes.
type Files = Vec<(std::path::PathBuf, Vec<u8>)>;

/// A runner that answers from a table of (tool, args) to a result.
///
/// A call that is not in the table panics: it is a miss of the test harness, not a tool
/// failure.
#[derive(Debug, Default)]
pub struct FakeRunner {
    runs: BTreeMap<(Tool, Vec<OsString>), ProcessResult>,
    identities: BTreeMap<Tool, ToolIdentity>,
    files: BTreeMap<(Tool, Vec<OsString>), Files>,
    calls: Mutex<Vec<Invocation>>,
    solver: Option<EngineSolver>,
    stopping: bool,
}

/// The solver of the certificate checker in this process: our proof engine on the CNF, without a proof
/// for lrat-trim. It is for tests of what the checker asks, never for a proof.
#[derive(Debug, Clone, Copy, Default)]
pub struct EngineSolver;

/// A solver that is out of time for every question.
#[derive(Debug)]
struct StoppedSolver;

impl Solver for StoppedSolver {
    fn solve(&self, _cnf: &Cnf, _slot: usize) -> Result<Answer, SolveError> {
        Err(SolveError::Stopped)
    }
}

impl Solver for EngineSolver {
    fn solve(&self, cnf: &Cnf, _slot: usize) -> Result<Answer, SolveError> {
        use sc_prove::{Budget, Cone, Goal, Lit, ProveOpts, Task, Verdict};
        let fail = |e: &dyn std::fmt::Display| SolveError::Tool(e.to_string());
        let mut c = Cone::new(cnf.vars, cnf.lits.len());
        let mut var = vec![Lit::FALSE];
        for k in 0..cnf.vars {
            var.push(c.leaf(k).map_err(|e| fail(&e))?);
        }
        let mut all = Lit::TRUE;
        for clause in cnf.lits.split(|l| *l == 0).take(cnf.clauses as usize) {
            let mut none = Lit::TRUE;
            for l in clause {
                let x = var[l.unsigned_abs() as usize].flip(*l > 0);
                none = c.and(none, x).map_err(|e| fail(&e))?;
            }
            all = c.and(all, !none).map_err(|e| fail(&e))?;
        }
        let opts = ProveOpts {
            sim_words: 1,
            budget: Budget::conflicts(1_000_000),
            escalation: 0,
            members: 1,
            local: false,
            seed: 1,
        };
        let task = Task {
            cone: &c,
            goals: &[Goal::BothZero(all, all)],
            hints: &[],
            opts: &opts,
            stop_at_open: false,
        };
        let job = sc_kernel::Job::new(None);
        let out = sc_prove::prove_shared(&task, &sc_prove::SharedOpts::default(), &job);
        match out.map_err(|e| fail(&e))?.verdicts.first() {
            Some(Verdict::Proved { .. }) => Ok(Answer::Unsat),
            Some(Verdict::Refuted(_)) => Ok(Answer::Sat),
            _ => Err(SolveError::Stopped),
        }
    }
}

impl FakeRunner {
    /// An empty table.
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    /// Answer `tool` called with exactly `args` with `result`.
    #[must_use]
    pub fn with_run<S: Into<OsString>>(
        mut self,
        tool: Tool,
        args: impl IntoIterator<Item = S>,
        result: ProcessResult,
    ) -> Self {
        let args = args.into_iter().map(Into::into).collect();
        self.runs.insert((tool, args), result);
        self
    }

    /// Like [`FakeRunner::with_run`], and the call also writes `files` (path, bytes), as a tool
    /// writes its result files.
    #[must_use]
    pub fn with_run_writing<S: Into<OsString>>(
        mut self,
        tool: Tool,
        args: impl IntoIterator<Item = S>,
        result: ProcessResult,
        files: Vec<(std::path::PathBuf, Vec<u8>)>,
    ) -> Self {
        let args: Vec<OsString> = args.into_iter().map(Into::into).collect();
        self.files.insert((tool, args.clone()), files);
        self.runs.insert((tool, args), result);
        self
    }

    /// A runner that has the tools of the certificate checker of the engine `cones` in this process.
    #[must_use]
    pub fn checking(mut self) -> Self {
        self.solver = Some(EngineSolver);
        let identity = ToolIdentity {
            path: "/in/process/check".into(),
            version: "test".to_owned(),
            blake3: String::new(),
        };
        self.with_identity(Tool::Certifaiger, identity)
    }

    /// The same runner with a solver that is out of time for every question.
    #[must_use]
    pub fn stopping(mut self) -> Self {
        self.stopping = true;
        self
    }

    /// The invocations made so far, in order.
    #[must_use]
    pub fn calls(&self) -> Vec<Invocation> {
        self.calls
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .clone()
    }

    /// Answer `identify(tool)` with `identity`. A tool without one is unavailable.
    #[must_use]
    pub fn with_identity(mut self, tool: Tool, identity: ToolIdentity) -> Self {
        self.identities.insert(tool, identity);
        self
    }
}

impl Runner for FakeRunner {
    fn identify(&self, tool: Tool) -> Result<ToolIdentity, Diagnostic> {
        self.identities.get(&tool).cloned().ok_or_else(|| {
            Diagnostic::new(EQV0008, format!("the fake runner has no tool {tool:?}"))
        })
    }

    fn solver(&self) -> Option<&dyn Solver> {
        if self.stopping {
            return Some(&StoppedSolver);
        }
        self.solver.as_ref().map(|s| s as &dyn Solver)
    }

    fn run(&self, inv: &Invocation, _limits: &Limits) -> Result<ProcessResult, Diagnostic> {
        self.calls
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .push(inv.clone());
        let Some(r) = self.runs.get(&(inv.tool, inv.args.clone())) else {
            panic!(
                "FakeRunner: no answer for {:?} with args {:?}",
                inv.tool, inv.args
            )
        };
        for (path, bytes) in self
            .files
            .get(&(inv.tool, inv.args.clone()))
            .into_iter()
            .flatten()
        {
            std::fs::write(path, bytes).map_err(|e| {
                Diagnostic::new(EQV0008, format!("the fake runner cannot write: {e}"))
            })?;
        }
        let mut r = r.clone();
        // Like the process runner: a file capture holds the stream and the result does not.
        let place = |cap: &Capture, bytes: Vec<u8>| -> Result<Vec<u8>, Diagnostic> {
            match cap {
                Capture::File(p) => {
                    std::fs::write(inv.cwd.join(p), &bytes).map_err(|e| {
                        Diagnostic::new(EQV0008, format!("the fake runner cannot write: {e}"))
                    })?;
                    Ok(Vec::new())
                }
                Capture::Memory { .. } => Ok(bytes),
            }
        };
        r.stdout = place(&inv.stdout, std::mem::take(&mut r.stdout))?;
        r.stderr = place(&inv.stderr, std::mem::take(&mut r.stderr))?;
        Ok(r)
    }
}

/// A meter that stops once more than `limit` units are charged.
#[derive(Debug)]
pub struct CountingMeter {
    limit: u64,
    used: AtomicU64,
}

impl CountingMeter {
    /// A meter that allows `limit` units.
    #[must_use]
    pub fn new(limit: u64) -> Self {
        Self {
            limit,
            used: AtomicU64::new(0),
        }
    }

    /// The units charged so far.
    #[must_use]
    pub fn used(&self) -> u64 {
        self.used.load(Ordering::Relaxed)
    }

    fn over(&self, used: u64) -> Result<(), Diagnostic> {
        if used > self.limit {
            Err(Diagnostic::new(
                EQV0004,
                format!("budget of {} units spent ({used} charged)", self.limit),
            ))
        } else {
            Ok(())
        }
    }
}

impl Meter for CountingMeter {
    fn charge(&self, units: u64) -> Result<(), Diagnostic> {
        let after = self
            .used
            .try_update(Ordering::Relaxed, Ordering::Relaxed, |u| {
                Some(u.saturating_add(units))
            })
            .map_or_else(|u| u, |before| before.saturating_add(units));
        self.over(after)
    }

    fn check(&self) -> Result<(), Diagnostic> {
        self.over(self.used())
    }
}

/// The x latches of gold that start at 0 (their names end in `.x`), for the tests that force a
/// wrong prune (`run::run_frontend_forcing_zeros`).
#[must_use]
pub fn gold_x_latches(aig: &sc_equiv_aig::Aig) -> Vec<sc_equiv_aig::LatchId> {
    (1..=aig.num_vars())
        .filter_map(|v| match aig.node(v) {
            Some(sc_equiv_aig::aig::Node::Latch(id)) => Some(id),
            _ => None,
        })
        .filter(|id| {
            aig.latch(*id).is_some_and(|l| {
                l.name.rsplit('.').next() == Some("x") && l.init == sc_equiv_aig::Init::Zero
            })
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use std::path::PathBuf;
    use std::time::Duration;

    use super::*;
    use crate::runner::Capture;

    fn inv(args: &[&str]) -> Invocation {
        Invocation {
            tool: Tool::SlangDriver,
            args: args.iter().map(OsString::from).collect(),
            env: Vec::new(),
            cwd: PathBuf::from("."),
            stdout: Capture::Memory { cap_bytes: 16 },
            stderr: Capture::Memory { cap_bytes: 16 },
        }
    }

    fn result(exit: i32, out: &str) -> ProcessResult {
        ProcessResult {
            exit: Some(exit),
            stdout: out.as_bytes().to_vec(),
            stderr: Vec::new(),
            truncated: false,
            wall: Duration::ZERO,
            peak_rss_bytes: None,
            stopped: None,
        }
    }

    const LIMITS: Limits = Limits {
        time: Duration::from_secs(1),
        memory_bytes: 1 << 20,
    };

    #[test]
    fn fake_runner_answers_by_args() {
        let r = FakeRunner::new()
            .with_run(Tool::SlangDriver, ["a"], result(0, "first"))
            .with_run(Tool::SlangDriver, ["b"], result(3, "second"));
        let a = r.run(&inv(&["a"]), &LIMITS).unwrap();
        assert_eq!((a.exit, a.stdout.as_slice()), (Some(0), &b"first"[..]));
        let b = r.run(&inv(&["b"]), &LIMITS).unwrap();
        assert_eq!((b.exit, b.stdout.as_slice()), (Some(3), &b"second"[..]));
        let e = r.identify(Tool::Certifaiger).unwrap_err();
        assert_eq!(e.code().as_str(), "EQV0008");
        assert!(e.message.contains("Certifaiger"), "{}", e.message);
    }

    #[test]
    #[should_panic(expected = "no answer for SlangDriver")]
    fn fake_runner_unknown_call_panics() {
        let r = FakeRunner::new().with_run(Tool::SlangDriver, ["a"], result(0, ""));
        let _ = r.run(&inv(&["other"]), &LIMITS);
    }

    #[test]
    #[should_panic(expected = "no answer for Certifaiger")]
    fn fake_runner_other_tool_panics() {
        let r = FakeRunner::new().with_run(Tool::SlangDriver, ["a"], result(0, ""));
        let mut i = inv(&["a"]);
        i.tool = Tool::Certifaiger;
        let _ = r.run(&i, &LIMITS);
    }

    #[test]
    fn counting_meter_stops_at_budget() {
        let m = CountingMeter::new(10);
        m.charge(4).unwrap();
        m.charge(6).unwrap();
        m.check().unwrap();
        assert_eq!(m.used(), 10);
        let e = m.charge(1).unwrap_err();
        assert_eq!(e.code().as_str(), "EQV0004");
        assert!(e.message.contains("10 units"), "{}", e.message);
        assert_eq!(m.check().unwrap_err().code().as_str(), "EQV0004");
    }

    #[test]
    fn counting_meter_saturates_instead_of_wrapping() {
        let m = CountingMeter::new(10);
        assert_eq!(m.charge(u64::MAX).unwrap_err().code().as_str(), "EQV0004");
        assert_eq!(m.charge(2).unwrap_err().code().as_str(), "EQV0004");
        assert_eq!(m.used(), u64::MAX);
        assert_eq!(m.check().unwrap_err().code().as_str(), "EQV0004");
    }
}
