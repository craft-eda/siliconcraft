//! The grammar of a case file.
//!
//! ```text
//! file      := { line }
//! line      := directive | input
//! directive := "# " keyword ": " text      the text is the rest of the line
//! keyword   := RUN | EXPECT-DIAG | MUTATE | CHECK | CHECK-NEXT | CHECK-NOT | CHECK-DAG
//! input     := any other line                the IR text, in order, with its own line ends
//! ```
//!
//! `RUN:` is the pipeline, written as in a flow file (`word(canonicalise)`), with the options
//! of its passes as the knobs; exactly one. `EXPECT-DIAG:` is the code the run must fail with,
//! at most one; a case with it has no `CHECK` line. `MUTATE:` names a mutation of the pass
//! (the test-only fault hooks); the case must fail under each one named. The `CHECK` lines
//! are read by [`matches`].

use crate::check::{Check, Kind, matches};

/// A case file read.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Case {
    /// The pipeline text of the `RUN:` line.
    pub run: String,
    /// The code of `EXPECT-DIAG:`.
    pub expect_diag: Option<String>,
    /// The names of the `MUTATE:` lines, in order.
    pub mutate: Vec<String>,
    /// The `CHECK` lines, in order.
    pub checks: Vec<Check>,
    /// The input: every line that is not a directive, each with its `\n`.
    pub input: String,
}

/// A case file that does not follow the grammar.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct CaseError {
    /// The line, counted from 1.
    pub line: usize,
    /// What is wrong.
    pub message: String,
}

impl std::fmt::Display for CaseError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "line {}: {}", self.line, self.message)
    }
}

impl std::error::Error for CaseError {}

fn err<T>(line: usize, message: impl Into<String>) -> Result<T, CaseError> {
    Err(CaseError {
        line,
        message: message.into(),
    })
}

/// The directive of a line: its keyword and its text, if the line is one.
pub(crate) fn directive(line: &str) -> Option<(&str, &str)> {
    let rest = line.strip_prefix("# ")?;
    let (kw, text) = rest.split_once(':')?;
    if kw.is_empty() || !kw.bytes().all(|b| b.is_ascii_uppercase() || b == b'-') {
        return None;
    }
    Some((kw, text.strip_prefix(' ').unwrap_or(text)))
}

impl Case {
    /// Reads a case file.
    ///
    /// # Errors
    /// A line that is a directive of an unknown keyword, an empty directive text, a second
    /// `RUN:` or `EXPECT-DIAG:`, no `RUN:`, a `CHECK-NEXT:` before any other check, or
    /// `EXPECT-DIAG:` together with a `CHECK` line.
    pub fn parse(text: &str) -> Result<Case, CaseError> {
        let mut run: Option<String> = None;
        let mut expect_diag: Option<String> = None;
        let mut mutate = Vec::new();
        let mut checks: Vec<Check> = Vec::new();
        let mut input = String::new();
        for (i, l) in text.lines().enumerate() {
            let n = i + 1;
            let Some((kw, body)) = directive(l) else {
                input.push_str(l);
                input.push('\n');
                continue;
            };
            if body.is_empty() {
                return err(n, format!("`{kw}:` has no text"));
            }
            let kind = match kw {
                "RUN" => {
                    if run.replace(body.to_owned()).is_some() {
                        return err(n, "a second `RUN:` line");
                    }
                    continue;
                }
                "EXPECT-DIAG" => {
                    if expect_diag.replace(body.to_owned()).is_some() {
                        return err(n, "a second `EXPECT-DIAG:` line");
                    }
                    continue;
                }
                "MUTATE" => {
                    mutate.push(body.to_owned());
                    continue;
                }
                "CHECK" => Kind::Check,
                "CHECK-NEXT" => Kind::Next,
                "CHECK-NOT" => Kind::Not,
                "CHECK-DAG" => Kind::Dag,
                other => return err(n, format!("unknown directive `{other}:`")),
            };
            if kind == Kind::Next && !checks.iter().any(|c| c.kind != Kind::Not) {
                return err(n, "`CHECK-NEXT:` needs a check before it");
            }
            checks.push(Check {
                kind,
                text: body.to_owned(),
                line: n,
            });
        }
        let Some(run) = run else {
            return err(1, "no `RUN:` line");
        };
        if expect_diag.is_some() && !checks.is_empty() {
            return err(
                checks[0].line,
                "`EXPECT-DIAG:` and a `CHECK` line in one case",
            );
        }
        Ok(Case {
            run,
            expect_diag,
            mutate,
            checks,
            input,
        })
    }

    /// Checks the printed text of a run against the `CHECK` lines.
    ///
    /// # Errors
    /// The message of the first check that fails.
    pub fn check(&self, output: &str) -> Result<(), String> {
        matches(&self.checks, output)
    }
}
