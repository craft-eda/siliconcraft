//! The matcher of the `CHECK` lines.
//!
//! All matching is on lines and on literal text (a substring of a line). The state is the
//! end of the last match: its line and the column after it.
//!
//! - `CHECK` finds the first place from that end on that holds the text.
//! - `CHECK-NEXT` needs the text on the line after the line of the last match (so it may not
//!   be the first check; the parser refuses that). With no text it needs an empty line.
//! - `CHECK-NOT` is a condition on the region between the end of the previous match and the
//!   start of the next match (or the end of the output): the text does not occur there.
//! - `CHECK-DAG` lines in a row match in any order in the region after the previous match;
//!   each takes a place no other of the run took. The run ends at the last of its matches, and
//!   a `CHECK-NOT` before the run holds before the first of them.
//!
//! A `CHECK-DAG` run does not search past a later `CHECK`: it takes the first free place of
//! each text, in order of the lines. This is stricter than LLVM only for texts that occur
//! more than once.

/// The kind of a check.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Kind {
    /// `CHECK:`
    Check,
    /// `CHECK-NEXT:`
    Next,
    /// `CHECK-NOT:`
    Not,
    /// `CHECK-DAG:`
    Dag,
}

impl Kind {
    /// The keyword of the kind, without the colon.
    #[must_use]
    pub const fn keyword(self) -> &'static str {
        match self {
            Kind::Check => "CHECK",
            Kind::Next => "CHECK-NEXT",
            Kind::Not => "CHECK-NOT",
            Kind::Dag => "CHECK-DAG",
        }
    }
}

/// One check line.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Check {
    /// The kind.
    pub kind: Kind,
    /// The text to find, as written after the colon and one space.
    pub text: String,
    /// The line of the case file, counted from 1, for messages.
    pub line: usize,
}

/// A place in the output: a line and a byte column.
type Pos = (usize, usize);

/// The first place of `text` at or after `from`, as the start and the end.
fn find(lines: &[&str], text: &str, from: Pos, taken: &[Pos]) -> Option<(Pos, Pos)> {
    for (i, l) in lines.iter().enumerate().skip(from.0) {
        let mut s = if i == from.0 { from.1 } else { 0 };
        while let Some(p) = l.get(s..).and_then(|x| x.find(text)) {
            let a = s + p;
            if !taken.contains(&(i, a)) {
                return Some(((i, a), (i, a + text.len())));
            }
            s = a + 1;
        }
    }
    None
}

/// The first line of the region `from..to` in which `text` occurs wholly inside the region.
fn in_region(lines: &[&str], text: &str, from: Pos, to: Pos) -> Option<usize> {
    for (i, l) in lines.iter().enumerate().take(to.0 + 1).skip(from.0) {
        let a = if i == from.0 { from.1 } else { 0 };
        let b = if i == to.0 {
            to.1.min(l.len())
        } else {
            l.len()
        };
        if a <= b && l.get(a..b).is_some_and(|s| s.contains(text)) {
            return Some(i);
        }
    }
    None
}

fn no_not(nots: &[&Check], lines: &[&str], from: Pos, to: Pos) -> Result<(), String> {
    for n in nots {
        if let Some(l) = in_region(lines, &n.text, from, to) {
            return Err(format!(
                "line {}: `CHECK-NOT: {}` occurs in the output, on output line {}: `{}`",
                n.line,
                n.text,
                l + 1,
                lines[l]
            ));
        }
    }
    Ok(())
}

/// Runs `checks` against `output`.
///
/// # Errors
/// A message that names the first check that fails, with its line in the case file, and what
/// was found instead.
#[allow(
    clippy::many_single_char_names,
    reason = "i and j walk the checks, a and b are the start and the end of a match"
)]
pub fn matches(checks: &[Check], output: &str) -> Result<(), String> {
    let lines: Vec<&str> = output.lines().collect();
    let end: Pos = (lines.len(), 0);
    let mut at: Pos = (0, 0);
    let mut nots: Vec<&Check> = Vec::new();
    let mut i = 0;
    while i < checks.len() {
        let c = &checks[i];
        match c.kind {
            Kind::Not => {
                nots.push(c);
                i += 1;
            }
            Kind::Dag => {
                let mut j = i;
                while j < checks.len() && checks[j].kind == Kind::Dag {
                    j += 1;
                }
                let mut taken: Vec<Pos> = Vec::new();
                let (mut first, mut last) = (end, at);
                for d in &checks[i..j] {
                    let Some((a, b)) = find(&lines, &d.text, at, &taken) else {
                        return Err(format!(
                            "line {}: `CHECK-DAG: {}` is not in the output after output line {}",
                            d.line,
                            d.text,
                            at.0 + 1
                        ));
                    };
                    taken.push(a);
                    first = first.min(a);
                    last = last.max(b);
                }
                no_not(&nots, &lines, at, first)?;
                nots.clear();
                at = last;
                i = j;
            }
            Kind::Check | Kind::Next => {
                let hit = if c.kind == Kind::Check {
                    find(&lines, &c.text, at, &[])
                } else {
                    let l = at.0 + 1;
                    lines
                        .get(l)
                        .and_then(|x| {
                            // No text: the line is empty.
                            if c.text.is_empty() {
                                x.is_empty().then_some(0)
                            } else {
                                x.find(&c.text)
                            }
                        })
                        .map(|p| ((l, p), (l, p + c.text.len())))
                };
                let Some((a, b)) = hit else {
                    return Err(not_found(c, &lines, at));
                };
                no_not(&nots, &lines, at, a)?;
                nots.clear();
                at = b;
                i += 1;
            }
        }
    }
    no_not(&nots, &lines, at, end)
}

fn not_found(c: &Check, lines: &[&str], at: Pos) -> String {
    if c.kind == Kind::Next {
        let seen = lines.get(at.0 + 1).copied().unwrap_or("<end of output>");
        format!(
            "line {}: `CHECK-NEXT: {}` is not on the line after the last match; that line is `{seen}`",
            c.line, c.text
        )
    } else {
        format!(
            "line {}: `CHECK: {}` is not in the output after output line {}",
            c.line,
            c.text,
            at.0 + 1
        )
    }
}
