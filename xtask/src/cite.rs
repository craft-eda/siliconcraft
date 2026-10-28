//! The reference database `docs/references.toml` and the citations `[@key]` of the docs pages.
//! The site renders them (`docs/site/src/plugins/citations.ts`); this module checks them.
//!
//! A citation is `[@key]`, `[@key, locator]` or several parts joined by `;`:
//! `[@a, p. 3; @b]`. A key is lower-case letters, digits and `-`, starting with a letter or a
//! digit. [`find_citations`] holds the rule, [`citations`] finds the runs of text of a page that
//! it applies to.

use std::collections::{BTreeMap, BTreeSet};
use std::path::Path;

use anyhow::{Context, Result, bail};
use pulldown_cmark::{Event, Options, Parser, Tag, TagEnd};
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

/// One part of a citation: the key and the locator, if any.
#[derive(Debug, PartialEq, Eq)]
pub struct Part {
    pub key: String,
    pub locator: Option<String>,
}

/// A citation in a text run: its byte range and parts.
#[derive(Debug, PartialEq, Eq)]
pub struct Found {
    pub start: usize,
    pub end: usize,
    pub parts: Vec<Part>,
}

/// The citations of one run of text: the rule that `findCitations` of
/// `docs/site/src/lib/references.ts` implements too. Both are tested on the cases of
/// `docs/site/test/citation-cases.json`.
///
/// A citation starts at `[@` and ends at the next `]`; a `[` before it, or no `]`, is
/// `citation not closed`. The text between is split at `;`. Each part, trimmed, is `@` and a key,
/// then optionally `,` and a locator that is not empty, with any white space around the comma.
/// Anything else is `malformed citation [...]`.
pub fn find_citations(text: &str) -> Result<Vec<Found>> {
    let mut out = Vec::new();
    let mut from = 0;
    while let Some(i) = text[from..].find("[@") {
        let start = from + i;
        let close = text[start..].find(']').map(|j| start + j);
        let inner = &text[start + 1..close.unwrap_or(text.len())];
        let Some(close) = close.filter(|_| !inner.contains('[')) else {
            let shown: String = text[start..].chars().take(40).collect();
            bail!("citation not closed: {shown}");
        };
        let mut parts = Vec::new();
        for part in inner.split(';') {
            parts.push(
                parse_part(part.trim()).with_context(|| format!("malformed citation [{inner}]"))?,
            );
        }
        out.push(Found {
            start,
            end: close + 1,
            parts,
        });
        from = close + 1;
    }
    Ok(out)
}

fn parse_part(part: &str) -> Result<Part> {
    let body = part.strip_prefix('@').context("a part starts with `@`")?;
    let (key, locator) = match body.split_once(',') {
        Some((k, l)) => (k.trim_end(), Some(l.trim())),
        None => (body, None),
    };
    if !valid_key(key) {
        bail!("bad key `{key}`");
    }
    if locator.is_some_and(str::is_empty) {
        bail!("empty locator");
    }
    Ok(Part {
        key: key.to_string(),
        locator: locator.map(str::to_string),
    })
}

/// The Markdown options that come closest to the site's processor (GFM, front matter).
fn options() -> Options {
    Options::ENABLE_TABLES
        | Options::ENABLE_FOOTNOTES
        | Options::ENABLE_STRIKETHROUGH
        | Options::ENABLE_TASKLISTS
        | Options::ENABLE_YAML_STYLE_METADATA_BLOCKS
}

/// The citations of a Markdown or MDX page. Like the site's plugin, it looks only at runs of
/// plain text: code, HTML, links, images and front matter are skipped, and any other markup
/// ends a run. Fails on a `[@` that does not open a valid citation.
pub fn citations(text: &str) -> Result<Vec<Cite>> {
    let line_of = |offset: usize| text[..offset].matches('\n').count() + 1;
    let mut out = Vec::new();
    // The run of text, and for each piece of it, its start in the run and in the source.
    let mut run = String::new();
    let mut pieces: Vec<(usize, usize)> = Vec::new();
    let mut skip = 0usize;
    let mut flush = |run: &mut String, pieces: &mut Vec<(usize, usize)>| -> Result<()> {
        if run.is_empty() {
            return Ok(());
        }
        let source_at = |i: usize| {
            let p = pieces.partition_point(|&(r, _)| r <= i).max(1) - 1;
            pieces[p].1
        };
        let found = find_citations(run)
            .map_err(|e| anyhow::anyhow!("line {}: {e:#}", line_of(source_at(0))))?;
        for f in found {
            let line = line_of(source_at(f.start));
            out.extend(f.parts.into_iter().map(|p| Cite { key: p.key, line }));
        }
        run.clear();
        pieces.clear();
        Ok(())
    };
    for (event, range) in Parser::new_ext(text, options()).into_offset_iter() {
        match event {
            Event::Start(
                Tag::CodeBlock(_)
                | Tag::HtmlBlock
                | Tag::Link { .. }
                | Tag::Image { .. }
                | Tag::MetadataBlock(_),
            ) => {
                flush(&mut run, &mut pieces)?;
                skip += 1;
            }
            Event::End(
                TagEnd::CodeBlock
                | TagEnd::HtmlBlock
                | TagEnd::Link
                | TagEnd::Image
                | TagEnd::MetadataBlock(_),
            ) => skip -= 1,
            Event::Text(t) if skip == 0 => {
                pieces.push((run.len(), range.start));
                run.push_str(&t);
            }
            Event::SoftBreak if skip == 0 => {
                pieces.push((run.len(), range.start));
                run.push('\n');
            }
            _ => flush(&mut run, &mut pieces)?,
        }
    }
    flush(&mut run, &mut pieces)?;
    Ok(out)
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
    fn finds_citations_with_their_lines() {
        let text = "A [@eplace15] b.\nC [@eplace15, p. A:21] and\n[@dp19; @wa13, Eq. 13].\n";
        assert_eq!(
            keys(text),
            [
                ("eplace15".to_string(), 1),
                ("eplace15".to_string(), 2),
                ("dp19".to_string(), 3),
                ("wa13".to_string(), 3)
            ]
        );
        for (text, what) in [
            (
                "Text.\n\nMore [@Bad].\n",
                "line 3: malformed citation [@Bad]: bad key `Bad`",
            ),
            (
                "[@a; b]",
                "line 1: malformed citation [@a; b]: a part starts with `@`",
            ),
            ("[@a, ]", "line 1: malformed citation [@a, ]: empty locator"),
        ] {
            let err = format!("{:#}", citations(text).unwrap_err());
            assert!(err.starts_with(what), "{text}: {err}");
        }
    }

    /// The cases that `docs/site/test/citations.test.ts` also runs through the site's plugin.
    #[test]
    fn shared_cases() {
        #[derive(Deserialize)]
        #[serde(deny_unknown_fields)]
        struct Case {
            name: String,
            md: String,
            cites: Option<Vec<String>>,
            error: Option<String>,
        }
        let path = crate::workspace_root().join("docs/site/test/citation-cases.json");
        let cases: Vec<Case> =
            serde_json::from_str(&std::fs::read_to_string(path).unwrap()).unwrap();
        assert!(cases.len() > 10);
        for case in cases {
            match (citations(&case.md), case.cites, case.error) {
                (Ok(found), Some(want), None) => {
                    let got: Vec<String> = found.into_iter().map(|c| c.key).collect();
                    assert_eq!(got, want, "{}", case.name);
                }
                (Err(e), None, Some(want)) => {
                    let e = format!("{e:#}");
                    assert!(e.contains(&want), "{}: {e}", case.name);
                }
                (got, ..) => panic!("{}: {got:?}", case.name),
            }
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
