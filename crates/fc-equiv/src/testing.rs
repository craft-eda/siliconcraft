//! Fakes for tests of this and other crates (feature `testing`).

use std::collections::BTreeMap;

use craft_api::diag::Diagnostic;
use craft_model::blast::mul::MulArch;
use craft_model::rules::Rules;
use fc_cert::solver::{Answer, Cnf, SolveError, Solver};

use crate::budget::Meter;
use crate::codes::{EQV0004, EQV0008};
use crate::runner::{Runner, Tool, ToolIdentity};

/// The rules that `equiv.frontend` (`word`) or `equiv.netlist` builds gold with, from the function that the
/// commands call.
#[must_use]
pub fn rules_of(word: bool) -> Rules {
    crate::run::rules_for(Rules::exact(), MulArch::default(), word)
}

/// A runner with the tools that a test gives it.
#[derive(Debug, Default)]
pub struct FakeRunner {
    identities: BTreeMap<Tool, ToolIdentity>,
    solver: Option<EngineSolver>,
    stopping: bool,
}

/// The solver of the certificate checker in this process: our proof engine on the CNF, without a proof
/// for `craft-lrat`. It is for tests of what the checker asks, never for a proof.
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
    fn solve(&self, cnf: &Cnf, slot: usize) -> Result<Answer, SolveError> {
        self.solve_values(cnf, slot, &[]).map(|a| a.0)
    }

    /// Asks one case for each of `wanted`, which is 1 in it, and one in which all of them are 0. The checker asks for
    /// the first of many claims that fails, and our engine does not find these cases by itself.
    fn solve_values(
        &self,
        cnf: &Cnf,
        _slot: usize,
        wanted: &[i32],
    ) -> Result<(Answer, Option<Vec<bool>>), SolveError> {
        use craft_prove::{Budget, Cone, Goal, Lit, ProveOpts, Task, Verdict};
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
        let mut cases = Vec::with_capacity(wanted.len() + 1);
        let mut rest = all;
        for l in wanted {
            let x = var[l.unsigned_abs() as usize].flip(*l < 0);
            cases.push(c.and(all, x).map_err(|e| fail(&e))?);
            rest = c.and(rest, !x).map_err(|e| fail(&e))?;
        }
        cases.push(rest);
        let goals: Vec<Goal> = cases.into_iter().map(|l| Goal::BothZero(l, l)).collect();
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
            goals: &goals,
            hints: &[],
            opts: &opts,
            stop_at_open: false,
            words: &[],
        };
        let job = craft_kernel::Job::new(None);
        let out = craft_prove::prove_shared(&task, &craft_prove::SharedOpts::default(), &job);
        let verdicts = out.map_err(|e| fail(&e))?.verdicts;
        if verdicts.iter().any(|v| matches!(v, Verdict::Refuted(_))) {
            return Ok((Answer::Sat, None));
        }
        if verdicts.iter().any(Verdict::is_open) {
            return Err(SolveError::Stopped);
        }
        Ok((Answer::Unsat, None))
    }
}

impl FakeRunner {
    /// A runner without a tool.
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    /// A runner that has the tools of the certificate checker in this process.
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
}

/// A meter that lets a run go on, or stops it at once.
#[derive(Debug, Clone, Copy)]
pub struct FakeMeter {
    stop: bool,
}

impl FakeMeter {
    /// A meter that never stops a run.
    #[must_use]
    pub fn open() -> Self {
        Self { stop: false }
    }

    /// A meter that stops a run before it does anything.
    #[must_use]
    pub fn closed() -> Self {
        Self { stop: true }
    }
}

impl Meter for FakeMeter {
    fn check(&self) -> Result<(), Diagnostic> {
        if self.stop {
            Err(Diagnostic::new(EQV0004, "the test stopped the run"))
        } else {
            Ok(())
        }
    }
}
