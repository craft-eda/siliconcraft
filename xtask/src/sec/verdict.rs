//! The verdict of the sign-off check: how the output of rIC3 is read and how the results of
//! the single outputs add up to a row.
//!
//! rIC3 prints `UNSAT` when every checked property holds, `SAT` with `--cex` followed by an
//! AIGER witness when one fails, and `UNKNOWN` when it stops without a result. Its witness
//! names the violated bad-state properties on the line after the leading `1` (`b3 b17`).

use std::fmt;

/// What one rIC3 run said.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Ric3 {
    /// Every property of the run holds.
    Unsat,
    /// A property fails; the witness names the bad-state indices it violates (none when the
    /// text has no witness).
    Sat(Vec<usize>),
    /// The tool stopped without a result.
    Unknown,
    /// The text has no result line: the tool refused the model or failed.
    Error(String),
}

/// Reads the output of `ric3 check --cex` from its standard output and its standard error.
#[must_use]
pub fn parse_ric3(stdout: &str, stderr: &str) -> Ric3 {
    let mut lines = stdout.lines().map(str::trim);
    while let Some(l) = lines.next() {
        match l {
            "UNSAT" => return Ric3::Unsat,
            "UNKNOWN" => return Ric3::Unknown,
            "SAT" => {
                // The witness: a `1` line, then the violated properties `b<N>`.
                let mut bad = Vec::new();
                if lines.next() == Some("1")
                    && let Some(props) = lines.next()
                {
                    bad = props
                        .split_whitespace()
                        .filter_map(|t| t.strip_prefix('b')?.parse().ok())
                        .collect();
                }
                bad.sort_unstable();
                bad.dedup();
                return Ric3::Sat(bad);
            }
            _ => {}
        }
    }
    let why = stderr
        .lines()
        .rfind(|l| !l.trim().is_empty())
        .or_else(|| stdout.lines().rfind(|l| !l.trim().is_empty()))
        .unwrap_or("no output");
    Ric3::Error(why.trim().to_owned())
}

/// The result for one output bit of the miter.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Outcome {
    /// Gold and gate agree on every reachable state from the reset state.
    Proved,
    /// They differ, and the difference stays when the unreset flops of the gate start at 0.
    Differs,
    /// They differ with free initial values of the unreset gate flops and agree when those
    /// start at 0: the difference needs an unknown initial value.
    DiffersUnreset,
    /// Proved, but vacuously: the output of the RTL is undefined (x) in every reachable state
    /// after reset, so the proof says nothing about the netlist.
    Vacuous,
    /// No result before the time limit.
    TimedOut,
    /// The checker stopped without a result, or refused the model.
    Undecided(String),
}

/// The verdict of a row.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Verdict {
    /// Every output is proved. The only passing verdict.
    Proved,
    /// At least one output differs.
    Differs,
    /// No output differs plainly, at least one differs only for an unknown initial value.
    DiffersUnreset,
    /// No output differs, at least one is proved only because the RTL leaves it undefined.
    Vacuous,
    /// Some outputs have no result because the time ran out.
    Timeout,
    /// Some outputs have no result for another reason, the rest are proved.
    Partial,
    /// The checker or the model builder refused the input.
    Refused,
}

impl fmt::Display for Verdict {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            Verdict::Proved => "proved",
            Verdict::Differs => "differs",
            Verdict::DiffersUnreset => "differs_unreset",
            Verdict::Vacuous => "vacuous",
            Verdict::Timeout => "timeout",
            Verdict::Partial => "partial",
            Verdict::Refused => "refused",
        })
    }
}

/// The result of the check of one design, with the counts of the sign-off table.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SecRow {
    pub design: String,
    /// Output bits of the design: one assertion each.
    pub outputs: usize,
    pub proved: usize,
    pub differs: usize,
    pub differs_unreset: usize,
    /// Outputs that the RTL leaves undefined in every reachable state after reset: never counted
    /// as proved.
    pub vacuous: usize,
    /// Outputs without a result (time limit or checker stop).
    pub undecided: usize,
    pub verdict: Verdict,
}

impl SecRow {
    /// The row of a run that could not start or whose model was refused.
    #[must_use]
    pub fn refused(design: &str, outputs: usize) -> SecRow {
        SecRow {
            design: design.to_owned(),
            outputs,
            proved: 0,
            differs: 0,
            differs_unreset: 0,
            vacuous: 0,
            undecided: outputs,
            verdict: Verdict::Refused,
        }
    }

    /// Adds up the outcome of every output bit. `refused` marks a model the tools did not take.
    #[must_use]
    pub fn tally(design: &str, results: &[Outcome], refused: bool) -> SecRow {
        let count = |p: fn(&Outcome) -> bool| results.iter().filter(|o| p(o)).count();
        let proved = count(|o| matches!(o, Outcome::Proved));
        let differs = count(|o| matches!(o, Outcome::Differs));
        let differs_unreset = count(|o| matches!(o, Outcome::DiffersUnreset));
        let vacuous = count(|o| matches!(o, Outcome::Vacuous));
        let timed_out = count(|o| matches!(o, Outcome::TimedOut));
        let undecided = results.len() - proved - differs - differs_unreset - vacuous;
        let verdict = if refused || results.is_empty() {
            Verdict::Refused
        } else if differs > 0 {
            Verdict::Differs
        } else if differs_unreset > 0 {
            Verdict::DiffersUnreset
        } else if vacuous > 0 {
            Verdict::Vacuous
        } else if timed_out > 0 {
            Verdict::Timeout
        } else if undecided > 0 {
            Verdict::Partial
        } else {
            Verdict::Proved
        };
        SecRow {
            design: design.to_owned(),
            outputs: results.len(),
            proved,
            differs,
            differs_unreset,
            vacuous,
            undecided,
            verdict,
        }
    }

    /// Whether the design passes: every output is proved and there is at least one output.
    #[must_use]
    pub fn passes(&self) -> bool {
        self.verdict == Verdict::Proved && self.outputs > 0 && self.proved == self.outputs
    }

    /// The row as one line.
    #[must_use]
    pub fn line(&self) -> String {
        format!(
            "{}: {} of {} outputs proved, differs {}, differs_unreset {}, vacuous {}, undecided {}: {}",
            self.design,
            self.proved,
            self.outputs,
            self.differs,
            self.differs_unreset,
            self.vacuous,
            self.undecided,
            self.verdict
        )
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    // Recorded output of rIC3 1.5.2 (commit 4d638992) on the AIGER models of the survey.
    const PROVED: &str = "UNSAT\n0\n";
    const DIFFERENCE: &str = "SAT\n1\nb0\n0000000000000000000\n1111111\n0111110\n1111110\n.\n";
    const TWO_BAD: &str = "SAT\n1\nb17 b3\n000\n111\n.\n";
    const UNKNOWN: &str = "UNKNOWN\n2\n";

    #[test]
    fn verdict_parser_table() {
        let log = "[20:48:48 INFO] ic3_no_preproc proved at depth 0\n";
        assert_eq!(parse_ric3(PROVED, log), Ric3::Unsat);
        assert_eq!(parse_ric3(DIFFERENCE, log), Ric3::Sat(vec![0]));
        assert_eq!(parse_ric3(TWO_BAD, log), Ric3::Sat(vec![3, 17]));
        assert_eq!(parse_ric3("SAT\n", log), Ric3::Sat(vec![]));
        assert_eq!(parse_ric3(UNKNOWN, log), Ric3::Unknown);
        // The model was refused: no result line, the last log line is the reason.
        let refusal = "Error: unsupported model\n";
        assert_eq!(
            parse_ric3("", &format!("{log}{refusal}")),
            Ric3::Error("Error: unsupported model".to_owned())
        );
        assert_eq!(parse_ric3("", ""), Ric3::Error("no output".to_owned()));
    }

    #[test]
    fn rows_add_up_per_class() {
        use Outcome::*;
        let row = |r: &[Outcome]| SecRow::tally("d", r, false);
        let all = row(&[Proved, Proved]);
        assert_eq!((all.verdict, all.passes()), (Verdict::Proved, true));
        let mixed = row(&[Proved, Differs, DiffersUnreset, TimedOut]);
        assert_eq!(
            (
                mixed.proved,
                mixed.differs,
                mixed.differs_unreset,
                mixed.undecided,
                mixed.verdict
            ),
            (1, 1, 1, 1, Verdict::Differs)
        );
        assert!(!mixed.passes());
        let unreset = row(&[Proved, DiffersUnreset]);
        assert_eq!(unreset.verdict, Verdict::DiffersUnreset);
        assert!(!unreset.passes());
        let vac = row(&[Proved, Vacuous]);
        assert_eq!(
            (vac.proved, vac.vacuous, vac.undecided, vac.verdict),
            (1, 1, 0, Verdict::Vacuous)
        );
        assert!(!vac.passes());
        let vac_and_late = row(&[Vacuous, TimedOut]);
        assert_eq!(
            (
                vac_and_late.vacuous,
                vac_and_late.undecided,
                vac_and_late.verdict
            ),
            (1, 1, Verdict::Vacuous)
        );
        let late = row(&[Proved, TimedOut]);
        assert_eq!((late.verdict, late.undecided), (Verdict::Timeout, 1));
        let stopped = row(&[Proved, Undecided("stopped".to_owned())]);
        assert_eq!((stopped.verdict, stopped.undecided), (Verdict::Partial, 1));
        assert!(!stopped.passes());
        let refused = SecRow::tally("d", &[Undecided("refused".to_owned())], true);
        assert_eq!(refused.verdict, Verdict::Refused);
        // A design with no output has nothing proved and does not pass.
        let none = row(&[]);
        assert!(!none.passes());
        assert_eq!(none.verdict, Verdict::Refused);
        assert_eq!(
            all.line(),
            "d: 2 of 2 outputs proved, differs 0, differs_unreset 0, vacuous 0, undecided 0: proved"
        );
    }
}
