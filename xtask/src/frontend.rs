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
    /// standard text. Not part of CI: the text is not in git.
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
            let missing = missing_clauses(sc_frontend::INVENTORY, &text);
            if missing.is_empty() {
                println!("cite-check: every cited clause is a heading of the text");
                return Ok(());
            }
            for c in &missing {
                eprintln!("clause {c} is not a heading of the text");
            }
            bail!("{} cited clauses are missing", missing.len())
        }
    }
}

/// The clauses cited in `inventory` that are not a heading line (two to four spaces, the
/// clause, a space) of `text`, sorted and without repeats.
fn missing_clauses(inventory: &str, text: &str) -> Vec<String> {
    let cited: BTreeSet<&str> = inventory
        .lines()
        .filter(|l| !l.starts_with('#'))
        .filter_map(|l| l.split('\t').nth(3)?.strip_prefix("1800-2023 "))
        .collect();
    let headings: BTreeSet<&str> = text.lines().filter_map(heading).collect();
    cited
        .into_iter()
        .filter(|c| !headings.contains(c))
        .map(str::to_owned)
        .collect()
}

/// The clause number of a heading line: two to four spaces, the number, a space.
fn heading(line: &str) -> Option<&str> {
    let rest = line.trim_start_matches(' ');
    let indent = line.len() - rest.len();
    if !(2..=4).contains(&indent) {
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

    /// A text that has a heading for every clause of the inventory except those in `skip`.
    fn text_without(skip: &[&str]) -> String {
        let mut text = String::from("front matter\n          11.4.5   a table of contents line\n");
        let clauses: BTreeSet<&str> = sc_frontend::INVENTORY
            .lines()
            .filter(|l| !l.starts_with('#'))
            .filter_map(|l| l.split('\t').nth(3)?.strip_prefix("1800-2023 "))
            .collect();
        for c in clauses {
            if !skip.contains(&c) {
                let _ = writeln!(text, "   {c} Some title");
            }
        }
        text
    }

    #[test]
    fn cite_check_finds_missing() {
        assert_eq!(
            missing_clauses(sc_frontend::INVENTORY, &text_without(&["11.4.5"])),
            ["11.4.5"]
        );
        assert_eq!(
            missing_clauses(sc_frontend::INVENTORY, &text_without(&[])),
            Vec::<String>::new()
        );
    }

    #[test]
    fn a_clause_must_be_a_whole_heading_number() {
        let inv = "x\tc\t1800-2023\t1800-2023 11.4\t\n";
        assert_eq!(missing_clauses(inv, "   11.4.5 Equality\n"), ["11.4"]);
        assert_eq!(
            missing_clauses(inv, "   11.4 Operator descriptions\n"),
            Vec::<String>::new()
        );
        assert_eq!(
            missing_clauses(inv, "      11.4 too far indented\n"),
            ["11.4"]
        );
    }
}
