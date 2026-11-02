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
//! keys of the binaries that ran and passed are recorded; a failing run records nothing, so a
//! failure is never cached. The record is a small file under the target directory (per host,
//! never committed), bounded by [`MAX_ENTRIES`], oldest dropped first. `--no-test-cache` runs
//! everything.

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
    /// The nextest binary id, `sc-word::it` or `sc-word` for the library tests.
    pub id: String,
    /// The package: the part of the id before `::`.
    pub package: String,
    pub path: PathBuf,
}

/// The binaries and the target directory of `cargo nextest list --message-format json`.
pub fn parse_list(json: &str) -> Result<(Vec<Bin>, PathBuf)> {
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
    Ok((bins, PathBuf::from(target)))
}

/// The nextest filter that leaves out the binaries with these ids.
pub fn exclude_filter(ids: &[&str]) -> String {
    let parts: Vec<String> = ids.iter().map(|i| format!("binary_id(={i})")).collect();
    format!("not ({})", parts.join(" | "))
}

/// The variables of the environment that tests read, sorted. The build id changes with every
/// commit and no test result depends on it.
pub fn env_fingerprint(vars: impl Iterator<Item = (String, String)>) -> String {
    let mut v: Vec<String> = vars
        .filter(|(k, _)| {
            (k.starts_with("SC_") && !k.starts_with("SC_GIT_")) || k.starts_with("PROPTEST_")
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
    refs: BTreeMap<String, (BTreeSet<String>, bool)>,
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

    /// The crates (by package name) and whether the root folders that the sources of `pkg`
    /// name by a relative path.
    fn references(&mut self, pkg: &str) -> (BTreeSet<String>, bool) {
        if let Some(r) = self.refs.get(pkg) {
            return r.clone();
        }
        let mut found = BTreeSet::new();
        let mut root = false;
        if let Some(dir) = self.dir_of(pkg) {
            let mut all = Vec::new();
            walk(&dir, &mut all);
            let texts: Vec<String> = all
                .iter()
                .filter(|f| is_rust(f))
                .map(|f| fs::read_to_string(f).unwrap_or_default())
                .collect();
            for p in &self.ws.packages {
                let base = p.dir.rsplit('/').next().unwrap_or(&p.dir);
                if p.name != pkg && texts.iter().any(|t| refers_to(t, base)) {
                    found.insert(p.name.clone());
                }
            }
            root = texts.iter().any(|t| t.contains("../.."));
        }
        self.refs.insert(pkg.to_owned(), (found.clone(), root));
        (found, root)
    }

    /// The digest of everything the tests of `pkg` may read besides the binary.
    pub fn digest(&mut self, pkg: &str) -> String {
        // The dependency closure: the code of a dependency is in the binary, and so is the
        // path it reads at run time.
        let mut seen = BTreeSet::new();
        let mut todo = vec![pkg.to_owned()];
        while let Some(p) = todo.pop() {
            if !seen.insert(p.clone()) {
                continue;
            }
            if let Some(pk) = self.ws.packages.iter().find(|x| x.name == p) {
                todo.extend(pk.deps.iter().cloned());
            }
        }
        let mut h = Sha256::new();
        h.update(self.data(pkg, false));
        let mut extra = BTreeSet::new();
        let mut root = false;
        for p in &seen {
            let (r, rt) = self.references(p);
            extra.extend(r);
            root |= rt;
        }
        for e in extra {
            h.update(e.as_bytes());
            h.update(self.data(&e, true));
        }
        if root {
            h.update(self.root_data());
        }
        hex(h.finalize())
    }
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
        let tmp = path.with_extension("tmp");
        fs::write(&tmp, serde_json::to_string(self)?)?;
        fs::rename(&tmp, path)?;
        Ok(())
    }
}

/// Runs `cargo nextest run <scope> <extra> --locked --no-tests=pass` for the binaries whose
/// key has not passed yet.
pub fn nextest(
    root: &Path,
    scope: &[String],
    extra: &[&str],
    env: &[(&str, &str)],
    enabled: bool,
) -> Result<()> {
    let mut run_args: Vec<String> = vec!["nextest".into(), "run".into()];
    run_args.extend(scope.iter().cloned());
    run_args.extend(extra.iter().map(|s| (*s).to_owned()));
    run_args.extend(["--locked".into(), "--no-tests=pass".into()]);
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
    let json = cmd::output("cargo", &refs)?;
    let (bins, target) = parse_list(&json)?;
    let store_path = target.join(STORE_FILE);
    let mut store = Store::load(&store_path);
    let ws = affected::load(root)?;
    let mut fx = Fixtures::new(root, &ws);
    let config = fs::read(root.join(".config/nextest.toml")).unwrap_or_default();
    let envs = env_fingerprint(
        std::env::vars().chain(env.iter().map(|(k, v)| ((*k).to_owned(), (*v).to_owned()))),
    );
    let run = format!(
        "{}\n{}\n{}\n{}",
        run_args.join(" "),
        hex(Sha256::digest(&config)),
        envs,
        std::env::consts::ARCH
    );
    let mut cached = Vec::new();
    let mut todo = Vec::new();
    let mut todo_ids: Vec<String> = Vec::new();
    for b in &bins {
        let k = key(&b.path, &fx.digest(&b.package), &run)?;
        if store.contains(&k) {
            cached.push(b);
            store.insert(&k, MAX_ENTRIES);
        } else {
            todo.push(k);
            todo_ids.push(b.id.clone());
        }
    }
    eprintln!(
        "ci: test cache: cached: {} binaries, to run: {}",
        cached.len(),
        todo.len()
    );
    let names: Vec<&str> = todo_ids.iter().map(String::as_str).collect();
    eprintln!("ci: test cache: running {}", names.join(" "));
    if todo.is_empty() {
        return store.save(&store_path);
    }
    let ids: Vec<&str> = cached.iter().map(|b| b.id.as_str()).collect();
    go((!ids.is_empty()).then(|| exclude_filter(&ids)))?;
    for k in &todo {
        store.insert(k, MAX_ENTRIES);
    }
    store.save(&store_path)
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
        Fixtures::new(d, ws).digest(p)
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
            ("HOME", "/h"),
        ]
        .map(|(k, v)| (k.to_owned(), v.to_owned()));
        assert_eq!(
            env_fingerprint(vars.into_iter()),
            "PROPTEST_RNG_SEED=1\nSC_SKY130_HD=/p"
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
        let json = r#"{"rust-build-meta":{"target-directory":"/t"},"rust-binaries":{
            "p::it":{"binary-path":"/t/debug/deps/it-1"},"p":{"binary-path":"/t/debug/deps/p-2"}}}"#;
        let (bins, t) = parse_list(json).unwrap();
        assert_eq!(t, PathBuf::from("/t"));
        assert_eq!(bins[0].id, "p");
        assert_eq!(bins[1].package, "p");
        assert_eq!(
            exclude_filter(&["p::it", "q"]),
            "not (binary_id(=p::it) | binary_id(=q))"
        );
    }
}
