//! Source and licence of every stored data file (`data-sources.toml`).
//!
//! A tracked file with a data extension (`DATA_EXTENSIONS`) must match exactly one row of the
//! table. A row says where the file came from, under which licence and how it was made. The check
//! fails when
//!
//! - a data file matches no row, or more than one row;
//! - a row matches no tracked file;
//! - a row has an empty field, or an unknown origin;
//! - a licence is not on the allow list (`ALLOWED`) and the row is not marked `open`, with the
//!   reason, as an open item.
//!
//! `cargo xtask data-sources` runs the check and prints the counts by licence and the open rows.
//! Patterns: `{a,b}` is an alternative, `*` and `?` stay inside one path segment, a segment `**` matches any number of
//! segments. The matcher is ours: see `xtask/AGENTS.md` for why.

use std::collections::BTreeMap;
use std::fmt::Write as _;
use std::path::Path;
use std::process::Command;

use anyhow::{Context, Result, bail};
use serde::Deserialize;

/// The table, relative to the workspace root.
pub const FILE: &str = "data-sources.toml";

/// Extensions of stored data. Source code, manifests (`.toml`), documentation, scripts and the
/// lock files are not data. `.json` and `.tsv` are data when they are test inputs, golden
/// outputs, inventories or results.
pub const DATA_EXTENSIONS: &[&str] = &[
    "lib", "lef", "tlef", "def", "spef", "gds", "lyt", "v", "sv", "svh", "vhd", "ads", "adb",
    "aig", "aag", "blif", "dat", "sdc", "upf", "saif", "stil", "vcd", "fst", "zst", "gz", "sdf",
    "scl", "wts", "nodes", "nets", "pl", "aux", "sw", "sb", "sn", "word", "json", "tsv", "ttf",
    "otf", "txt", "stdout", "stderr", "exit", "rules", "dict", "woff", "woff2", "png", "icns",
    "ico", "svg",
];

/// Configuration that has a data extension: folders of tool settings and the manifests of the
/// documentation site. They are not stored data.
const NOT_DATA_PREFIXES: &[&str] = &[".claude/", ".github/"];
const NOT_DATA_NAMES: &[&str] = &[
    "package.json",
    "package-lock.json",
    "tsconfig.json",
    "lake-manifest.json",
];

/// Licences that allow redistribution. An expression (`A OR B`, `A AND B`) is allowed when every
/// identifier in it is.
pub const ALLOWED: &[&str] = &[
    "Apache-2.0",
    "MIT",
    "BSD-2-Clause",
    "BSD-3-Clause",
    "ISC",
    "0BSD",
    "CC0-1.0",
    "Unlicense",
    "Zlib",
    "BSL-1.0",
    "OFL-1.1",
    "SHL-0.51",
    "Ubuntu-font-1.0",
];

/// How a file was made.
#[derive(Deserialize, Clone, Copy, PartialEq, Eq, Debug)]
#[serde(rename_all = "lowercase")]
pub enum Origin {
    /// Written in this repository.
    Written,
    /// Made by our tool or by a named open tool from named inputs.
    Generated,
    /// Copied from a named upstream, at a commit or version.
    Copied,
}

/// One row: a path or a glob of tracked files with one source.
#[derive(Deserialize, Debug, Clone)]
#[serde(deny_unknown_fields)]
pub struct Row {
    pub path: String,
    /// Files that the pattern matches but this row does not describe (another row does).
    #[serde(default)]
    pub except: Vec<String>,
    pub origin: Origin,
    /// An SPDX identifier or expression, or `unknown`.
    pub licence: String,
    pub source: String,
    pub how: String,
    /// Set on a known open item: the reason and what would close it. Such a row does not fail
    /// the licence check.
    #[serde(default)]
    pub open: Option<String>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Table {
    #[serde(default)]
    data: Vec<Row>,
}

/// Reads the table.
pub fn load(root: &Path) -> Result<Vec<Row>> {
    let path = root.join(FILE);
    let text = std::fs::read_to_string(&path)
        .with_context(|| format!("cannot read {}", path.display()))?;
    parse(&text).with_context(|| format!("in {}", path.display()))
}

/// Parses the text of the table.
pub fn parse(text: &str) -> Result<Vec<Row>> {
    let t: Table = toml::from_str(text)?;
    Ok(t.data)
}

/// Whether a tracked path is stored data.
pub fn is_data(path: &str) -> bool {
    let name = path.rsplit('/').next().unwrap_or(path);
    if NOT_DATA_NAMES.contains(&name) || NOT_DATA_PREFIXES.iter().any(|p| path.starts_with(p)) {
        return false;
    }
    name.rsplit_once('.').is_some_and(|(stem, ext)| {
        !stem.is_empty() && DATA_EXTENSIONS.contains(&ext.to_ascii_lowercase().as_str())
    })
}

fn seg_match(pat: &[u8], s: &[u8]) -> bool {
    match (pat.first(), s.first()) {
        (None, None) => true,
        (Some(b'*'), _) => seg_match(&pat[1..], s) || (!s.is_empty() && seg_match(pat, &s[1..])),
        (Some(b'?'), Some(_)) => seg_match(&pat[1..], &s[1..]),
        (Some(p), Some(c)) if p == c => seg_match(&pat[1..], &s[1..]),
        _ => false,
    }
}

fn segs_match(pat: &[&str], path: &[&str]) -> bool {
    match pat.first() {
        None => path.is_empty(),
        Some(&"**") => (0..=path.len()).any(|k| segs_match(&pat[1..], &path[k..])),
        Some(p) => {
            !path.is_empty()
                && seg_match(p.as_bytes(), path[0].as_bytes())
                && segs_match(&pat[1..], &path[1..])
        }
    }
}

/// Expands the first `{a,b}` group of a pattern, recursively (no nesting).
fn expand_braces(pattern: &str) -> Vec<String> {
    let Some(open) = pattern.find('{') else {
        return vec![pattern.to_string()];
    };
    let Some(len) = pattern[open..].find('}') else {
        return vec![pattern.to_string()];
    };
    let (head, tail) = (&pattern[..open], &pattern[open + len + 1..]);
    pattern[open + 1..open + len]
        .split(',')
        .flat_map(|alt| expand_braces(&format!("{head}{alt}{tail}")))
        .collect()
}

/// Whether a pattern matches a path (`/` separated, relative to the root). `{a,b}` is an
/// alternative.
pub fn glob_match(pattern: &str, path: &str) -> bool {
    expand_braces(pattern)
        .iter()
        .any(|p| glob_match_one(p, path))
}

fn glob_match_one(pattern: &str, path: &str) -> bool {
    let p: Vec<&str> = pattern.split('/').collect();
    let s: Vec<&str> = path.split('/').collect();
    segs_match(&p, &s)
}

impl Row {
    /// Whether the row describes the tracked file.
    pub fn matches(&self, file: &str) -> bool {
        glob_match(&self.path, file) && !self.except.iter().any(|e| glob_match(e, file))
    }
}

/// Whether every identifier of an SPDX expression is on the allow list.
pub fn licence_allowed(expr: &str) -> bool {
    let mut any = false;
    for tok in expr.split(|c: char| c.is_whitespace() || c == '(' || c == ')') {
        if tok.is_empty() || matches!(tok, "AND" | "OR") {
            continue;
        }
        any = true;
        if !ALLOWED.contains(&tok) {
            return false;
        }
    }
    any
}

/// The result of a check: the problems, and the rows by licence.
#[derive(Debug, Default)]
pub struct Report {
    pub problems: Vec<String>,
    /// Files per licence and origin.
    pub by_licence: BTreeMap<String, usize>,
    pub covered: usize,
    /// The open rows: path, licence, reason, files.
    pub open: Vec<(String, String, String, usize)>,
}

/// Checks the rows against the tracked files. Pure: no file is read.
pub fn check_rows(rows: &[Row], files: &[String]) -> Report {
    let mut r = Report::default();
    for row in rows {
        for (name, v) in [
            ("source", &row.source),
            ("how", &row.how),
            ("licence", &row.licence),
            ("path", &row.path),
        ] {
            if v.trim().is_empty() {
                r.problems
                    .push(format!("row `{}`: `{name}` is empty", row.path));
            }
        }
        if !licence_allowed(&row.licence) && row.open.is_none() {
            r.problems.push(format!(
                "row `{}`: licence `{}` is not on the allow list; fix the row or mark it `open` with the reason",
                row.path, row.licence
            ));
        }
        if row.open.as_deref().is_some_and(|o| o.trim().is_empty()) {
            r.problems
                .push(format!("row `{}`: `open` has no reason", row.path));
        }
    }
    let mut hits = vec![0usize; rows.len()];
    for f in files {
        let matching: Vec<usize> = (0..rows.len()).filter(|&i| rows[i].matches(f)).collect();
        for &i in &matching {
            hits[i] += 1;
        }
        if !is_data(f) {
            continue;
        }
        match matching.as_slice() {
            [] => r.problems.push(format!(
                "{f}: data file with no row in {FILE}; add its source and licence"
            )),
            [i] => {
                r.covered += 1;
                *r.by_licence.entry(rows[*i].licence.clone()).or_default() += 1;
            }
            many => {
                let list: Vec<&str> = many.iter().map(|&i| rows[i].path.as_str()).collect();
                r.problems.push(format!(
                    "{f}: matches {} rows ({}); a file has one row",
                    many.len(),
                    list.join(", ")
                ));
            }
        }
    }
    for (i, row) in rows.iter().enumerate() {
        for e in &row.except {
            if !files
                .iter()
                .any(|f| glob_match(&row.path, f) && glob_match(e, f))
            {
                r.problems.push(format!(
                    "row `{}`: `except` entry `{e}` excludes no file; remove or fix it",
                    row.path
                ));
            }
        }
        if hits[i] == 0 {
            r.problems.push(format!(
                "row `{}` matches no tracked file; remove or fix it",
                row.path
            ));
        }
        if let Some(why) = &row.open {
            r.open
                .push((row.path.clone(), row.licence.clone(), why.clone(), hits[i]));
        }
    }
    r
}

/// The tracked files of the work tree.
pub fn tracked(root: &Path) -> Result<Vec<String>> {
    let out = Command::new("git")
        .arg("-C")
        .arg(root)
        .args(["ls-files", "-z"])
        .output()
        .context("cannot run git ls-files")?;
    if !out.status.success() {
        bail!("git ls-files failed");
    }
    let mut v: Vec<String> = out
        .stdout
        .split(|&b| b == 0)
        .filter(|n| !n.is_empty())
        .map(|n| String::from_utf8_lossy(n).into_owned())
        // A file deleted in the work tree but still in the index is not stored data.
        .filter(|n| root.join(n).exists())
        .collect();
    v.sort();
    Ok(v)
}

/// The check that `cargo xtask ci` runs. Fails with every problem listed.
pub fn check(root: &Path) -> Result<Report> {
    let rows = load(root)?;
    let files = tracked(root)?;
    let r = check_rows(&rows, &files);
    if !r.problems.is_empty() {
        let mut msg = String::new();
        for p in &r.problems {
            let _ = writeln!(msg, "data-sources: {p}");
        }
        bail!(
            "{msg}data-sources: {} problem(s); the table is {FILE}",
            r.problems.len()
        );
    }
    Ok(r)
}

/// `cargo xtask data-sources`: the check, then the counts.
pub fn run(root: &Path) -> Result<()> {
    let r = check(root)?;
    eprintln!("data-sources: {} data files covered", r.covered);
    for (l, n) in &r.by_licence {
        eprintln!("data-sources:   {n:>5}  {l}");
    }
    for (p, l, why, n) in &r.open {
        eprintln!("data-sources: open: {p} ({n} files, {l}): {why}");
    }
    Ok(())
}

/// The step of `cargo xtask ci`.
pub fn ci_check(root: &Path) -> Result<()> {
    let r = check(root)?;
    eprintln!(
        "data-sources: {} data files covered, {} open row(s)",
        r.covered,
        r.open.len()
    );
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn row(path: &str, licence: &str) -> Row {
        Row {
            path: path.into(),
            except: Vec::new(),
            origin: Origin::Written,
            licence: licence.into(),
            source: "here".into(),
            how: "by hand".into(),
            open: None,
        }
    }

    fn files(v: &[&str]) -> Vec<String> {
        v.iter().map(|s| (*s).to_string()).collect()
    }

    #[test]
    fn globs_follow_the_rules() {
        assert!(glob_match("a/*.sv", "a/x.sv"));
        assert!(!glob_match("a/*.sv", "a/b/x.sv"));
        assert!(glob_match("a/**", "a/b/c/x.sv"));
        assert!(glob_match("a/**/x.sv", "a/x.sv"));
        assert!(glob_match("a/**/x.sv", "a/b/c/x.sv"));
        assert!(!glob_match("a/**/x.sv", "b/x.sv"));
        assert!(glob_match("a/?.v", "a/x.v"));
        assert!(!glob_match("a/?.v", "a/xy.v"));
        assert!(glob_match("a/x.sv", "a/x.sv"));
        assert!(glob_match("a/*.{lef,tlef}", "a/x.tlef"));
        assert!(glob_match("a/*.{lef,tlef}", "a/x.lef"));
        assert!(!glob_match("a/*.{lef,tlef}", "a/x.lib"));
        assert!(glob_match("{a,b}/x.v", "b/x.v"));
        assert!(glob_match("**/x.v", "x.v"));
        assert!(glob_match("**/x.v", "p/q/x.v"));
        assert!(!glob_match("a/{x.v", "a/x.v"));
        assert!(!glob_match("a/x.sv", "a/x.svh"));
    }

    #[test]
    fn data_extensions_need_a_stem() {
        assert!(is_data("a/b/x.lib"));
        assert!(is_data("x.json"));
        assert!(is_data("a/X.LIB"));
        assert!(is_data("a/report.txt"));
        assert!(!is_data("a/x.rs"));
        assert!(!is_data("a/.lib"));
        assert!(!is_data("a/Cargo.toml"));
        assert!(!is_data("a/lib"));
        assert!(!is_data("docs/site/package.json"));
        assert!(!is_data(".github/labels.tsv"));
        assert!(!is_data(".claude/settings.json"));
    }

    #[test]
    fn licence_expressions() {
        assert!(licence_allowed("Apache-2.0"));
        assert!(licence_allowed("MIT OR Apache-2.0"));
        assert!(licence_allowed("(MIT AND BSD-3-Clause)"));
        assert!(!licence_allowed("unknown"));
        assert!(!licence_allowed("GPL-3.0-only"));
        assert!(!licence_allowed("MIT OR GPL-3.0-only"));
        assert!(!licence_allowed(""));
    }

    #[test]
    fn a_data_file_without_a_row_fails() {
        let r = check_rows(&[row("a/*.v", "MIT")], &files(&["a/x.v", "b/y.lef"]));
        assert_eq!(r.problems.len(), 1, "{:?}", r.problems);
        assert!(r.problems[0].starts_with("b/y.lef: data file with no row"));
    }

    #[test]
    fn a_file_that_is_not_data_needs_no_row() {
        let r = check_rows(
            &[row("a/*.v", "MIT")],
            &files(&["a/x.v", "b/y.rs", "Cargo.toml"]),
        );
        assert!(r.problems.is_empty(), "{:?}", r.problems);
        assert_eq!(r.covered, 1);
    }

    #[test]
    fn a_row_that_matches_nothing_fails() {
        let r = check_rows(
            &[row("a/*.v", "MIT"), row("gone/**", "MIT")],
            &files(&["a/x.v"]),
        );
        assert_eq!(r.problems.len(), 1, "{:?}", r.problems);
        assert!(r.problems[0].contains("`gone/**` matches no tracked file"));
    }

    #[test]
    fn two_rows_for_one_file_fail() {
        let r = check_rows(
            &[row("a/*.v", "MIT"), row("a/**", "Apache-2.0")],
            &files(&["a/x.v"]),
        );
        assert_eq!(r.problems.len(), 1, "{:?}", r.problems);
        assert!(r.problems[0].contains("matches 2 rows (a/*.v, a/**)"));
    }

    #[test]
    fn a_licence_off_the_list_fails_unless_open() {
        let mut bad = row("a/*.v", "unknown");
        let r = check_rows(std::slice::from_ref(&bad), &files(&["a/x.v"]));
        assert_eq!(r.problems.len(), 1, "{:?}", r.problems);
        assert!(r.problems[0].contains("licence `unknown` is not on the allow list"));
        bad.open = Some("licence not stated".into());
        let r = check_rows(&[bad], &files(&["a/x.v"]));
        assert!(r.problems.is_empty(), "{:?}", r.problems);
        assert_eq!(r.open.len(), 1);
        assert_eq!(r.open[0].3, 1);
    }

    #[test]
    fn an_except_pattern_leaves_a_file_to_another_row() {
        let mut a = row("a/**", "MIT");
        a.except = vec!["a/copy/**".into()];
        let b = row("a/copy/**", "Apache-2.0");
        let r = check_rows(&[a, b], &files(&["a/x.v", "a/copy/y.v"]));
        assert!(r.problems.is_empty(), "{:?}", r.problems);
        assert_eq!(r.by_licence.get("MIT"), Some(&1));
        assert_eq!(r.by_licence.get("Apache-2.0"), Some(&1));
    }

    #[test]
    fn an_except_that_excludes_nothing_fails() {
        let mut a = row("a/**", "MIT");
        a.except = vec!["a/misspelt/**".into()];
        let r = check_rows(&[a], &files(&["a/x.v"]));
        assert_eq!(r.problems.len(), 1, "{:?}", r.problems);
        assert!(r.problems[0].contains("`except` entry `a/misspelt/**` excludes no file"));
    }

    #[test]
    fn an_empty_field_fails() {
        let mut r0 = row("a/*.v", "MIT");
        r0.source = " ".into();
        r0.open = Some(String::new());
        let r = check_rows(&[r0], &files(&["a/x.v"]));
        assert_eq!(r.problems.len(), 2, "{:?}", r.problems);
        assert!(r.problems[0].contains("`source` is empty"));
        assert!(r.problems[1].contains("`open` has no reason"));
    }

    #[test]
    fn the_table_parses_and_rejects_unknown_keys() {
        let ok = "[[data]]\npath='a'\norigin='copied'\nlicence='MIT'\nsource='s'\nhow='h'\n";
        let rows = parse(ok).unwrap_or_default();
        assert_eq!(rows.len(), 1);
        assert_eq!(rows[0].origin, Origin::Copied);
        assert!(parse(&format!("{ok}extra=1\n")).is_err());
        assert!(parse(&ok.replace("copied", "found")).is_err());
    }

    /// The table of this repository covers every tracked data file.
    #[test]
    fn the_repository_table_is_complete() {
        let root = crate::workspace_root();
        let r = check(&root);
        assert!(r.is_ok(), "{:?}", r.err());
    }
}
