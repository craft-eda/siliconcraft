//! The driver of the pinned certificate checker.
//!
//! The checker is the unmodified `check` script of certifaiger (`CaDiCaL` with `--lrat`, proofs
//! checked by lrat-trim). This module holds what is pure: the command line and the judge that
//! turns the exit status and the output of one run into a [`CertReport`]. It starts no
//! process; the caller runs the tool and passes the result back.
//!
//! The judge reads the output of the pinned build only. It accepts on the exact accept
//! pattern, and it refuses to guess: output that matches neither the accept pattern nor a
//! failure line of the script is [`CertOutcome::Unknown`], never an accept.
//!
//! Cost: one pass over the output, linear in its size.

use std::collections::BTreeSet;
use std::ffi::OsString;
use std::fmt::Write as _;
use std::path::Path;

/// One check of the certifaiger `check` script. The script runs one SAT instance for each.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord)]
pub enum Obligation {
    /// The initial states of the model are in the witness.
    Reset,
    /// The transition relation of the witness matches the model.
    Transition,
    /// The invariant of the witness excludes every bad state.
    Safety,
    /// The invariant holds in the initial states.
    Base,
    /// The invariant is closed under the transition relation.
    Inductive,
    /// Any other check the script reports, by its name.
    Other(String),
}

impl Obligation {
    /// The obligation the script calls `name`.
    #[must_use]
    pub fn from_name(name: &str) -> Self {
        match name {
            "Reset" => Self::Reset,
            "Transition" => Self::Transition,
            "Safety" => Self::Safety,
            "Base" => Self::Base,
            "Inductive" => Self::Inductive,
            other => Self::Other(other.to_owned()),
        }
    }

    /// The name the script prints.
    #[must_use]
    pub fn name(&self) -> &str {
        match self {
            Self::Reset => "Reset",
            Self::Transition => "Transition",
            Self::Safety => "Safety",
            Self::Base => "Base",
            Self::Inductive => "Inductive",
            Self::Other(n) => n,
        }
    }
}

/// The result of the SAT instance of one obligation.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ObligationResult {
    /// Unsatisfiable: the obligation holds.
    Passed,
    /// Satisfiable: the obligation does not hold.
    Failed,
    /// The output has no result for it.
    NotReported,
}

/// The result of the LRAT proof check of one obligation.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum LratStatus {
    /// lrat-trim verified the proof.
    Verified,
    /// lrat-trim rejected the proof.
    Failed,
    /// The output has no verified proof for it.
    NotReported,
}

/// What the judge made of one run.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum CertOutcome {
    /// Every obligation passed with a verified proof, and the output has the accept pattern.
    Accepted,
    /// The checker refused the certificate. `failed` names the obligations, in report order.
    Rejected {
        /// The obligations that failed, SAT result or proof.
        failed: Vec<Obligation>,
    },
    /// The output is not one the judge knows. The text says why.
    Unknown(String),
}

/// The judged run.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CertReport {
    /// The outcome.
    pub outcome: CertOutcome,
    /// The SAT result of every obligation the output names, in report order.
    pub obligations: Vec<(Obligation, ObligationResult)>,
    /// The LRAT status of the same obligations, in the same order.
    pub lrat: Vec<(Obligation, LratStatus)>,
}

impl CertReport {
    /// The checker log: the outcome, then one line for each obligation with its result and its
    /// LRAT status. The text holds no time, no path and no process id, so equal runs give equal
    /// text.
    #[must_use]
    pub fn log(&self) -> String {
        let mut s = String::new();
        match &self.outcome {
            CertOutcome::Accepted => s.push_str("outcome: accepted\n"),
            CertOutcome::Rejected { failed } => {
                let names: Vec<&str> = failed.iter().map(Obligation::name).collect();
                let _ = writeln!(s, "outcome: rejected, failed: {}", names.join(", "));
            }
            CertOutcome::Unknown(why) => {
                let _ = writeln!(s, "outcome: unknown: {why}");
            }
        }
        for (i, (o, r)) in self.obligations.iter().enumerate() {
            let result = match r {
                ObligationResult::Passed => "passed",
                ObligationResult::Failed => "failed",
                ObligationResult::NotReported => "not reported",
            };
            let lrat = match self.lrat.get(i).map(|(_, l)| l) {
                Some(LratStatus::Verified) => "verified",
                Some(LratStatus::Failed) => "failed",
                _ => "not reported",
            };
            let _ = writeln!(s, "{}: result {result}, lrat {lrat}", o.name());
        }
        s
    }
}

/// What the pinned build prints on a run it accepts.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Expect {
    /// The exit status.
    pub exit: i32,
    /// The obligations the script checks, by name. Each gives one SAT result and one verified
    /// proof.
    pub obligations: &'static [&'static str],
}

/// The accept pattern of certifaiger 10.4.0 with `CaDiCaL` and lrat-trim.
pub const EXPECT: Expect = Expect {
    exit: 0,
    obligations: &[
        "Base",
        "Closure",
        "Consistent",
        "Decrease",
        "Inductive",
        "Liveness",
        "Reset",
        "Safety",
        "Transition",
    ],
};

/// The arguments of one run of `check` on `model` and `witness`, and what a run that accepts
/// looks like.
#[must_use]
pub fn invocation(model: &Path, witness: &Path) -> (Vec<OsString>, Expect) {
    (
        vec![model.as_os_str().to_owned(), witness.as_os_str().to_owned()],
        EXPECT,
    )
}

/// The text after `Error: ` in `line`, with or without the `<script>: ` prefix.
fn error_text(line: &str) -> Option<&str> {
    line.strip_prefix("Error: ")
        .or_else(|| line.split_once(": Error: ").map(|(_, t)| t))
}

/// True for `<script>: <text>` where the script name is one token.
fn tagged(line: &str, text: &str) -> bool {
    line.strip_suffix(text)
        .and_then(|p| p.strip_suffix(": "))
        .is_some_and(|p| !p.is_empty() && !p.contains(' '))
}

fn is_name(s: &str) -> bool {
    !s.is_empty() && s.bytes().all(|b| b.is_ascii_alphanumeric())
}

/// The file name of the path a message names.
fn base(p: &str) -> &str {
    Path::new(p)
        .file_name()
        .and_then(|n| n.to_str())
        .unwrap_or(p)
}

/// Everything the judge reads from the output.
#[derive(Default)]
struct Scan {
    seen: BTreeSet<Obligation>,
    solved: BTreeSet<Obligation>,
    proofs: BTreeSet<Obligation>,
    sat_failed: BTreeSet<Obligation>,
    proof_failed: BTreeSet<Obligation>,
    other_errors: Vec<String>,
    safe: bool,
    passed: bool,
    valid_last: bool,
    unsat: usize,
    verified: usize,
    sat: usize,
}

impl Scan {
    fn error(&mut self, text: &str) {
        if let Some(n) = text
            .strip_suffix(" proof check failed")
            .filter(|n| is_name(n))
        {
            self.proof_failed.insert(Obligation::from_name(n));
        } else if let Some(n) = text.strip_suffix(" check failed").filter(|n| is_name(n)) {
            self.sat_failed.insert(Obligation::from_name(n));
        } else if let Some(p) = text.strip_prefix("missing file ") {
            self.other_errors.push(format!("missing file {}", base(p)));
        } else {
            self.other_errors.push(text.to_owned());
        }
    }

    fn stdout_line(&mut self, line: &str) {
        if let Some(t) = error_text(line) {
            self.error(t);
        } else if let Some(n) = line.strip_prefix("Checking ").filter(|n| is_name(n)) {
            self.seen.insert(Obligation::from_name(n));
        } else if let Some((n, _)) = line
            .strip_prefix("t_check-")
            .and_then(|r| r.split_once(": "))
        {
            self.proofs.insert(Obligation::from_name(n));
        } else if let Some((n, _)) = line.strip_prefix("t_").and_then(|r| r.split_once(": ")) {
            // `t_generation` is the time of the certificate construction, not a check.
            if is_name(n) && n != "generation" {
                self.solved.insert(Obligation::from_name(n));
            }
        } else if line == "s UNSATISFIABLE" {
            self.unsat += 1;
        } else if line == "s VERIFIED" {
            self.verified += 1;
        } else if line == "s SATISFIABLE" {
            self.sat += 1;
        } else if tagged(line, "safe") {
            self.safe = true;
        } else if tagged(line, "Certificate check passed") {
            self.passed = true;
        }
    }
}

/// Judges one run of `check`: its exit status (`None` after a signal) and its output.
///
/// `Accepted` needs the exit status 0, no failure line, the `safe` and `Certificate check
/// passed` lines, `valid witness` as the last line, every obligation of [`EXPECT`] with a SAT
/// result `UNSATISFIABLE` and a verified LRAT proof, and nothing else. `Rejected` needs exit
/// status 1 and a failure line of the script that names an obligation. Everything else is
/// `Unknown`.
#[must_use]
pub fn judge(exit: Option<i32>, stdout: &[u8], stderr: &[u8]) -> CertReport {
    let out = String::from_utf8_lossy(stdout);
    let err = String::from_utf8_lossy(stderr);
    let mut scan = Scan::default();
    for line in out.lines() {
        scan.stdout_line(line);
    }
    scan.valid_last = out
        .lines()
        .rev()
        .find(|l| !l.is_empty())
        .is_some_and(|l| tagged(l, "valid witness"));
    for line in err.lines() {
        if let Some(t) = error_text(line) {
            scan.error(t);
        }
    }

    let all: BTreeSet<Obligation> = scan
        .seen
        .iter()
        .chain(&scan.solved)
        .chain(&scan.proofs)
        .chain(&scan.sat_failed)
        .chain(&scan.proof_failed)
        .cloned()
        .collect();
    let obligations: Vec<(Obligation, ObligationResult)> = all
        .iter()
        .map(|o| {
            let r = if scan.sat_failed.contains(o) {
                ObligationResult::Failed
            } else if scan.solved.contains(o) {
                ObligationResult::Passed
            } else {
                ObligationResult::NotReported
            };
            (o.clone(), r)
        })
        .collect();
    let lrat: Vec<(Obligation, LratStatus)> = all
        .iter()
        .map(|o| {
            let l = if scan.proof_failed.contains(o) {
                LratStatus::Failed
            } else if scan.proofs.contains(o) && !scan.sat_failed.contains(o) {
                LratStatus::Verified
            } else {
                LratStatus::NotReported
            };
            (o.clone(), l)
        })
        .collect();

    let outcome = decide(exit, &scan, &all, &obligations, &lrat);
    CertReport {
        outcome,
        obligations,
        lrat,
    }
}

fn decide(
    exit: Option<i32>,
    scan: &Scan,
    all: &BTreeSet<Obligation>,
    obligations: &[(Obligation, ObligationResult)],
    lrat: &[(Obligation, LratStatus)],
) -> CertOutcome {
    let unknown = |s: String| CertOutcome::Unknown(s);
    let Some(code) = exit else {
        return unknown("the checker was killed by a signal".to_owned());
    };
    if let Some(first) = scan.other_errors.first() {
        return unknown(format!("the checker reported an error: {first}"));
    }
    let failed: BTreeSet<Obligation> = scan
        .sat_failed
        .iter()
        .chain(&scan.proof_failed)
        .cloned()
        .collect();
    if !failed.is_empty() {
        return if code == 1 {
            CertOutcome::Rejected {
                failed: failed.into_iter().collect(),
            }
        } else {
            unknown(format!(
                "a check failed but the exit status is {code}, not 1"
            ))
        };
    }
    if code != EXPECT.exit {
        return unknown(format!("exit status {code} without a failed check"));
    }
    let want: BTreeSet<Obligation> = EXPECT
        .obligations
        .iter()
        .map(|n| Obligation::from_name(n))
        .collect();
    let n = want.len();
    let missing = |what: &str| unknown(format!("not the accept pattern: {what}"));
    if !scan.safe {
        return missing("no `safe` line");
    }
    if !scan.passed {
        return missing("no `Certificate check passed` line");
    }
    if !scan.valid_last {
        return missing("`valid witness` is not the last line");
    }
    if *all != want {
        let names: Vec<&str> = all.iter().map(Obligation::name).collect();
        return missing(&format!("the checks are {}", names.join(", ")));
    }
    if let Some((o, _)) = obligations
        .iter()
        .find(|(_, r)| *r != ObligationResult::Passed)
    {
        return missing(&format!("no SAT result for {}", o.name()));
    }
    if let Some((o, _)) = lrat.iter().find(|(_, l)| *l != LratStatus::Verified) {
        return missing(&format!("no LRAT check for {}", o.name()));
    }
    if scan.sat != 0 || scan.unsat != n {
        return missing(&format!(
            "{} UNSATISFIABLE and {} SATISFIABLE lines for {n} checks",
            scan.unsat, scan.sat
        ));
    }
    if scan.verified != n {
        return missing(&format!("{} VERIFIED lines for {n} checks", scan.verified));
    }
    CertOutcome::Accepted
}
