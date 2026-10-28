//! The reference database `docs/references.toml` and the citations `[@key]` of the docs pages.
//! The site renders them (`docs/site/src/plugins/citations.ts`); this module checks them.
//!
//! A citation is `[@key]`, `[@key, locator]` or several parts joined by `;`:
//! `[@a, p. 3; @b]`. A key is lower-case letters, digits and `-`, starting with a letter or a
//! digit. Code spans and fenced code blocks are not scanned, and `[@...](url)` is a link.

use std::collections::{BTreeMap, BTreeSet};
use std::path::Path;

use anyhow::{Context, Result, bail};
use serde::Deserialize;

/// One entry of the database. Every field but the key is optional; a field that is not known is
/// left out.
#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Entry {
    pub authors: Option<Vec<String>>,
    pub title: Option<String>,
    pub venue: Option<String>,
    pub publisher: Option<String>,
    pub edition: Option<String>,
    pub volume: Option<String>,
    pub pages: Option<String>,
    pub year: Option<u16>,
    pub doi: Option<String>,
    pub url: Option<String>,
    pub note: Option<String>,
    #[serde(default)]
    pub uncited: bool,
}

impl Entry {
    fn strings(&self) -> impl Iterator<Item = &str> {
        self.authors
            .iter()
            .flatten()
            .chain(
                [
                    &self.title,
                    &self.venue,
                    &self.publisher,
                    &self.edition,
                    &self.volume,
                    &self.pages,
                    &self.doi,
                    &self.url,
                    &self.note,
                ]
                .into_iter()
                .flatten(),
            )
            .map(String::as_str)
    }
}

fn valid_key(key: &str) -> bool {
    let mut chars = key.chars();
    chars
        .next()
        .is_some_and(|c| c.is_ascii_lowercase() || c.is_ascii_digit())
        && chars.all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == '-')
}

/// Parses and checks the database: valid keys, a title or authors and a year, no empty field,
/// no em dash, a DOI without the resolver prefix.
pub fn parse(text: &str) -> Result<BTreeMap<String, Entry>> {
    let entries: BTreeMap<String, Entry> =
        toml::from_str(text).context("docs/references.toml is not valid")?;
    for (key, e) in &entries {
        if !valid_key(key) {
            bail!("reference key `{key}`: use lower-case letters, digits and `-`");
        }
        if e.title.is_none() && (e.authors.is_none() || e.year.is_none()) {
            bail!("reference `{key}` needs a title, or authors and a year");
        }
        if e.authors.as_ref().is_some_and(Vec::is_empty) {
            bail!("reference `{key}`: `authors` is empty; leave it out instead");
        }
        for s in e.strings() {
            if s.trim().is_empty() {
                bail!("reference `{key}` has an empty field; leave it out instead");
            }
            if s.contains('\u{2014}') {
                bail!("reference `{key}` contains an em dash");
            }
        }
        if let Some(doi) = &e.doi
            && !doi.starts_with("10.")
        {
            bail!("reference `{key}`: the DOI `{doi}` must start with `10.` (no resolver prefix)");
        }
    }
    Ok(entries)
}

/// One cited key, with the 1-based line of its citation.
#[derive(Debug, PartialEq, Eq)]
pub struct Cite {
    pub key: String,
    pub line: usize,
}

/// The citations of a Markdown or MDX page. Fails on a `[@` that does not open a valid citation.
pub fn citations(text: &str) -> Result<Vec<Cite>> {
    let mut out = Vec::new();
    let mut fence: Option<String> = None;
    for (i, line) in text.lines().enumerate() {
        let trimmed = line.trim_start();
        if let Some(open) = &fence {
            if trimmed.starts_with(open.as_str()) {
                fence = None;
            }
            continue;
        }
        if trimmed.starts_with("```") || trimmed.starts_with("~~~") {
            let c = trimmed.chars().next().unwrap_or('`');
            let n = trimmed.chars().take_while(|&x| x == c).count();
            fence = Some(c.to_string().repeat(n));
            continue;
        }
        scan_line(&strip_code_spans(line), i + 1, &mut out)?;
    }
    Ok(out)
}

/// The line with every code span replaced by spaces.
fn strip_code_spans(line: &str) -> String {
    let chars: Vec<char> = line.chars().collect();
    let mut out = String::with_capacity(line.len());
    let mut i = 0;
    while i < chars.len() {
        if chars[i] != '`' {
            out.push(chars[i]);
            i += 1;
            continue;
        }
        let n = chars[i..].iter().take_while(|&&c| c == '`').count();
        let mut j = i + n;
        let mut close = None;
        while j < chars.len() {
            if chars[j] == '`' {
                let m = chars[j..].iter().take_while(|&&c| c == '`').count();
                if m == n {
                    close = Some(j + m);
                    break;
                }
                j += m;
            } else {
                j += 1;
            }
        }
        if let Some(end) = close {
            out.extend(std::iter::repeat_n(' ', end - i));
            i = end;
        } else {
            out.extend(&chars[i..i + n]);
            i += n;
        }
    }
    out
}

fn scan_line(line: &str, no: usize, out: &mut Vec<Cite>) -> Result<()> {
    let mut rest = line;
    while let Some(start) = rest.find("[@") {
        let after = &rest[start + 1..];
        let Some(end) = after.find(']') else {
            bail!("line {no}: citation not closed");
        };
        let inner = &after[..end];
        let tail = &after[end + 1..];
        rest = tail;
        if tail.starts_with('(') {
            continue; // a link `[@name](url)`
        }
        if inner.contains('[') {
            bail!("line {no}: citation not closed");
        }
        for part in inner.split(';') {
            let part = part.trim();
            let Some(body) = part.strip_prefix('@') else {
                bail!("line {no}: malformed citation `[{inner}]`: each part starts with `@`");
            };
            let (key, locator) = match body.split_once(',') {
                Some((k, l)) => (k.trim_end(), Some(l.trim())),
                None => (body, None),
            };
            if !valid_key(key) {
                bail!("line {no}: malformed citation `[{inner}]`: bad key `{key}`");
            }
            if locator.is_some_and(str::is_empty) {
                bail!("line {no}: malformed citation `[{inner}]`: empty locator");
            }
            out.push(Cite {
                key: key.to_string(),
                line: no,
            });
        }
    }
    Ok(())
}

/// Checks the citations of every hand-written page under `content` against `entries`: each key
/// exists, each entry is cited unless it is `uncited`, and no `uncited` entry is cited.
pub fn check(content: &Path, entries: &BTreeMap<String, Entry>, marker: &str) -> Result<()> {
    let mut pages = Vec::new();
    collect(content, &mut pages)?;
    pages.sort();
    let mut used = BTreeSet::new();
    let mut errors = Vec::new();
    for page in &pages {
        let text = std::fs::read_to_string(page)
            .with_context(|| format!("cannot read {}", page.display()))?;
        if text.contains(marker) {
            continue;
        }
        let rel = page.strip_prefix(content).unwrap_or(page).display();
        match citations(&text) {
            Ok(cites) => {
                for c in cites {
                    if !entries.contains_key(&c.key) {
                        errors.push(format!(
                            "{rel}:{}: unknown reference key `{}`",
                            c.line, c.key
                        ));
                    }
                    used.insert(c.key);
                }
            }
            Err(e) => errors.push(format!("{rel}: {e}")),
        }
    }
    errors.extend(usage_errors(entries, &used));
    if !errors.is_empty() {
        bail!("citations:\n  {}", errors.join("\n  "));
    }
    Ok(())
}

/// The entries that are not cited and not marked `uncited`, and the marked ones that are cited.
fn usage_errors(entries: &BTreeMap<String, Entry>, cited: &BTreeSet<String>) -> Vec<String> {
    let mut errors = Vec::new();
    for (key, e) in entries {
        match (cited.contains(key), e.uncited) {
            (false, false) => errors.push(format!(
                "reference `{key}` is cited by no page; cite it, remove it or mark it `uncited = true`"
            )),
            (true, true) => errors.push(format!(
                "reference `{key}` is cited; remove its `uncited = true`"
            )),
            _ => {}
        }
    }
    errors
}

fn collect(dir: &Path, out: &mut Vec<std::path::PathBuf>) -> Result<()> {
    for entry in std::fs::read_dir(dir).with_context(|| format!("cannot read {}", dir.display()))? {
        let path = entry?.path();
        if path.is_dir() {
            collect(&path, out)?;
        } else if path.extension().is_some_and(|e| e == "md" || e == "mdx") {
            out.push(path);
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn keys(text: &str) -> Vec<(String, usize)> {
        citations(text)
            .unwrap()
            .into_iter()
            .map(|c| (c.key, c.line))
            .collect()
    }

    #[test]
    fn finds_single_located_and_multiple_citations() {
        let text = "A [@eplace15] b.\nC [@eplace15, p. A:21] and [@dp19; @wa13, Eq. 13].\n";
        assert_eq!(
            keys(text),
            [
                ("eplace15".to_string(), 1),
                ("eplace15".to_string(), 2),
                ("dp19".to_string(), 2),
                ("wa13".to_string(), 2)
            ]
        );
    }

    #[test]
    fn skips_code_spans_fences_and_links() {
        let text = "Write `[@key]` or ``[@a]``.\n```md\n[@inside]\n```\nSee [@user](https://x).\n";
        assert_eq!(keys(text), Vec::<(String, usize)>::new());
    }

    #[test]
    fn rejects_malformed_citations() {
        for (text, what) in [
            ("[@Key]", "bad key `Key`"),
            ("[@a; b]", "each part starts with `@`"),
            ("[@a, ]", "empty locator"),
            ("[@a", "not closed"),
        ] {
            let err = citations(text).unwrap_err().to_string();
            assert!(err.contains(what), "{text}: {err}");
            assert!(err.starts_with("line 1:"), "{err}");
        }
    }

    #[test]
    fn parse_rejects_bad_entries() {
        for (text, what) in [
            ("[Bad]\ntitle = \"t\"", "lower-case"),
            ("[a]\nvenue = \"v\"", "needs a title"),
            ("[a]\ntitle = \"x \u{2014} y\"", "em dash"),
            (
                "[a]\ntitle = \"t\"\ndoi = \"https://doi.org/10.1/x\"",
                "start with `10.`",
            ),
            ("[a]\ntitle = \"t\"\nisbn = \"1\"", "not valid"),
            ("[a]\ntitle = \"\"", "empty field"),
        ] {
            let err = format!("{:#}", parse(text).unwrap_err());
            assert!(err.contains(what), "{text}: {err}");
        }
        assert!(parse("[a-1]\nauthors = [\"A\"]\nyear = 1999").is_ok());
    }

    #[test]
    fn usage_needs_a_citation_or_the_flag() {
        let entries =
            parse("[a]\ntitle = \"t\"\n[b]\ntitle = \"t\"\nuncited = true\n[c]\ntitle = \"t\"")
                .unwrap();
        let cited: BTreeSet<String> = ["a", "b"].into_iter().map(String::from).collect();
        let errors = usage_errors(&entries, &cited);
        assert_eq!(errors.len(), 2, "{errors:?}");
        assert!(errors[0].contains("`b` is cited"), "{errors:?}");
        assert!(errors[1].contains("`c` is cited by no page"), "{errors:?}");
    }

    #[test]
    fn check_reports_unknown_keys_with_page_and_line() {
        let dir = tempfile::tempdir().unwrap();
        std::fs::create_dir(dir.path().join("design")).unwrap();
        std::fs::write(dir.path().join("design/x.mdx"), "Text.\n\nSee [@nope].\n").unwrap();
        std::fs::write(dir.path().join("gen.md"), "MARK [@also-nope]\n").unwrap();
        let entries = parse("[a]\ntitle = \"t\"\nuncited = true").unwrap();
        let err = check(dir.path(), &entries, "MARK").unwrap_err().to_string();
        assert!(
            err.contains("design/x.mdx:3: unknown reference key `nope`"),
            "{err}"
        );
        assert!(!err.contains("also-nope"), "{err}");
    }

    #[test]
    fn the_database_and_the_pages_agree() {
        let root = crate::workspace_root();
        let text = std::fs::read_to_string(root.join("docs/references.toml")).unwrap();
        let entries = parse(&text).unwrap();
        check(
            &root.join("docs/site/src/content/docs"),
            &entries,
            crate::docs::MARKER,
        )
        .unwrap();
    }
}
