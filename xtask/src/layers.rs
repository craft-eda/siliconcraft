//! Crate layering check: a crate depends only on lower layers. Isolated groups (the
//! `sc-equiv*` crates) get more checks, default deny: the edges of each group crate against
//! its own list (and of the crates it reaches against theirs), a scan of the sources for
//! crate names, and a scan of the paths named in the partly allowed crates.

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

/// A group of crates that may depend on workspace crates only as its table allows. Default
/// deny: a workspace crate that no list names is forbidden.
#[derive(Deserialize)]
struct Isolated {
    /// The crate names of the group: an exact name, or a stem ending in `*` (see `in_group`).
    #[serde(rename = "match")]
    pattern: String,
    /// Workspace crates that no group crate may reach, directly, through another crate or as a
    /// dev-dependency. Naming them only gives a clearer message: a crate that is not on an
    /// allow list is forbidden anyway.
    #[serde(default)]
    forbidden: Vec<String>,
    /// Every workspace crate on this layer or above is forbidden too.
    #[serde(default, rename = "forbidden-layer")]
    forbidden_layer: Option<u8>,
    /// Crates that a group crate may use as a dev-dependency, and only as one.
    #[serde(default, rename = "dev-allow")]
    dev_allow: Vec<String>,
    /// Per group crate: the workspace crates outside the group that it may depend on directly
    /// (normal, build and dev edges). The group crates it may use are the group's.
    #[serde(default)]
    allow: BTreeMap<String, Vec<String>>,
    /// Per crate outside the group that a group crate reaches: the workspace crates it may
    /// depend on (normal and build edges). The edges are judged where they are reached, so a
    /// crate that may be used through `sc-check` is not allowed for a group crate by that.
    #[serde(default)]
    shared: BTreeMap<String, Vec<String>>,
    /// Crates of the group that depend on no workspace crate.
    #[serde(default)]
    closed: Vec<String>,
    /// Per crate outside the group: the only paths of it that the sources may name.
    #[serde(default)]
    paths: BTreeMap<String, PathRule>,
}

/// The paths of one workspace crate that the sources of a group crate may name. Default deny:
/// a path that no entry of `allow` starts is refused, and an empty `allow` bans the crate.
#[derive(Deserialize)]
struct PathRule {
    /// Allowed paths after `crate::` (`text`, `verilog::read`): modules, types or functions.
    /// A path that continues one of these is allowed. A module that only leads to an allowed
    /// path (`verilog` for `verilog::read`) is not: name the path.
    #[serde(default)]
    allow: Vec<String>,
    /// The reason, printed with a hit.
    why: String,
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

    /// Whether no group crate may reach `name`.
    fn is_forbidden(&self, layers: &BTreeMap<String, u8>, name: &str) -> bool {
        self.forbidden.iter().any(|f| f == name)
            || self
                .forbidden_layer
                .is_some_and(|min| layers.get(name).is_some_and(|l| *l >= min))
    }

    /// The workspace crates outside the group that `krate` names in its sources and manifest.
    fn nameable(&self, krate: &str) -> Vec<&str> {
        if self.closed.iter().any(|c| c == krate) {
            return Vec::new();
        }
        self.allow
            .get(krate)
            .into_iter()
            .flatten()
            .chain(&self.dev_allow)
            .map(String::as_str)
            .collect()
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

/// The dependency check of every isolated group.
fn isolated_violations(table: &Table, meta: &Metadata) -> Vec<String> {
    let members: BTreeMap<&str, &Package> = meta
        .packages
        .iter()
        .filter(|p| meta.workspace_members.contains(&p.id))
        .map(|p| (p.name.as_str(), p))
        .collect();
    let mut out = Vec::new();
    for (group, iso) in &table.isolated {
        out.extend(config_violations(group, iso, &members));
        for (name, pkg) in &members {
            if iso.in_group(name) {
                closure(group, iso, &table.layers, &members, pkg, &mut out);
            }
        }
    }
    out
}

/// The mistakes of the table of a group: a name that is no workspace crate, and a crate that
/// is forbidden and allowed at once.
fn config_violations(
    group: &str,
    iso: &Isolated,
    members: &BTreeMap<&str, &Package>,
) -> Vec<String> {
    let mut out = Vec::new();
    let named = iso
        .forbidden
        .iter()
        .chain(&iso.dev_allow)
        .chain(&iso.closed)
        .chain(iso.allow.keys())
        .chain(iso.allow.values().flatten())
        .chain(iso.shared.keys())
        .chain(iso.shared.values().flatten())
        .cloned()
        .chain(iso.paths.keys().cloned());
    for (krate, rule) in &iso.paths {
        for entry in &rule.allow {
            let bad = entry.is_empty()
                || entry
                    .split("::")
                    .any(|seg| seg.is_empty() || !seg.bytes().all(is_name_byte));
            if bad {
                out.push(format!(
                    "`{entry}` in [isolated.{group}.paths.{krate}] is not a path"
                ));
            }
        }
    }
    for name in named {
        if !members.contains_key(name.as_str()) {
            out.push(format!(
                "{name} in [isolated.{group}] is not a workspace crate"
            ));
        }
    }
    let lists = iso.allow.iter().chain(&iso.shared);
    for (owner, list) in lists {
        for name in list {
            if iso.forbidden.contains(name) {
                out.push(format!(
                    "{name} is forbidden in [isolated.{group}] and also listed for {owner}"
                ));
            }
        }
    }
    for name in &iso.dev_allow {
        if iso.forbidden.contains(name) {
            out.push(format!(
                "{name} is forbidden in [isolated.{group}] and also in dev-allow"
            ));
        }
    }
    out
}

/// Walks the dependencies of `root`, a crate of the group. Its own normal, build and dev edges
/// must be on its allow list (or reach a crate of the group, or a dev-allow crate by a dev
/// edge); the normal and build edges of every other crate that it reaches must be on the
/// `shared` list of that crate. A crate of the group is not entered: its own closure is
/// checked with its own list. Only workspace crates are followed.
fn closure(
    group: &str,
    iso: &Isolated,
    layers: &BTreeMap<String, u8>,
    members: &BTreeMap<&str, &Package>,
    root: &Package,
    out: &mut Vec<String>,
) {
    let closed = iso.closed.contains(&root.name);
    if !closed && !iso.allow.contains_key(&root.name) {
        out.push(format!(
            "[isolated.{group}] {} has no allow list: a crate that no list names may use no \
             workspace crate",
            root.name
        ));
        return;
    }
    let mut seen: BTreeSet<&str> = BTreeSet::new();
    seen.insert(root.name.as_str());
    // A crate and the chain from the root to it.
    let mut queue: VecDeque<(&Package, Vec<&str>)> = VecDeque::new();
    queue.push_back((root, vec![root.name.as_str()]));
    let mut unlisted: BTreeSet<&str> = BTreeSet::new();
    while let Some((pkg, chain)) = queue.pop_front() {
        let is_root = std::ptr::eq(pkg, root);
        for dep in &pkg.dependencies {
            let dev = dep.kind.as_deref() == Some("dev");
            if !is_root && dev {
                continue;
            }
            let Some(next) = members.get(dep.name.as_str()) else {
                // A package that has the name of a workspace crate but is no member (from a
                // remote source or a registry) is not followed, so it must not pass unseen.
                if layers.contains_key(&dep.name) && dep.name != root.name {
                    out.push(format!(
                        "[isolated.{group}] {} reaches {}, which has the name of a workspace \
                         crate but is not a workspace member: {} -> {}",
                        root.name,
                        dep.name,
                        chain.join(" -> "),
                        dep.name
                    ));
                }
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
            let in_group = iso.in_group(&next.name);
            let message = if closed {
                Some(format!(
                    "[isolated.{group}] {} is closed but reaches workspace crate {}: {path}",
                    root.name, next.name
                ))
            } else if iso.is_forbidden(layers, &next.name) {
                Some(format!(
                    "[isolated.{group}] {} reaches {}, which is forbidden to the group: {path}",
                    root.name, next.name
                ))
            } else if is_root {
                let listed = iso.allow[&root.name].contains(&next.name);
                let dev_only = iso.dev_allow.contains(&next.name);
                if in_group || listed || (dev_only && dev) {
                    None
                } else if dev_only {
                    Some(format!(
                        "[isolated.{group}] {} may be used as a dev-dependency only, not by {}: \
                         {path}",
                        next.name, root.name
                    ))
                } else {
                    Some(format!(
                        "[isolated.{group}] {} reaches {}, which is not on its allow list: {path}",
                        root.name, next.name
                    ))
                }
            } else if let Some(list) = iso.shared.get(&pkg.name) {
                if list.contains(&next.name) {
                    None
                } else {
                    Some(format!(
                        "[isolated.{group}] {} reaches {} through {}, which may not depend on \
                         it: {path}",
                        root.name, next.name, pkg.name
                    ))
                }
            } else {
                // One message for the crate, not one per edge.
                if unlisted.insert(pkg.name.as_str()) {
                    Some(format!(
                        "[isolated.{group}] {} reaches {}, which has no `shared` list: {path}",
                        root.name, pkg.name
                    ))
                } else {
                    // What lies behind a crate that is not listed is not reported again.
                    continue;
                }
            };
            if let Some(message) = message {
                out.push(message);
                // What lies behind a crate that is not allowed is not reported again.
                continue;
            }
            if !in_group && seen.insert(next.name.as_str()) {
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
/// the crate may use (a group crate, its allow list, a dev-allow crate); a closed crate may
/// name only itself. Every mention of a crate of a path rule must be an allowed path. `include!` and `#[path]`
/// must stay inside the crate.
fn scan_source(iso: &Isolated, krate: &str, rel: &Path, shown: &str, text: &str) -> Vec<String> {
    let closed = iso.closed.iter().any(|c| c == krate);
    let nameable = iso.nameable(krate);
    let allowed = |name: &str| {
        if closed {
            name == krate
        } else {
            iso.in_group(name) || nameable.contains(&name)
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
    if rel.file_name().is_some_and(|n| n == "Cargo.toml") {
        for root in iso.paths.keys() {
            out.extend(scan_manifest_renames(root, shown, text));
        }
    }
    out.extend(scan_paths(iso, krate, shown, text));
    if rel.extension().is_some_and(|x| x == "rs") {
        out.extend(scan_includes(rel, shown, text));
    }
    out
}

/// The hits of the path rules of `iso` in `text`, in the form of a token scan: every mention
/// of the crate of a rule, in code, comments and strings, must be directly followed by `::` and
/// a path. A `use` tree after it is expanded into one path per leaf, and each path must be
/// started by an allowed one. So `use sc_x as y;`, `use ::sc_x as y;`, `use {sc_x as y};`,
/// `extern crate sc_x;`, a glob, `self`, the name alone, and an import of a module that is only
/// on the way to an allowed path (`use sc_io::verilog;`) are hits: the use of the import could
/// not be told from a use of another module.
fn scan_paths(iso: &Isolated, krate: &str, shown: &str, text: &str) -> Vec<String> {
    let bytes = text.as_bytes();
    let mut out = Vec::new();
    for (root, rule) in &iso.paths {
        let name = root.replace('-', "_");
        let allow: Vec<Vec<&str>> = rule.allow.iter().map(|p| p.split("::").collect()).collect();
        for (at, found) in names(text, "sc_", b'_') {
            if found != name {
                continue;
            }
            let line = line_of(text, at);
            let rest = skip_space(bytes, at + found.len());
            if !text[rest..].starts_with("::") {
                out.push(format!(
                    "{shown}:{line}: `{found}` is used without a path, which hides the paths from the scan: {}",
                    rule.why
                ));
                continue;
            }
            let mut leaves = Vec::new();
            use_tree(text, rest + 2, &[], 0, &mut leaves);
            if leaves.is_empty() {
                out.push(format!("{shown}:{line}: `{found}::` names no path"));
            }
            for (path, _) in leaves {
                let last = path.last().map(String::as_str);
                let allowed = !matches!(last, Some("*" | "self"))
                    && allow.iter().any(|a| {
                        a.len() <= path.len() && a.iter().zip(&path).all(|(x, y)| *x == y)
                    });
                if !allowed {
                    out.push(format!(
                        "{shown}:{line}: `{found}::{}` is not an allowed path of {root} in {krate}: {}",
                        path.join("::"),
                        rule.why
                    ));
                }
            }
        }
    }
    out
}

/// `as name` at `i`: the name and the position after it.
fn as_name(text: &str, i: usize) -> Option<(String, usize)> {
    let bytes = text.as_bytes();
    if !text[i..].starts_with("as") || bytes.get(i + 2).is_some_and(|b| is_name_byte(*b)) {
        return None;
    }
    let start = skip_space(bytes, i + 2);
    let mut end = start;
    while bytes.get(end).is_some_and(|b| is_name_byte(*b)) {
        end += 1;
    }
    (end > start).then(|| (text[start..end].to_owned(), end))
}

fn skip_space(bytes: &[u8], mut i: usize) -> usize {
    while bytes.get(i).is_some_and(u8::is_ascii_whitespace) {
        i += 1;
    }
    i
}

/// Reads the rest of a path after `prefix::` at `i` and adds its leaves to `out`. Returns the
/// position after what it read.
fn use_tree(
    text: &str,
    i: usize,
    prefix: &[String],
    depth: usize,
    out: &mut Vec<(Vec<String>, Option<String>)>,
) -> usize {
    let bytes = text.as_bytes();
    let i = skip_space(bytes, i);
    if depth > 16 {
        // A tree this deep is not code: read nothing more.
        return bytes.len();
    }
    match bytes.get(i) {
        Some(b'{') => {
            let mut at = i + 1;
            loop {
                at = skip_space(bytes, at);
                match bytes.get(at) {
                    None => return at,
                    Some(b'}') => return at + 1,
                    Some(b',') => at += 1,
                    Some(_) => {
                        let next = use_tree(text, at, prefix, depth + 1, out);
                        if next == at {
                            // Not part of a path (a malformed tree): stop here.
                            return at;
                        }
                        at = next;
                    }
                }
            }
        }
        Some(b'*') => {
            let mut p = prefix.to_vec();
            p.push("*".to_owned());
            out.push((p, None));
            i + 1
        }
        _ => {
            let mut end = i;
            while bytes.get(end).is_some_and(|b| is_name_byte(*b)) {
                end += 1;
            }
            if end == i {
                return i;
            }
            let mut p = prefix.to_vec();
            p.push(text[i..end].to_owned());
            let after = skip_space(bytes, end);
            if text[after..].starts_with("::") {
                use_tree(text, after + 2, &p, depth + 1, out)
            } else if let Some((alias, next)) = as_name(text, after) {
                out.push((p, Some(alias)));
                next
            } else {
                out.push((p, None));
                end
            }
        }
    }
}

/// The `include!` family and `#[path]` of `text` must name a plain string literal that stays
/// inside the crate.
fn scan_includes(rel: &Path, shown: &str, text: &str) -> Vec<String> {
    let mut out = Vec::new();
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

/// The dependencies of a manifest that name a crate of a path rule under another name, by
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

    // ---- the equivalence group, against the real table ----

    /// The table of `layers.toml`: the tests below seed their failures on it, so a change of
    /// the table that lets a forbidden edge pass fails them.
    fn real() -> Table {
        let path = Path::new(env!("CARGO_MANIFEST_DIR")).join("layers.toml");
        let text = std::fs::read_to_string(&path).unwrap_or_else(|e| panic!("{e}"));
        table(&text)
    }

    fn equiv(t: &Table) -> &Isolated {
        &t.isolated["equiv"]
    }

    /// The group crates that may depend on workspace crates.
    fn open_crates(t: &Table) -> Vec<String> {
        equiv(t).allow.keys().cloned().collect()
    }

    /// The crates of the group: the open ones and the closed ones.
    fn group_crates(t: &Table) -> Vec<String> {
        let mut v = open_crates(t);
        v.extend(equiv(t).closed.iter().cloned());
        v
    }

    /// Every crate of the table, each depending on exactly what the table lets it reach:
    /// a crate outside the group on its `shared` list, a crate of the group on nothing.
    /// `extra` replaces the dependencies of the crates it names.
    fn world(t: &Table, extra: &[(String, Vec<String>)]) -> Metadata {
        let mut names: BTreeSet<String> = t.layers.keys().cloned().collect();
        names.extend(group_crates(t));
        let iso = equiv(t);
        let packages = names
            .iter()
            .map(|name| {
                let deps: Vec<String> = match extra.iter().find(|(n, _)| n == name) {
                    Some((_, deps)) => deps.clone(),
                    None => iso.shared.get(name).cloned().unwrap_or_default(),
                };
                Package {
                    id: name.clone(),
                    name: name.clone(),
                    dependencies: deps
                        .iter()
                        .map(|d| match d.split_once(':') {
                            Some((kind, name)) => Dependency {
                                name: name.to_owned(),
                                kind: Some(kind.to_owned()),
                            },
                            None => Dependency {
                                name: d.clone(),
                                kind: None,
                            },
                        })
                        .collect(),
                }
            })
            .collect();
        Metadata {
            packages,
            workspace_members: names.into_iter().collect(),
        }
    }

    fn found(t: &Table, extra: &[(String, Vec<String>)]) -> Vec<String> {
        isolated_violations(t, &world(t, extra))
    }

    fn one(name: &str, deps: &[&str]) -> (String, Vec<String>) {
        (
            name.to_owned(),
            deps.iter().map(|d| (*d).to_owned()).collect(),
        )
    }

    fn found_one(t: &Table, name: &str, deps: &[&str]) -> Vec<String> {
        found(t, &[one(name, deps)])
    }

    #[test]
    fn real_table_names_workspace_crates_only() {
        let t = real();
        // The world holds every crate the table names; no configuration line is reported.
        assert_eq!(found(&t, &[]), Vec::<String>::new());
    }

    #[test]
    fn every_group_crate_may_use_its_whole_allow_list() {
        let t = real();
        let iso = equiv(&t);
        for name in open_crates(&t) {
            let mut deps: Vec<String> = iso.allow[&name].clone();
            deps.extend(iso.dev_allow.iter().map(|d| format!("dev:{d}")));
            deps.extend(
                group_crates(&t)
                    .into_iter()
                    .filter(|g| *g != name && !iso.closed.contains(g)),
            );
            let extra = [(name.clone(), deps)];
            assert_eq!(found(&t, &extra), Vec::<String>::new(), "{name}");
        }
    }

    /// The crates that no group crate may use: the table's forbidden ones, the crates above
    /// the forbidden layer, and `sc-timing`, which no list names.
    fn forbidden_crates(t: &Table) -> Vec<String> {
        let iso = equiv(t);
        let mut v: Vec<String> = iso.forbidden.clone();
        let above: Vec<String> = t
            .layers
            .iter()
            .filter(|(n, l)| {
                iso.forbidden_layer.is_some_and(|min| **l >= min) && !iso.forbidden.contains(n)
            })
            .map(|(n, _)| n.clone())
            .collect();
        v.extend(above);
        v.push("sc-timing".to_owned());
        v
    }

    #[test]
    fn forbidden_crates_fail_as_direct_and_dev_edges_of_every_group_crate() {
        let t = real();
        let forbidden = forbidden_crates(&t);
        assert!(forbidden.len() >= 11, "{forbidden:?}");
        for krate in open_crates(&t) {
            for bad in &forbidden {
                for kind in ["", "dev:", "build:"] {
                    let dep = format!("{kind}{bad}");
                    let v = found_one(&t, &krate, &[dep.as_str()]);
                    assert!(
                        v.iter()
                            .any(|s| s.contains(&format!("{krate} reaches {bad}"))),
                        "{krate} -> {dep}: {v:?}"
                    );
                }
            }
        }
    }

    #[test]
    fn forbidden_crates_name_the_group_in_the_message() {
        let t = real();
        let v = found_one(&t, "sc-equiv-rtl", &["sc-frontend"]);
        assert_eq!(v.len(), 1, "{v:?}");
        assert!(v[0].contains("forbidden to the group"), "{v:?}");
        assert!(v[0].contains("sc-equiv-rtl -> sc-frontend"), "{v:?}");
        // A crate that no list names says so.
        let v = found_one(&t, "sc-equiv-rtl", &["sc-timing"]);
        assert!(v[0].contains("not on its allow list"), "{v:?}");
    }

    #[test]
    fn sc_word_only_for_the_word_mapping() {
        let t = real();
        for krate in open_crates(&t) {
            let v = found_one(&t, &krate, &["sc-word"]);
            if krate == "sc-equiv-word" {
                assert_eq!(v, Vec::<String>::new(), "{v:?}");
            } else {
                assert!(
                    v.iter()
                        .any(|s| s.contains(&format!("{krate} reaches sc-word"))),
                    "{krate}: {v:?}"
                );
            }
            let v = found_one(&t, &krate, &["dev:sc-word"]);
            assert_eq!(v.is_empty(), krate == "sc-equiv-word", "{krate}: {v:?}");
        }
    }

    #[test]
    fn solver_checks_and_bit_ir_only_for_the_search() {
        let t = real();
        for krate in open_crates(&t) {
            for dep in ["sc-sat", "sc-check"] {
                let v = found_one(&t, &krate, &[dep]);
                assert_eq!(
                    v.is_empty(),
                    krate == "sc-equiv-search",
                    "{krate} -> {dep}: {v:?}"
                );
            }
            // The Bit IR is reached through `sc-check` only, never directly, not even by the
            // search.
            let v = found_one(&t, &krate, &["sc-bit"]);
            assert!(
                v.iter()
                    .any(|s| s.contains(&format!("{krate} reaches sc-bit"))),
                "{krate}: {v:?}"
            );
        }
    }

    #[test]
    fn sc_equiv_reaches_sc_check_through_the_search_only() {
        let t = real();
        let v = found_one(&t, "sc-equiv", &["sc-check"]);
        assert_eq!(v.len(), 1, "{v:?}");
        assert!(v[0].contains("sc-equiv reaches sc-check"), "{v:?}");
        // The same through the search passes, and `sc-check` reaches `sc-bit` there.
        let m = found_one(&t, "sc-equiv", &["sc-equiv-search"]);
        assert_eq!(m, Vec::<String>::new());
        let v = found_one(&t, "sc-equiv-search", &["sc-check", "sc-sat", "sc-kernel"]);
        assert_eq!(v, Vec::<String>::new());
        // The runner and the kernel are the checker's own.
        let v = found_one(&t, "sc-equiv", &["sc-worker", "sc-kernel", "sc-api"]);
        assert_eq!(v, Vec::<String>::new());
        let v = found_one(&t, "sc-equiv", &["sc-sat"]);
        assert_eq!(v.len(), 1, "{v:?}");
    }

    #[test]
    fn slang_and_worker_only_for_the_rtl_reader_and_the_runner() {
        let t = real();
        for (krate, ok) in [
            ("sc-equiv-rtl", true),
            ("sc-equiv-model", false),
            ("sc-equiv-word", false),
            ("sc-equiv-search", false),
        ] {
            let v = found_one(&t, krate, &["sc-slang", "sc-worker"]);
            assert_eq!(v.is_empty(), ok, "{krate}: {v:?}");
        }
        let v = found_one(&t, "sc-equiv", &["sc-slang"]);
        assert_eq!(v.len(), 1, "{v:?}");
    }

    #[test]
    fn shared_crates_may_not_grow_forbidden_edges() {
        let t = real();
        // The edge that each shared crate must not have, and a group crate that uses it.
        for (shared, bad, krate) in [
            ("sc-worker", "sc-frontend", "sc-equiv-rtl"),
            ("sc-io", "sc-libbuild", "sc-equiv-model"),
            ("sc-slang", "sc-frontend", "sc-equiv-rtl"),
            ("sc-check", "sc-synth", "sc-equiv-search"),
            ("sc-kernel", "sc-timing", "sc-equiv"),
            ("sc-aiger", "sc-db", "sc-equiv-aig"),
            ("sc-sat", "sc-check", "sc-equiv-search"),
        ] {
            let mut grown: Vec<&str> = equiv(&t).shared[shared]
                .iter()
                .map(String::as_str)
                .collect();
            grown.push(bad);
            let uses: Vec<&str> = equiv(&t).allow[krate].iter().map(String::as_str).collect();
            let v = found(&t, &[one(shared, &grown), one(krate, &uses)]);
            assert!(
                v.iter()
                    .any(|s| s.contains(&format!("{krate} -> {shared} -> {bad}"))
                        || s.contains(&format!("{shared} -> {bad}"))),
                "{shared} -> {bad} reached from {krate}: {v:?}"
            );
            // Without the grown edge the same world passes.
            let v = found(&t, &[one(krate, &uses)]);
            assert_eq!(v, Vec::<String>::new(), "{krate}");
        }
    }

    #[test]
    fn shared_edge_message_names_the_chain() {
        let t = real();
        let io: Vec<&str> = vec!["sc-api", "sc-core", "sc-db", "sc-libbuild"];
        let extra = [one("sc-io", &io), one("sc-equiv-model", &["sc-io"])];
        let v = found(&t, &extra);
        assert_eq!(v.len(), 1, "{v:?}");
        assert!(
            v[0].contains("sc-equiv-model -> sc-io -> sc-libbuild"),
            "{v:?}"
        );
        assert!(v[0].contains("forbidden to the group"), "{v:?}");
    }

    #[test]
    fn shared_edge_that_is_not_forbidden_but_unlisted_fails() {
        // `sc-io` -> `sc-word` is an edge that no table names.
        let t = real();
        let extra = [
            one("sc-io", &["sc-api", "sc-core", "sc-db", "sc-word"]),
            one("sc-equiv-model", &["sc-io"]),
        ];
        let v = found(&t, &extra);
        assert_eq!(v.len(), 1, "{v:?}");
        assert!(
            v[0].contains("through sc-io, which may not depend on it"),
            "{v:?}"
        );
    }

    #[test]
    fn a_non_member_package_with_a_workspace_name_is_reported() {
        fn reaches(t: &Table, m: &Metadata) -> Vec<String> {
            isolated_violations(t, m)
                .into_iter()
                .filter(|s| s.contains(" reaches "))
                .collect()
        }
        // A remote or renamed package named `sc-synth` is not in `workspace_members`, so the
        // walk cannot follow it. It is reported where it is named.
        let t = real();
        let mut m = world(&t, &[]);
        m.packages.retain(|p| p.name != "sc-synth");
        m.workspace_members.retain(|n| n != "sc-synth");
        m.packages.push(Package {
            id: "remote+sc-synth".to_owned(),
            name: "sc-synth".to_owned(),
            dependencies: vec![],
        });
        for p in &mut m.packages {
            if p.name == "sc-equiv-model" {
                p.dependencies.push(Dependency {
                    name: "sc-synth".to_owned(),
                    kind: None,
                });
            }
        }
        // The table names `sc-synth`, which this world lacks as a member: that line is not
        // the one under test.
        let v = reaches(&t, &m);
        assert_eq!(v.len(), 1, "{v:?}");
        assert!(v[0].contains("sc-equiv-model reaches sc-synth"), "{v:?}");
        assert!(v[0].contains("not a workspace member"), "{v:?}");
        // Through a crate that the group reaches, too.
        for p in &mut m.packages {
            if p.name == "sc-equiv-model" {
                p.dependencies.pop();
                p.dependencies.push(Dependency {
                    name: "sc-io".to_owned(),
                    kind: None,
                });
            }
            if p.name == "sc-io" {
                p.dependencies.push(Dependency {
                    name: "sc-synth".to_owned(),
                    kind: None,
                });
            }
        }
        let v = reaches(&t, &m);
        assert!(
            v.iter()
                .any(|s| s.contains("sc-io -> sc-synth") && s.contains("not a workspace member")),
            "{v:?}"
        );
    }

    #[test]
    fn dev_allow_crate_is_not_a_normal_dependency() {
        let t = real();
        let v = found_one(&t, "sc-equiv-model", &["dev:sc-alloc-probe"]);
        assert_eq!(v, Vec::<String>::new());
        let v = found_one(&t, "sc-equiv-model", &["sc-alloc-probe"]);
        assert_eq!(v.len(), 1, "{v:?}");
        assert!(v[0].contains("dev-dependency only"), "{v:?}");
        let v = found_one(&t, "sc-equiv-model", &["build:sc-alloc-probe"]);
        assert_eq!(v.len(), 1, "{v:?}");
    }

    #[test]
    fn closed_crate_with_workspace_dependency_is_a_violation() {
        let t = real();
        for dep in [
            "sc-api",
            "sc-aiger",
            "dev:sc-api",
            "sc-equiv-aig",
            "dev:sc-alloc-probe",
        ] {
            let v = found_one(&t, "sc-equiv-cert", &[dep]);
            assert_eq!(v.len(), 1, "{dep}: {v:?}");
            assert!(v[0].contains("sc-equiv-cert is closed"), "{v:?}");
        }
        assert_eq!(found_one(&t, "sc-equiv-cert", &[]), Vec::<String>::new());
    }

    #[test]
    fn group_crates_may_use_group_crates() {
        let t = real();
        let v = found_one(&t, "sc-equiv-rtl", &["sc-equiv-model"]);
        assert_eq!(v, Vec::<String>::new());
        // A group crate is not entered from another: what the model reaches counts for the
        // model alone.
        let extra = [
            one("sc-equiv-rtl", &["sc-equiv-model"]),
            one("sc-equiv-model", &["sc-frontend"]),
        ];
        let v = found(&t, &extra);
        assert_eq!(v.len(), 1, "{v:?}");
        assert!(v[0].contains("sc-equiv-model reaches sc-frontend"), "{v:?}");
    }

    #[test]
    fn dev_edges_count_from_root_only() {
        // `sc-db`, reached through `sc-io`, has a dev-dependency on `sc-frontend`. Only the
        // dev edges of a group crate itself are followed, so this passes.
        let t = real();
        let extra = [
            one(
                "sc-db",
                &["sc-core", "sc-api", "sc-mmap", "dev:sc-frontend"],
            ),
            one("sc-equiv-model", &["sc-io"]),
        ];
        assert_eq!(found(&t, &extra), Vec::<String>::new());
    }

    #[test]
    fn new_crate_missing_from_the_lists_is_denied() {
        let t = real();
        // A new group crate that no allow list names may use no workspace crate.
        let mut with_new = world(&t, &[]);
        with_new.packages.push(Package {
            id: "sc-equiv-new".to_owned(),
            name: "sc-equiv-new".to_owned(),
            dependencies: vec![Dependency {
                name: "sc-api".to_owned(),
                kind: None,
            }],
        });
        with_new.workspace_members.push("sc-equiv-new".to_owned());
        let v = isolated_violations(&t, &with_new);
        assert_eq!(v.len(), 1, "{v:?}");
        assert!(v[0].contains("sc-equiv-new has no allow list"), "{v:?}");
        // A new crate outside the group, used by a group crate, is on no list.
        let mut with_new = world(&t, &[one("sc-equiv-model", &["sc-newcrate"])]);
        with_new.packages.push(Package {
            id: "sc-newcrate".to_owned(),
            name: "sc-newcrate".to_owned(),
            dependencies: vec![],
        });
        with_new.workspace_members.push("sc-newcrate".to_owned());
        let v = isolated_violations(&t, &with_new);
        assert_eq!(v.len(), 1, "{v:?}");
        assert!(v[0].contains("sc-equiv-model reaches sc-newcrate"), "{v:?}");
        assert!(v[0].contains("not on its allow list"), "{v:?}");
        // A new crate that an allowed crate gains is not on its `shared` list.
        let mut with_new = world(
            &t,
            &[one("sc-io", &["sc-api", "sc-core", "sc-db", "sc-newcrate"])],
        );
        with_new.packages.push(Package {
            id: "sc-newcrate".to_owned(),
            name: "sc-newcrate".to_owned(),
            dependencies: vec![],
        });
        with_new.workspace_members.push("sc-newcrate".to_owned());
        // Reached from a group crate that uses `sc-io`.
        for p in &mut with_new.packages {
            if p.name == "sc-equiv-model" {
                p.dependencies.push(Dependency {
                    name: "sc-io".to_owned(),
                    kind: None,
                });
            }
        }
        let v = isolated_violations(&t, &with_new);
        assert_eq!(v.len(), 1, "{v:?}");
        assert!(v[0].contains("sc-newcrate"), "{v:?}");
        // A crate that is reached and has no `shared` list is refused once it has an edge.
        let mut t2 = real();
        t2.isolated
            .get_mut("equiv")
            .unwrap_or_else(|| panic!("equiv"))
            .shared
            .remove("sc-io");
        let v = found(
            &t2,
            &[one("sc-equiv-model", &["sc-io"]), one("sc-io", &["sc-api"])],
        );
        assert_eq!(v.len(), 1, "{v:?}");
        assert!(v[0].contains("sc-io, which has no `shared` list"), "{v:?}");
    }

    #[test]
    fn table_names_must_be_workspace_crates_and_not_both_forbidden_and_allowed() {
        let mut t = real();
        let iso = t
            .isolated
            .get_mut("equiv")
            .unwrap_or_else(|| panic!("equiv"));
        iso.allow
            .get_mut("sc-equiv-model")
            .unwrap_or_else(|| panic!("model"))
            .push("sc-nope".to_owned());
        let v = found(&t, &[]);
        assert_eq!(v.len(), 1, "{v:?}");
        assert!(
            v[0].contains("sc-nope in [isolated.equiv] is not a workspace crate"),
            "{v:?}"
        );
        let mut t = real();
        let iso = t
            .isolated
            .get_mut("equiv")
            .unwrap_or_else(|| panic!("equiv"));
        iso.allow
            .get_mut("sc-equiv-model")
            .unwrap_or_else(|| panic!("model"))
            .push("sc-frontend".to_owned());
        let v = found(&t, &[]);
        assert_eq!(v.len(), 1, "{v:?}");
        assert!(v[0].contains("sc-frontend is forbidden"), "{v:?}");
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
        let t = real();
        // The table names crates this small world lacks; only the "reaches" line counts.
        let v: Vec<String> = isolated_violations(&t, &m)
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

    // ---- the source scan ----

    fn scan(krate: &str, rel: &str, text: &str) -> Vec<String> {
        let t = real();
        scan_source(equiv(&t), krate, Path::new(rel), rel, text)
    }

    #[test]
    fn source_scan_refuses_forbidden_path() {
        let v = scan(
            "sc-equiv-model",
            "src/lib.rs",
            "// header\nuse sc_synth::Foo;\n",
        );
        assert_eq!(v.len(), 1, "{v:?}");
        assert!(v[0].starts_with("src/lib.rs:2:"), "{v:?}");
        assert!(v[0].contains("`sc_synth`"), "{v:?}");
        // In a comment and in a string.
        let v = scan(
            "sc-equiv-model",
            "src/lib.rs",
            "// see sc_timing::Foo\nlet s = \"sc_synth\";\n",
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
            scan("sc-equiv-cert", "src/a.rs", "use sc_aiger::X;").len(),
            1
        );
        assert_eq!(
            scan("sc-equiv-cert", "src/a.rs", "use sc_equiv_cert::X;").len(),
            0
        );
    }

    #[test]
    fn source_scan_follows_the_allow_list_of_the_crate() {
        // Each crate may name what its list has, and a crate of another list is refused.
        let t = real();
        let iso = equiv(&t);
        let every: BTreeSet<&str> = iso.allow.values().flatten().map(String::as_str).collect();
        for krate in open_crates(&t) {
            for name in &every {
                let text = format!("// {}\n", name.replace('-', "_"));
                let v: Vec<String> = scan(&krate, "src/a.rs", &text)
                    .into_iter()
                    .filter(|s| s.contains("is not a crate that"))
                    .collect();
                let listed = iso.allow[&krate].iter().any(|a| a == name);
                assert_eq!(v.is_empty(), listed, "{krate} naming {name}: {v:?}");
            }
        }
        // `sc_alloc_probe` is for tests of every crate.
        assert_eq!(
            scan(
                "sc-equiv-model",
                "tests/a.rs",
                "use sc_alloc_probe::Counting;"
            ),
            Vec::<String>::new()
        );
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
        // `sc-word` twice (the key and the path), `sc-equiv-aig` is a group crate.
        assert_eq!(v.len(), 2, "{v:?}");
    }

    /// The hits of the path scan in `text`: a path that is not allowed, a mention without a
    /// path, and a mention that names no path. The name check (`is not a crate that`) is
    /// another message and is left out.
    fn bans(krate: &str, text: &str) -> Vec<String> {
        scan(krate, "src/a.rs", text)
            .into_iter()
            .filter(|s| {
                s.contains("is not an allowed path of")
                    || s.contains("is used without a path")
                    || s.contains("names no path")
            })
            .collect()
    }

    /// Every text is one hit that names `want`.
    fn one_hit(krate: &str, texts: &[String], want: &str) {
        for text in texts {
            let v = bans(krate, text);
            assert_eq!(v.len(), 1, "{text}: {v:?}");
            assert!(v[0].contains(want), "{text}: {v:?}");
        }
    }

    fn none(krate: &str, texts: &[&str]) {
        for text in texts {
            assert_eq!(bans(krate, text), Vec::<String>::new(), "{text}");
        }
    }

    fn each_hits(krate: &str, texts: &[&str]) {
        for text in texts {
            let v = bans(krate, text);
            assert!(!v.is_empty(), "{krate}: {text}");
        }
    }

    #[test]
    fn sc_word_paths_are_the_listed_ones_only() {
        for item in ["eval", "eval_parallel", "verify", "seqname", "bit_names"] {
            let texts: Vec<String> = vec![
                format!("use sc_word::{item}::X;"),
                format!("use sc_word::{item};"),
                format!("let v = sc_word::{item}::run(a);"),
                format!("use sc_word::{{text::parse, {item}}};"),
                format!("use sc_word::{{WordIr,\n    {item}::X }};"),
                format!("use ::sc_word::{item};"),
                format!("let t = sc_word :: {item}::X;"),
            ];
            one_hit("sc-equiv-word", &texts, &format!("`sc_word::{item}"));
        }
        // The root re-exports of the evaluators, the verifier and the bit names are paths of
        // their own: only the listed first segments are allowed.
        for item in [
            "Evaluator",
            "ParallelEvaluator",
            "eval_comb",
            "OneHotProver",
            "StructuralProver",
            "VerifyOptions",
            "OneHot",
            "Report",
            "bit_count",
            "overlap",
            "Overlaps",
            "parse",
            "print",
            "Bits",
            "ir",
        ] {
            let texts = vec![
                format!("use sc_word::{item};"),
                format!("use sc_word::{{WordIr, {item}}};"),
                format!("let x = sc_word::{item}::new();"),
            ];
            one_hit("sc-equiv-word", &texts, &format!("`sc_word::{item}"));
        }
        none(
            "sc-equiv-word",
            &[
                "use sc_word::text::parse;",
                "use sc_word::{text::parse_with, WordIr, OpKind};",
                "use sc_word::{OpKind, codes::WRD0104, text};",
                "let w = sc_word::text::parse(src);",
                "use sc_word::codes::WRD0104;",
                "use sc_word::{OpId, ValueId, StrId, WModuleId, OpSpec, Pred, Reset, ResetKind};",
                "use sc_word::text;",
            ],
        );
        // Names that only start like a listed one are other names.
        one_hit(
            "sc-equiv-word",
            &[
                "use sc_word::textual::A;".to_owned(),
                "use sc_word::WordIrs;".to_owned(),
            ],
            "is not an allowed path",
        );
    }

    #[test]
    fn a_mention_without_a_listed_path_is_a_hit() {
        for text in [
            "use sc_word as w;",
            "use ::sc_word as w;",
            "use {sc_word as w};",
            "extern crate sc_word as w;",
            "extern crate sc_word;",
            "pub use sc_word;",
            "let c = sc_word;",
            "// sc_word is the Word IR",
            "use sc_word::*;",
            "use sc_word::{self, WordIr};",
            "use sc_word::{WordIr, *};",
            "use sc_word::;",
            "use sc_word::{};",
        ] {
            assert_eq!(bans("sc-equiv-word", text).len(), 1, "{text}");
        }
        let v = bans("sc-equiv-word", "use {sc_word::WordIr, sc_word as w};");
        assert_eq!(v.len(), 1, "{v:?}");
        assert!(v[0].contains("is used without a path"), "{v:?}");
        // The other rules the same.
        for (krate, name) in [
            ("sc-equiv-search", "sc_check"),
            ("sc-equiv-search", "sc_sat"),
            ("sc-equiv-search", "sc_kernel"),
            ("sc-equiv-model", "sc_io"),
            ("sc-equiv-model", "sc_db"),
            ("sc-equiv-rtl", "sc_frontend"),
            ("sc-equiv-model", "sc_bit"),
        ] {
            for text in [
                format!("use {name} as x;"),
                format!("use ::{name} as x;"),
                format!("use {{{name} as x}};"),
                format!("extern crate {name} as x;"),
                format!("use {name}::*;"),
                format!("use {name}::{{self}};"),
            ] {
                assert_eq!(bans(krate, &text).len(), 1, "{krate}: {text}");
            }
        }
    }

    #[test]
    fn module_imports_are_hits() {
        // A module that only leads to an allowed path is not an allowed path: its uses could
        // not be told from the uses of another module of the same name.
        for (text, want) in [
            ("use sc_io::verilog;", "`sc_io::verilog`"),
            ("use sc_io::{verilog, liberty};", "`sc_io::verilog`"),
            (
                "use sc_io::verilog::{self, read};",
                "is not an allowed path",
            ),
            ("use sc_io::verilog as v;", "`sc_io::verilog`"),
            ("use sc_io::liberty as lib;", "`sc_io::liberty`"),
            ("use sc_io::verilog::*;", "is not an allowed path"),
            ("use sc_io::*;", "is not an allowed path"),
            ("use sc_io as io;", "is used without a path"),
        ] {
            let v = bans("sc-equiv-model", text);
            assert!(!v.is_empty(), "{text}");
            assert!(v.iter().any(|m| m.contains(want)), "{text}: {v:?}");
        }
        let v = bans("sc-equiv-model", "use sc_io::{verilog, liberty};");
        assert_eq!(v.len(), 2, "{v:?}");
        // Spelled out, the same items are allowed.
        none(
            "sc-equiv-model",
            &[
                "use sc_io::verilog::read;",
                "use sc_io::verilog::read::read;",
                "use sc_io::verilog::{Netlist, Module, model::Instance};",
                "use sc_io::verilog::model::Netlist;",
                "use sc_io::liberty::expr::Expr;",
                "use sc_io::liberty::{read, Library};",
                "use sc_io::{Span, liberty::model};",
                "let n = sc_io::verilog::read(src);",
            ],
        );
    }

    #[test]
    fn sc_io_paths_are_the_readers_and_their_models() {
        each_hits(
            "sc-equiv-model",
            &[
                "use sc_io::verilog::load;",
                "let d = sc_io::verilog::load(src, &mut db);",
                "use sc_io::verilog::load::load;",
                "use sc_io::verilog::{read, load};",
                "use sc_io::{verilog::load};",
                "use sc_io::verilog::LoadSummary;",
                "use sc_io::verilog::write::write;",
                "use sc_io::verilog::write_counted;",
                "use sc_io::verilog::scan::Token;",
                "use sc_io::def::read;",
                "use sc_io::lef::read;",
                "use sc_io::sdc::read;",
                "use sc_io::spef::write;",
                "use sc_io::bookshelf::load;",
                "use sc_io::liberty::Expr;",
                "use sc_io::liberty::CONSTRUCTS;",
                "use sc_io::glob::matches;",
                "use sc_io::testdata::X;",
            ],
        );
        for root_item in [
            "codes", "CODES", "IO0001", "IO0002", "coverage", "fuzz", "num",
        ] {
            let text = format!("use sc_io::{root_item};");
            assert_eq!(bans("sc-equiv-model", &text).len(), 1, "{text}");
        }
    }

    #[test]
    fn sc_db_paths_are_the_read_api() {
        each_hits(
            "sc-equiv-model",
            &[
                "use sc_db::flatten::flatten;",
                "use sc_db::{unflatten, Design};",
                "let x = sc_db::uniquify(d);",
                "use sc_db::Txn;",
                "use sc_db::Db;",
                "use sc_db::{Design, Txn};",
                "use sc_db::txn::Txn;",
                "use sc_db::journal::Op;",
                "use sc_db::journal;",
                "use sc_db::unflatten_db;",
                "use sc_db::flatten::unflatten_db;",
                "use sc_db::library::Function;",
                "use sc_db::library;",
                "use sc_db::library::{Aig, Cell};",
                "use sc_db::library::model::{Function, Aig};",
                "use sc_db::{library::{Function}, Design};",
                "use sc_db::library::*;",
                "use sc_db::uniquify::uniquify;",
                "use sc_db::{self, Column};",
                "use sc_db::Snapshot;",
                "let t: sc_db::Txn<'_>;",
            ],
        );
        none(
            "sc-equiv-model",
            &[
                "use sc_db::Design;",
                "use sc_db::{Design, design::Design};",
                "use sc_db::view::NetView;",
                "use sc_db::tables::NetTable;",
            ],
        );
        for text in ["use sc_db::flattened::X;", "use sc_db::Designs;"] {
            assert_eq!(bans("sc-equiv-model", text).len(), 1, "{text}");
        }
        // Two items of a list are two hits.
        assert_eq!(bans("sc-equiv-model", "use sc_db::{Db, Txn};").len(), 2);
    }

    #[test]
    fn sc_check_paths_are_the_patterns() {
        each_hits(
            "sc-equiv-search",
            &[
                "use sc_check::OutStatus;",
                "use sc_check::{patterns, check_comb};",
                "let s = sc_check::check_comb(a, b);",
                "use sc_check::sweep::{check_comb, OutStatus};",
                "use sc_check::sweep;",
                "use sc_check::{CheckOpts, CheckReport};",
                "use sc_check::{Values, simulate};",
                "use sc_check::sim::simulate;",
                "use sc_check::cnf::Encoder;",
                "use sc_check::Encoder;",
                "use sc_check::{Cut, comb_cut};",
                "use sc_check::*;",
            ],
        );
        none(
            "sc-equiv-search",
            &[
                "use sc_check::patterns::Patterns;",
                "use sc_check::{patterns, Patterns};",
                "let p = sc_check::patterns(a, b);",
            ],
        );
    }

    #[test]
    fn sc_sat_and_sc_kernel_paths_are_the_interfaces() {
        each_hits(
            "sc-equiv-search",
            &[
                "use sc_sat::benchset::Set;",
                "use sc_sat::benchset;",
                "use sc_sat::batsat_backend::BatSolver;",
                "use sc_sat::BatSolver;",
                "use sc_sat::CODES;",
                "use sc_sat::codes::SAT0001;",
                "use sc_sat::{SatSolver, BatSolver};",
                "use sc_kernel::sort_by;",
                "use sc_kernel::commit::commit_round;",
                "use sc_kernel::{Rng, philox4x32_10};",
                "use sc_kernel::backend::select_backend;",
                "use sc_kernel::{tree_reduce, GRAIN};",
                "use sc_kernel::Csr;",
                "use sc_kernel::view::View;",
            ],
        );
        none(
            "sc-equiv-search",
            &[
                "use sc_sat::{SatSolver, Budget, SatResult, Lit, Var, Model};",
                "use sc_sat::solver::SatSolver;",
                "use sc_sat::types::Lit;",
                "use sc_kernel::{Job, Progress, Ctx, Env, TaskKey, guard};",
                "use sc_kernel::job::Job;",
                "use sc_kernel::ctx::Ctx;",
            ],
        );
    }

    #[test]
    fn the_frontend_and_the_bit_ir_have_no_path() {
        for krate in [
            "sc-equiv",
            "sc-equiv-rtl",
            "sc-equiv-model",
            "sc-equiv-search",
        ] {
            for text in [
                "use sc_frontend::exchange::bundle::SlangOptions;",
                "let o = sc_frontend::knobs::slang_options(v);",
                "use sc_frontend::{rtl::Rtl};",
                "use sc_bit::BitIr;",
                "use sc_bit::verify::verify;",
            ] {
                assert_eq!(bans(krate, text).len(), 1, "{krate}: {text}");
            }
        }
        // The shared home of the request is not the frontend.
        none(
            "sc-equiv-rtl",
            &[
                "use sc_slang::{SlangOptions, request};",
                "use sc_frontend_x::X;",
            ],
        );
        // Not in a test either. A direct `sc_bit` is a path hit and a name hit.
        let v = scan("sc-equiv-rtl", "tests/a.rs", "use sc_frontend::X;");
        assert!(
            v.iter().any(|s| s.contains("is not an allowed path")),
            "{v:?}"
        );
        let v = scan("sc-equiv-search", "src/a.rs", "use sc_bit::BitIr;");
        assert_eq!(v.len(), 2, "{v:?}");
        assert!(
            v.iter()
                .any(|s| s.contains("is not a crate that sc-equiv-search may use")),
            "{v:?}"
        );
    }

    #[test]
    fn a_manifest_that_renames_a_crate_of_a_rule_fails() {
        for krate in [
            "sc-word",
            "sc-db",
            "sc-io",
            "sc-check",
            "sc-bit",
            "sc-frontend",
        ] {
            for renamed in [
                format!("w = {{ package = \"{krate}\", path = \"../{krate}\" }}"),
                format!("w = {{ path = \"../{krate}\" }}"),
                format!("[dependencies.w]\npackage = \"{krate}\"\n"),
                format!(
                    "[target.'cfg(unix)'.dev-dependencies]\nw = {{ package = \"{krate}\", version = \"0\" }}"
                ),
                format!("[dev-dependencies]\nw.package = \"{krate}\"\n"),
            ] {
                let text = if renamed.starts_with('[') {
                    renamed.clone()
                } else {
                    format!("[dependencies]\n{renamed}\n")
                };
                let v = scan("sc-equiv-word", "Cargo.toml", &text);
                assert!(
                    v.iter().any(|x| x.contains(&format!("renames `{krate}`"))),
                    "{text}: {v:?}"
                );
            }
        }
        // The plain name is not a rename.
        let v = scan(
            "sc-equiv-word",
            "Cargo.toml",
            "[dependencies]\nsc-word = { path = \"../sc-word\" }\n",
        );
        assert!(v.iter().all(|x| !x.contains("renames")), "{v:?}");
    }

    #[test]
    fn every_listed_path_of_every_rule_is_accepted() {
        let t = real();
        let iso = equiv(&t);
        assert!(iso.paths.len() >= 8);
        for (krate, rule) in &iso.paths {
            let name = krate.replace('-', "_");
            for entry in &rule.allow {
                let text = format!("use {name}::{entry};\nlet _ = {name}::{entry}::x;\n");
                assert_eq!(
                    bans("sc-equiv-model", &text),
                    Vec::<String>::new(),
                    "{text}"
                );
                // The entry is allowed as a prefix and not as a longer name.
                let longer = format!("use {name}::{entry}x;");
                assert_eq!(bans("sc-equiv-model", &longer).len(), 1, "{longer}");
                // Its parent is a module import or a glob: a hit.
                if let Some((parent, _)) = entry.rsplit_once("::") {
                    let text = format!("use {name}::{parent};");
                    assert_eq!(bans("sc-equiv-model", &text).len(), 1, "{text}");
                    let text = format!("use {name}::{parent}::*;");
                    assert_eq!(bans("sc-equiv-model", &text).len(), 1, "{text}");
                }
            }
            // The crate alone, a glob and a rename are hits for every rule.
            for text in [
                format!("use {name};"),
                format!("use {name} as x;"),
                format!("use {name}::*;"),
            ] {
                assert_eq!(bans("sc-equiv-model", &text).len(), 1, "{text}");
            }
        }
    }

    #[test]
    fn path_rules_name_workspace_crates_and_paths() {
        let mut t = real();
        t.isolated
            .get_mut("equiv")
            .unwrap_or_else(|| panic!("equiv"))
            .paths
            .get_mut("sc-word")
            .unwrap_or_else(|| panic!("sc-word"))
            .allow
            .push("text::".to_owned());
        let v = found(&t, &[]);
        assert_eq!(v.len(), 1, "{v:?}");
        assert!(
            v[0].contains("`text::` in [isolated.equiv.paths.sc-word] is not a path"),
            "{v:?}"
        );
        let mut t = real();
        t.isolated
            .get_mut("equiv")
            .unwrap_or_else(|| panic!("equiv"))
            .paths
            .insert(
                "sc-nope".to_owned(),
                PathRule {
                    allow: Vec::new(),
                    why: String::new(),
                },
            );
        let v = found(&t, &[]);
        assert_eq!(v.len(), 1, "{v:?}");
        assert!(
            v[0].contains("sc-nope in [isolated.equiv] is not a workspace crate"),
            "{v:?}"
        );
    }

    #[test]
    fn use_trees_are_expanded() {
        let leaves = |text: &str| -> Vec<String> {
            let mut v = Vec::new();
            use_tree(text, 0, &[], 0, &mut v);
            v.into_iter()
                .map(|(p, a)| match a {
                    Some(a) => format!("{} as {a}", p.join("::")),
                    None => p.join("::"),
                })
                .collect()
        };
        assert_eq!(leaves("a::b;"), ["a::b"]);
        assert_eq!(
            leaves("{a, b::{c, d}, e::*, self};"),
            ["a", "b::c", "b::d", "e::*", "self"]
        );
        assert_eq!(leaves("a::f(1);"), ["a::f"]);
        assert_eq!(
            leaves("{a as b, c::d as e, self as f};"),
            ["a as b", "c::d as e", "self as f"]
        );
        assert_eq!(leaves("a as _;"), ["a as _"]);
        // `assume` is not `as`.
        assert_eq!(leaves("a assume;"), ["a"]);
        // An unclosed tree and a deep one never loop.
        assert_eq!(leaves("{a, ;"), ["a"]);
        assert_eq!(
            leaves(&format!("{}a", "{".repeat(40))),
            Vec::<String>::new()
        );
        assert_eq!(leaves(""), Vec::<String>::new());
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
        let text = "use sc_api::diag::Code;\nuse sc_core::x;\nuse sc_io::liberty::expr::Expr;\n\
                    use sc_aiger::Aig;\nuse sc_equiv_aig::Aig;\nuse sc_equiv::run;\n\
                    // crates/sc-equiv-model and sc-api\n";
        assert_eq!(
            scan("sc-equiv-model", "src/a.rs", text),
            Vec::<String>::new()
        );
        let text = "use sc_word::text::parse;\nuse sc_word::{WordIr, OpKind};\n";
        assert_eq!(
            scan("sc-equiv-word", "src/a.rs", text),
            Vec::<String>::new()
        );
        let text =
            "use sc_check::patterns::X;\nuse sc_sat::{SatSolver, Budget};\nuse sc_kernel::Job;\n";
        assert_eq!(
            scan("sc-equiv-search", "src/a.rs", text),
            Vec::<String>::new()
        );
        let text = "use sc_slang::{request, SlangOptions};\nuse sc_worker::Request;\n";
        assert_eq!(scan("sc-equiv-rtl", "src/a.rs", text), Vec::<String>::new());
    }

    #[test]
    fn in_group_matches_whole_name_segments() {
        let t = real();
        let iso = equiv(&t);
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
        let v = scan_workspace(dir.path(), &real());
        // The crate name and the path, both in `build.rs` and none in the other directory.
        assert_eq!(v.len(), 2, "{v:?}");
        assert!(
            v.iter()
                .all(|m| m.starts_with("crates/sc-equiv-model/build.rs:1:")),
            "{v:?}"
        );
    }

    #[test]
    fn workspace_passes() {
        let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("..");
        check(&root).unwrap_or_else(|e| panic!("{e}"));
    }
}
