//! Crate layering check: a crate depends only on lower layers. Isolated groups (the
//! `sc-equiv*` crates) get two more checks: the closure of their dependencies and a scan of
//! their sources.

use std::collections::{BTreeMap, BTreeSet, VecDeque};
use std::path::{Component, Path, PathBuf};

use anyhow::{Context, Result, bail};
use serde::Deserialize;

use crate::cmd;

#[derive(Deserialize)]
struct Table {
    #[serde(default)]
    layers: BTreeMap<String, u8>,
    #[serde(default, rename = "same-layer")]
    same_layer: BTreeMap<String, Vec<String>>,
    #[serde(default)]
    isolated: BTreeMap<String, Isolated>,
}

/// A group of crates that may depend only on each other and on a short list of other crates.
#[derive(Deserialize)]
struct Isolated {
    /// The crate names of the group: an exact name, or a stem ending in `*` (see `in_group`).
    #[serde(rename = "match")]
    pattern: String,
    /// Workspace crates outside the group that the group may use.
    #[serde(default)]
    allow: Vec<String>,
    /// Workspace crates that may be reached only through the crate named as the value.
    #[serde(default)]
    through: BTreeMap<String, String>,
    /// Crates of the group that depend on no workspace crate.
    #[serde(default)]
    closed: Vec<String>,
    /// Crates of the group that may use one workspace crate outside the group, by name.
    #[serde(default)]
    grant: BTreeMap<String, Grant>,
    /// Per allowed crate, first path segments after `crate::` that no source of the group may
    /// name. A mention of the crate without a path is refused too.
    #[serde(default)]
    banned_paths: BTreeMap<String, Vec<String>>,
}

/// A narrow exception for one crate of a group: it may depend on `crate`, and its sources may
/// name only the listed top-level paths of it.
#[derive(Deserialize)]
struct Grant {
    /// The workspace crate the group crate may depend on directly.
    #[serde(rename = "crate")]
    krate: String,
    /// Workspace crates that `crate` may reach itself.
    #[serde(default)]
    reach: Vec<String>,
    /// The first path segments after `crate::` that the sources may name.
    #[serde(default)]
    paths: Vec<String>,
}

impl Isolated {
    fn in_group(&self, name: &str) -> bool {
        match self.pattern.strip_suffix('*') {
            // `sc-equiv*` is the crate `sc-equiv` and every crate whose name continues with a
            // `-` segment, so `sc-equivx` is not in the group.
            Some(stem) => {
                let stem = stem.trim_end_matches('-');
                name == stem
                    || name
                        .strip_prefix(stem)
                        .is_some_and(|rest| rest.starts_with('-'))
            }
            None => name == self.pattern,
        }
    }
}

#[derive(Deserialize)]
struct Metadata {
    packages: Vec<Package>,
    workspace_members: Vec<String>,
}

#[derive(Deserialize)]
struct Package {
    id: String,
    name: String,
    dependencies: Vec<Dependency>,
}

#[derive(Deserialize)]
struct Dependency {
    name: String,
    /// `None` for a normal dependency, else `"dev"` or `"build"`.
    #[serde(default)]
    kind: Option<String>,
}

pub fn check(root: &Path) -> Result<()> {
    let path = root.join("xtask/layers.toml");
    let text = std::fs::read_to_string(&path)
        .with_context(|| format!("cannot read {}", path.display()))?;
    let table: Table = toml::from_str(&text).context("invalid xtask/layers.toml")?;
    let json = cmd::output(
        "cargo",
        &["metadata", "--format-version", "1", "--no-deps", "--locked"],
    )?;
    let meta: Metadata = serde_json::from_str(&json).context("invalid cargo metadata")?;
    let mut violations = violations(&table, &meta);
    violations.extend(isolated_violations(&table, &meta));
    violations.extend(scan_workspace(root, &table));
    for v in &violations {
        eprintln!("layering: {v}");
    }
    if !violations.is_empty() {
        bail!("{} layering violation(s)", violations.len());
    }
    eprintln!("layering: ok");
    Ok(())
}

fn violations(table: &Table, meta: &Metadata) -> Vec<String> {
    let mut out = Vec::new();
    for (krate, deps) in &table.same_layer {
        for name in std::iter::once(krate).chain(deps) {
            if !table.layers.contains_key(name) {
                out.push(format!("{name} in [same-layer] has no layer"));
            }
        }
    }
    for pkg in &meta.packages {
        if !meta.workspace_members.contains(&pkg.id) {
            continue;
        }
        let Some(&layer) = table.layers.get(&pkg.name) else {
            if pkg.name.starts_with("sc-") {
                out.push(format!("{} has no layer in xtask/layers.toml", pkg.name));
            }
            continue;
        };
        for dep in &pkg.dependencies {
            // A crate may name itself as a dev-dependency to turn on its own features in its
            // integration tests.
            if dep.name == pkg.name {
                continue;
            }
            let Some(&dep_layer) = table.layers.get(&dep.name) else {
                continue;
            };
            let allowed_same = table
                .same_layer
                .get(&pkg.name)
                .is_some_and(|deps| deps.contains(&dep.name));
            if dep_layer > layer || (dep_layer == layer && !allowed_same) {
                out.push(format!(
                    "{} (L{layer}) depends on {} (L{dep_layer})",
                    pkg.name, dep.name
                ));
            }
        }
    }
    out
}

/// The dependency closure check of every isolated group.
fn isolated_violations(table: &Table, meta: &Metadata) -> Vec<String> {
    let members: BTreeMap<&str, &Package> = meta
        .packages
        .iter()
        .filter(|p| meta.workspace_members.contains(&p.id))
        .map(|p| (p.name.as_str(), p))
        .collect();
    let mut out = Vec::new();
    for (group, iso) in &table.isolated {
        let named = iso
            .closed
            .iter()
            .chain(&iso.allow)
            .chain(iso.through.keys())
            .chain(iso.through.values())
            .chain(iso.grant.values().map(|g| &g.krate))
            .chain(iso.grant.values().flat_map(|g| &g.reach));
        for name in named {
            if !members.contains_key(name.as_str()) {
                out.push(format!(
                    "{name} in [isolated.{group}] is not a workspace crate"
                ));
            }
        }
        for (name, pkg) in &members {
            if iso.in_group(name) {
                closure(group, iso, &members, pkg, &mut out);
            }
        }
    }
    out
}

/// Walks the dependencies of `root`: its own normal, build and dev edges, then the normal and
/// build edges of what they reach. Only workspace crates are followed.
fn closure(
    group: &str,
    iso: &Isolated,
    members: &BTreeMap<&str, &Package>,
    root: &Package,
    out: &mut Vec<String>,
) {
    let closed = iso.closed.contains(&root.name);
    let mut seen: BTreeSet<&str> = BTreeSet::new();
    seen.insert(root.name.as_str());
    // A crate and the chain from the root to it.
    let mut queue: VecDeque<(&Package, Vec<&str>)> = VecDeque::new();
    queue.push_back((root, vec![root.name.as_str()]));
    while let Some((pkg, chain)) = queue.pop_front() {
        let is_root = std::ptr::eq(pkg, root);
        for dep in &pkg.dependencies {
            if !is_root && dep.kind.as_deref() == Some("dev") {
                continue;
            }
            let Some(next) = members.get(dep.name.as_str()) else {
                continue;
            };
            if next.name == root.name {
                continue;
            }
            let kind = dep
                .kind
                .as_deref()
                .map_or_else(String::new, |k| format!(" ({k})"));
            let path = format!("{} -> {}{kind}", chain.join(" -> "), next.name);
            let via = iso.through.get(&next.name);
            let ok = !closed
                && (iso.in_group(&next.name)
                    || iso.allow.contains(&next.name)
                    || via.is_some_and(|v| *v == pkg.name)
                    || iso
                        .grant
                        .get(&pkg.name)
                        .is_some_and(|g| g.krate == next.name)
                    || iso
                        .grant
                        .values()
                        .any(|g| g.krate == pkg.name && g.reach.contains(&next.name)));
            if !ok {
                out.push(if closed {
                    format!(
                        "[isolated.{group}] {} is closed but reaches workspace crate {}: {path}",
                        root.name, next.name
                    )
                } else if let Some(via) = via {
                    format!(
                        "[isolated.{group}] {} may be reached only through {via}: {path}",
                        next.name
                    )
                } else {
                    format!(
                        "[isolated.{group}] {} reaches {}, which the group may not use: {path}",
                        root.name, next.name
                    )
                });
                // What lies behind a crate that is not allowed is not reported again.
                continue;
            }
            if seen.insert(next.name.as_str()) {
                let mut c = chain.clone();
                c.push(next.name.as_str());
                queue.push_back((next, c));
            }
        }
    }
}

/// The scan of the sources of every isolated group.
fn scan_workspace(root: &Path, table: &Table) -> Vec<String> {
    let mut out = Vec::new();
    let mut dirs: Vec<(String, PathBuf)> = std::fs::read_dir(root.join("crates"))
        .into_iter()
        .flatten()
        .flatten()
        .filter(|e| e.path().is_dir())
        .filter_map(|e| Some((e.file_name().to_str()?.to_owned(), e.path())))
        .collect();
    dirs.sort();
    for iso in table.isolated.values() {
        for (name, dir) in &dirs {
            if !iso.in_group(name) {
                continue;
            }
            let mut files = vec![dir.join("Cargo.toml"), dir.join("build.rs")];
            for sub in ["src", "tests", "benches", "examples"] {
                rust_files(&dir.join(sub), &mut files);
            }
            for file in files {
                let Ok(text) = std::fs::read_to_string(&file) else {
                    continue;
                };
                let rel = file.strip_prefix(dir).unwrap_or(&file);
                let shown = format!("crates/{name}/{}", rel.display());
                out.extend(scan_source(iso, name, rel, &shown, &text));
            }
        }
    }
    out
}

fn rust_files(dir: &Path, out: &mut Vec<PathBuf>) {
    let mut entries: Vec<PathBuf> = std::fs::read_dir(dir)
        .into_iter()
        .flatten()
        .flatten()
        .map(|e| e.path())
        .collect();
    entries.sort();
    for p in entries {
        if p.is_dir() {
            rust_files(&p, out);
        } else if p.extension().is_some_and(|x| x == "rs") {
            out.push(p);
        }
    }
}

fn is_name_byte(b: u8) -> bool {
    b.is_ascii_alphanumeric() || b == b'_'
}

/// The matches of `\b<prefix>[a-z0-9<sep>]+` in `text` with their byte offset, where `sep` is
/// the separator the names use (`_` or `-`). A trailing `-` is not part of a name.
fn names<'a>(text: &'a str, prefix: &str, sep: u8) -> Vec<(usize, &'a str)> {
    let bytes = text.as_bytes();
    let mut out = Vec::new();
    let mut i = 0;
    while let Some(found) = text[i..].find(prefix) {
        let at = i + found;
        let start_ok = at == 0 || !is_name_byte(bytes[at - 1]);
        let mut end = at + prefix.len();
        while end < bytes.len()
            && (bytes[end].is_ascii_lowercase() || bytes[end].is_ascii_digit() || bytes[end] == sep)
        {
            end += 1;
        }
        if sep == b'-' {
            while end > at + prefix.len() && bytes[end - 1] == b'-' {
                end -= 1;
            }
        }
        if start_ok && end > at + prefix.len() {
            out.push((at, &text[at..end]));
        }
        i = at + prefix.len();
    }
    out
}

fn line_of(text: &str, offset: usize) -> usize {
    text[..offset].bytes().filter(|b| *b == b'\n').count() + 1
}

/// Scans one file of a crate of an isolated group. `rel` is its path inside the crate, `shown`
/// the name to print. Every `sc_` and `sc-` name, in comments and strings too, must be a crate
/// the crate may use; a closed crate may name only itself. `include!` and `#[path]` must stay
/// inside the crate.
fn scan_source(iso: &Isolated, krate: &str, rel: &Path, shown: &str, text: &str) -> Vec<String> {
    let closed = iso.closed.iter().any(|c| c == krate);
    let allowed = |name: &str| {
        if closed {
            name == krate
        } else {
            iso.in_group(name)
                || iso.allow.iter().any(|a| a == name)
                || iso.grant.get(krate).is_some_and(|g| g.krate == name)
        }
    };
    let mut out = Vec::new();
    for (prefix, sep) in [("sc_", b'_'), ("sc-", b'-')] {
        for (at, name) in names(text, prefix, sep) {
            if !allowed(&name.replace('_', "-")) {
                out.push(format!(
                    "{shown}:{}: `{name}` is not a crate that {krate} may use",
                    line_of(text, at)
                ));
            }
        }
    }
    let manifest = rel.file_name().is_some_and(|n| n == "Cargo.toml");
    if let Some(g) = iso.grant.get(krate) {
        out.extend(scan_granted_paths(g, shown, text));
        if manifest {
            out.extend(scan_manifest_renames(&g.krate, shown, text));
        }
    }
    if !closed {
        for (banned_crate, list) in &iso.banned_paths {
            out.extend(scan_banned_paths(banned_crate, list, shown, text));
            if manifest {
                out.extend(scan_manifest_renames(banned_crate, shown, text));
            }
        }
    }
    if rel.extension().is_some_and(|x| x == "rs") {
        for (macro_name, is_attribute) in [
            ("include!", false),
            ("include_str!", false),
            ("include_bytes!", false),
            ("#[path", true),
        ] {
            for (at, _) in text.match_indices(macro_name) {
                let line = line_of(text, at);
                let rest = text[at + macro_name.len()..].trim_start();
                let opener = if is_attribute { '=' } else { '(' };
                let Some(rest) = rest.strip_prefix(opener) else {
                    continue;
                };
                let literal = rest
                    .trim_start()
                    .strip_prefix('"')
                    .and_then(|r| r.split_once('"'))
                    .map(|(lit, _)| lit);
                match literal {
                    Some(lit) if stays_inside(rel, lit) => {}
                    Some(lit) => out.push(format!(
                        "{shown}:{line}: `{macro_name}` names `{lit}`, which leaves the crate"
                    )),
                    None => out.push(format!(
                        "{shown}:{line}: `{macro_name}` has no plain string literal, so its path cannot be checked"
                    )),
                }
            }
        }
    }
    out
}

/// The first segments of the items after `crate::`: one segment, or the items of a brace list.
fn first_segments(rest: &str) -> Vec<String> {
    let seg = |item: &str| {
        item.trim()
            .chars()
            .take_while(|c| c.is_ascii_alphanumeric() || *c == '_')
            .collect::<String>()
    };
    let Some(inner) = rest.strip_prefix('{') else {
        return vec![seg(rest)];
    };
    let mut depth = 0usize;
    let mut items = Vec::new();
    let mut cur = String::new();
    for c in inner.chars() {
        match c {
            '{' => {
                depth += 1;
                cur.push(c);
            }
            '}' if depth == 0 => break,
            '}' => {
                depth -= 1;
                cur.push(c);
            }
            ',' if depth == 0 => items.push(std::mem::take(&mut cur)),
            _ => cur.push(c),
        }
    }
    items.push(cur);
    items
        .iter()
        .map(|i| seg(i))
        .filter(|i| !i.is_empty())
        .collect()
}

/// The paths of the granted crate that a source names: each must be on the list of the grant.
/// Every other mention of the crate name is a violation: `use sc_word as w;`,
/// `use ::sc_word as w;`, `use {sc_word as w};`, `extern crate sc_word as w;` and the name
/// alone. A mention must be directly followed by `::` and a listed path.
fn scan_granted_paths(g: &Grant, shown: &str, text: &str) -> Vec<String> {
    let name = g.krate.replace('-', "_");
    let mut out = Vec::new();
    for (at, found) in names(text, "sc_", b'_') {
        if found != name {
            continue;
        }
        let line = line_of(text, at);
        let rest = text[at + found.len()..].trim_start();
        let Some(after) = rest.strip_prefix("::") else {
            out.push(format!(
                "{shown}:{line}: `{found}` is used without a path of the grant"
            ));
            continue;
        };
        let segs = first_segments(after.trim_start());
        if segs.is_empty() {
            out.push(format!("{shown}:{line}: `{found}::` names no path"));
        }
        for seg in segs {
            if !g.paths.contains(&seg) {
                out.push(format!(
                    "{shown}:{line}: `{found}::{seg}` is not on the list of paths of the grant for `{found}`"
                ));
            }
        }
    }
    out
}

/// The mentions of `krate` in a source that name a path of the ban list, and the mentions that
/// name no path (`use sc_db as d;`), which would hide the path from this scan.
fn scan_banned_paths(krate: &str, banned: &[String], shown: &str, text: &str) -> Vec<String> {
    let name = krate.replace('-', "_");
    let mut out = Vec::new();
    for (at, found) in names(text, "sc_", b'_') {
        if found != name {
            continue;
        }
        let line = line_of(text, at);
        let rest = text[at + found.len()..].trim_start();
        let Some(after) = rest.strip_prefix("::") else {
            out.push(format!(
                "{shown}:{line}: `{found}` is used without a path, which hides the banned paths from the scan"
            ));
            continue;
        };
        for seg in first_segments(after.trim_start()) {
            // An empty segment is a glob or a path the scan cannot read.
            if seg.is_empty() || seg == "self" || banned.contains(&seg) {
                out.push(format!(
                    "{shown}:{line}: `{found}::{seg}` is banned in the equivalence crates"
                ));
            }
        }
    }
    out
}

/// The three dependency tables of a manifest table or a `target` table.
fn dependency_tables<'t>(root: &'t toml::value::Table, out: &mut Vec<&'t toml::value::Table>) {
    for kind in ["dependencies", "dev-dependencies", "build-dependencies"] {
        if let Some(t) = root.get(kind).and_then(toml::Value::as_table) {
            out.push(t);
        }
    }
}

/// The dependencies of a manifest that name the granted crate under another name, by
/// `package = "sc-word"` or by a path to its directory. Source paths then name the crate by
/// the new name, which the source scan cannot see.
fn scan_manifest_renames(krate: &str, shown: &str, text: &str) -> Vec<String> {
    let Ok(doc) = toml::from_str::<toml::Value>(text) else {
        return Vec::new();
    };
    let mut tables: Vec<&toml::value::Table> = Vec::new();
    if let Some(root) = doc.as_table() {
        dependency_tables(root, &mut tables);
        for target in root
            .get("target")
            .and_then(toml::Value::as_table)
            .into_iter()
            .flat_map(toml::value::Table::values)
            .filter_map(toml::Value::as_table)
        {
            dependency_tables(target, &mut tables);
        }
    }
    let mut out = Vec::new();
    for t in tables {
        for (key, dep) in t {
            let Some(dep) = dep.as_table() else { continue };
            let package = dep.get("package").and_then(toml::Value::as_str);
            let by_path = dep
                .get("path")
                .and_then(toml::Value::as_str)
                .and_then(|p| Path::new(p).file_name())
                .and_then(|n| n.to_str());
            let is_granted = package.map_or(by_path == Some(krate), |p| p == krate);
            if is_granted && key != krate {
                out.push(format!(
                    "{shown}: the dependency `{key}` renames `{krate}`; the scans know the name `{krate}` only"
                ));
            }
        }
    }
    out
}

/// Whether `lit`, a path relative to the directory of the file `rel` (inside the crate), stays
/// inside the crate.
fn stays_inside(rel: &Path, lit: &str) -> bool {
    let mut depth: usize = rel.parent().map_or(0, |p| p.components().count());
    for c in Path::new(lit).components() {
        match c {
            Component::ParentDir => {
                if depth == 0 {
                    return false;
                }
                depth -= 1;
            }
            Component::Normal(_) => depth += 1,
            Component::CurDir => {}
            Component::RootDir | Component::Prefix(_) => return false,
        }
    }
    true
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Packages with their dependencies. A dependency written `dev:name` is a
    /// dev-dependency, `build:name` a build dependency.
    fn meta(pkgs: &[(&str, &[&str])]) -> Metadata {
        Metadata {
            packages: pkgs
                .iter()
                .map(|(name, deps)| Package {
                    id: (*name).to_owned(),
                    name: (*name).to_owned(),
                    dependencies: deps
                        .iter()
                        .map(|d| match d.split_once(':') {
                            Some((kind, name)) => Dependency {
                                name: name.to_owned(),
                                kind: Some(kind.to_owned()),
                            },
                            None => Dependency {
                                name: (*d).to_owned(),
                                kind: None,
                            },
                        })
                        .collect(),
                })
                .collect(),
            workspace_members: pkgs.iter().map(|(n, _)| (*n).to_owned()).collect(),
        }
    }

    fn table(src: &str) -> Table {
        toml::from_str(src).unwrap_or_else(|e| panic!("{e}"))
    }

    #[test]
    fn upward_dependency_is_a_violation() {
        let t = table("[layers]\nsc-core = 0\nsc-db = 1\n");
        let m = meta(&[("sc-core", &["sc-db"]), ("sc-db", &[])]);
        assert_eq!(violations(&t, &m).len(), 1);
    }

    #[test]
    fn same_layer_needs_an_entry() {
        let t = table("[layers]\nsc-io = 2\nsc-kernel = 2\n");
        let m = meta(&[("sc-io", &["sc-kernel"]), ("sc-kernel", &[])]);
        assert_eq!(violations(&t, &m).len(), 1);
        let t =
            table("[layers]\nsc-io = 2\nsc-kernel = 2\n[same-layer]\nsc-io = [\"sc-kernel\"]\n");
        assert_eq!(violations(&t, &m), Vec::<String>::new());
    }

    #[test]
    fn self_dev_dependency_is_not_a_violation() {
        let t = table("[layers]\nsc-io = 2\n");
        let m = meta(&[("sc-io", &["sc-io"])]);
        assert_eq!(violations(&t, &m), Vec::<String>::new());
    }

    #[test]
    fn same_layer_names_must_have_a_layer() {
        let t = table("[layers]\nsc-io = 2\n[same-layer]\nsc-io = [\"sc-kernl\"]\n");
        assert_eq!(violations(&t, &meta(&[])).len(), 1);
    }

    #[test]
    fn unlisted_platform_crate_is_a_violation() {
        let t = table("");
        let m = meta(&[("sc-core", &[]), ("xtask", &[])]);
        assert_eq!(violations(&t, &m).len(), 1);
    }

    /// The isolated group of the real table, on its own.
    const ISOLATED: &str = "[isolated.equiv]\n\
        match = \"sc-equiv*\"\n\
        allow = [\"sc-api\", \"sc-core\", \"sc-io\", \"sc-db\", \"sc-alloc-probe\"]\n\
        through = { \"sc-mmap\" = \"sc-db\" }\n\
        closed = [\"sc-equiv-cert\"]\n\
        [isolated.equiv.grant.sc-equiv-word]\n\
        crate = \"sc-word\"\n\
        reach = [\"sc-irtext\"]\n\
        paths = [\"text\", \"parse\", \"codes\", \"WordIr\", \"OpKind\"]\n\
        [isolated.equiv.banned_paths]\n\
        sc-db = [\"Db\", \"Txn\"]\n";

    /// A workspace of the group, the allowed crates, a few forbidden crates and `extra` edges.
    fn world(extra: &[(&str, &[&str])]) -> Metadata {
        let mut pkgs: Vec<(&str, &[&str])> = vec![
            ("sc-api", &["sc-core"]),
            ("sc-core", &[]),
            (
                "sc-db",
                &["sc-core", "sc-api", "sc-mmap", "dev:sc-alloc-probe"],
            ),
            ("sc-mmap", &[]),
            ("sc-alloc-probe", &[]),
            ("sc-io", &["sc-api", "sc-core", "sc-db"]),
            ("sc-kernel", &["sc-api"]),
            ("sc-irtext", &["sc-db"]),
            ("sc-word", &["sc-db"]),
            ("sc-frontend", &["sc-word"]),
            ("sc-equiv-aig", &[]),
            ("sc-equiv-cert", &[]),
        ];
        let names: Vec<&str> = extra.iter().map(|(n, _)| *n).collect();
        pkgs.retain(|(n, _)| !names.contains(n));
        pkgs.extend_from_slice(extra);
        meta(&pkgs)
    }

    fn isolated(m: &Metadata) -> Vec<String> {
        isolated_violations(&table(ISOLATED), m)
    }

    #[test]
    fn equiv_group_with_allowed_dependencies_passes() {
        let m = world(&[
            (
                "sc-equiv-model",
                &["sc-api", "sc-io", "sc-db", "sc-equiv-aig"],
            ),
            ("sc-equiv-search", &["sc-equiv-aig", "sc-core"]),
        ]);
        assert_eq!(isolated(&m), Vec::<String>::new());
    }

    #[test]
    fn equiv_crate_on_forbidden_crate_is_a_violation() {
        let m = world(&[("sc-equiv-model", &["sc-word"])]);
        let v = isolated(&m);
        assert_eq!(v.len(), 1, "{v:?}");
        assert!(v[0].contains("sc-equiv-model reaches sc-word"), "{v:?}");
        assert!(v[0].contains("sc-equiv-model -> sc-word"), "{v:?}");
    }

    #[test]
    fn equiv_crate_through_allowed_crate_to_forbidden_is_a_violation() {
        let m = world(&[
            ("sc-equiv-model", &["sc-io"]),
            ("sc-io", &["sc-api", "sc-kernel"]),
        ]);
        let v = isolated(&m);
        assert_eq!(v.len(), 1, "{v:?}");
        assert!(
            v[0].contains("sc-equiv-model -> sc-io -> sc-kernel"),
            "{v:?}"
        );
        // Without the edge the same crate passes.
        let m = world(&[("sc-equiv-model", &["sc-io"])]);
        assert_eq!(isolated(&m), Vec::<String>::new());
    }

    #[test]
    fn equiv_dev_dependency_is_checked() {
        let m = world(&[("sc-equiv-model", &["dev:sc-word"])]);
        let v = isolated(&m);
        assert!(
            v.iter()
                .any(|s| s.contains("sc-equiv-model -> sc-word (dev)")),
            "{v:?}"
        );
        let m = world(&[("sc-equiv-model", &["build:sc-kernel"])]);
        assert_eq!(isolated(&m).len(), 1);
    }

    #[test]
    fn closed_crate_with_workspace_dependency_is_a_violation() {
        let m = world(&[("sc-equiv-cert", &["sc-api"])]);
        let v = isolated(&m);
        assert_eq!(v.len(), 1, "{v:?}");
        assert!(v[0].contains("sc-equiv-cert is closed"), "{v:?}");
        // A dev-dependency counts too, and so does a group crate.
        let m = world(&[("sc-equiv-cert", &["dev:sc-equiv-aig"])]);
        assert_eq!(isolated(&m).len(), 1);
        let m = world(&[("sc-equiv-cert", &[])]);
        assert_eq!(isolated(&m), Vec::<String>::new());
    }

    #[test]
    fn sc_mmap_only_through_sc_db() {
        let m = world(&[("sc-equiv-model", &["sc-db"])]);
        assert_eq!(isolated(&m), Vec::<String>::new());
        let m = world(&[("sc-equiv-model", &["sc-mmap"])]);
        let v = isolated(&m);
        assert_eq!(v.len(), 1, "{v:?}");
        assert!(v[0].contains("only through sc-db"), "{v:?}");
        // Through another allowed crate is no better.
        let m = world(&[
            ("sc-equiv-model", &["sc-io"]),
            ("sc-io", &["sc-api", "sc-mmap"]),
        ]);
        assert_eq!(isolated(&m).len(), 1);
    }

    #[test]
    fn dev_edges_count_from_root_only() {
        // sc-db has a dev-dependency on sc-kernel, which the group may not use. It does not
        // count when sc-db is reached from a group crate, and it does when it is the root.
        let db: (&str, &[&str]) = ("sc-db", &["sc-core", "sc-api", "sc-mmap", "dev:sc-kernel"]);
        let m = world(&[db, ("sc-equiv-model", &["sc-db"])]);
        assert_eq!(isolated(&m), Vec::<String>::new());
        let m = world(&[db, ("sc-equiv-model", &["dev:sc-db"])]);
        assert_eq!(isolated(&m), Vec::<String>::new());
        let m = world(&[("sc-equiv-model", &["dev:sc-kernel"])]);
        assert_eq!(isolated(&m).len(), 1);
        // The allocation probe has no dependency and is allowed, as a dev-dependency too.
        let m = world(&[("sc-equiv-model", &["dev:sc-alloc-probe"])]);
        assert_eq!(isolated(&m), Vec::<String>::new());
    }

    #[test]
    fn isolated_names_must_be_workspace_crates() {
        let t = table("[isolated.g]\nmatch = \"sc-equiv*\"\nallow = [\"sc-nope\"]\n");
        assert_eq!(isolated_violations(&t, &world(&[])).len(), 1);
    }

    fn scan(krate: &str, rel: &str, text: &str) -> Vec<String> {
        let t = table(ISOLATED);
        let iso = &t.isolated["equiv"];
        scan_source(iso, krate, Path::new(rel), rel, text)
    }

    #[test]
    fn source_scan_refuses_forbidden_path() {
        let v = scan(
            "sc-equiv-model",
            "src/lib.rs",
            "// header\nuse sc_word::WordIr;\n",
        );
        assert_eq!(v.len(), 1, "{v:?}");
        assert!(v[0].starts_with("src/lib.rs:2:"), "{v:?}");
        assert!(v[0].contains("`sc_word`"), "{v:?}");
        // In a comment and in a string.
        let v = scan(
            "sc-equiv-model",
            "src/lib.rs",
            "// see sc_bit::Foo\nlet s = \"sc_synth\";\n",
        );
        assert_eq!(v.len(), 2, "{v:?}");
        // A longer name that starts like an allowed one.
        assert_eq!(
            scan("sc-equiv-model", "src/a.rs", "use sc_api_extra::X;").len(),
            1
        );
        // A closed crate may name only itself.
        assert_eq!(
            scan("sc-equiv-cert", "src/a.rs", "use sc_api::Code;").len(),
            1
        );
        assert_eq!(
            scan("sc-equiv-cert", "src/a.rs", "use sc_equiv_aig::X;").len(),
            1
        );
        assert_eq!(
            scan("sc-equiv-cert", "src/a.rs", "use sc_equiv_cert::X;").len(),
            0
        );
    }

    #[test]
    fn granted_crate_may_use_listed_paths_only() {
        let ok = "use sc_word::WordIr;\nlet p = sc_word::text::parse;\n\
                  use sc_word::{OpKind, codes::WRD0104, text};\n";
        assert_eq!(scan("sc-equiv-word", "src/a.rs", ok), Vec::<String>::new());
        for banned in [
            "sc_word::eval_comb(x)",
            "sc_word::Evaluator::new()",
            "sc_word::eval::Evaluator",
            "sc_word::eval_parallel::X",
            "sc_word::verify(&ir)",
            "sc_word::verify::verify",
            "sc_word::seqname::bit_names",
            "sc_word::bit_names(n, 1)",
            "use sc_word::{WordIr, verify};",
            "use sc_word::{OpKind, eval::{A, B}};",
            "use sc_word::*;",
            "use sc_word as w;",
            "use ::sc_word as w;",
            "use {sc_word as w};",
            "use {sc_word::WordIr, sc_word as w};",
            "extern crate sc_word as w;",
            "pub use sc_word;",
            "let t = sc_word :: eval::Evaluator;",
        ] {
            let v = scan("sc-equiv-word", "src/a.rs", banned);
            assert_eq!(v.len(), 1, "{banned}: {v:?}");
        }
        let v = scan(
            "sc-equiv-word",
            "src/a.rs",
            "use sc_word::{WordIr, verify};",
        );
        assert!(v[0].contains("`sc_word::verify`"), "{v:?}");
        // The grant is for one crate only.
        assert_eq!(
            scan("sc-equiv-model", "src/a.rs", "use sc_word::WordIr;").len(),
            1
        );
        // A rename in a manifest hides the name from the source scan.
        for renamed in [
            "w = { package = \"sc-word\", path = \"../sc-word\" }",
            "w = { path = \"../sc-word\" }",
            "[dependencies.w]\npackage = \"sc-word\"\n",
            "[target.'cfg(unix)'.dev-dependencies]\nw = { package = \"sc-word\", version = \"0\" }",
            "[dev-dependencies]\nw.package = \"sc-word\"\n",
        ] {
            let text = if renamed.starts_with('[') {
                renamed.to_owned()
            } else {
                format!("[dependencies]\n{renamed}\n")
            };
            let v = scan("sc-equiv-word", "Cargo.toml", &text);
            assert!(
                v.iter().any(|x| x.contains("renames `sc-word`")),
                "{text}: {v:?}"
            );
        }
        // The name in a manifest.
        let manifest = scan(
            "sc-equiv-word",
            "Cargo.toml",
            "[dependencies]\nsc-word = { path = \"../sc-word\" }\n",
        );
        assert_eq!(manifest.len(), 0, "{manifest:?}");
        // A neighbour that is not granted is still refused.
        assert_eq!(scan("sc-equiv-word", "src/a.rs", "use sc_bit::X;").len(), 1);
    }

    #[test]
    fn database_and_transactions_are_banned_in_the_group() {
        for banned in [
            "use sc_db::Db;",
            "use sc_db::Txn;",
            "let t: sc_db::Txn<'_>;",
            "use sc_db::{Column, Db};",
            "use sc_db::{DpRegionTable, Txn};",
            "use sc_db::{self, Column};",
            "use sc_db::*;",
            "use sc_db as d;",
            "use ::sc_db as d;",
            "extern crate sc_db as d;",
        ] {
            for krate in ["sc-equiv-word", "sc-equiv-model"] {
                let v = scan(krate, "src/a.rs", banned);
                assert_eq!(v.len(), 1, "{krate}: {banned}: {v:?}");
            }
        }
        let v = scan("sc-equiv-model", "src/a.rs", "use sc_db::Db;");
        assert!(v[0].contains("`sc_db::Db` is banned"), "{v:?}");
        // Reading the database stays allowed.
        for fine in ["use sc_db::Design;", "use sc_db::{Column, DpRegionTable};"] {
            assert_eq!(
                scan("sc-equiv-model", "src/a.rs", fine),
                Vec::<String>::new(),
                "{fine}"
            );
        }
        // A rename in a manifest hides the name.
        let text = "[dependencies]\nd = { package = \"sc-db\", path = \"../sc-db\" }\n";
        let v = scan("sc-equiv-model", "Cargo.toml", text);
        assert!(v.iter().any(|x| x.contains("renames `sc-db`")), "{v:?}");
        let v = scan(
            "sc-equiv-model",
            "Cargo.toml",
            "[dependencies]\nsc-db = { path = \"../sc-db\" }\n",
        );
        assert_eq!(v, Vec::<String>::new());
    }

    #[test]
    fn granted_dependency_reaches_only_the_listed_crates() {
        let m = world(&[
            ("sc-irtext", &["sc-db"]),
            ("sc-word", &["sc-db", "sc-irtext"]),
            ("sc-equiv-word", &["sc-api", "sc-word"]),
            ("sc-equiv", &["sc-equiv-word"]),
        ]);
        assert_eq!(isolated(&m), Vec::<String>::new());
        // Another group crate may not use the granted crate, directly or through the group.
        let m = world(&[
            ("sc-irtext", &["sc-db"]),
            ("sc-word", &["sc-db", "sc-irtext"]),
            ("sc-equiv-word", &["sc-api", "sc-word"]),
            ("sc-equiv-model", &["sc-word"]),
        ]);
        let v = isolated(&m);
        assert_eq!(v.len(), 1, "{v:?}");
        assert!(v[0].contains("sc-equiv-model reaches sc-word"), "{v:?}");
        // The granted crate may not bring in another crate outside the list.
        let m = world(&[
            ("sc-irtext", &["sc-db"]),
            ("sc-word", &["sc-db", "sc-irtext", "sc-kernel"]),
            ("sc-equiv-word", &["sc-api", "sc-word"]),
        ]);
        let v = isolated(&m);
        assert_eq!(v.len(), 1, "{v:?}");
        assert!(v[0].contains("sc-kernel"), "{v:?}");
    }

    #[test]
    fn source_scan_refuses_hyphenated_and_path_forms() {
        let v = scan(
            "sc-equiv-rtl",
            "tests/a.rs",
            "let p = \"crates/sc-frontend/tests\";\n",
        );
        assert_eq!(v.len(), 1, "{v:?}");
        assert!(v[0].contains("`sc-frontend`"), "{v:?}");
        let v = scan(
            "sc-equiv-rtl",
            "src/a.rs",
            "include!(\"../../sc-word/x.rs\");\n",
        );
        // The name, and the path that leaves the crate.
        assert_eq!(v.len(), 2, "{v:?}");
        assert!(v.iter().any(|s| s.contains("`sc-word`")), "{v:?}");
        assert!(v.iter().any(|s| s.contains("leaves the crate")), "{v:?}");
        // Cargo.toml dependency lines.
        let v = scan(
            "sc-equiv-model",
            "Cargo.toml",
            "sc-word = { path = \"../sc-word\" }\nsc-equiv-aig = { path = \"../sc-equiv-aig\" }\n",
        );
        assert_eq!(v.len(), 2, "{v:?}");
    }

    #[test]
    fn source_scan_refuses_paths_out_of_the_crate() {
        for text in [
            "include!(\"../../other/x.rs\");",
            "const S: &str = include_str!(\"../../Cargo.toml\");",
            "#[path = \"../../x.rs\"]\nmod x;",
            "include!(concat!(env!(\"OUT_DIR\"), \"/x.rs\"));",
            "include_bytes!(\"/etc/passwd\");",
        ] {
            assert_eq!(scan("sc-equiv-model", "src/a.rs", text).len(), 1, "{text}");
        }
        // Inside the crate, also with a `..` that stays in.
        for text in [
            "include!(\"gen.rs\");",
            "include_str!(\"../data/x.tsv\");",
            "#[path = \"sub/x.rs\"]\nmod x;",
        ] {
            assert_eq!(
                scan("sc-equiv-model", "src/a.rs", text),
                Vec::<String>::new()
            );
        }
        // From the crate root one `..` is already out.
        assert_eq!(
            scan("sc-equiv-model", "build.rs", "include!(\"../x.rs\");").len(),
            1
        );
        assert_eq!(
            scan(
                "sc-equiv-model",
                "src/deep/a.rs",
                "include!(\"../../../x.rs\");"
            )
            .len(),
            1
        );
        assert_eq!(
            scan("sc-equiv-model", "src/deep/a.rs", "include!(\"../x.rs\");").len(),
            0
        );
    }

    #[test]
    fn source_scan_ignores_word_internal_matches() {
        let text = "let misc_sc_x = 1;\nfn desc_(a: u8) {}\nlet a = \"xsc-foo\";\nlet sc_ = 1; // sc_\nlet b = sc_Upper;\n";
        assert_eq!(
            scan("sc-equiv-model", "src/a.rs", text),
            Vec::<String>::new()
        );
        // A trailing hyphen is not part of the name.
        assert_eq!(
            scan("sc-equiv-model", "src/a.rs", "// sc-equiv- crates\n"),
            Vec::<String>::new()
        );
    }

    #[test]
    fn source_scan_accepts_allowed_paths() {
        let text = "use sc_api::diag::Code;\nuse sc_core::x;\nuse sc_io::y;\nuse sc_db::z;\n\
                    use sc_equiv_aig::Aig;\nuse sc_equiv::run;\n\
                    // crates/sc-equiv-model and sc-api\n";
        assert_eq!(
            scan("sc-equiv-model", "src/a.rs", text),
            Vec::<String>::new()
        );
    }

    #[test]
    fn in_group_matches_whole_name_segments() {
        let t = table(ISOLATED);
        let iso = &t.isolated["equiv"];
        for yes in ["sc-equiv", "sc-equiv-aig", "sc-equiv-model"] {
            assert!(iso.in_group(yes), "{yes}");
        }
        for no in [
            "sc-equivx",
            "sc-equivalent",
            "sc-equi",
            "xsc-equiv",
            "sc-api",
        ] {
            assert!(!iso.in_group(no), "{no}");
        }
        let exact = table("[isolated.g]\nmatch = \"sc-equiv\"\n");
        let iso = &exact.isolated["g"];
        assert!(iso.in_group("sc-equiv"));
        assert!(!iso.in_group("sc-equiv-aig"));
    }

    #[test]
    fn renamed_dependency_is_still_forbidden() {
        // `cargo metadata` gives the package name in `name` and the local name in `rename`.
        let json = r#"{
            "workspace_members": ["a", "b"],
            "packages": [
                {"id": "a", "name": "sc-equiv-model", "dependencies": [
                    {"name": "sc-word", "rename": "foo", "kind": null}]},
                {"id": "b", "name": "sc-word", "dependencies": []}
            ]}"#;
        let m: Metadata = serde_json::from_str(json).unwrap_or_else(|e| panic!("{e}"));
        // The allow list names crates this small world lacks; only the "reaches" line counts.
        let v: Vec<String> = isolated(&m)
            .into_iter()
            .filter(|s| s.contains("reaches"))
            .collect();
        assert_eq!(v.len(), 1, "{v:?}");
        assert!(v[0].contains("sc-equiv-model -> sc-word"), "{v:?}");
        // The manifest line of the same dependency is caught by the source scan.
        let v = scan(
            "sc-equiv-model",
            "Cargo.toml",
            "foo = { package = \"sc-word\", path = \"../sc-word\" }\n",
        );
        assert!(v.iter().any(|s| s.contains("`sc-word`")), "{v:?}");
    }

    #[test]
    fn workspace_scan_covers_build_scripts_and_group_members_only() {
        let dir = tempfile::tempdir().unwrap_or_else(|e| panic!("{e}"));
        let write = |rel: &str, text: &str| {
            let path = dir.path().join(rel);
            std::fs::create_dir_all(path.parent().expect("parent")).expect("mkdir");
            std::fs::write(path, text).expect("write");
        };
        write("crates/sc-equiv-model/Cargo.toml", "[package]\n");
        write("crates/sc-equiv-model/src/lib.rs", "// fine\n");
        write("crates/sc-equiv-model/build.rs", "use sc_word::X;\n");
        // A directory whose name only starts like the group is not scanned.
        write("crates/sc-equivx/src/lib.rs", "use sc_word::X;\n");
        let v = scan_workspace(dir.path(), &table(ISOLATED));
        assert_eq!(v.len(), 1, "{v:?}");
        assert!(
            v[0].starts_with("crates/sc-equiv-model/build.rs:1:"),
            "{v:?}"
        );
    }

    #[test]
    fn workspace_passes() {
        let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("..");
        check(&root).unwrap_or_else(|e| panic!("{e}"));
    }
}
