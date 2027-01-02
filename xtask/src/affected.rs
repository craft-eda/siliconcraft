//! The selection of `cargo xtask ci --affected`: which workspace crates and which docs steps a
//! change needs.
//!
//! The changed files come from git. Each file maps to the crates that own it, then the
//! selection grows by the reverse dependency closure (every crate that depends on a selected
//! crate through a normal, build or dev edge) for the build and lint steps; the tests run for the
//! changed crates and their direct dependents. A change that can alter every build selects the
//! full run. The rules are in `xtask/AGENTS.md`; the code is a pure function of the changed
//! paths and the workspace, so the tests need no git history.

use std::collections::{BTreeMap, BTreeSet};
use std::path::{Component, Path, PathBuf};

use anyhow::{Context, Result};
use serde::Deserialize;

use crate::cmd;

/// The crates of the native workstation. Nothing else depends on them, and the default members
/// of the workspace leave them out.
pub const GUI_CRATES: [&str; 3] = ["sc-ui", "sc-render", "craft-ui-adapter"];

/// Files and folders whose change selects the full run: they change every build, the toolchain
/// or the CI itself.
const FULL_FILES: [&str; 9] = [
    "Cargo.toml",
    "Cargo.lock",
    "clippy.toml",
    "dev",
    "flake.nix",
    "flake.lock",
    "rust-toolchain",
    "rust-toolchain.toml",
    "rustfmt.toml",
];
const FULL_PREFIXES: [&str; 2] = ["nix/", ".cargo/"];
/// Files that decide how every test runs (the CI driver and its selection, the workflows): their
/// change builds and tests every headless crate. Other files of xtask only test xtask.
const TOOLING_FILES: [&str; 2] = ["xtask/src/ci.rs", "xtask/src/affected.rs"];
const TOOLING_PREFIXES: [&str; 1] = [".github/"];

/// The tool that runs the docs build, the guide and help examples and the coverage: its change
/// runs those steps besides its own tests.
const STACK_PREFIX: &str = "xtask-stack/";

/// The name `changed_files` gives a change of the root `Cargo.toml` that touches only package
/// metadata (licence, links, description, publishing): it changes no build.
pub const CARGO_TOML_METADATA: &str = "Cargo.toml (metadata only)";

/// The name `changed_files` gives a change of the root `Cargo.toml` that touches only package
/// metadata and the `members` and `default-members` lists of `[workspace]`: a crate that joins or
/// leaves brings its own manifest.
pub const CARGO_TOML_MEMBERS: &str = "Cargo.toml (workspace members)";

/// The start of the name `changed_files` gives a change of `Cargo.lock` that only adds or removes
/// workspace members or changes their dependency lists: the member names follow, separated by
/// `, `, and the name ends with `)`. `select` takes them as changed crates.
pub const LOCK_MEMBERS_PREFIX: &str = "Cargo.lock (workspace members: ";

/// The package keys that change no build.
const METADATA_KEYS: [&str; 11] = [
    "authors",
    "categories",
    "description",
    "documentation",
    "homepage",
    "keywords",
    "license",
    "license-file",
    "publish",
    "readme",
    "repository",
];

/// Files at the root that only the always-run checks read.
const TEXT_ONLY: [&str; 19] = [
    CARGO_TOML_METADATA,
    CARGO_TOML_MEMBERS,
    "CODE_OF_CONDUCT.md",
    "CONTRIBUTING.md",
    "SECURITY.md",
    "SUPPORT.md",
    "LICENSE",
    "NOTICE",
    "README.md",
    "AGENTS.md",
    "CLAUDE.md",
    "GLOSSARY.md",
    "PRODUCT.md",
    "THIRD_PARTY.md",
    "THIRD-PARTY-NOTICES",
    ".gitignore",
    ".gitattributes",
    "deny.toml",
    "taplo.toml",
];

/// Folders outside the crates whose files only the tests of xtask read (the pinned reference
/// designs, the worker sources, the fuzz inputs).
const XTASK_INPUT_PREFIXES: [&str; 3] = ["bench/", "workers/", "fuzz/"];

/// The recorded benchmark runs, which the docs generation reads.
const RESULTS_PREFIX: &str = "bench/results/";

/// The address of the store that holds the result files of the recorded runs: the docs
/// generation fetches them from there, so a new address changes what the docs build reads.
const RESULT_STORE_CONFIG: &str = "bench/result-store.toml";

/// The goals file of the project, which the docs generation puts into `benchmarks.json`.
const PPA_GOALS: &str = "bench/reference/ppa-goals.toml";

/// The config of the prose checks, run by the docs build.
const VALE_CONFIG: &str = ".vale.ini";

/// The folder of the runnable guide pages.
const GUIDE_PREFIX: &str = "docs/site/src/content/docs/guide/";

/// The files of the example kit (`xtask/src/kit.rs`): the guide examples run in the kit, and
/// the tests of `xtask` read them.
const KIT_PREFIX: &str = "example-kit/";

/// The crate whose command registry the generated reference pages, the guide examples and the
/// help examples print.
const CLI_CRATE: &str = "craft-cli";

/// The package of the program (`main` of `craft-cli`): the process tests of the command line are
/// here, so a change of `CLI_CRATE` tests it too.
const PROGRAM_CRATE: &str = "siliconcraft";

/// One workspace package.
#[derive(Debug, Clone)]
pub struct Package {
    pub name: String,
    /// The folder of the package, relative to the repository root, with `/`.
    pub dir: String,
    /// The workspace packages it depends on (normal and build edges).
    pub deps: Vec<String>,
    /// The workspace packages that only its own tests depend on (dev edges that no normal or
    /// build edge repeats). Cargo never builds the dev-dependencies of a dependency.
    pub dev_deps: Vec<String>,
}

#[derive(Debug, Clone, Default)]
pub struct Workspace {
    pub packages: Vec<Package>,
    /// Files outside a package folder that a package includes with `include_str!` or
    /// `include_bytes!`: the path relative to the root and the package.
    pub external_inputs: Vec<(String, String)>,
}

/// What a change needs.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Selection {
    /// Why the run is full; empty when it is not.
    pub full: Vec<String>,
    /// The crates the changed paths map to (their own files changed); every crate when full.
    pub changed: BTreeSet<String>,
    /// The crates whose tests run: the changed crates and their direct dependents; the same as
    /// `crates` when full and for a tooling change.
    pub tested: BTreeSet<String>,
    /// The crates to build, lint and document: the changed crates with the reverse dependency
    /// closure; every crate when full.
    pub crates: BTreeSet<String>,
    /// The docs build runs.
    pub docs: bool,
    /// The guide examples run.
    pub guide: bool,
    /// The help examples run.
    pub help: bool,
}

impl Selection {
    pub fn is_full(&self) -> bool {
        !self.full.is_empty()
    }
}

/// The crates that depend on `seeds`, directly or not, and the seeds themselves.
///
/// Cargo never builds the dev-dependencies of a dependency, so a dev edge selects the package
/// that owns it (its tests run) and goes no further: the dependents of that package see
/// unchanged code.
pub fn closure(ws: &Workspace, seeds: &BTreeSet<String>) -> BTreeSet<String> {
    reach(ws, seeds, true)
}

/// The seeds and the crates one edge above them (a normal, build or dev edge).
pub fn direct(ws: &Workspace, seeds: &BTreeSet<String>) -> BTreeSet<String> {
    reach(ws, seeds, false)
}

fn reach(ws: &Workspace, seeds: &BTreeSet<String>, transitive: bool) -> BTreeSet<String> {
    let mut dependents: BTreeMap<&str, Vec<&str>> = BTreeMap::new();
    let mut dev_dependents: BTreeMap<&str, Vec<&str>> = BTreeMap::new();
    for p in &ws.packages {
        for d in &p.deps {
            dependents.entry(d.as_str()).or_default().push(&p.name);
        }
        for d in &p.dev_deps {
            dev_dependents.entry(d.as_str()).or_default().push(&p.name);
        }
    }
    let mut out = seeds.clone();
    let mut todo: Vec<&str> = seeds.iter().map(String::as_str).collect();
    while let Some(c) = todo.pop() {
        for &d in dependents.get(c).map_or(&[][..], Vec::as_slice) {
            if out.insert(d.to_owned()) && transitive {
                todo.push(d);
            }
        }
        for &d in dev_dependents.get(c).map_or(&[][..], Vec::as_slice) {
            out.insert(d.to_owned());
        }
    }
    out
}

/// The package whose folder holds `path` (the longest folder wins).
fn owner<'a>(ws: &'a Workspace, path: &str) -> Option<&'a Package> {
    ws.packages
        .iter()
        .filter(|p| {
            path.strip_prefix(p.dir.as_str())
                .is_some_and(|r| r.starts_with('/'))
        })
        .max_by_key(|p| p.dir.len())
}

/// The file behind a name that `changed_files` gives to a local change of `Cargo.toml` or
/// `Cargo.lock`: a crate that includes the real file as an external input needs the change.
fn real_file(f: &str) -> &str {
    if f == CARGO_TOML_METADATA || f == CARGO_TOML_MEMBERS {
        "Cargo.toml"
    } else if f.starts_with(LOCK_MEMBERS_PREFIX) {
        "Cargo.lock"
    } else {
        f
    }
}

/// The selection for the changed files (paths relative to the root, with `/`).
pub fn select(ws: &Workspace, changed: &[String]) -> Selection {
    let mut full = Vec::new();
    let mut seeds = BTreeSet::new();
    let mut docs = false;
    let mut guide = false;
    let mut tooling = false;
    let mut stack = false;
    let has = |name: &str| ws.packages.iter().any(|p| p.name == name);
    for f in changed {
        let real = real_file(f);
        if let Some(names) = f
            .strip_prefix(LOCK_MEMBERS_PREFIX)
            .and_then(|r| r.strip_suffix(')'))
        {
            seeds.extend(names.split(", ").filter(|n| has(n)).map(str::to_owned));
        }
        if FULL_FILES.contains(&f.as_str()) || FULL_PREFIXES.iter().any(|p| f.starts_with(p)) {
            full.push(format!("{f} changes every build"));
            continue;
        }
        let mut mapped = TOOLING_FILES.contains(&f.as_str())
            || TOOLING_PREFIXES.iter().any(|p| f.starts_with(p));
        tooling |= mapped;
        stack |= f.starts_with(STACK_PREFIX);
        if let Some(p) = owner(ws, f) {
            seeds.insert(p.name.clone());
            mapped = true;
        }
        for (_, krate) in ws.external_inputs.iter().filter(|(p, _)| p == real) {
            seeds.insert(krate.clone());
            mapped = true;
        }
        if f.starts_with("docs/") {
            docs = true;
            guide |= f.starts_with(GUIDE_PREFIX);
            mapped = true;
        }
        if f.starts_with(KIT_PREFIX) {
            guide = true;
            if has("xtask") {
                seeds.insert("xtask".to_owned());
            }
            mapped = true;
        }
        if f == VALE_CONFIG {
            // The prose checks of the docs build read it.
            docs = true;
            mapped = true;
        }
        if f.starts_with(RESULTS_PREFIX) || f == RESULT_STORE_CONFIG || f == PPA_GOALS {
            // `docs` writes `benchmarks.json` from the recorded runs.
            docs = true;
        }
        if XTASK_INPUT_PREFIXES.iter().any(|p| f.starts_with(p)) && has("xtask-stack") {
            seeds.insert("xtask-stack".to_owned());
            mapped = true;
        }
        if TEXT_ONLY.contains(&f.as_str()) || f.starts_with(LOCK_MEMBERS_PREFIX) {
            mapped = true;
        }
        if !mapped {
            full.push(format!("{f} belongs to no crate and no known input folder"));
        }
    }
    if !full.is_empty() {
        return full_selection(ws, full);
    }
    let mut crates = closure(ws, &seeds);
    let mut tested = direct(ws, &seeds);
    // `sc-ui` depends on `sc-server` (dev-dependency), which serves JSON from `sc-app` and
    // `sc-cmd-view` without sharing Rust DTO types; run `sc-ui` wire/session tests whenever
    // either changes.
    if (seeds.contains("sc-app") || seeds.contains("sc-cmd-view")) && crates.contains("sc-ui") {
        tested.insert("sc-ui".to_owned());
    }
    if tooling {
        crates.extend(
            ws.packages
                .iter()
                .filter(|p| !GUI_CRATES.contains(&p.name.as_str()))
                .map(|p| p.name.clone()),
        );
        tested.clone_from(&crates);
    }
    let cli = crates.contains(CLI_CRATE) || crates.contains(PROGRAM_CRATE);
    Selection {
        full,
        changed: seeds,
        tested,
        crates,
        docs: docs || cli || tooling || stack,
        guide: guide || cli || tooling || stack,
        help: cli || tooling || stack,
    }
}

/// The selection of the quick gate: only the crates that own a changed file are tested (`tested`
/// is `changed`; no dependents). A file that would make the run full (`Cargo.lock`, the toolchain,
/// a path of no crate) widens nothing: the gate checks and lints the whole workspace anyway and
/// the nightly full run is the net for it. The guide, help and docs flags stay off, the gate
/// does not run those steps.
pub fn quick_select(ws: &Workspace, changed: &[String]) -> Selection {
    let own: Vec<String> = changed
        .iter()
        .filter(|f| !select(ws, std::slice::from_ref(*f)).is_full())
        .cloned()
        .collect();
    let mut sel = select(ws, &own);
    sel.tested.clone_from(&sel.changed);
    // The process tests of the command line are in the program package, which no other crate
    // pulls in as a dependent, so a change of the command line tests it by name.
    if sel.changed.contains(CLI_CRATE) && ws.packages.iter().any(|p| p.name == PROGRAM_CRATE) {
        sel.tested.insert(PROGRAM_CRATE.to_owned());
    }
    sel.docs = false;
    sel.guide = false;
    sel.help = false;
    sel
}

/// The selection of the full run.
pub fn full_selection(ws: &Workspace, why: Vec<String>) -> Selection {
    let all: BTreeSet<String> = ws.packages.iter().map(|p| p.name.clone()).collect();
    Selection {
        full: why,
        changed: all.clone(),
        tested: all.clone(),
        crates: all,
        docs: true,
        guide: true,
        help: true,
    }
}

#[derive(Deserialize)]
struct Metadata {
    packages: Vec<MetaPackage>,
    workspace_members: Vec<String>,
}

#[derive(Deserialize)]
struct MetaPackage {
    id: String,
    name: String,
    manifest_path: String,
    dependencies: Vec<MetaDependency>,
}

#[derive(Deserialize)]
struct MetaDependency {
    name: String,
    /// `null` for a normal edge, `"dev"` or `"build"`.
    kind: Option<String>,
}

/// Reads the workspace: packages, edges and the files the packages include from outside their
/// folder.
pub fn load(root: &Path) -> Result<Workspace> {
    let json = cmd::output(
        "cargo",
        &["metadata", "--format-version", "1", "--no-deps", "--locked"],
    )?;
    let meta: Metadata = serde_json::from_str(&json).context("invalid cargo metadata")?;
    let mut ws = from_metadata(root, &meta);
    for p in &ws.packages.clone() {
        let dir = root.join(&p.dir);
        let mut files = Vec::new();
        rust_files(&dir, &mut files);
        for file in files {
            let text = std::fs::read_to_string(&file).unwrap_or_default();
            for lit in included_paths(&text) {
                let abs = normalise(&file.parent().unwrap_or(&dir).join(lit));
                let Ok(rel) = abs.strip_prefix(root) else {
                    continue;
                };
                let rel = rel.to_string_lossy().replace('\\', "/");
                if owner_of(&ws, &rel).is_none_or(|o| o != p.name) {
                    ws.external_inputs.push((rel, p.name.clone()));
                }
            }
        }
    }
    ws.external_inputs.sort();
    ws.external_inputs.dedup();
    Ok(ws)
}

fn owner_of(ws: &Workspace, path: &str) -> Option<String> {
    owner(ws, path).map(|p| p.name.clone())
}

fn from_metadata(root: &Path, meta: &Metadata) -> Workspace {
    let members: BTreeSet<&str> = meta.workspace_members.iter().map(String::as_str).collect();
    let names: BTreeSet<&str> = meta
        .packages
        .iter()
        .filter(|p| members.contains(p.id.as_str()))
        .map(|p| p.name.as_str())
        .collect();
    let packages = meta
        .packages
        .iter()
        .filter(|p| members.contains(p.id.as_str()))
        .map(|p| {
            let manifest = Path::new(&p.manifest_path);
            let dir = manifest
                .parent()
                .and_then(|d| d.strip_prefix(root).ok())
                .map(|d| d.to_string_lossy().replace('\\', "/"))
                .unwrap_or_default();
            let edges = |dev: bool| -> BTreeSet<String> {
                p.dependencies
                    .iter()
                    .filter(|d| (d.kind.as_deref() == Some("dev")) == dev)
                    .map(|d| d.name.as_str())
                    .filter(|d| names.contains(d) && *d != p.name)
                    .map(str::to_owned)
                    .collect()
            };
            let deps = edges(false);
            let dev_deps = edges(true).difference(&deps).cloned().collect();
            let deps = deps.into_iter().collect();
            Package {
                name: p.name.clone(),
                dir,
                deps,
                dev_deps,
            }
        })
        .collect();
    Workspace {
        packages,
        external_inputs: Vec::new(),
    }
}

/// The `.rs` files below `dir`, without build output and hidden folders.
fn rust_files(dir: &Path, out: &mut Vec<PathBuf>) {
    let Ok(entries) = std::fs::read_dir(dir) else {
        return;
    };
    for e in entries.flatten() {
        let path = e.path();
        let name = e.file_name();
        let name = name.to_string_lossy();
        if path.is_dir() {
            if name != "target" && !name.starts_with('.') {
                rust_files(&path, out);
            }
        } else if path.extension().is_some_and(|x| x == "rs") {
            out.push(path);
        }
    }
}

/// The string literals of `include_str!("…")` and `include_bytes!("…")` in `text`.
fn included_paths(text: &str) -> Vec<&str> {
    let mut out = Vec::new();
    for mac in ["include_str!(", "include_bytes!("] {
        let mut rest = text;
        while let Some(i) = rest.find(mac) {
            rest = &rest[i + mac.len()..];
            let Some(arg) = rest.trim_start().strip_prefix('"') else {
                continue;
            };
            if let Some(end) = arg.find('"') {
                out.push(&arg[..end]);
            }
        }
    }
    out
}

/// `path` without `.` and `..` components, without touching the file system.
fn normalise(path: &Path) -> PathBuf {
    let mut out = PathBuf::new();
    for c in path.components() {
        match c {
            Component::ParentDir => {
                out.pop();
            }
            Component::CurDir => {}
            other => out.push(other),
        }
    }
    out
}

/// The files that changed since `base` (a commit, or the merge base of it and HEAD), including
/// the working tree and untracked files; paths relative to the root. Renames list both names.
pub fn changed_files(base: &str, ws: &Workspace) -> Result<Vec<String>> {
    let mut out = BTreeSet::new();
    let root_manifest = || -> Option<&'static str> {
        let old = cmd::output("git", &["show", &format!("{base}:Cargo.toml")]).ok()?;
        let new = std::fs::read_to_string("Cargo.toml").ok()?;
        manifest_change(&old, &new)
    };
    for args in [
        vec!["diff", "--name-only", "--no-renames", base],
        vec!["ls-files", "--others", "--exclude-standard"],
    ] {
        for line in cmd::output("git", &args)?.lines() {
            if !line.is_empty() {
                out.insert(line.to_owned());
            }
        }
    }
    if out.contains("Cargo.lock") {
        let old = cmd::output("git", &["show", &format!("{base}:Cargo.lock")]);
        let new = std::fs::read_to_string("Cargo.lock");
        if let (Ok(o), Ok(n)) = (old, new)
            && let Some(members) = lock_members_only(&o, &n, &|name, removed| {
                if removed {
                    removed_member(base, name)
                } else {
                    ws.packages.iter().any(|p| p.name == name)
                }
            })
        {
            out.remove("Cargo.lock");
            out.insert(format!("{LOCK_MEMBERS_PREFIX}{})", members.join(", ")));
        }
    }
    if out.contains("Cargo.toml")
        && let Some(label) = root_manifest()
    {
        out.remove("Cargo.toml");
        out.insert(label.to_owned());
    }
    Ok(out.into_iter().collect())
}

/// Whether the package `name`, absent from the current lock, was a workspace member at `base`:
/// a manifest of that package name that no `exclude` entry of the root manifest covers. A package
/// that cannot be found is no member.
fn removed_member(base: &str, name: &str) -> bool {
    let root = cmd::output("git", &["show", &format!("{base}:Cargo.toml")]).unwrap_or_default();
    let excluded: Vec<String> = root
        .parse::<toml::Table>()
        .ok()
        .and_then(|t| {
            let list = t.get("workspace")?.get("exclude")?.as_array()?.clone();
            Some(
                list.iter()
                    .filter_map(|v| v.as_str().map(str::to_owned))
                    .collect(),
            )
        })
        .unwrap_or_default();
    let pattern = format!("^name = \"{name}\"$");
    let Ok(hits) = cmd::output(
        "git",
        &[
            "grep",
            "-l",
            "-E",
            "-e",
            &pattern,
            base,
            "--",
            "*Cargo.toml",
        ],
    ) else {
        return false;
    };
    hits.lines().any(|line| {
        let path = line.strip_prefix(&format!("{base}:")).unwrap_or(line);
        if excluded.iter().any(|e| path.starts_with(&format!("{e}/"))) {
            return false;
        }
        let Ok(text) = cmd::output("git", &["show", &format!("{base}:{path}")]) else {
            return false;
        };
        text.parse::<toml::Table>()
            .ok()
            .and_then(|t| t.get("package")?.get("name")?.as_str().map(|n| n == name))
            .unwrap_or(false)
    })
}

/// The workspace members that two versions of `Cargo.lock` differ in, when that is all they differ
/// in: a package without `source` that `is_member` accepts is added or removed (`removed` is
/// true when it is only in the old lock), or its `dependencies` list changed. A package without
/// `source` is not always a member (the excluded `third-party` packages are path packages too).
/// `None` when any package with a `source` (registry or git) is added, removed or changed, when
/// a changed package is no member, when two packages share a name and version, when any other
/// field differs, or when a text cannot be read.
pub fn lock_members_only(
    old: &str,
    new: &str,
    is_member: &dyn Fn(&str, bool) -> bool,
) -> Option<Vec<String>> {
    type Pkgs = BTreeMap<(String, String), toml::Table>;
    fn read(text: &str) -> Option<(toml::Table, Pkgs)> {
        let mut t: toml::Table = text.parse().ok()?;
        let list = match t.remove("package") {
            Some(toml::Value::Array(a)) => a,
            Some(_) => return None,
            None => Vec::new(),
        };
        let mut pkgs = Pkgs::new();
        for p in list {
            let toml::Value::Table(p) = p else {
                return None;
            };
            let name = p.get("name")?.as_str()?.to_owned();
            let version = p.get("version")?.as_str()?.to_owned();
            // The same name and version twice (registry and path, say) cannot be told apart.
            if pkgs.insert((name, version), p).is_some() {
                return None;
            }
        }
        Some((t, pkgs))
    }
    let (old_top, old) = read(old)?;
    let (new_top, new) = read(new)?;
    if old_top != new_top {
        return None;
    }
    let mut names = BTreeSet::new();
    for key in old.keys().chain(new.keys()) {
        let (a, b) = (old.get(key), new.get(key));
        if a == b {
            continue;
        }
        if a.into_iter().chain(b).any(|p| p.contains_key("source")) {
            return None;
        }
        if let (Some(a), Some(b)) = (a, b) {
            let strip = |p: &toml::Table| {
                let mut p = p.clone();
                p.remove("dependencies");
                p
            };
            if strip(a) != strip(b) {
                return None;
            }
        }
        if !is_member(&key.0, b.is_none()) {
            return None;
        }
        names.insert(key.0.clone());
    }
    Some(names.into_iter().collect())
}

/// How two versions of the root manifest differ, when no build changes: only in package metadata
/// ([`CARGO_TOML_METADATA`]), or also in the `members` and `default-members` lists of
/// `[workspace]` ([`CARGO_TOML_MEMBERS`]; a crate that joins or leaves brings its own manifest).
/// `None` for any other difference or a text that is not TOML.
pub fn manifest_change(old: &str, new: &str) -> Option<&'static str> {
    if strip_manifest(old, false)? == strip_manifest(new, false)? {
        Some(CARGO_TOML_METADATA)
    } else if strip_manifest(old, true)? == strip_manifest(new, true)? {
        Some(CARGO_TOML_MEMBERS)
    } else {
        None
    }
}

fn strip_manifest(text: &str, members: bool) -> Option<toml::Table> {
    let mut t: toml::Table = text.parse().ok()?;
    if let Some(table) = t.get_mut("package").and_then(|p| p.as_table_mut()) {
        for k in METADATA_KEYS {
            table.remove(k);
        }
    }
    if let Some(ws) = t.get_mut("workspace").and_then(|w| w.as_table_mut()) {
        if let Some(pkg) = ws.get_mut("package").and_then(|p| p.as_table_mut()) {
            for k in METADATA_KEYS {
                pkg.remove(k);
            }
        }
        if members {
            ws.remove("members");
            ws.remove("default-members");
        }
    }
    Some(t)
}

/// The commit to diff against: the merge base of `base` (default `origin/main`) and HEAD, or
/// `None` when it cannot be found (no such ref, or a shallow clone without it).
pub fn resolve_base(base: Option<&str>) -> Option<String> {
    let base = base.unwrap_or("origin/main");
    if base.bytes().all(|b| b == b'0') {
        return None;
    }
    let sha = cmd::output("git", &["merge-base", base, "HEAD"]).ok()?;
    let sha = sha.trim();
    (!sha.is_empty()).then(|| sha.to_owned())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn pkg(name: &str, dir: &str, deps: &[&str]) -> Package {
        Package {
            name: name.to_owned(),
            dir: dir.to_owned(),
            deps: deps.iter().map(|d| (*d).to_owned()).collect(),
            dev_deps: Vec::new(),
        }
    }

    fn pkg_dev(name: &str, dir: &str, deps: &[&str], dev: &[&str]) -> Package {
        Package {
            dev_deps: dev.iter().map(|d| (*d).to_owned()).collect(),
            ..pkg(name, dir, deps)
        }
    }

    /// word <- app <- cli <- xtask-stack; word <- fmt; ui <- render; ui alone at the top.
    fn small() -> Workspace {
        Workspace {
            packages: vec![
                pkg("craft-word", "crates/craft-word", &[]),
                pkg("sc-app", "crates/sc-app", &["craft-word"]),
                pkg("craft-cli", "crates/craft-cli", &["sc-app"]),
                pkg("sc-fmt", "crates/sc-fmt", &["craft-word"]),
                pkg("sc-render", "crates/sc-render", &[]),
                pkg("sc-ui", "crates/sc-ui", &["sc-render"]),
                pkg("xtask-stack", "xtask-stack", &["craft-cli"]),
            ],
            external_inputs: vec![(
                "docs/site/src/content/docs/formats/word-text.md".to_owned(),
                "craft-word".to_owned(),
            )],
        }
    }

    fn sel(ws: &Workspace, files: &[&str]) -> Selection {
        select(
            ws,
            &files.iter().map(|f| (*f).to_owned()).collect::<Vec<_>>(),
        )
    }

    fn names(s: &Selection) -> Vec<&str> {
        s.crates.iter().map(String::as_str).collect()
    }

    #[test]
    fn the_closure_adds_every_dependent_and_only_dependents() {
        let ws = small();
        let s = sel(&ws, &["crates/craft-word/src/lib.rs"]);
        assert_eq!(
            names(&s),
            ["craft-cli", "craft-word", "sc-app", "sc-fmt", "xtask-stack"]
        );
        assert!(!s.is_full());
        // A leaf selects itself only; the middle of the chain selects the chain above it.
        assert_eq!(names(&sel(&ws, &["crates/sc-fmt/src/a.rs"])), ["sc-fmt"]);
        assert_eq!(
            names(&sel(&ws, &["crates/sc-app/Cargo.toml"])),
            ["craft-cli", "sc-app", "xtask-stack"]
        );
    }

    #[test]
    fn a_dev_dependency_selects_its_package_and_nothing_above_it() {
        // lib has data as a dev-dependency; equiv uses lib normally.
        let ws = Workspace {
            packages: vec![
                pkg("data", "crates/data", &[]),
                pkg_dev("lib", "crates/lib", &[], &["data"]),
                pkg("equiv", "crates/equiv", &["lib"]),
                pkg_dev("io", "crates/io", &[], &["data"]),
                pkg("app", "crates/app", &["io"]),
            ],
            external_inputs: Vec::new(),
        };
        // The tests of lib and io run, but their code is unchanged, so equiv and app are not
        // selected.
        assert_eq!(
            names(&sel(&ws, &["crates/data/src/lib.rs"])),
            ["data", "io", "lib"]
        );
        // A normal edge still goes all the way up.
        assert_eq!(names(&sel(&ws, &["crates/io/src/lib.rs"])), ["app", "io"]);
        assert_eq!(
            names(&sel(&ws, &["crates/lib/tests/it/a.rs"])),
            ["equiv", "lib"]
        );
    }

    fn metadata_only(old: &str, new: &str) -> bool {
        manifest_change(old, new) == Some(CARGO_TOML_METADATA)
    }

    /// Every package is a member, whether present or removed.
    fn any(_: &str, _: bool) -> bool {
        true
    }

    fn lock(pkgs: &[&str]) -> String {
        format!("version = 4\n{}", pkgs.join("\n"))
    }

    const REG: &str = "[[package]]\nname = \"serde\"\nversion = \"1.0.0\"\nsource = \"registry+x\"\nchecksum = \"aa\"\n";

    fn member(name: &str, deps: &[&str]) -> String {
        let d: Vec<String> = deps.iter().map(|d| format!("\"{d}\"")).collect();
        format!(
            "[[package]]\nname = \"{name}\"\nversion = \"0.1.0\"\ndependencies = [{}]\n",
            d.join(", ")
        )
    }

    #[test]
    fn the_pseudo_entries_still_select_the_crates_that_include_the_real_files() {
        // xtask includes the root manifest (the default-members test) and the lock.
        let ws = Workspace {
            packages: vec![
                pkg("craft-word", "crates/craft-word", &[]),
                pkg("xtask", "xtask", &[]),
            ],
            external_inputs: vec![
                ("Cargo.toml".to_owned(), "xtask".to_owned()),
                ("Cargo.lock".to_owned(), "xtask".to_owned()),
            ],
        };
        let lock = format!("{LOCK_MEMBERS_PREFIX}craft-word)");
        for f in [CARGO_TOML_MEMBERS, CARGO_TOML_METADATA, lock.as_str()] {
            let s = sel(&ws, &[f]);
            assert!(!s.is_full(), "{f}");
            assert!(s.changed.contains("xtask"), "{f}");
        }
        let s = sel(&ws, &[CARGO_TOML_MEMBERS, &lock]);
        assert_eq!(names(&s), ["craft-word", "xtask"]);
    }

    #[test]
    fn a_lock_that_adds_a_member_names_it() {
        let old = lock(&[&member("craft-word", &[])]);
        let new = lock(&[
            &member("sc-new", &["craft-word"]),
            &member("craft-word", &[]),
        ]);
        assert_eq!(
            lock_members_only(&old, &new, &any),
            Some(vec!["sc-new".into()])
        );
        // The selection takes the name as a changed crate and adds its dependents.
        let ws = Workspace {
            packages: vec![
                pkg("craft-word", "crates/craft-word", &[]),
                pkg("sc-new", "crates/sc-new", &["craft-word"]),
                pkg("sc-top", "crates/sc-top", &["sc-new"]),
            ],
            external_inputs: Vec::new(),
        };
        let s = sel(&ws, &[&format!("{LOCK_MEMBERS_PREFIX}sc-new)")]);
        assert!(!s.is_full());
        assert_eq!(names(&s), ["sc-new", "sc-top"]);
    }

    #[test]
    fn a_lock_that_changes_a_member_dependency_list_names_the_member() {
        let old = lock(&[&member("sc-app", &[]), &member("craft-word", &[])]);
        let new = lock(&[
            &member("sc-app", &["craft-word"]),
            &member("craft-word", &[]),
        ]);
        assert_eq!(
            lock_members_only(&old, &new, &any),
            Some(vec!["sc-app".into()])
        );
        let ws = small();
        let s = sel(&ws, &[&format!("{LOCK_MEMBERS_PREFIX}sc-app)")]);
        assert_eq!(names(&s), ["craft-cli", "sc-app", "xtask-stack"]);
    }

    #[test]
    fn a_lock_with_a_registry_change_stays_full() {
        let base = lock(&[&member("craft-word", &[])]);
        let added = lock(&[&member("craft-word", &["serde"]), REG]);
        assert_eq!(lock_members_only(&base, &added, &any), None);
        let v1 = lock(&[&member("craft-word", &["serde"]), REG]);
        let v2 = v1.replace("1.0.0", "1.0.1");
        assert_eq!(lock_members_only(&v1, &v2, &any), None);
        let sum = v1.replace("\"aa\"", "\"bb\"");
        assert_eq!(lock_members_only(&v1, &sum, &any), None);
        assert_eq!(lock_members_only(&added, &base, &any), None);
    }

    #[test]
    fn a_lock_that_removes_a_member_names_it_and_a_non_member_stays_full() {
        let old = lock(&[&member("sc-gone", &[]), &member("craft-word", &[])]);
        let new = lock(&[&member("craft-word", &[])]);
        let removed_member = |n: &str, removed: bool| n == "sc-gone" && removed;
        assert_eq!(
            lock_members_only(&old, &new, &removed_member),
            Some(vec!["sc-gone".into()])
        );
        // An excluded path package has no `source` either: it is no member, so the lock is full.
        assert_eq!(lock_members_only(&old, &new, &|_, _| false), None);
        let add = lock(&[&member("rayon-core", &[]), &member("craft-word", &[])]);
        let only_word = |n: &str, _: bool| n == "craft-word";
        assert_eq!(lock_members_only(&new, &add, &only_word), None);
        // A removed package is judged as removed, not as a current member.
        assert_eq!(lock_members_only(&old, &new, &|_, removed| !removed), None);
    }

    #[test]
    fn a_lock_with_a_package_listed_twice_stays_full() {
        let dup = lock(&[&member("craft-word", &[]), &member("craft-word", &["x"])]);
        let ok = lock(&[&member("craft-word", &[])]);
        assert_eq!(lock_members_only(&ok, &dup, &any), None);
        assert_eq!(lock_members_only(&dup, &ok, &any), None);
    }

    #[test]
    fn an_unreadable_lock_stays_full() {
        let ok = lock(&[&member("craft-word", &[])]);
        assert_eq!(lock_members_only("not [ toml", &ok, &any), None);
        assert_eq!(lock_members_only(&ok, "= = =", &any), None);
        assert_eq!(
            lock_members_only(&ok, &ok.replace("version = 4", "version = 5"), &any),
            None
        );
        // The bare name stays a full run.
        assert!(sel(&small(), &["Cargo.lock"]).is_full());
    }

    #[test]
    fn a_member_list_change_of_the_root_manifest_is_not_a_build_change() {
        let old = "[workspace]\nmembers = [\"a\"]\ndefault-members = [\"a\"]\n";
        let new = "[workspace]\nmembers = [\"a\", \"b\"]\ndefault-members = [\"a\", \"b\"]\n";
        assert!(!metadata_only(old, new));
        assert_eq!(manifest_change(old, new), Some(CARGO_TOML_MEMBERS));
        let dep = "[workspace]\nmembers = [\"a\"]\n[workspace.dependencies]\nx = \"1\"\n";
        assert!(!metadata_only(old, dep));
    }

    #[test]
    fn dropping_the_closure_would_be_caught() {
        // The selection of a seed alone differs from the closure: the dependents are the
        // difference a mutated `closure` that returns its seeds would lose.
        let ws = small();
        let seeds: BTreeSet<String> = ["craft-word".to_owned()].into();
        assert_ne!(closure(&ws, &seeds), seeds);
        assert!(closure(&ws, &seeds).contains("xtask-stack"));
        let s = sel(&ws, &["crates/craft-word/src/lib.rs"]);
        assert!(s.crates.contains("craft-cli") && s.crates.contains("sc-fmt"));
    }

    fn set(s: &BTreeSet<String>) -> Vec<&str> {
        s.iter().map(String::as_str).collect()
    }

    /// a <- b <- c: c depends on b, b depends on a.
    fn chain() -> Workspace {
        Workspace {
            packages: vec![
                pkg("a", "crates/a", &[]),
                pkg("b", "crates/b", &["a"]),
                pkg("c", "crates/c", &["b"]),
            ],
            external_inputs: Vec::new(),
        }
    }

    /// The quick gate tests the crates that own a changed file and no dependents, also when the
    /// change is workspace-wide or a tooling file.
    fn with_program() -> Workspace {
        Workspace {
            packages: vec![
                pkg("craft-cli", "crates/craft-cli", &[]),
                pkg("siliconcraft", "crates/siliconcraft", &["craft-cli"]),
                pkg("sc-other", "crates/sc-other", &[]),
            ],
            external_inputs: vec![],
        }
    }

    #[test]
    fn a_change_of_the_command_line_tests_the_program_in_the_quick_gate() {
        let ws = with_program();
        let q = quick_select(&ws, &["crates/craft-cli/src/lib.rs".into()]);
        assert_eq!(names(&q), ["craft-cli", "siliconcraft"]);
        assert_eq!(
            q.tested.iter().map(String::as_str).collect::<Vec<_>>(),
            ["craft-cli", "siliconcraft"]
        );
        let other = quick_select(&ws, &["crates/sc-other/src/lib.rs".into()]);
        assert!(!other.tested.contains("siliconcraft"));
        let own = quick_select(&ws, &["crates/siliconcraft/src/main.rs".into()]);
        assert!(!own.tested.contains("craft-cli"));
    }

    #[test]
    fn a_change_only_in_the_program_package_selects_the_guide_and_help_examples() {
        let ws = with_program();
        let s = sel(&ws, &["crates/siliconcraft/src/main.rs"]);
        assert!(s.guide && s.help && s.docs, "{s:?}");
        let other = sel(&ws, &["crates/sc-other/src/lib.rs"]);
        assert!(!other.guide && !other.help, "{other:?}");
    }

    #[test]
    fn the_quick_selection_tests_the_changed_crates_only() {
        let ws = chain();
        let q = quick_select(&ws, &["crates/a/src/lib.rs".into()]);
        assert_eq!(set(&q.tested), ["a"]);
        assert_eq!(set(&q.changed), ["a"]);
        assert!(!q.is_full() && !q.docs && !q.guide && !q.help);
        // The affected selection still tests the direct dependent.
        assert_eq!(
            set(&select(&ws, &["crates/a/src/lib.rs".into()]).tested),
            ["a", "b"]
        );
        // A workspace-wide file widens nothing; the changed crate is still tested.
        let w = quick_select(&ws, &["Cargo.lock".into(), "crates/b/src/lib.rs".into()]);
        assert!(!w.is_full());
        assert_eq!(set(&w.tested), ["b"]);
        let only = quick_select(&ws, &["flake.nix".into()]);
        assert!(!only.is_full() && only.tested.is_empty());
    }

    #[test]
    fn tests_cover_changed_and_direct_dependents_checks_the_closure() {
        let ws = chain();
        let s = sel(&ws, &["crates/a/src/lib.rs"]);
        assert_eq!(set(&s.changed), ["a"]);
        assert_eq!(set(&s.tested), ["a", "b"]);
        assert_eq!(set(&s.crates), ["a", "b", "c"]);
        let s = sel(&ws, &["crates/b/src/lib.rs"]);
        assert_eq!(set(&s.changed), ["b"]);
        assert_eq!(set(&s.tested), ["b", "c"]);
        let s = sel(&ws, &["crates/c/src/lib.rs"]);
        assert_eq!(set(&s.tested), ["c"]);
    }

    #[test]
    fn a_dev_edge_tests_its_owner_only() {
        let ws = Workspace {
            packages: vec![
                pkg("data", "crates/data", &[]),
                pkg_dev("lib", "crates/lib", &[], &["data"]),
                pkg("top", "crates/top", &["lib"]),
            ],
            external_inputs: Vec::new(),
        };
        let s = sel(&ws, &["crates/data/src/lib.rs"]);
        assert_eq!(set(&s.tested), ["data", "lib"]);
        assert_eq!(set(&s.crates), ["data", "lib"]);
        let s = sel(&ws, &["crates/lib/src/lib.rs"]);
        assert_eq!(set(&s.tested), ["lib", "top"]);
    }

    #[test]
    fn an_included_file_changes_its_crate_and_tests_its_dependents() {
        let mut ws = chain();
        ws.external_inputs
            .push(("docs/x/data.tsv".to_owned(), "a".to_owned()));
        let s = sel(&ws, &["docs/x/data.tsv"]);
        assert_eq!(set(&s.changed), ["a"]);
        assert_eq!(set(&s.tested), ["a", "b"]);
        assert_eq!(set(&s.crates), ["a", "b", "c"]);
    }

    #[test]
    fn tooling_tests_everything_it_checks_and_changes_only_itself() {
        let mut ws = chain();
        ws.packages.push(pkg("xtask", "xtask", &[]));
        let s = sel(&ws, &["xtask/src/ci.rs"]);
        assert_eq!(s.tested, s.crates);
        assert_eq!(set(&s.tested), ["a", "b", "c", "xtask"]);
        let s = sel(&ws, &["xtask/src/affected.rs"]);
        assert_eq!(set(&s.tested), ["a", "b", "c", "xtask"]);
        assert_eq!(set(&s.changed), ["xtask"]);
    }

    #[test]
    fn the_full_run_changes_tests_and_checks_every_crate() {
        let ws = chain();
        let s = full_selection(&ws, vec!["x".into()]);
        assert_eq!(set(&s.changed), ["a", "b", "c"]);
        assert_eq!(s.tested, s.crates);
        assert_eq!(set(&s.tested), ["a", "b", "c"]);
    }

    #[test]
    fn a_gui_change_selects_only_gui_crates() {
        let ws = small();
        assert_eq!(names(&sel(&ws, &["crates/sc-ui/src/a.rs"])), ["sc-ui"]);
        assert_eq!(
            names(&sel(&ws, &["crates/sc-render/src/a.rs"])),
            ["sc-render", "sc-ui"]
        );
    }

    #[test]
    fn an_xtask_change_outside_the_ci_driver_tests_only_xtask() {
        let mut ws = chain();
        ws.packages.push(pkg("xtask", "xtask", &[]));
        let s = sel(&ws, &["xtask/src/vendor.rs"]);
        assert!(!s.is_full());
        assert_eq!(set(&s.changed), ["xtask"]);
        assert_eq!(set(&s.tested), ["xtask"]);
        assert_eq!(set(&s.crates), ["xtask"]);
    }

    #[test]
    fn an_xtask_stack_change_tests_it_and_the_steps_it_drives() {
        let ws = small();
        let s = sel(&ws, &["xtask-stack/src/docs.rs"]);
        assert!(!s.is_full());
        assert_eq!(names(&s), ["xtask-stack"]);
        assert!(s.docs && s.guide && s.help);
    }

    #[test]
    fn a_cargo_toml_change_of_metadata_only_is_not_a_build_change() {
        let old = "[workspace]\nmembers = [\"a\"]\n\n[workspace.package]\nedition = \"2024\"\nlicense = \"UNLICENSED\"\npublish = false\n";
        let meta = "[workspace]\nmembers = [\"a\"]\n\n[workspace.package]\nedition = \"2024\"\nlicense = \"Apache-2.0\"\nrepository = \"https://x\"\nhomepage = \"https://y\"\npublish = false\n";
        let members = "[workspace]\nmembers = [\"a\", \"b\"]\n\n[workspace.package]\nedition = \"2024\"\nlicense = \"UNLICENSED\"\npublish = false\n";
        let build = "[workspace]\nmembers = [\"a\"]\nresolver = \"3\"\n\n[workspace.package]\nedition = \"2024\"\nlicense = \"Apache-2.0\"\npublish = false\n";
        let edition = "[workspace]\nmembers = [\"a\"]\n\n[workspace.package]\nedition = \"2021\"\nlicense = \"UNLICENSED\"\npublish = false\n";
        assert!(metadata_only(old, meta));
        assert!(!metadata_only(old, members));
        assert_eq!(manifest_change(old, members), Some(CARGO_TOML_MEMBERS));
        assert_eq!(manifest_change(old, meta), Some(CARGO_TOML_METADATA));
        assert_eq!(manifest_change(old, build), None);
        assert!(!metadata_only(old, build));
        assert!(!metadata_only(old, edition));
        assert!(!metadata_only(old, "not toml ["));
        let ws = small();
        let s = sel(&ws, &[CARGO_TOML_METADATA]);
        assert!(!s.is_full());
        assert!(s.crates.is_empty());
    }

    #[test]
    fn tooling_keeps_headless_coverage_without_unrelated_gui() {
        let ws = small();
        for path in [
            "xtask/src/ci.rs",
            "xtask/src/affected.rs",
            ".github/workflows/ci.yml",
        ] {
            let s = sel(&ws, &[path]);
            assert!(!s.is_full(), "{path}");
            assert_eq!(
                names(&s),
                ["craft-cli", "craft-word", "sc-app", "sc-fmt", "xtask-stack"],
                "{path}"
            );
            assert!(s.docs && s.guide && s.help);
        }
        let s = sel(&ws, &["xtask/src/ci.rs", "crates/sc-render/src/a.rs"]);
        assert!(s.crates.contains("sc-render") && s.crates.contains("sc-ui"));
    }

    #[test]
    fn config_files_select_the_full_run() {
        let ws = small();
        for f in [
            "Cargo.lock",
            "Cargo.toml",
            "clippy.toml",
            "flake.nix",
            "nix/x.nix",
            "rust-toolchain.toml",
            ".cargo/config.toml",
        ] {
            let s = sel(&ws, &["crates/sc-ui/src/a.rs", f]);
            assert!(s.is_full(), "{f}");
            assert_eq!(s.crates.len(), ws.packages.len(), "{f}");
            assert!(s.docs && s.guide && s.help, "{f}");
        }
        // A crate manifest is not the root manifest.
        assert!(!sel(&ws, &["crates/sc-ui/Cargo.toml"]).is_full());
    }

    #[test]
    fn a_docs_only_change_runs_docs_and_no_crate() {
        let ws = small();
        let s = sel(&ws, &["docs/site/src/content/docs/design/x.md"]);
        assert!(s.crates.is_empty());
        assert!(s.docs && !s.guide && !s.help);
        let s = sel(&ws, &["docs/site/src/content/docs/guide/y.md"]);
        assert!(s.crates.is_empty() && s.docs && s.guide && !s.help);
        // A file of the example kit runs the guide examples and nothing else here (the small
        // workspace has no `xtask`).
        let s = sel(&ws, &["example-kit/steps.tcl"]);
        assert!(s.crates.is_empty() && !s.docs && s.guide && !s.help && !s.is_full());
        // The prose config runs the docs build, nothing else and not the full run.
        let s = sel(&ws, &[".vale.ini"]);
        assert!(s.crates.is_empty() && s.docs && !s.guide && !s.help && !s.is_full());
        // A root text file runs nothing beyond the always-run checks.
        for f in [
            "GLOSSARY.md",
            "LICENSE",
            "NOTICE",
            "README.md",
            "CONTRIBUTING.md",
            "SECURITY.md",
        ] {
            let s = sel(&ws, &[f]);
            assert!(
                s.crates.is_empty() && !s.docs && !s.guide && !s.help && !s.is_full(),
                "{f}"
            );
        }
    }

    #[test]
    fn a_recorded_result_runs_the_docs_build() {
        let ws = small();
        let s = sel(
            &ws,
            &["bench/results/corpus/sc-synth-sky130/20261102T162711Z-sc-synth-sky130.json"],
        );
        assert!(s.docs && !s.guide && !s.help && !s.is_full());
        // Other files of `bench/` do not.
        assert!(!sel(&ws, &["bench/reference/ispd2005.toml"]).docs);
    }

    #[test]
    fn the_address_of_the_result_store_runs_the_docs_build() {
        let ws = small();
        let s = sel(&ws, &["bench/result-store.toml"]);
        assert!(s.docs && !s.guide && !s.help && !s.is_full());
    }

    #[test]
    fn the_ppa_goals_run_the_docs_build() {
        let ws = small();
        let s = sel(&ws, &["bench/reference/ppa-goals.toml"]);
        assert!(s.docs && !s.guide && !s.help && !s.is_full());
    }

    #[test]
    fn the_docs_steps_follow_the_cli_closure() {
        let ws = small();
        let s = sel(&ws, &["crates/craft-word/src/lib.rs"]);
        assert!(s.docs && s.guide && s.help);
        let s = sel(&ws, &["crates/sc-fmt/src/a.rs"]);
        assert!(!s.docs && !s.guide && !s.help);
    }

    #[test]
    fn an_included_file_outside_its_crate_selects_the_crate() {
        let ws = small();
        let s = sel(&ws, &["docs/site/src/content/docs/formats/word-text.md"]);
        assert!(s.crates.contains("craft-word") && s.docs);
    }

    #[test]
    fn an_unknown_path_selects_the_full_run() {
        let ws = small();
        assert!(sel(&ws, &["mystery/file.bin"]).is_full());
        assert!(!sel(&ws, &["bench/reference/ispd2005.toml"]).is_full());
        assert!(
            sel(&ws, &["bench/reference/ispd2005.toml"])
                .crates
                .contains("xtask-stack")
        );
    }

    #[test]
    fn an_empty_change_selects_nothing() {
        let s = sel(&small(), &[]);
        assert!(s.crates.is_empty() && !s.is_full() && !s.docs);
    }

    #[test]
    fn include_paths_are_found() {
        let t = "const A: &str = include_str!(\"../data/x.tsv\"); include_bytes!( \"y.bin\" )";
        assert_eq!(included_paths(t), ["../data/x.tsv", "y.bin"]);
        assert_eq!(
            normalise(Path::new("/r/crates/a/src/../../b/x")),
            Path::new("/r/crates/b/x")
        );
    }

    fn real() -> Workspace {
        load(&crate::workspace_root()).expect("workspace metadata")
    }

    #[test]
    fn the_real_workspace_selection() {
        let ws = real();
        let word = sel(&ws, &["crates/craft-word/src/lib.rs"]);
        assert!(word.crates.contains("craft-word"));
        assert!(word.crates.contains("sc-app"), "a dependent of craft-word");
        assert!(word.crates.contains("xtask-stack"));
        // sc-ui tests run a real server, so sc-ui follows what the server depends on.
        for g in GUI_CRATES.iter().filter(|g| **g != "sc-ui") {
            assert!(!word.crates.contains(*g), "{g} must not follow craft-word");
        }
        assert!(word.crates.contains("sc-ui"), "sc-ui tests use sc-server");
        let kit = sel(&ws, &["example-kit/designs/counter/counter.sv"]);
        assert!(!kit.is_full() && kit.guide && kit.tested.contains("xtask"));
        let text = sel(&ws, &["crates/craft-text/src/glob.rs"]);
        assert!(!text.is_full(), "a change in craft-text is not a full run");
        for c in ["craft-text", "sc-timing", "sc-synth", "sc-io"] {
            assert!(text.crates.contains(c), "{c} follows craft-text");
        }
        let format = sel(&ws, &["crates/craft-format/src/coverage.rs"]);
        assert!(
            !format.is_full(),
            "a change in craft-format is not a full run"
        );
        for c in ["craft-format", "sc-io", "sc-libbuild", "craft-model"] {
            assert!(format.crates.contains(c), "{c} follows craft-format");
        }
        // Nobody builds the dev-dependencies of a dependency: a test or fixture of sc-io does
        // not reach the checker through the dev edge of craft-liberty to craft-testdata.
        for file in [
            "crates/sc-io/tests/it/def_scanchains.rs",
            "crates/sc-io/testdata/def/sky130_flat.def",
        ] {
            let s = sel(&ws, &[file]);
            for c in ["fc-netlist", "craft-model", "fc-equiv"] {
                assert!(!s.crates.contains(c), "{c} does not follow {file}");
            }
        }
        let fixture = sel(&ws, &["crates/sc-io/testdata/def/sky130_flat.def"]);
        assert!(!fixture.is_full(), "a fixture is not a full run");
        for c in ["craft-testdata", "sc-io"] {
            assert!(fixture.crates.contains(c), "{c} follows a fixture of sc-io");
        }
        // sc-steiner uses the Bookshelf reader in a test, so a change of the database mapping
        // layer does not select it, and a change of the reader does.
        let def = sel(&ws, &["crates/sc-def/src/read.rs"]);
        assert!(
            !def.crates.contains("sc-steiner"),
            "sc-steiner does not follow sc-def"
        );
        for c in ["sc-floorplan", "sc-macro"] {
            assert!(
                !def.crates.contains(c),
                "{c} does not follow sc-def after removing sc-floorplan from [readers]"
            );
        }
        assert!(
            !def.tested.contains("sc-opt"),
            "sc-opt tests do not run on a sc-def change"
        );
        let bks = sel(&ws, &["crates/sc-bookshelf/src/read.rs"]);
        for c in ["sc-bookshelf", "sc-io", "sc-steiner", "sc-place"] {
            assert!(bks.crates.contains(c), "{c} follows sc-bookshelf");
        }
        let ui = sel(&ws, &["crates/sc-ui/src/lib.rs"]);
        assert_eq!(names(&ui), ["sc-ui"]);
        let view = sel(&ws, &["crates/sc-cmd-view/src/inspect/model.rs"]);
        assert!(
            view.tested.contains("sc-ui"),
            "sc-cmd-view JSON changes run sc-ui wire tests"
        );
        let render = sel(&ws, &["crates/sc-render/src/lib.rs"]);
        assert!(
            render
                .crates
                .iter()
                .all(|c| GUI_CRATES.contains(&c.as_str()))
        );
        let core = sel(&ws, &["crates/craft-core/src/lib.rs"]);
        let native: Vec<&str> = names(&core)
            .into_iter()
            .filter(|n| GUI_CRATES.contains(n))
            .collect();
        assert_eq!(native, ["sc-ui"]);
        let craft = sel(&ws, &["crates/craft-ui-adapter/src/lib.rs"]);
        assert_eq!(names(&craft), ["craft-ui-adapter", "sc-ui"]);
        let tiles = sel(&ws, &["crates/sc-tiles/src/lib.rs"]);
        let native: Vec<&str> = names(&tiles)
            .into_iter()
            .filter(|n| GUI_CRATES.contains(n))
            .collect();
        assert_eq!(native, ["sc-ui"]);
        let asset = sel(&ws, &["assets/app-icon/siliconcraft-256.png"]);
        let native: Vec<&str> = names(&asset)
            .into_iter()
            .filter(|n| GUI_CRATES.contains(n))
            .collect();
        assert_eq!(native, ["craft-ui-adapter", "sc-ui"]);
        // The limits of the viewer gate select xtask-stack, which `ci` runs the gate for.
        assert!(
            sel(&ws, &["bench/view.toml"])
                .crates
                .contains("xtask-stack")
        );
        assert!(sel(&ws, &["Cargo.lock"]).is_full());
        let docs = sel(&ws, &["docs/site/src/content/docs/design/index.md"]);
        assert!(docs.docs && docs.crates.is_empty());
    }

    #[test]
    fn lef_and_sdc_changes_do_not_select_unrelated_crates() {
        let ws = real();
        let lef = sel(&ws, &["crates/craft-lef/src/read.rs"]);
        for c in ["sc-steiner", "sc-floorplan", "fc-netlist", "craft-model"] {
            assert!(!lef.crates.contains(c), "{c} does not follow craft-lef");
        }
        // The netlist run reads the LEF of the cells that no Liberty file has.
        assert!(lef.crates.contains("fc-equiv"));
        let sdc = sel(&ws, &["crates/sc-sdc/src/read.rs"]);
        for c in ["sc-steiner", "sc-floorplan", "fc-netlist", "fc-equiv"] {
            assert!(!sdc.crates.contains(c), "{c} does not follow sc-sdc");
        }
    }

    #[test]
    fn the_gui_crates_are_not_default_members() {
        let manifest = include_str!("../../Cargo.toml");
        let table: toml::Table = toml::from_str(manifest).expect("root manifest");
        let ws = table["workspace"].as_table().expect("workspace table");
        let defaults: BTreeSet<String> = ws["default-members"]
            .as_array()
            .expect("default-members")
            .iter()
            .map(|v| v.as_str().expect("path").to_owned())
            .collect();
        for g in GUI_CRATES {
            assert!(!defaults.contains(&format!("crates/{g}")), "{g}");
        }
        // Every other crate stays a default member, so a new crate cannot be left out.
        let dir = crate::workspace_root().join("crates");
        for e in std::fs::read_dir(dir).expect("crates folder").flatten() {
            let name = e.file_name().to_string_lossy().into_owned();
            if e.path().join("Cargo.toml").exists() && !GUI_CRATES.contains(&name.as_str()) {
                assert!(defaults.contains(&format!("crates/{name}")), "{name}");
            }
        }
        assert!(defaults.contains("xtask"));
        assert!(defaults.contains("xtask-stack"));
    }
}
