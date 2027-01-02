//! The test cache of `cargo xtask ci`: a test binary whose content already passed is not run
//! again.
//!
//! After a rebase most test binaries are byte-identical (the linker and the property test seed
//! are fixed), so nextest runs them again for nothing. Before the tests run, `cargo nextest
//! list` builds the binaries and names their files. Each gets a key, the hash of
//!
//! - the bytes of the binary file,
//! - the fixtures it may read: the files of its crate that are not Rust sources, plus those of
//!   every crate or root folder that the sources of its dependency closure reach by a
//!   `../<crate>` or `../..` path (`.rs` files under `tests/` count there, because tests read
//!   each other's inputs),
//! - the arguments of the nextest run, the nextest configuration file and the environment that
//!   tests read (`SC_*` but the build id, `PROPTEST_*`).
//!
//! A binary whose key is recorded is left out of the run with a filter on its binary id. The
//! run uses `--no-fail-fast`, so one failure does not hide the other binaries, and nextest writes
//! a `JUnit` report (profile `default` in `.config/nextest.toml`; the report is the stable machine
//! format of nextest 0.9.146, while the JSON test stream is experimental). Each `testsuite`
//! of the report is one binary (its name is the binary id). The key of a binary is recorded when
//! its suite has no failed, errored or flaky test, also when other binaries failed; a binary
//! that failed, or that is missing from the report (the run died before it), is never recorded,
//! and the run still fails. A run that passes records every binary it ran. The record is a
//! small file under the target directory (per host, never committed), bounded by
//! [`MAX_ENTRIES`], oldest dropped first. `--no-test-cache` runs everything.

use std::collections::{BTreeMap, BTreeSet};
use std::fs;
use std::path::{Path, PathBuf};

use anyhow::{Context, Result};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};

use crate::affected::{self, Workspace};
use crate::cmd;

/// The most keys the record keeps.
const MAX_ENTRIES: usize = 8192;

/// File name of the record in the target directory.
const STORE_FILE: &str = "xtask-test-cache.json";

/// Root folders that tests may read next to the crates.
const ROOT_DATA: [&str; 3] = ["bench", "workers", "fuzz"];

/// One test binary of `cargo nextest list`.
#[derive(Debug, PartialEq, Eq)]
pub struct Bin {
    /// The nextest binary id, `craft-word::it` or `craft-word` for the library tests.
    pub id: String,
    /// The package: the part of the id before `::`.
    pub package: String,
    pub path: PathBuf,
}

/// The binaries, the target directory and the folder of the built executables of `cargo nextest list --message-format json`.
pub fn parse_list(json: &str) -> Result<(Vec<Bin>, PathBuf, PathBuf)> {
    let v: serde_json::Value = serde_json::from_str(json).context("invalid nextest list")?;
    let target = v["rust-build-meta"]["target-directory"]
        .as_str()
        .context("nextest list has no target directory")?;
    let mut bins = Vec::new();
    for (id, b) in v["rust-binaries"].as_object().into_iter().flatten() {
        let path = b["binary-path"]
            .as_str()
            .with_context(|| format!("binary {id} has no path"))?;
        let package = id.split("::").next().unwrap_or(id).to_owned();
        bins.push(Bin {
            id: id.clone(),
            package,
            path: PathBuf::from(path),
        });
    }
    bins.sort_by(|a, b| a.id.cmp(&b.id));
    let out = v["rust-build-meta"]["base-output-directories"][0]
        .as_str()
        .unwrap_or("debug");
    let target = PathBuf::from(target);
    let bin_dir = target.join(out);
    Ok((bins, target, bin_dir))
}

/// The nextest filter that leaves out the binaries with these ids.
pub fn exclude_filter(ids: &[&str]) -> String {
    let parts: Vec<String> = ids.iter().map(|i| format!("binary_id(={i})")).collect();
    format!("not ({})", parts.join(" | "))
}

/// The variables of the environment that tests read (`PATH` for the tools they start), sorted. The build id changes with every
/// commit and no test result depends on it.
pub fn env_fingerprint(vars: impl Iterator<Item = (String, String)>) -> String {
    let mut v: Vec<String> = vars
        .filter(|(k, _)| {
            (k.starts_with("SC_") && !k.starts_with("SC_GIT_"))
                || k.starts_with("PROPTEST_")
                || k.starts_with("NEXTEST_")
                || k == "RAYON_NUM_THREADS"
                || k == "PATH"
        })
        .map(|(k, val)| format!("{k}={val}"))
        .collect();
    v.sort();
    v.dedup();
    v.join("\n")
}

fn is_rust(p: &Path) -> bool {
    p.extension().is_some_and(|x| x == "rs")
}

/// The files under `dir`, sorted, without `target` and hidden folders.
fn walk(dir: &Path, out: &mut Vec<PathBuf>) {
    let Ok(rd) = fs::read_dir(dir) else { return };
    let mut entries: Vec<_> = rd.flatten().collect();
    entries.sort_by_key(fs::DirEntry::file_name);
    for e in entries {
        let name = e.file_name().to_string_lossy().into_owned();
        let path = e.path();
        if path.is_dir() {
            if name != "target" && !name.starts_with('.') {
                walk(&path, out);
            }
        } else {
            out.push(path);
        }
    }
}

fn hex(d: impl AsRef<[u8]>) -> String {
    use std::fmt::Write;
    d.as_ref().iter().fold(String::new(), |mut s, b| {
        let _ = write!(s, "{b:02x}");
        s
    })
}

/// Hashes the files in `files` (name and bytes).
fn hash_files(base: &Path, files: &[PathBuf]) -> String {
    let mut h = Sha256::new();
    for f in files {
        let rel = f.strip_prefix(base).unwrap_or(f);
        h.update(rel.to_string_lossy().as_bytes());
        h.update([0]);
        h.update(fs::read(f).unwrap_or_default());
        h.update([0]);
    }
    hex(h.finalize())
}

/// The inputs that tests may read, per crate, hashed once per run.
pub struct Fixtures<'a> {
    root: &'a Path,
    ws: &'a Workspace,
    memo: BTreeMap<(String, bool), String>,
    refs: BTreeMap<(String, bool), Refs>,
}

impl<'a> Fixtures<'a> {
    pub fn new(root: &'a Path, ws: &'a Workspace) -> Self {
        Self {
            root,
            ws,
            memo: BTreeMap::new(),
            refs: BTreeMap::new(),
        }
    }

    fn dir_of(&self, pkg: &str) -> Option<PathBuf> {
        self.ws
            .packages
            .iter()
            .find(|p| p.name == pkg)
            .map(|p| self.root.join(&p.dir))
    }

    /// The digest of the data files of a crate: everything but Rust sources and Markdown, and
    /// with `tests_rs` the Rust sources under `tests/` too.
    fn data(&mut self, pkg: &str, tests_rs: bool) -> String {
        if let Some(d) = self.memo.get(&(pkg.to_owned(), tests_rs)) {
            return d.clone();
        }
        let Some(dir) = self.dir_of(pkg) else {
            return String::new();
        };
        let mut all = Vec::new();
        walk(&dir, &mut all);
        let keep: Vec<PathBuf> = all
            .into_iter()
            .filter(|f| {
                let rel = f.strip_prefix(&dir).unwrap_or(f);
                if is_rust(f) {
                    tests_rs && rel.starts_with("tests")
                } else {
                    f.extension().is_none_or(|x| x != "md") && rel != Path::new("Cargo.toml")
                }
            })
            .collect();
        let d = hash_files(&dir, &keep);
        self.memo.insert((pkg.to_owned(), tests_rs), d.clone());
        d
    }

    fn root_data(&mut self) -> String {
        let key = ("<root>".to_owned(), true);
        if let Some(d) = self.memo.get(&key) {
            return d.clone();
        }
        let mut files = Vec::new();
        for d in ROOT_DATA {
            walk(&self.root.join(d), &mut files);
        }
        let d = hash_files(self.root, &files);
        self.memo.insert(key, d.clone());
        d
    }

    /// What the Rust sources of `pkg` name by a path.
    ///
    /// Of a dependency (`own` false) only `src/` is compiled into the test binary of another
    /// crate, so its tests and examples are not read.
    fn references(&mut self, pkg: &str, own: bool) -> Refs {
        if let Some(r) = self.refs.get(&(pkg.to_owned(), own)) {
            return r.clone();
        }
        let mut r = Refs::default();
        if let Some(dir) = self.dir_of(pkg) {
            let mut all = Vec::new();
            walk(&dir, &mut all);
            let texts: Vec<String> = all
                .iter()
                .filter(|f| is_rust(f))
                .filter(|f| own || f.strip_prefix(&dir).is_ok_and(|r| r.starts_with("src")))
                .map(|f| fs::read_to_string(f).unwrap_or_default())
                .collect();
            for p in &self.ws.packages {
                let base = p.dir.rsplit('/').next().unwrap_or(&p.dir);
                if p.name != pkg && texts.iter().any(|t| refers_to(t, base)) {
                    r.crates.insert(p.name.clone());
                }
            }
            for t in &texts {
                r.root |= t.contains("../..");
                r.files.extend(
                    tokens_after(t, "docs/")
                        .into_iter()
                        .map(|x| format!("docs/{x}"))
                        .filter(|f| self.root.join(f).is_file()),
                );
                r.bins.extend(tokens_after(t, "CARGO_BIN_EXE_"));
            }
            for (file, owner) in &self.ws.external_inputs {
                if owner == pkg {
                    r.files.insert(file.clone());
                }
            }
        }
        self.refs.insert((pkg.to_owned(), own), r.clone());
        r
    }

    /// The digest of everything the tests of `pkg` may read besides the binary: fixtures, the
    /// documents and the executables (in `bin_dir`) that its sources name.
    pub fn digest(&mut self, pkg: &str, bin_dir: &Path) -> String {
        // The dependency closure: the code of a dependency is in the binary, and so is the
        // path it reads at run time.
        // Cargo never builds the dev-dependencies of a dependency: only the package's own
        // count, past it the normal and build edges.
        let mut seen = BTreeSet::new();
        let mut todo = vec![pkg.to_owned()];
        while let Some(p) = todo.pop() {
            if !seen.insert(p.clone()) {
                continue;
            }
            if let Some(pk) = self.ws.packages.iter().find(|x| x.name == p) {
                todo.extend(pk.deps.iter().cloned());
                if p == pkg {
                    todo.extend(pk.dev_deps.iter().cloned());
                }
            }
        }
        let mut h = Sha256::new();
        h.update(self.data(pkg, false));
        let mut extra = BTreeSet::new();
        let mut files = BTreeSet::new();
        let mut root = false;
        for p in &seen {
            let r = self.references(p, p == pkg);
            extra.extend(r.crates);
            files.extend(r.files);
            root |= r.root;
        }
        for e in extra {
            h.update(e.as_bytes());
            h.update(self.data(&e, true));
        }
        if root {
            h.update(self.root_data());
        }
        let files: Vec<PathBuf> = files.iter().map(|f| self.root.join(f)).collect();
        h.update(hash_files(self.root, &files));
        // The executables that the tests of the package start (`CARGO_BIN_EXE_<name>`).
        for name in self.references(pkg, true).bins {
            h.update(name.as_bytes());
            h.update(
                fs::read(bin_dir.join(&name))
                    .map_or_else(|_| "missing".to_owned(), |b| hex(Sha256::digest(b))),
            );
        }
        hex(h.finalize())
    }
}

/// What the sources of a crate name by a path.
#[derive(Debug, Default, Clone)]
struct Refs {
    /// Other workspace crates by a `../<crate>` path.
    crates: BTreeSet<String>,
    /// A `../..` path: the root folders `bench/`, `workers/` and `fuzz/`.
    root: bool,
    /// Files under `docs/` named by a string, and the files the crate includes from outside.
    files: BTreeSet<String>,
    /// Executables named by `CARGO_BIN_EXE_<name>`.
    bins: BTreeSet<String>,
}

/// The names that follow each occurrence of `prefix` in `text` (path characters and `-_.`).
fn tokens_after(text: &str, prefix: &str) -> Vec<String> {
    text.match_indices(prefix)
        .map(|(i, _)| {
            text[i + prefix.len()..]
                .chars()
                .take_while(|c| c.is_alphanumeric() || matches!(c, '-' | '_' | '.' | '/'))
                .collect::<String>()
        })
        .filter(|t| !t.is_empty())
        .collect()
}

/// Whether `text` names the folder `../<base>` (and not just a longer name starting so).
fn refers_to(text: &str, base: &str) -> bool {
    let pat = format!("../{base}");
    text.match_indices(&pat).any(|(i, _)| {
        text[i + pat.len()..]
            .chars()
            .next()
            .is_none_or(|c| !(c.is_alphanumeric() || c == '-' || c == '_'))
    })
}

/// The key of one binary.
pub fn key(bin: &Path, fixtures: &str, run: &str) -> Result<String> {
    let mut h = Sha256::new();
    h.update(Sha256::digest(
        fs::read(bin).with_context(|| format!("cannot read {}", bin.display()))?,
    ));
    h.update(fixtures.as_bytes());
    h.update([0]);
    h.update(run.as_bytes());
    Ok(hex(h.finalize()))
}

/// The record of passing keys, oldest first.
#[derive(Debug, Default, Serialize, Deserialize, PartialEq, Eq)]
pub struct Store {
    keys: Vec<String>,
}

impl Store {
    pub fn load(path: &Path) -> Self {
        fs::read_to_string(path)
            .ok()
            .and_then(|t| serde_json::from_str(&t).ok())
            .unwrap_or_default()
    }

    pub fn contains(&self, key: &str) -> bool {
        self.keys.iter().any(|k| k == key)
    }

    /// Records a key as the newest and drops the oldest ones past `max`.
    pub fn insert(&mut self, key: &str, max: usize) {
        self.keys.retain(|k| k != key);
        self.keys.push(key.to_owned());
        if self.keys.len() > max {
            let n = self.keys.len() - max;
            self.keys.drain(..n);
        }
    }

    pub fn save(&self, path: &Path) -> Result<()> {
        let tmp = path.with_extension(format!("tmp{}", std::process::id()));
        fs::write(&tmp, serde_json::to_string(self)?)?;
        fs::rename(&tmp, path)?;
        Ok(())
    }
}

/// Runs `cargo nextest run <scope> <extra> --locked --no-tests=pass --no-fail-fast` for the
/// binaries whose key has not passed yet, and records the binaries that the `JUnit` report shows
/// as passed, also when the run failed.
///
/// `profile` is the nextest profile (`default`, or `nightly` for the full run, which also runs
/// the slow tests). It is part of the run key, so a result of one profile never stands for the
/// other, and the report is the one of that profile ([`junit_file`]).
pub fn nextest(
    root: &Path,
    scope: &[String],
    extra: &[&str],
    env: &[(&str, &str)],
    enabled: bool,
    profile: &str,
) -> Result<()> {
    let mut run_args: Vec<String> = vec!["nextest".into(), "run".into()];
    run_args.extend(profile_args(profile));
    run_args.extend(scope.iter().cloned());
    run_args.extend(extra.iter().map(|s| (*s).to_owned()));
    run_args.extend(["--locked".into(), "--no-tests=pass".into()]);
    if enabled {
        run_args.push("--no-fail-fast".into());
    }
    let go = |filter: Option<String>| -> Result<()> {
        let mut a = run_args.clone();
        if let Some(f) = filter {
            a.extend(["-E".into(), f]);
        }
        let refs: Vec<&str> = a.iter().map(String::as_str).collect();
        cmd::run_with("cargo", &refs, None, env)
    };
    if !enabled {
        return go(None);
    }
    let mut list: Vec<String> = vec!["nextest".into(), "list".into()];
    list.extend(profile_args(profile));
    list.extend(scope.iter().cloned());
    list.extend(extra.iter().map(|s| (*s).to_owned()));
    list.extend(
        [
            "--locked",
            "--list-type",
            "binaries-only",
            "--message-format",
            "json",
        ]
        .map(String::from),
    );
    let refs: Vec<&str> = list.iter().map(String::as_str).collect();
    eprintln!("$ cargo {}", refs.join(" "));
    // The list builds the binaries, so it gets the environment of the run: a build that differs
    // in `CI` has other profile hashes and the run would rebuild every workspace crate.
    let json = cmd::output_with("cargo", &refs, env)?;
    let (bins, target, bin_dir) = parse_list(&json)?;
    let store_path = target.join(STORE_FILE);
    let mut store = Store::load(&store_path);
    let ws = affected::load(root)?;
    let config = fs::read(root.join(".config/nextest.toml")).unwrap_or_default();
    let envs = env_fingerprint(
        std::env::vars().chain(env.iter().map(|(k, v)| ((*k).to_owned(), (*v).to_owned()))),
    );
    let run = format!(
        "{}\n{}\n{}",
        run_args.join(" "),
        hex(Sha256::digest(&config)),
        envs
    );
    let rekey = |b: &Bin| -> Result<String> {
        let d = Fixtures::new(root, &ws).digest(&b.package, &bin_dir);
        key(&b.path, &d, &run)
    };
    let mut cached = Vec::new();
    let mut todo: Vec<(&Bin, String)> = Vec::new();
    for b in &bins {
        let k = rekey(b)?;
        if store.contains(&k) {
            cached.push(b);
            store.insert(&k, MAX_ENTRIES);
        } else {
            todo.push((b, k));
        }
    }
    eprintln!(
        "ci: test cache: cached: {} binaries, to run: {}",
        cached.len(),
        todo.len()
    );
    crate::citimes::note_cache(cached.len(), todo.len());
    if todo.is_empty() {
        return store.save(&store_path);
    }
    let names: Vec<&str> = todo.iter().map(|(b, _)| b.id.as_str()).collect();
    eprintln!("ci: test cache: running {}", names.join(" "));
    let ids: Vec<&str> = cached.iter().map(|b| b.id.as_str()).collect();
    let report = root.join(junit_file(profile));
    // A report of an earlier run must not be taken for this one.
    let _ = fs::remove_file(&report);
    let outcome = go((!ids.is_empty()).then(|| exclude_filter(&ids)));
    let passed = fs::read_to_string(&report)
        .ok()
        .map(|xml| passed_binaries(&xml));
    if outcome.is_err() && passed.is_none() {
        eprintln!(
            "ci: test cache: no report at {}; nothing recorded",
            report.display()
        );
    }
    record(
        outcome,
        &todo,
        |b| rekey(b),
        passed.as_ref(),
        &mut store,
        &store_path,
    )
}

/// The arguments that select the profile: none for `default`.
fn profile_args(profile: &str) -> Vec<String> {
    if profile == "default" {
        Vec::new()
    } else {
        vec!["--profile".into(), profile.into()]
    }
}

/// Where nextest writes the `JUnit` report of the profile (`[profile.<name>.junit]` in
/// `.config/nextest.toml`), relative to the workspace root: nextest's `store.dir` is
/// `target/nextest` under the workspace root, whatever `CARGO_TARGET_DIR` says.
fn junit_file(profile: &str) -> String {
    format!("target/nextest/{profile}/junit.xml")
}

/// The value of attribute `name` in the tag text `tag`.
fn attr<'a>(tag: &'a str, name: &str) -> Option<&'a str> {
    let pat = format!(" {name}=\"");
    let start = tag.find(&pat)? + pat.len();
    let len = tag[start..].find('"')?;
    Some(&tag[start..start + len])
}

/// The ids of the binaries in a `JUnit` report whose tests all passed: a `testsuite` with
/// `failures="0"` and `errors="0"` and no rerun, flaky or crash element. A suite that cannot be
/// read is left out.
pub fn passed_binaries(xml: &str) -> BTreeSet<String> {
    let mut out = BTreeSet::new();
    for suite in xml.split("<testsuite ").skip(1) {
        let Some(head_end) = suite.find('>') else {
            continue;
        };
        let (head, body) = suite.split_at(head_end);
        let head = &format!(" {head}");
        // The body runs to the next suite (the split) or the end of the file.
        let clean = attr(head, "failures") == Some("0")
            && attr(head, "errors") == Some("0")
            && !body.contains("<failure")
            && !body.contains("<error")
            && !body.contains("<flaky")
            && !body.contains("<rerun");
        if let (true, Some(name)) = (clean, attr(head, "name")) {
            out.insert(name.to_owned());
        }
    }
    out
}

/// Stores the keys of the binaries that ran, after the run `outcome`. After a pass every
/// binary of `todo` is recorded; after a failure only those that `passed` names (the report of
/// the run; `None` when there is none), so a failed binary is never cached and the others are
/// kept. A binary whose key changed during the run (it was rebuilt, or a fixture changed) is
/// not recorded. The hits already in `store` are saved either way, and `outcome` is returned.
fn record(
    outcome: Result<()>,
    todo: &[(&Bin, String)],
    rekey: impl Fn(&Bin) -> Result<String>,
    passed: Option<&BTreeSet<String>>,
    store: &mut Store,
    path: &Path,
) -> Result<()> {
    for (b, k) in todo {
        let ok = outcome.is_ok() || passed.is_some_and(|p| p.contains(&b.id));
        if ok && rekey(b).is_ok_and(|now| now == *k) {
            store.insert(k, MAX_ENTRIES);
        }
    }
    store.save(path)?;
    outcome
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::affected::Package;

    fn pkg(name: &str, deps: &[&str]) -> Package {
        Package {
            name: name.into(),
            dir: format!("crates/{name}"),
            deps: deps.iter().map(|s| (*s).to_owned()).collect(),
            dev_deps: Vec::new(),
        }
    }

    fn setup() -> (tempfile::TempDir, Workspace) {
        let d = tempfile::tempdir().unwrap();
        let crates = [
            (
                "a",
                vec![("src/lib.rs", "fn f() {}"), ("tests/fx/x.txt", "1")],
            ),
            (
                "b",
                vec![("src/lib.rs", "// ../c/data"), ("tests/y.txt", "1")],
            ),
            ("c", vec![("tests/it/m.rs", "// one"), ("data/z.v", "1")]),
            ("cc", vec![("data/z.v", "1")]),
        ];
        for (n, files) in crates {
            for (f, t) in files {
                let p = d.path().join("crates").join(n).join(f);
                fs::create_dir_all(p.parent().unwrap()).unwrap();
                fs::write(p, t).unwrap();
            }
        }
        let ws = Workspace {
            packages: vec![
                pkg("a", &["b"]),
                pkg("b", &[]),
                pkg("c", &[]),
                pkg("cc", &[]),
            ],
            ..Workspace::default()
        };
        (d, ws)
    }

    fn digest(d: &Path, ws: &Workspace, p: &str) -> String {
        Fixtures::new(d, ws).digest(p, d)
    }

    #[test]
    fn fixture_change_hits_only_its_crate() {
        let (d, ws) = setup();
        let (a, b, cc) = (
            digest(d.path(), &ws, "a"),
            digest(d.path(), &ws, "b"),
            digest(d.path(), &ws, "cc"),
        );
        fs::write(d.path().join("crates/a/tests/fx/x.txt"), "2").unwrap();
        assert_ne!(a, digest(d.path(), &ws, "a"));
        assert_eq!(b, digest(d.path(), &ws, "b"));
        assert_eq!(cc, digest(d.path(), &ws, "cc"));
    }

    #[test]
    fn own_rust_sources_are_not_fixtures() {
        let (d, ws) = setup();
        let a = digest(d.path(), &ws, "a");
        fs::write(d.path().join("crates/a/src/lib.rs"), "fn g() {}").unwrap();
        assert_eq!(a, digest(d.path(), &ws, "a"));
    }

    #[test]
    fn cross_crate_reads_follow_the_closure() {
        let (d, ws) = setup();
        let (a, b) = (digest(d.path(), &ws, "a"), digest(d.path(), &ws, "b"));
        // `b` names `../c`; `a` reaches it through its dependency `b`.
        fs::write(d.path().join("crates/c/data/z.v"), "2").unwrap();
        assert_ne!(a, digest(d.path(), &ws, "a"));
        assert_ne!(b, digest(d.path(), &ws, "b"));
        // Test sources of the reached crate count; `../cc` is not `../c`.
        let b2 = digest(d.path(), &ws, "b");
        fs::write(d.path().join("crates/c/tests/it/m.rs"), "// two").unwrap();
        assert_ne!(b2, digest(d.path(), &ws, "b"));
        let c = digest(d.path(), &ws, "c");
        fs::write(d.path().join("crates/cc/data/z.v"), "2").unwrap();
        assert_eq!(c, digest(d.path(), &ws, "c"));
    }

    #[test]
    fn dev_dependencies_count_for_the_root_package_only() {
        // p -> q (normal); q -dev-> r; r names `../s`.
        let d = tempfile::tempdir().unwrap();
        for (n, f, t) in [
            ("p", "src/lib.rs", ""),
            ("q", "src/lib.rs", ""),
            ("r", "src/lib.rs", "// ../s/data"),
            ("s", "data/z.v", "1"),
            ("s", "tests/it/m.rs", "// one"),
        ] {
            let path = d.path().join("crates").join(n).join(f);
            fs::create_dir_all(path.parent().unwrap()).unwrap();
            fs::write(path, t).unwrap();
        }
        let mut q = pkg("q", &[]);
        q.dev_deps = vec!["r".to_owned()];
        let ws = Workspace {
            packages: vec![pkg("p", &["q"]), q, pkg("r", &[]), pkg("s", &[])],
            ..Workspace::default()
        };
        let (p, q) = (digest(d.path(), &ws, "p"), digest(d.path(), &ws, "q"));
        for file in ["data/z.v", "tests/it/m.rs"] {
            fs::write(d.path().join("crates/s").join(file), "2").unwrap();
        }
        // q's own dev-dependency r is followed, so q sees s; p, which builds q without its
        // dev-dependencies, does not.
        assert_ne!(q, digest(d.path(), &ws, "q"));
        assert_eq!(p, digest(d.path(), &ws, "p"));
    }

    #[test]
    fn reference_matching_is_exact() {
        assert!(refers_to("x(\"../sc-io/testdata\")", "sc-io"));
        assert!(refers_to("\"../sc-io\"", "sc-io"));
        assert!(!refers_to("\"../sc-io-extra/x\"", "sc-io"));
    }

    #[test]
    fn key_follows_binary_args_and_fixtures() {
        let d = tempfile::tempdir().unwrap();
        let f = d.path().join("bin");
        fs::write(&f, b"one").unwrap();
        let k = key(&f, "fx", "run").unwrap();
        assert_eq!(k, key(&f, "fx", "run").unwrap());
        assert_ne!(k, key(&f, "fy", "run").unwrap());
        assert_ne!(k, key(&f, "fx", "run2").unwrap());
        fs::write(&f, b"two").unwrap();
        assert_ne!(k, key(&f, "fx", "run").unwrap());
    }

    #[test]
    fn env_fingerprint_reads_test_variables_only() {
        let vars = [
            ("SC_SKY130_HD", "/p"),
            ("SC_GIT_COMMIT", "abc"),
            ("PROPTEST_RNG_SEED", "1"),
            ("NEXTEST_PROFILE", "ci"),
            ("PATH", "/bin"),
            ("HOME", "/h"),
        ]
        .map(|(k, v)| (k.to_owned(), v.to_owned()));
        assert_eq!(
            env_fingerprint(vars.into_iter()),
            "NEXTEST_PROFILE=ci\nPATH=/bin\nPROPTEST_RNG_SEED=1\nSC_SKY130_HD=/p"
        );
    }

    #[test]
    fn store_is_bounded_and_keeps_recent_keys() {
        let mut s = Store::default();
        for k in ["a", "b", "c"] {
            s.insert(k, 2);
        }
        assert!(!s.contains("a") && s.contains("b") && s.contains("c"));
        s.insert("b", 2);
        s.insert("d", 2);
        assert!(s.contains("b") && s.contains("d") && !s.contains("c"));
        let d = tempfile::tempdir().unwrap();
        let p = d.path().join("s.json");
        s.save(&p).unwrap();
        assert_eq!(Store::load(&p), s);
        assert_eq!(Store::load(&d.path().join("none")), Store::default());
    }

    #[test]
    fn list_and_filter() {
        let json = r#"{"rust-build-meta":{"target-directory":"/t","base-output-directories":["debug"]},"rust-binaries":{
            "p::it":{"binary-path":"/t/debug/deps/it-1"},"p":{"binary-path":"/t/debug/deps/p-2"}}}"#;
        let (bins, t, out) = parse_list(json).unwrap();
        assert_eq!(t, PathBuf::from("/t"));
        assert_eq!(out, PathBuf::from("/t/debug"));
        assert_eq!(bins[0].id, "p");
        assert_eq!(bins[1].package, "p");
        assert_eq!(
            exclude_filter(&["p::it", "q"]),
            "not (binary_id(=p::it) | binary_id(=q))"
        );
    }

    #[test]
    fn docs_executables_and_included_files_are_inputs() {
        let (d, mut ws) = setup();
        let w = |f: &str, t: &str| {
            let p = d.path().join(f);
            fs::create_dir_all(p.parent().unwrap()).unwrap();
            fs::write(p, t).unwrap();
        };
        w("docs/site/page.md", "one");
        w(
            "crates/c/tests/p.rs",
            "const P: &str = \"../../docs/site/page.md\";\n",
        );
        w("crates/cc/tests/q.rs", "env!(\"CARGO_BIN_EXE_tool-x\");\n");
        w("out/tool-x", "v1");
        // The tests of a dependency are not part of the binary of its dependent.
        w(
            "crates/b/tests/r.rs",
            "const P: &str = \"../../docs/site/page.md\";\n",
        );
        ws.external_inputs
            .push(("shared/inc.txt".into(), "a".into()));
        w("shared/inc.txt", "x");
        let out = d.path().join("out");
        let dg = |ws: &Workspace, p: &str| Fixtures::new(d.path(), ws).digest(p, &out);
        let (a, c, cc) = (dg(&ws, "a"), dg(&ws, "c"), dg(&ws, "cc"));
        w("docs/site/page.md", "two");
        assert_ne!(c, dg(&ws, "c"));
        assert_eq!(a, dg(&ws, "a"));
        assert_eq!(cc, dg(&ws, "cc"));
        w("out/tool-x", "v2");
        assert_ne!(cc, dg(&ws, "cc"));
        assert_eq!(a, dg(&ws, "a"));
        w("shared/inc.txt", "y");
        assert_ne!(a, dg(&ws, "a"));
    }

    fn bin(id: &str) -> Bin {
        Bin {
            id: id.into(),
            package: "p".into(),
            path: PathBuf::new(),
        }
    }

    #[test]
    fn record_step() {
        let d = tempfile::tempdir().unwrap();
        let path = d.path().join("s.json");
        let (b1, b2) = (bin("p"), bin("p::it"));
        let todo = vec![(&b1, "k1".to_owned()), (&b2, "k2".to_owned())];
        // A failure records nothing and is returned.
        let mut s = Store::default();
        let r = record(
            Err(anyhow::anyhow!("fail")),
            &todo,
            |_| Ok("k1".into()),
            None,
            &mut s,
            &path,
        );
        assert!(r.is_err());
        assert!(!s.contains("k1") && !Store::load(&path).contains("k1"));
        // A pass records the binaries whose key is unchanged, not a rebuilt one.
        let rekey = |b: &Bin| Ok(if b.id == "p" { "k1" } else { "changed" }.to_owned());
        record(Ok(()), &todo, rekey, None, &mut s, &path).unwrap();
        let saved = Store::load(&path);
        assert!(saved.contains("k1") && !saved.contains("k2") && !saved.contains("changed"));
    }

    const REPORT: &str = r#"<?xml version="1.0" encoding="UTF-8"?>
<testsuites name="nextest-run" tests="6" failures="1" errors="0">
    <testsuite name="a" tests="2" skipped="0" errors="0" failures="0">
        <testcase name="t1" classname="a"/>
        <testcase name="t2" classname="a"/>
    </testsuite>
    <testsuite name="b::it" tests="2" skipped="0" errors="0" failures="1">
        <testcase name="t1" classname="b::it"><failure message="boom"/></testcase>
        <testcase name="t2" classname="b::it"/>
    </testsuite>
    <testsuite name="c" tests="1" skipped="0" errors="1" failures="0">
        <testcase name="t1" classname="c"><error message="crash"/></testcase>
    </testsuite>
    <testsuite name="d" tests="1" skipped="0" errors="0" failures="0">
        <testcase name="t1" classname="d"><flakyFailure message="x"/></testcase>
    </testsuite>
    <testsuite name="e" tests="1" skipped="0" errors="0" failures="0">
        <testcase name="t1" classname="e"/>
    </testsuite>
</testsuites>
"#;

    /// The report path of the code is the one the nextest configuration produces.
    #[test]
    fn report_path_matches_the_nextest_config() {
        let cfg = fs::read_to_string(crate::workspace_root().join(".config/nextest.toml")).unwrap();
        assert!(cfg.contains("[profile.default.junit]"), "{cfg}");
        assert!(cfg.contains("path = \"junit.xml\""), "{cfg}");
        assert!(!cfg.contains("[store]"), "{cfg}");
        assert_eq!(junit_file("default"), "target/nextest/default/junit.xml");
        // The nightly profile writes its own report, and the config says so.
        assert!(cfg.contains("[profile.nightly.junit]"), "{cfg}");
        assert_eq!(junit_file("nightly"), "target/nextest/nightly/junit.xml");
    }

    /// The default profile adds no argument; another one names itself.
    #[test]
    fn a_profile_other_than_default_is_an_argument() {
        assert_eq!(profile_args("default"), Vec::<String>::new());
        assert_eq!(profile_args("nightly"), ["--profile", "nightly"]);
    }

    #[test]
    fn junit_names_only_clean_binaries() {
        let p = passed_binaries(REPORT);
        assert_eq!(p.iter().map(String::as_str).collect::<Vec<_>>(), ["a", "e"]);
        assert!(passed_binaries("").is_empty());
        assert!(passed_binaries("<testsuite name=\"x\" errors=\"0\"").is_empty());
    }

    /// Binary `a` passes and `b::it` fails: the failed run still records `a`, never `b::it`, and
    /// the next run leaves `a` out and runs `b::it` again.
    #[test]
    fn failed_run_keeps_the_passed_binaries() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("s.json");
        let (pass, fail) = (bin("a"), bin("b::it"));
        let todo = vec![(&pass, "ka".to_owned()), (&fail, "kb".to_owned())];
        let keys = |x: &Bin| Ok(format!("k{}", &x.id[..1]));
        let passed = passed_binaries(REPORT);
        let mut store = Store::default();
        let r = record(
            Err(anyhow::anyhow!("fail")),
            &todo,
            keys,
            Some(&passed),
            &mut store,
            &path,
        );
        assert!(r.is_err(), "the run still fails");
        let saved = Store::load(&path);
        assert!(saved.contains("ka") && !saved.contains("kb"));
        // The next run: `a` is a hit, `b::it` is to run.
        let (hit, run): (Vec<_>, Vec<_>) = [&pass, &fail]
            .into_iter()
            .partition(|x| saved.contains(&format!("k{}", &x.id[..1])));
        assert_eq!(hit.len(), 1);
        assert_eq!(hit[0].id, "a");
        assert_eq!(run[0].id, "b::it");
    }

    #[test]
    fn gui_view_fixtures_and_companion_change_the_key() {
        let (d, ws) = setup();
        let w = |f: &str, t: &str| {
            let p = d.path().join(f);
            fs::create_dir_all(p.parent().unwrap()).unwrap();
            fs::write(p, t).unwrap();
        };
        w("crates/a/src/lib.rs", "// ../..\n");
        w("bench/other.toml", "view one");
        w("bench/flows/other.toml", "flow one");
        w(
            "crates/cc/tests/view.rs",
            "env!(\"CARGO_BIN_EXE_siliconcraft\");\n",
        );
        w("out/siliconcraft", "first executable");
        let dg = |p: &str| Fixtures::new(d.path(), &ws).digest(p, &d.path().join("out"));
        let original = dg("a");
        w("bench/other.toml", "view two");
        let after_view = dg("a");
        assert_ne!(original, after_view);
        w("bench/flows/other.toml", "flow two");
        assert_ne!(after_view, dg("a"));
        let companion = dg("cc");
        w("out/siliconcraft", "second executable");
        assert_ne!(companion, dg("cc"));
    }

    /// The tests that read the format page name it, and the one that starts the fake slang
    /// worker names it, in the real workspace.
    #[test]
    fn real_workspace_inputs() {
        let root = crate::workspace_root();
        let ws = affected::load(&root).unwrap();
        let mut fx = Fixtures::new(&root, &ws);
        let page = "docs/site/src/content/docs/formats/word-text.md";
        assert!(fx.references("craft-word", true).files.contains(page));
        assert!(fx.references("craft-word-model", true).files.contains(page));
        assert!(
            fx.references("xtask-stack", true).root,
            "view benchmarks must include root fixtures in their key"
        );
        assert!(
            fx.references("siliconcraft", true)
                .bins
                .contains("siliconcraft")
        );
        assert!(
            fx.references("craft-frontend", true)
                .bins
                .contains("sc-fake-slang")
        );
    }
}
