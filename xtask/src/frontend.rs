//! `cargo xtask frontend`: checks of the RTL frontend that need local files.

use std::collections::BTreeSet;
use std::path::{Path, PathBuf};

use anyhow::{Context, Result, bail};
use clap::Subcommand;

/// The local text of IEEE 1800-2023 (pdftotext), relative to the workspace root.
const DEFAULT_TEXT: &str = ".scratch/refs/ieee1800/ieee1800-2023.txt";

#[derive(Subcommand)]
pub enum Action {
    /// Check that every clause cited in the `SystemVerilog` inventory is a heading of the
    /// standard text, and that each keyword, operator or system name appears in the body of
    /// its clause. Not part of CI: the text is not in git.
    CiteCheck {
        /// The text of IEEE 1800-2023; default `.scratch/refs/ieee1800/ieee1800-2023.txt`.
        #[arg(long)]
        text: Option<PathBuf>,
    },
}

pub fn run(root: &Path, action: &Action) -> Result<()> {
    match action {
        Action::CiteCheck { text } => {
            let path = text.clone().unwrap_or_else(|| root.join(DEFAULT_TEXT));
            let text = std::fs::read_to_string(&path)
                .with_context(|| format!("reading {}", path.display()))?;
            let problems = problems(sc_frontend::INVENTORY, &text);
            if problems.is_empty() {
                println!(
                    "cite-check: every cited clause is a heading of the text and holds its keywords"
                );
                return Ok(());
            }
            for p in &problems {
                eprintln!("{p}");
            }
            bail!("{} cite-check problems", problems.len())
        }
    }
}

/// The headings of `text` as `(clause, line index)`, first occurrence of each clause.
fn headings(text: &[&str]) -> Vec<(String, usize)> {
    let mut seen = BTreeSet::new();
    let mut out = Vec::new();
    for (i, line) in text.iter().enumerate() {
        if let Some(c) = heading(line)
            && seen.insert(c)
        {
            out.push((c.to_owned(), i));
        }
    }
    out
}

/// The text of the clause body: from its heading to the next heading of the same or a higher
/// level, with a name split by a line break after an underscore joined again.
fn body(text: &[&str], heads: &[(String, usize)], clause: &str) -> Option<String> {
    let depth = clause.matches('.').count();
    let (_, start) = heads.iter().find(|(c, _)| c == clause)?;
    let end = heads
        .iter()
        .find(|(c, i)| i > start && c.matches('.').count() <= depth)
        .map_or(text.len(), |(_, i)| *i);
    let mut joined = String::new();
    for line in &text[*start..end] {
        joined.push_str(line);
        joined.push('\n');
    }
    let mut out = String::with_capacity(joined.len());
    let mut chars = joined.chars().peekable();
    while let Some(c) = chars.next() {
        out.push(c);
        if c == '_' && chars.peek().is_some_and(|n| n.is_whitespace()) {
            while chars.peek().is_some_and(|n| n.is_whitespace()) {
                chars.next();
            }
        }
    }
    Some(out)
}

/// The problems of `inventory` against `text`: a cited clause that is not a heading (two to
/// four spaces, the clause, a space, and no full stop at the end), and a
/// name of one word that does not appear in the body of its clause. Names of several words
/// are labels chosen by the frontend and are not searched.
fn problems(inventory: &str, text: &str) -> Vec<String> {
    let lines: Vec<&str> = text.lines().collect();
    let heads = headings(&lines);
    let mut missing = BTreeSet::new();
    let mut absent = BTreeSet::new();
    for l in inventory.lines().filter(|l| !l.starts_with('#')) {
        let f: Vec<&str> = l.split('\t').collect();
        let (Some(name), Some(clause)) = (
            f.first(),
            f.get(3).and_then(|r| r.strip_prefix("1800-2023 ")),
        ) else {
            continue;
        };
        match body(&lines, &heads, clause) {
            None => {
                missing.insert(format!("clause {clause} is not a heading of the text"));
            }
            Some(b) if !name.contains(' ') && !b.contains(name) => {
                absent.insert(format!("`{name}` is not in the body of clause {clause}"));
            }
            Some(_) => {}
        }
    }
    missing.into_iter().chain(absent).collect()
}

/// The clause number of a heading line: two to four spaces, the number, a space, and a title
/// that does not end in a full stop (a wrapped line of prose does).
fn heading(line: &str) -> Option<&str> {
    let rest = line.trim_start_matches(' ');
    let indent = line.len() - rest.len();
    if !(2..=4).contains(&indent) || rest.trim_end().ends_with('.') {
        return None;
    }
    let (number, _) = rest.split_once(' ')?;
    let first = number.chars().next()?;
    let ok = (first.is_ascii_digit() || ('A'..='H').contains(&first))
        && number
            .chars()
            .all(|c| c.is_ascii_digit() || c == '.' || c.is_ascii_uppercase());
    ok.then_some(number)
}

#[cfg(test)]
mod tests {
    use std::fmt::Write as _;

    use super::*;

    /// A text with a heading and a body for every clause of the inventory except those in
    /// `skip`; the body holds the names of the clause.
    fn text_without(skip: &[&str]) -> String {
        let mut text = String::from("front matter\n          11.4.5   a table of contents line\n");
        let mut by_clause = std::collections::BTreeMap::<&str, Vec<&str>>::new();
        for l in sc_frontend::INVENTORY
            .lines()
            .filter(|l| !l.starts_with('#'))
        {
            let f: Vec<&str> = l.split('\t').collect();
            if let Some(c) = f.get(3).and_then(|r| r.strip_prefix("1800-2023 ")) {
                by_clause.entry(c).or_default().push(f[0]);
            }
        }
        for (c, names) in by_clause {
            if !skip.contains(&c) {
                let _ = writeln!(text, "\n   {c} Some title\n\n   {}", names.join(" "));
            }
        }
        text
    }

    #[test]
    fn cite_check_finds_missing() {
        assert_eq!(
            problems(sc_frontend::INVENTORY, &text_without(&["11.4.5"])),
            ["clause 11.4.5 is not a heading of the text"]
        );
        assert_eq!(
            problems(sc_frontend::INVENTORY, &text_without(&[])),
            Vec::<String>::new()
        );
    }

    #[test]
    fn a_clause_must_be_a_whole_heading_number() {
        let inv = "x\tc\t1800-2023\t1800-2023 11.4\t\n";
        let missing = ["clause 11.4 is not a heading of the text"];
        assert_eq!(problems(inv, "\n   11.4.5 Equality\n"), missing);
        assert_eq!(
            problems(inv, "\n   11.4 Operator descriptions\n\n   x\n"),
            Vec::<String>::new()
        );
        assert_eq!(problems(inv, "\n      11.4 too far indented\n"), missing);
    }

    #[test]
    fn wrapped_prose_is_not_a_heading() {
        let inv = "x\tc\t1800-2023\t1800-2023 28.10\t\n";
        let prose = "text that wraps\n   28.10 for more details.\n";
        assert_eq!(
            problems(inv, prose),
            ["clause 28.10 is not a heading of the text"]
        );
        assert_eq!(
            problems(
                inv,
                &format!("{prose}\n   28.10 pullup and pulldown sources\n\n   x\n")
            ),
            Vec::<String>::new()
        );
    }

    #[test]
    fn a_name_must_be_in_the_clause_body() {
        let inv = "$onehot\tsystem\t1800-2023\t1800-2023 20.9\t\n";
        let text =
            "\n   20.9 Bit vector\n\n   $countones only\n\n   20.10 Severity\n\n   $onehot\n";
        assert_eq!(
            problems(inv, text),
            ["`$onehot` is not in the body of clause 20.9"]
        );
        let ok = "\n   20.9 Bit vector\n\n   $onehot and more\n";
        assert_eq!(problems(inv, ok), Vec::<String>::new());
        let split = "\n   20.9 Bit vector\n\n   $one_\n   hot\n";
        let inv2 = "$one_hot\tsystem\t1800-2023\t1800-2023 20.9\t\n";
        assert_eq!(problems(inv2, split), Vec::<String>::new());
    }
}
