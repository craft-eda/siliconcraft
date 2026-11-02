//! Diagnostic codes named in the docs pages. The site links each one to its entry on the codes
//! page, with its summary and severity as a tooltip (`docs/site/src/plugins/codes.ts`); this
//! module writes the table that the plugin reads and checks the pages with the same rule.
//!
//! The rule ([`find_codes`]): a word (a maximal run of ASCII letters, digits and `_`) of two to
//! four capital letters and four digits, whose letters are the prefix of a registered code,
//! names a code, and must be a registered one. In a code span, only a span that is exactly such
//! a word counts. Code blocks, HTML and link text are not looked at ([`crate::mdtext`]).

use std::collections::{BTreeMap, BTreeSet};
use std::path::Path;

use anyhow::{Context, Result, bail};
use serde::{Deserialize, Serialize};

use crate::mdtext::{self, Piece};

/// The registered codes, as the site reads them.
#[derive(Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct CodeTable {
    /// The letter prefixes of the registered codes.
    pub prefixes: BTreeSet<String>,
    pub codes: BTreeMap<String, CodeEntry>,
}

#[derive(Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct CodeEntry {
    pub summary: String,
    /// `error`, `warning` or `note`.
    pub severity: String,
}

/// The table of every registered code.
pub fn table() -> CodeTable {
    let mut codes = BTreeMap::new();
    for krate in sc_app::codes::registered() {
        for c in krate.codes.iter().flat_map(|t| t.iter()) {
            let severity = serde_json::to_value(c.severity())
                .ok()
                .and_then(|v| v.as_str().map(str::to_string))
                .unwrap_or_default();
            codes.insert(
                c.code.as_str().to_string(),
                CodeEntry {
                    summary: c.summary.to_string(),
                    severity,
                },
            );
        }
    }
    let prefixes = codes
        .keys()
        .map(|c| {
            c.trim_end_matches(|ch: char| ch.is_ascii_digit())
                .to_string()
        })
        .collect();
    CodeTable { prefixes, codes }
}

/// A code named in a text: its byte range and text.
#[derive(Debug, PartialEq, Eq)]
pub struct Mention {
    pub start: usize,
    pub end: usize,
    pub code: String,
}

fn is_code_shape(word: &str) -> bool {
    let b = word.as_bytes();
    let letters = b.iter().take_while(|c| c.is_ascii_uppercase()).count();
    (2..=4).contains(&letters)
        && b.len() == letters + 4
        && b[letters..].iter().all(u8::is_ascii_digit)
}

/// The codes named in `text`: the rule that `findCodes` of `docs/site/src/lib/codes.ts`
/// implements too. Both are tested on the cases of `docs/site/test/code-cases.json`.
pub fn find_codes(text: &str, prefixes: &BTreeSet<String>) -> Vec<Mention> {
    let word_char = |c: char| c.is_ascii_alphanumeric() || c == '_';
    let mut out = Vec::new();
    let mut start = None;
    for (i, c) in text.char_indices().chain([(text.len(), ' ')]) {
        match (word_char(c), start) {
            (true, None) => start = Some(i),
            (false, Some(s)) => {
                let word = &text[s..i];
                if is_code_shape(word) && prefixes.contains(&word[..word.len() - 4]) {
                    out.push(Mention {
                        start: s,
                        end: i,
                        code: word.to_string(),
                    });
                }
                start = None;
            }
            _ => {}
        }
    }
    out
}

/// The codes named in a page, with their lines.
pub fn mentions(page: &str, prefixes: &BTreeSet<String>) -> Vec<(String, usize)> {
    let mut out = Vec::new();
    for piece in mdtext::pieces(page) {
        match piece {
            Piece::Text(run) => {
                for m in find_codes(&run.text, prefixes) {
                    out.push((m.code, mdtext::line_of(page, run.source_at(m.start))));
                }
            }
            Piece::Code(run) => {
                let found = find_codes(&run.text, prefixes);
                if let [m] = found.as_slice()
                    && m.start == 0
                    && m.end == run.text.len()
                {
                    out.push((m.code.clone(), mdtext::line_of(page, run.source_at(0))));
                }
            }
        }
    }
    out
}

/// Checks that every code named in the hand-written pages under `content` is registered.
pub fn check(content: &Path, table: &CodeTable, marker: &str) -> Result<()> {
    let mut pages = Vec::new();
    crate::cite::collect(content, &mut pages)?;
    pages.sort();
    let mut errors = Vec::new();
    for page in &pages {
        let text = std::fs::read_to_string(page)
            .with_context(|| format!("cannot read {}", page.display()))?;
        if text.contains(marker) {
            continue;
        }
        let rel = page.strip_prefix(content).unwrap_or(page).display();
        for (code, line) in mentions(&text, &table.prefixes) {
            if !table.codes.contains_key(&code) {
                errors.push(format!("{rel}:{line}: unknown diagnostic code {code}"));
            }
        }
    }
    if !errors.is_empty() {
        bail!("diagnostic codes:\n  {}", errors.join("\n  "));
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The cases that `docs/site/test/codes.test.ts` also runs through the site's plugin.
    #[test]
    fn shared_cases() {
        #[derive(Deserialize)]
        #[serde(deny_unknown_fields)]
        struct Case {
            name: String,
            md: String,
            codes: Option<Vec<String>>,
            error: Option<String>,
        }
        #[derive(Deserialize)]
        struct Cases {
            table: CodeTable,
            cases: Vec<Case>,
        }
        let path = crate::workspace_root().join("docs/site/test/code-cases.json");
        let all: Cases = serde_json::from_str(&std::fs::read_to_string(path).unwrap()).unwrap();
        assert!(all.cases.len() > 10);
        for case in all.cases {
            let found = mentions(&case.md, &all.table.prefixes);
            let unknown: Vec<String> = found
                .iter()
                .filter(|(c, _)| !all.table.codes.contains_key(c))
                .map(|(c, _)| format!("unknown diagnostic code {c}"))
                .collect();
            match (case.codes, case.error) {
                (Some(want), None) => {
                    assert_eq!(unknown, Vec::<String>::new(), "{}", case.name);
                    let got: Vec<String> = found.into_iter().map(|(c, _)| c).collect();
                    assert_eq!(got, want, "{}", case.name);
                }
                (None, Some(want)) => {
                    assert!(unknown.iter().any(|e| e.contains(&want)), "{}", case.name);
                }
                _ => panic!("{}: give `codes` or `error`", case.name),
            }
        }
    }

    #[test]
    fn check_reports_unknown_codes_with_page_and_line() {
        let dir = tempfile::tempdir().unwrap();
        std::fs::write(
            dir.path().join("x.md"),
            "Text.\n\nRaises PLC0601 and `PLC9999`.\n",
        )
        .unwrap();
        std::fs::write(dir.path().join("gen.md"), "MARK PLC9998\n").unwrap();
        let table = CodeTable {
            prefixes: ["PLC".to_string()].into(),
            codes: [(
                "PLC0601".to_string(),
                CodeEntry {
                    summary: "s".into(),
                    severity: "error".into(),
                },
            )]
            .into(),
        };
        let err = check(dir.path(), &table, "MARK").unwrap_err().to_string();
        assert!(
            err.contains("x.md:3: unknown diagnostic code PLC9999"),
            "{err}"
        );
        assert!(
            !err.contains("PLC0601") && !err.contains("PLC9998"),
            "{err}"
        );
    }

    #[test]
    fn the_table_holds_every_registered_code() {
        let t = table();
        assert!(t.codes.len() > 100);
        assert!(t.prefixes.contains("TIM") && t.prefixes.contains("API"));
        let c = &t.codes["TIM0201"];
        assert_eq!(c.severity, "error");
        assert_ne!(c.summary, "");
    }

    #[test]
    fn the_pages_name_registered_codes() {
        let root = crate::workspace_root();
        check(
            &root.join("docs/site/src/content/docs"),
            &table(),
            crate::docs::MARKER,
        )
        .unwrap();
    }
}
