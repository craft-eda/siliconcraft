//! The grammar of a case file.
//!
//! ```text
//! file      := { line }
//! line      := directive | input
//! directive := "# " keyword ": " text      the text is the rest of the line
//! keyword   := RUN | SDC | EXPECT-DIAG | EXPECT-REF | MUTATE | CHECK | CHECK-NEXT | CHECK-NOT | CHECK-DAG
//! input     := any other line                the IR text, in order, with its own line ends
//! ```
//!
//! `SDC:` names a constraint file, relative to the case file, for a pass that reads the
//! constraints of the design (at most one; the runner reads it, this crate only names it).
//! `RUN:` is the pipeline, written as in a flow file (`word(canonicalize)`), with the options
//! of its passes as the knobs; exactly one. `EXPECT-DIAG:` is the code the run must fail with,
//! at most one; a case with it has no `CHECK` line. `CHECK-NEXT:` with no text is an empty line of
//! the output (blessing writes it for one). `MUTATE:` names a mutation of the pass
//! (the test-only fault hooks); the case must fail under each one named. The `CHECK` lines
//! are read by [`matches()`].

use crate::check::{Check, Kind, matches};

/// A case file read.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Case {
    /// The pipeline text of the `RUN:` line.
    pub run: String,
    /// The file of `SDC:`, as written: relative to the case file.
    pub sdc: Option<String>,
    /// The code of `EXPECT-DIAG:`.
    pub expect_diag: Option<String>,
    /// The `EXPECT-REF:` line: a recorded output of a published tool.
    pub reference: Option<Reference>,
    /// The names of the `MUTATE:` lines, in order.
    pub mutate: Vec<String>,
    /// The `CHECK` lines, in order.
    pub checks: Vec<Check>,
    /// The input: every line that is not a directive, each with its `\n`.
    pub input: String,
}

/// The recorded output of a published tool that the result is compared with
/// (`EXPECT-REF: <tool> "<command>" <commit> <file> <compare> <date>`). The command has the
/// input and output files as `{in}` and `{out}`; `file` is relative to the case file.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Reference {
    /// The tool, such as `abc`.
    pub tool: String,
    /// The command that made the file.
    pub command: String,
    /// The commit of the tool.
    pub commit: String,
    /// The recorded output file.
    pub file: String,
    /// How the result is compared: `isomorphic` or `equivalent`.
    pub compare: String,
    /// The day it was recorded.
    pub date: String,
}

impl Reference {
    /// Reads the text after `EXPECT-REF:`.
    ///
    /// # Errors
    /// A line that is not `<tool> "<command>" <commit> <file> <compare> <date>`.
    pub fn parse(body: &str) -> Result<Reference, String> {
        let bad = || {
            "`EXPECT-REF:` is `<tool> \"<command>\" <commit> <file> <compare> <date>`".to_owned()
        };
        let (tool, rest) = body.split_once(" \"").ok_or_else(bad)?;
        let (command, rest) = rest.split_once("\" ").ok_or_else(bad)?;
        let f: Vec<&str> = rest.split(' ').collect();
        let [commit, file, compare, date] = f[..] else {
            return Err(bad());
        };
        Ok(Reference {
            tool: tool.to_owned(),
            command: command.to_owned(),
            commit: commit.to_owned(),
            file: file.to_owned(),
            compare: compare.to_owned(),
            date: date.to_owned(),
        })
    }

    /// The line as written after `EXPECT-REF:`.
    #[must_use]
    pub fn text(&self) -> String {
        format!(
            "{} \"{}\" {} {} {} {}",
            self.tool, self.command, self.commit, self.file, self.compare, self.date
        )
    }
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
        let mut sdc: Option<String> = None;
        let mut expect_diag: Option<String> = None;
        let mut reference: Option<Reference> = None;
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
            // A `CHECK-NEXT:` with no text is an empty line of the output.
            if body.is_empty() && kw != "CHECK-NEXT" {
                return err(n, format!("`{kw}:` has no text"));
            }
            let kind = match kw {
                "RUN" => {
                    if run.replace(body.to_owned()).is_some() {
                        return err(n, "a second `RUN:` line");
                    }
                    continue;
                }
                "SDC" => {
                    if sdc.replace(body.to_owned()).is_some() {
                        return err(n, "a second `SDC:` line");
                    }
                    continue;
                }
                "EXPECT-DIAG" => {
                    if expect_diag.replace(body.to_owned()).is_some() {
                        return err(n, "a second `EXPECT-DIAG:` line");
                    }
                    continue;
                }
                "EXPECT-REF" => {
                    let r = Reference::parse(body).map_err(|m| CaseError {
                        line: n,
                        message: m,
                    })?;
                    if reference.replace(r).is_some() {
                        return err(n, "a second `EXPECT-REF:` line");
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
            sdc,
            expect_diag,
            reference,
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
