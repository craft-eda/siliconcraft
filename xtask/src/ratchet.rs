//! Ratchets: counts and file lists that may only shrink (`xtask/ratchet.toml`).
//!
//! A ratchet records a debt of the code base that a rule now forbids. A new debt fails the
//! check; a paid debt also fails it until the table is lowered, so the record stays tight and
//! never grows. `cargo xtask ratchet --bless` rewrites the table from the code, and refuses to
//! raise a count or add a file.
//!
//! - `hash-collections`: the files that name `std::collections::HashMap` or `HashSet` outside
//!   test code. Iteration order of these types is random, so no output may depend on it; new
//!   code uses `craft_core::sorted::SortedMap`/`SortedSet`, `BTreeMap` or an index map. The rule
//!   is here and not in clippy `disallowed-types` because clippy also fires in test code and has
//!   no switch for it.
//! - `unreachable-pub`: the files with an `allow(unreachable_pub)` (rustc lint, warn for the
//!   workspace). A crate keeps its API in `lib.rs` facades; an item that is `pub` in a private
//!   module and not re-exported says `pub(crate)`. The list is the crates and modules that have
//!   not been cleaned yet.
//! - `too-many-lines`, `too-many-arguments`: the number of attributes that allow or expect the
//!   clippy lint of that name (`#[allow]`, `#![allow]`, `expect`, inside `cfg_attr`).
//!
//! The scan reads the Rust files of every workspace crate (sources, tests, benches, examples) on
//! the syntax tree, files in parallel.

use std::collections::BTreeSet;
use std::fmt::Write as _;
use std::path::{Path, PathBuf};

use anyhow::{Context, Result, bail};
use serde::{Deserialize, Serialize};
use syn::visit::Visit;

use crate::layers::is_test_attrs;

const FILE: &str = "xtask/ratchet.toml";

/// The table.
#[derive(Deserialize, Serialize, Default, PartialEq, Eq, Debug, Clone)]
#[serde(deny_unknown_fields)]
pub struct Table {
    /// Files outside test code that name the std hash collections.
    #[serde(rename = "hash-collections", default)]
    pub hash_collections: Vec<String>,
    /// Files with an `allow(unreachable_pub)`.
    #[serde(rename = "unreachable-pub", default)]
    pub unreachable_pub: Vec<String>,
    /// The `clippy::too_many_lines` allows.
    #[serde(rename = "too-many-lines", default)]
    pub too_many_lines: usize,
    /// The `clippy::too_many_arguments` allows.
    #[serde(rename = "too-many-arguments", default)]
    pub too_many_arguments: usize,
}

/// What the code holds today.
#[derive(Default, PartialEq, Eq, Debug)]
pub struct Found {
    pub hash_collections: BTreeSet<String>,
    pub unreachable_pub: BTreeSet<String>,
    pub too_many_lines: usize,
    pub too_many_arguments: usize,
}

#[derive(Default)]
struct Visitor {
    hash: bool,
    unreachable: bool,
    lines: usize,
    args: usize,
}

fn is_std_hash(path: &[String]) -> bool {
    matches!(
        path,
        [a, b, c] if matches!(a.as_str(), "std" | "alloc" | "core")
            && b == "collections"
            && matches!(c.as_str(), "HashMap" | "HashSet")
    )
}

fn flatten(tree: &syn::UseTree, prefix: &mut Vec<String>, out: &mut Vec<Vec<String>>) {
    match tree {
        syn::UseTree::Path(p) => {
            prefix.push(p.ident.to_string());
            flatten(&p.tree, prefix, out);
            prefix.pop();
        }
        syn::UseTree::Name(n) => {
            let mut v = prefix.clone();
            v.push(n.ident.to_string());
            out.push(v);
        }
        syn::UseTree::Rename(r) => {
            let mut v = prefix.clone();
            v.push(r.ident.to_string());
            out.push(v);
        }
        syn::UseTree::Glob(_) => {}
        syn::UseTree::Group(g) => {
            for t in &g.items {
                flatten(t, prefix, out);
            }
        }
    }
}

impl<'ast> Visit<'ast> for Visitor {
    fn visit_attribute(&mut self, a: &'ast syn::Attribute) {
        let text = match &a.meta {
            syn::Meta::List(l) => l.tokens.to_string().replace(' ', ""),
            _ => String::new(),
        };
        if text.contains("unreachable_pub")
            && (a.path().is_ident("allow")
                || a.path().is_ident("expect")
                || a.path().is_ident("cfg_attr"))
        {
            self.unreachable = true;
        }
        if text.contains("clippy::too_many_lines") {
            self.lines += 1;
        }
        if text.contains("clippy::too_many_arguments") {
            self.args += 1;
        }
    }

    fn visit_item_mod(&mut self, m: &'ast syn::ItemMod) {
        if !is_test_attrs(&m.attrs) {
            syn::visit::visit_item_mod(self, m);
        }
    }

    fn visit_item_fn(&mut self, f: &'ast syn::ItemFn) {
        if !is_test_attrs(&f.attrs) {
            syn::visit::visit_item_fn(self, f);
        }
    }

    fn visit_item_impl(&mut self, i: &'ast syn::ItemImpl) {
        if !is_test_attrs(&i.attrs) {
            syn::visit::visit_item_impl(self, i);
        }
    }

    fn visit_item_use(&mut self, u: &'ast syn::ItemUse) {
        if is_test_attrs(&u.attrs) {
            return;
        }
        let mut all = Vec::new();
        flatten(&u.tree, &mut Vec::new(), &mut all);
        self.hash |= all.iter().any(|p| is_std_hash(p));
    }

    fn visit_path(&mut self, p: &'ast syn::Path) {
        let segs: Vec<String> = p.segments.iter().map(|s| s.ident.to_string()).collect();
        self.hash |= is_std_hash(&segs[..segs.len().min(3)]);
        syn::visit::visit_path(self, p);
    }
}

/// What one file holds. A file that does not parse is an error.
pub fn scan_text(text: &str, in_test_dir: bool) -> Result<(bool, bool, usize, usize)> {
    let file = syn::parse_file(text).map_err(|e| anyhow::anyhow!("{e}"))?;
    let mut v = Visitor::default();
    let file_is_test = in_test_dir || is_test_attrs(&file.attrs);
    v.visit_file(&file);
    Ok((
        v.hash && !file_is_test,
        v.unreachable && !in_test_dir,
        v.lines,
        v.args,
    ))
}

pub(crate) fn rust_files(dir: &Path, out: &mut Vec<PathBuf>) {
    let Ok(rd) = std::fs::read_dir(dir) else {
        return;
    };
    let mut paths: Vec<PathBuf> = rd.filter_map(Result::ok).map(|e| e.path()).collect();
    paths.sort();
    for p in paths {
        let name = p.file_name().and_then(|n| n.to_str()).unwrap_or("");
        if p.is_dir() {
            if !matches!(name, "target" | "node_modules" | ".git") {
                rust_files(&p, out);
            }
        } else if p.extension().is_some_and(|e| e == "rs") {
            out.push(p);
        }
    }
}

type Row = (String, Result<(bool, bool, usize, usize), String>);

/// The scan of the workspace crates (`crates/*`, `xtask*`).
#[allow(
    clippy::disallowed_methods,
    reason = "tooling: the rows are joined in file order, so the thread count changes no output"
)]
pub fn scan(root: &Path) -> Result<Found> {
    let mut roots: Vec<PathBuf> = Vec::new();
    for entry in std::fs::read_dir(root.join("crates"))? {
        roots.push(entry?.path());
    }
    for name in ["xtask", "xtask-stack", "xtask-cloud"] {
        if root.join(name).is_dir() {
            roots.push(root.join(name));
        }
    }
    roots.sort();
    let mut files = Vec::new();
    for r in &roots {
        rust_files(r, &mut files);
    }
    let threads = std::thread::available_parallelism().map_or(1, usize::from);
    let chunk = files.len().div_ceil(threads).max(1);
    let rows: Vec<Row> = std::thread::scope(|s| {
        let handles: Vec<_> = files
            .chunks(chunk)
            .map(|part| {
                s.spawn(move || {
                    part.iter()
                        .map(|f| {
                            let rel = f
                                .strip_prefix(root)
                                .unwrap_or(f)
                                .to_string_lossy()
                                .replace('\\', "/");
                            let in_test_dir = rel
                                .split('/')
                                .any(|c| matches!(c, "tests" | "benches" | "examples"));
                            let r = std::fs::read_to_string(f)
                                .map_err(|e| e.to_string())
                                .and_then(|t| {
                                    scan_text(&t, in_test_dir).map_err(|e| e.to_string())
                                });
                            (rel, r)
                        })
                        .collect::<Vec<Row>>()
                })
            })
            .collect();
        handles
            .into_iter()
            .flat_map(|h| h.join().unwrap_or_default())
            .collect()
    });
    let mut found = Found::default();
    for (rel, r) in rows {
        let (hash, unreachable, lines, args) = r.map_err(|e| anyhow::anyhow!("{rel}: {e}"))?;
        if unreachable {
            found.unreachable_pub.insert(rel.clone());
        }
        if hash {
            found.hash_collections.insert(rel);
        }
        found.too_many_lines += lines;
        found.too_many_arguments += args;
    }
    Ok(found)
}

fn list_findings(
    out: &mut Vec<String>,
    key: &str,
    table: &[String],
    found: &BTreeSet<String>,
    new: &str,
    gone: &str,
) {
    let listed: BTreeSet<&String> = table.iter().collect();
    for f in found {
        if !listed.contains(f) {
            out.push(format!("{f} {new} (the ratchet list `{key}` never grows)"));
        }
    }
    for f in &listed {
        if !found.contains(*f) {
            out.push(format!(
                "{f} {gone}; delete it from `{key}` in {FILE} (`cargo xtask ratchet --bless`)"
            ));
        }
    }
}

/// The findings of `found` against `table`.
pub fn compare(table: &Table, found: &Found) -> Vec<String> {
    let mut out = Vec::new();
    list_findings(
        &mut out,
        "hash-collections",
        &table.hash_collections,
        &found.hash_collections,
        "names std HashMap or HashSet outside test code; use craft_core::sorted::{SortedMap, SortedSet}, BTreeMap or an index map",
        "no longer names std HashMap or HashSet outside test code",
    );
    list_findings(
        &mut out,
        "unreachable-pub",
        &table.unreachable_pub,
        &found.unreachable_pub,
        "has an allow(unreachable_pub); make the item pub(crate) or re-export it from lib.rs",
        "no longer has an allow(unreachable_pub)",
    );
    for (name, max, now) in [
        ("too-many-lines", table.too_many_lines, found.too_many_lines),
        (
            "too-many-arguments",
            table.too_many_arguments,
            found.too_many_arguments,
        ),
    ] {
        if now > max {
            out.push(format!(
                "{name}: {now} allows, the ratchet allows {max}; split the function instead of adding an allow"
            ));
        } else if now < max {
            out.push(format!(
                "{name}: {now} allows, the ratchet says {max}; lower it in {FILE} (`cargo xtask ratchet --bless`)"
            ));
        }
    }
    out
}

fn read_table(root: &Path) -> Result<Table> {
    let path = root.join(FILE);
    let text = std::fs::read_to_string(&path)
        .with_context(|| format!("cannot read {}", path.display()))?;
    toml::from_str(&text).with_context(|| format!("invalid {FILE}"))
}

/// The check, run by `layers` (and so by `ci`).
#[allow(
    clippy::disallowed_methods,
    reason = "a progress figure on stderr, never a result"
)]
pub fn check(root: &Path) -> Result<()> {
    let table = read_table(root)?;
    let started = std::time::Instant::now();
    let found = scan(root)?;
    eprintln!("ratchet: scan took {} ms", started.elapsed().as_millis());
    let findings = compare(&table, &found);
    for f in &findings {
        eprintln!("ratchet: {f}");
    }
    if !findings.is_empty() {
        bail!("{} ratchet violation(s)", findings.len());
    }
    eprintln!(
        "ratchet: ok ({} files with hash collections, {} with unreachable_pub, {} too_many_lines, {} too_many_arguments)",
        table.hash_collections.len(),
        table.unreachable_pub.len(),
        table.too_many_lines,
        table.too_many_arguments
    );
    Ok(())
}

/// The table that `bless` writes: the code's numbers, never above the table.
///
/// # Errors
/// A count or a file that is not in the table yet: a ratchet is never raised.
pub fn blessed(table: &Table, found: &Found) -> Result<Table> {
    if found.too_many_lines > table.too_many_lines
        || found.too_many_arguments > table.too_many_arguments
    {
        bail!("a count went up; a ratchet is never raised");
    }
    for (list, now) in [
        (&table.hash_collections, &found.hash_collections),
        (&table.unreachable_pub, &found.unreachable_pub),
    ] {
        let listed: BTreeSet<&String> = list.iter().collect();
        if let Some(f) = now.iter().find(|f| !listed.contains(f)) {
            bail!("{f} is not in the list; a ratchet is never raised");
        }
    }
    Ok(Table {
        hash_collections: found.hash_collections.iter().cloned().collect(),
        unreachable_pub: found.unreachable_pub.iter().cloned().collect(),
        too_many_lines: found.too_many_lines,
        too_many_arguments: found.too_many_arguments,
    })
}

const HEADER: &str = "# Ratchets (see `src/ratchet.rs`): debts that may only shrink. `cargo xtask ratchet --bless`\n# rewrites this file from the code and refuses to raise a count or add a file.\n\n";

fn render(table: &Table) -> String {
    let mut out = String::from(HEADER);
    let _ = writeln!(out, "too-many-lines = {}", table.too_many_lines);
    let _ = write!(out, "too-many-arguments = {}\n\n", table.too_many_arguments);
    for (key, list) in [
        ("hash-collections", &table.hash_collections),
        ("unreachable-pub", &table.unreachable_pub),
    ] {
        let mut sorted = list.clone();
        sorted.sort();
        let _ = write!(out, "{key} = [");
        if !sorted.is_empty() {
            out.push('\n');
        }
        for f in &sorted {
            let _ = writeln!(out, "  {f:?},");
        }
        out.push_str("]\n\n");
    }
    out.truncate(out.trim_end().len());
    out.push('\n');
    out
}

/// `cargo xtask ratchet [--bless]`.
pub fn run(root: &Path, bless: bool) -> Result<()> {
    if !bless {
        return check(root);
    }
    let found = scan(root)?;
    // The first record of the base: the table does not exist yet.
    let new = if root.join(FILE).exists() {
        blessed(&read_table(root)?, &found)?
    } else {
        Table {
            hash_collections: found.hash_collections.iter().cloned().collect(),
            unreachable_pub: found.unreachable_pub.iter().cloned().collect(),
            too_many_lines: found.too_many_lines,
            too_many_arguments: found.too_many_arguments,
        }
    };
    std::fs::write(root.join(FILE), render(&new))?;
    eprintln!("ratchet: wrote {FILE}");
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn scan1(text: &str) -> (bool, bool, usize, usize) {
        scan_text(text, false).unwrap()
    }

    #[test]
    fn std_hash_collections_are_found_in_every_spelling() {
        assert!(scan1("use std::collections::HashMap;\n").0);
        assert!(scan1("use std::collections::{BTreeMap, HashSet};\n").0);
        assert!(scan1("use std::collections::HashMap as M;\n").0);
        assert!(scan1("fn f() -> std::collections::HashSet<u8> { todo!() }\n").0);
        assert!(scan1("fn f() { let _ = ::std::collections::HashMap::<u8, u8>::new(); }\n").0);
        assert!(!scan1("use std::collections::{BTreeMap, VecDeque};\n").0);
        assert!(!scan1("use hashbrown::HashMap;\n").0);
        assert!(!scan1("use craft_core::sorted::SortedMap;\n").0);
    }

    #[test]
    fn test_code_may_use_them() {
        assert!(!scan1("#[cfg(test)]\nmod tests { use std::collections::HashMap; }\n").0);
        assert!(!scan1("#[test]\nfn t() { let _: std::collections::HashSet<u8>; }\n").0);
        assert!(
            !scan_text("use std::collections::HashMap;\n", true)
                .unwrap()
                .0
        );
    }

    #[test]
    fn allows_are_counted_in_every_form() {
        let text = "#![allow(clippy::too_many_lines, reason = \"a\")]\n#[allow(clippy::too_many_arguments)]\nfn a() {}\n#[expect(clippy::too_many_lines)]\nfn b() {}\n#[cfg_attr(test, allow(clippy::too_many_arguments))]\nfn c() {}\n#[allow(clippy::too_many_lines, clippy::too_many_arguments)]\nfn d() {}\n";
        let (_, _, lines, args) = scan1(text);
        assert_eq!((lines, args), (3, 3));
        assert_eq!(scan1("// allow(clippy::too_many_lines)\nfn a() {}\n").2, 0);
    }

    fn table(files: &[&str], lines: usize, args: usize) -> Table {
        Table {
            hash_collections: files.iter().map(|s| (*s).to_owned()).collect(),
            unreachable_pub: Vec::new(),
            too_many_lines: lines,
            too_many_arguments: args,
        }
    }

    fn found(files: &[&str], lines: usize, args: usize) -> Found {
        Found {
            hash_collections: files.iter().map(|s| (*s).to_owned()).collect(),
            unreachable_pub: BTreeSet::new(),
            too_many_lines: lines,
            too_many_arguments: args,
        }
    }

    #[test]
    fn unreachable_pub_allows_are_a_ratchet_list() {
        assert!(scan1("#![allow(unreachable_pub, reason = \"x\")]\n").1);
        assert!(scan1("#[cfg_attr(not(test), allow(unreachable_pub))]\nmod m {}\n").1);
        assert!(!scan1("#![warn(unreachable_pub)]\n").1);
        let mut f = found(&[], 0, 0);
        f.unreachable_pub.insert("crates/a/src/lib.rs".into());
        let v = compare(&table(&[], 0, 0), &f);
        assert_eq!(v.len(), 1, "{v:?}");
        assert!(v[0].contains("unreachable_pub"), "{v:?}");
    }

    #[test]
    fn a_new_debt_fails() {
        let v = compare(&table(&["a.rs"], 5, 2), &found(&["a.rs", "b.rs"], 6, 3));
        assert_eq!(v.len(), 3, "{v:?}");
        assert!(v.iter().any(|m| m.starts_with("b.rs names std")));
        assert!(v.iter().any(|m| m.contains("too-many-lines: 6 allows")));
        assert!(v.iter().any(|m| m.contains("too-many-arguments: 3 allows")));
    }

    #[test]
    fn a_paid_debt_fails_until_the_table_is_lowered() {
        let v = compare(&table(&["a.rs", "b.rs"], 5, 2), &found(&["a.rs"], 4, 2));
        assert_eq!(v.len(), 2, "{v:?}");
        assert!(v.iter().any(|m| m.starts_with("b.rs no longer")));
        assert!(v.iter().any(|m| m.contains("lower it")));
        assert_eq!(
            compare(&table(&["a.rs"], 5, 2), &found(&["a.rs"], 5, 2)),
            Vec::<String>::new()
        );
    }

    #[test]
    fn bless_never_raises() {
        let t = table(&["a.rs"], 5, 2);
        assert!(blessed(&t, &found(&["a.rs"], 6, 2)).is_err());
        assert!(blessed(&t, &found(&["a.rs", "b.rs"], 5, 2)).is_err());
        assert_eq!(blessed(&t, &found(&[], 4, 1)).unwrap(), table(&[], 4, 1));
    }

    #[test]
    fn the_real_code_matches_the_real_table() {
        let root = crate::xtask_dir().parent().unwrap().to_path_buf();
        let table = read_table(&root).unwrap();
        let found = scan(&root).unwrap();
        assert_eq!(compare(&table, &found), Vec::<String>::new());
    }
}
