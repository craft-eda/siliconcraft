//! `cargo xtask bench corpus stale`: which targets need a new run.
//!
//! A target is stale when its newest recorded result is missing, was made on a dirty tree, names
//! a commit that is not on the main branch, or names a commit from which the inputs of the
//! sweeps changed on the main branch. Result files are read with the types of their writers.

use std::fmt::{self, Write as _};
use std::path::{Path, PathBuf};
use std::process::Command;

use anyhow::{Context, Result, bail};

use super::kit::Kit;
use super::set::Corpus;
use super::{pnr, results, synth};

/// The paths whose change makes a recorded result out of date.
pub(crate) const INPUTS: &[&str] = &[
    "crates/",
    "workers/",
    "Cargo.lock",
    "flake.lock",
    "flake.nix",
    "nix/",
    "bench/corpus/",
    "bench/flows/",
    "xtask-stack/src/pulp/",
];

/// Why a target is stale.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum Reason {
    /// `--force`.
    Forced,
    /// No result file.
    NoResult,
    /// The newest result was made on a dirty tree.
    Dirty,
    /// The commit of the newest result is not an ancestor of the main branch.
    NotOnMain,
    /// These inputs changed since the commit of the newest result.
    Changed(Vec<String>),
}

impl fmt::Display for Reason {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Reason::Forced => f.write_str("forced"),
            Reason::NoResult => f.write_str("no result"),
            Reason::Dirty => f.write_str("result from a dirty tree"),
            Reason::NotOnMain => f.write_str("result commit is not on main"),
            Reason::Changed(files) => write!(f, "changed: {}", files.join(", ")),
        }
    }
}

/// The state of one target.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Stale {
    /// The corpus of the target.
    pub corpus: Corpus,
    /// The `bench corpus` subcommand that runs the target.
    pub subcommand: &'static str,
    pub target_id: &'static str,
    /// `None` when the newest result is current.
    pub reason: Option<Reason>,
}

/// The commit and the dirty flag of a result file.
type Recorded = (String, bool);

/// Reads the commit and dirty flag from the text of a result file.
type Reader = fn(&str) -> Result<Recorded>;

fn read_elaborate(text: &str) -> Result<Recorded> {
    let s = results::Sweep::parse(text)?;
    Ok((s.siliconcraft_commit, s.siliconcraft_dirty))
}

fn read_synth(text: &str) -> Result<Recorded> {
    let s = synth::Sweep::parse(text)?;
    Ok((s.siliconcraft_commit, s.siliconcraft_dirty))
}

fn read_pnr(text: &str) -> Result<Recorded> {
    let s = pnr::Sweep::parse(text)?;
    Ok((s.siliconcraft_commit, s.siliconcraft_dirty))
}

/// Whether a file name is a stamped result: `YYYYMMDDTHHMMSSZ-<target>.json`.
pub(crate) fn is_stamped(name: &str) -> bool {
    let Some(stem) = name.strip_suffix(".json") else {
        return false;
    };
    let b = stem.as_bytes();
    b.len() > 16
        && b[..8].iter().all(u8::is_ascii_digit)
        && b[8] == b'T'
        && b[9..15].iter().all(u8::is_ascii_digit)
        && b[15] == b'Z'
}

/// The path of the newest stamped result of `target` (the greatest stamped file name) other
/// than the file called `except`, or `None` when there is none.
pub(crate) fn newest_path(
    root: &Path,
    corpus: Corpus,
    target: &str,
    except: Option<&str>,
) -> Result<Option<PathBuf>> {
    let dir = root.join(corpus.results_dir()).join(target);
    let entries = match std::fs::read_dir(&dir) {
        Ok(e) => e,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(None),
        Err(e) => return Err(e).with_context(|| format!("cannot read {}", dir.display())),
    };
    let mut names = Vec::new();
    for entry in entries {
        let name = entry?.file_name().to_string_lossy().into_owned();
        if is_stamped(&name) && Some(name.as_str()) != except {
            names.push(name);
        }
    }
    Ok(names.iter().max().map(|n| dir.join(n)))
}

/// The commit and dirty flag of the newest result of `target`, or `None` when there is none.
fn newest(root: &Path, corpus: Corpus, target: &str, read: Reader) -> Result<Option<Recorded>> {
    let Some(path) = newest_path(root, corpus, target, None)? else {
        return Ok(None);
    };
    let text = std::fs::read_to_string(&path)
        .with_context(|| format!("cannot read {}", path.display()))?;
    read(&text)
        .with_context(|| format!("cannot parse {}", path.display()))
        .map(Some)
}

/// Runs git in `root`; `Ok(None)` on a non-zero exit.
fn git(root: &Path, args: &[&str]) -> Result<Option<String>> {
    let out = Command::new("git")
        .arg("-C")
        .arg(root)
        .args(args)
        .output()
        .context("cannot run git")?;
    if !out.status.success() {
        return Ok(None);
    }
    Ok(Some(String::from_utf8_lossy(&out.stdout).trim().to_owned()))
}

/// The full commit id of `main`.
fn main_sha(root: &Path, main: &str) -> Result<String> {
    match git(
        root,
        &["rev-parse", "--verify", &format!("{main}^{{commit}}")],
    )? {
        Some(sha) if !sha.is_empty() => Ok(sha),
        _ => bail!("cannot resolve {main}"),
    }
}

fn reason_for(
    root: &Path,
    main: &str,
    recorded: Option<Recorded>,
    force: bool,
) -> Result<Option<Reason>> {
    if force {
        return Ok(Some(Reason::Forced));
    }
    let Some((commit, dirty)) = recorded else {
        return Ok(Some(Reason::NoResult));
    };
    if dirty {
        return Ok(Some(Reason::Dirty));
    }
    if git(root, &["merge-base", "--is-ancestor", &commit, main])?.is_none() {
        return Ok(Some(Reason::NotOnMain));
    }
    let mut args = vec!["diff", "--name-only", &commit, main, "--"];
    args.extend(INPUTS);
    let Some(diff) = git(root, &args)? else {
        bail!("cannot compare {commit} with {main}");
    };
    let files: Vec<String> = diff.lines().map(str::to_owned).collect();
    Ok((!files.is_empty()).then_some(Reason::Changed(files)))
}

/// The state of every target. `main` is the branch the results are compared with.
pub(crate) fn stale(root: &Path, main: &str, force: bool) -> Result<Vec<Stale>> {
    main_sha(root, main)?;
    let sky130 = Kit::Sky130.target();
    // The elaborate sweep covers both corpora: it runs when either has no current result.
    let targets: [(Corpus, &'static str, &'static str, Reader); 4] = [
        (Corpus::Pulp, "elaborate", "sc-elaborate", read_elaborate),
        (
            Corpus::RtlBench,
            "elaborate",
            "sc-elaborate",
            read_elaborate,
        ),
        (Corpus::Pulp, "synth", sky130, read_synth),
        (Corpus::Pulp, "pnr", pnr::target(Kit::Sky130), read_pnr),
    ];
    let mut out = Vec::new();
    for (corpus, subcommand, target_id, read) in targets {
        let recorded = newest(root, corpus, target_id, read)?;
        out.push(Stale {
            corpus,
            subcommand,
            target_id,
            reason: reason_for(root, main, recorded, force)?,
        });
    }
    Ok(out)
}

/// The text appended to `GITHUB_OUTPUT`.
fn github_output(states: &[Stale], sha: &str) -> String {
    let mut s = String::new();
    let _ = writeln!(s, "run={}", states.iter().any(|t| t.reason.is_some()));
    // One line for each subcommand, true when any of its targets is stale.
    let mut seen: Vec<&str> = Vec::new();
    for t in states {
        if !seen.contains(&t.subcommand) {
            seen.push(t.subcommand);
            let any = states
                .iter()
                .any(|u| u.subcommand == t.subcommand && u.reason.is_some());
            let _ = writeln!(s, "{}={any}", t.subcommand);
        }
    }
    let _ = writeln!(s, "sha={sha}");
    s
}

/// The command: prints one line per target and writes `GITHUB_OUTPUT` when it is set.
pub(crate) fn run(root: &Path, main: &str, force: bool) -> Result<()> {
    let states = stale(root, main, force)?;
    for t in &states {
        match &t.reason {
            Some(r) => println!("{}: stale ({r})", t.corpus.label(t.target_id)),
            None => println!("{}: current", t.corpus.label(t.target_id)),
        }
    }
    if let Some(path) = std::env::var_os("GITHUB_OUTPUT") {
        let text = github_output(&states, &main_sha(root, main)?);
        let mut f = std::fs::OpenOptions::new()
            .append(true)
            .create(true)
            .open(&path)
            .with_context(|| format!("cannot open {}", Path::new(&path).display()))?;
        std::io::Write::write_all(&mut f, text.as_bytes())?;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use std::collections::BTreeMap;
    use std::path::PathBuf;

    use super::*;

    fn git_ok(root: &Path, args: &[&str]) -> String {
        let out = Command::new("git")
            .arg("-C")
            .arg(root)
            .args(["-c", "user.name=t", "-c", "user.email=t@example.com"])
            .args(args)
            .output()
            .unwrap();
        assert!(out.status.success(), "git {args:?}: {out:?}");
        String::from_utf8(out.stdout).unwrap().trim().to_owned()
    }

    fn commit_file(root: &Path, file: &str, content: &str) -> String {
        let path = root.join(file);
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(path, content).unwrap();
        git_ok(root, &["add", "-A"]);
        git_ok(root, &["commit", "-q", "-m", file]);
        git_ok(root, &["rev-parse", "HEAD"])
    }

    fn machine() -> results::Machine {
        results::Machine {
            host_id: "0123456789abcdef".into(),
            cpu_model: "cpu".into(),
            cores: 1,
            mem_total_mib: 1,
            kernel: "6".into(),
        }
    }

    /// The text of an elaborate result for `commit`.
    fn elaborate_text(stamp: &str, commit: &str, dirty: bool) -> String {
        results::Sweep {
            schema_version: results::SCHEMA_VERSION,
            id: format!("{stamp}-sc-elaborate"),
            target_id: "sc-elaborate".into(),
            corpus_version: "v".into(),
            corpus_commit: "c".into(),
            corpus_path: "/p".into(),
            siliconcraft_commit: commit.into(),
            siliconcraft_dirty: dirty,
            flake_lock_sha256: "f".into(),
            tool_version: "t".into(),
            timeout_s: 1,
            mem_cap_mib: 1,
            machine: machine(),
            rows: vec![],
            skipped: vec![],
        }
        .text()
        .unwrap()
    }

    /// The text of a synth result for `commit`.
    fn synth_text(stamp: &str, commit: &str, dirty: bool) -> String {
        synth::Sweep {
            schema_version: synth::SCHEMA_VERSION,
            id: format!("{stamp}-sc-synth-sky130"),
            target_id: Kit::Sky130.target().into(),
            corpus_version: "v".into(),
            corpus_commit: "c".into(),
            corpus_path: "/p".into(),
            siliconcraft_commit: commit.into(),
            siliconcraft_dirty: dirty,
            flake_lock_sha256: "f".into(),
            tool_version: "t".into(),
            library: "l".into(),
            dont_use: vec![],
            cpu_limit_s: 1,
            wall_limit_s: 1,
            mem_cap_mib: 1,
            threads: 1,
            machine: machine(),
            rows: vec![],
            skipped: vec![],
            issues: BTreeMap::new(),
        }
        .text()
        .unwrap()
    }

    /// The text of a pnr result for `commit`.
    fn pnr_text(stamp: &str, commit: &str, dirty: bool) -> String {
        pnr::Sweep {
            schema_version: pnr::SCHEMA_VERSION,
            id: format!("{stamp}-sc-pnr-sky130"),
            target_id: pnr::target(Kit::Sky130).into(),
            corpus_version: "v".into(),
            corpus_commit: "c".into(),
            corpus_path: "/p".into(),
            siliconcraft_commit: commit.into(),
            siliconcraft_dirty: dirty,
            flake_lock_sha256: "f".into(),
            tool_version: "t".into(),
            library: "l".into(),
            dont_use: vec![],
            cpu_limit_s: None,
            wall_limit_s: None,
            mem_cap_mib: 1,
            threads: 1,
            machine: machine(),
            rows: vec![],
            skipped: vec![],
            issues: BTreeMap::new(),
        }
        .text()
        .unwrap()
    }

    struct Repo {
        _tmp: tempfile::TempDir,
        root: PathBuf,
        /// The commit the results name.
        base: String,
    }

    /// A repository whose first commit is `base`; the results of both targets name it and
    /// are committed second (unless `results` is false); branch `main`.
    fn repo(dirty: bool, elaborate: bool, synth: bool) -> Repo {
        let tmp = tempfile::tempdir().unwrap();
        let root = tmp.path().canonicalize().unwrap();
        git_ok(&root, &["init", "-q", "-b", "main"]);
        let base = commit_file(&root, "README", "x\n");
        let dir = root.join(Corpus::Pulp.results_dir());
        if elaborate {
            for corpus in [Corpus::Pulp, Corpus::RtlBench] {
                let d = root.join(corpus.results_dir()).join("sc-elaborate");
                std::fs::create_dir_all(&d).unwrap();
                std::fs::write(
                    d.join("20261101T000000Z-sc-elaborate.json"),
                    elaborate_text("20261101T000000Z", &base, dirty),
                )
                .unwrap();
            }
        }
        if synth {
            let d = dir.join("sc-synth-sky130");
            std::fs::create_dir_all(&d).unwrap();
            std::fs::write(
                d.join("20261101T000000Z-sc-synth-sky130.json"),
                synth_text("20261101T000000Z", &base, dirty),
            )
            .unwrap();
            let d = dir.join("sc-pnr-sky130");
            std::fs::create_dir_all(&d).unwrap();
            std::fs::write(
                d.join("20261101T000000Z-sc-pnr-sky130.json"),
                pnr_text("20261101T000000Z", &base, dirty),
            )
            .unwrap();
        }
        git_ok(&root, &["add", "-A"]);
        git_ok(&root, &["commit", "-q", "-m", "results"]);
        Repo {
            _tmp: tmp,
            root,
            base,
        }
    }

    fn reasons(r: &Repo, force: bool) -> Vec<(String, Option<Reason>)> {
        stale(&r.root, "main", force)
            .unwrap()
            .into_iter()
            .map(|s| (s.corpus.label(s.target_id), s.reason))
            .collect()
    }

    #[test]
    fn docs_change_is_current() {
        let r = repo(false, true, true);
        commit_file(&r.root, "docs/x.md", "y\n");
        assert_eq!(
            reasons(&r, false),
            [
                ("sc-elaborate".to_owned(), None),
                ("rtl-bench/sc-elaborate".to_owned(), None),
                ("sc-synth-sky130".to_owned(), None),
                ("sc-pnr-sky130".to_owned(), None)
            ]
        );
    }

    #[test]
    fn crate_change_is_stale() {
        let r = repo(false, true, true);
        commit_file(&r.root, "crates/sc-db/src/lib.rs", "y\n");
        let changed = Some(Reason::Changed(vec!["crates/sc-db/src/lib.rs".into()]));
        assert_eq!(
            reasons(&r, false),
            [
                ("sc-elaborate".to_owned(), changed.clone()),
                ("rtl-bench/sc-elaborate".to_owned(), changed.clone()),
                ("sc-synth-sky130".to_owned(), changed.clone()),
                ("sc-pnr-sky130".to_owned(), changed)
            ]
        );
    }

    #[test]
    fn dirty_result_is_stale() {
        let r = repo(true, true, true);
        let got = reasons(&r, false);
        assert_eq!(got[0].1, Some(Reason::Dirty));
        assert_eq!(got[1].1, Some(Reason::Dirty));
        assert_eq!(got[2].1, Some(Reason::Dirty));
        assert_eq!(got[3].1, Some(Reason::Dirty));
    }

    #[test]
    fn missing_result_is_stale() {
        let r = repo(false, true, false);
        assert_eq!(
            reasons(&r, false),
            [
                ("sc-elaborate".to_owned(), None),
                ("rtl-bench/sc-elaborate".to_owned(), None),
                ("sc-synth-sky130".to_owned(), Some(Reason::NoResult)),
                ("sc-pnr-sky130".to_owned(), Some(Reason::NoResult))
            ]
        );
    }

    #[test]
    fn forced_is_stale() {
        let r = repo(false, true, true);
        let got = reasons(&r, true);
        assert!(got.iter().all(|(_, why)| *why == Some(Reason::Forced)));
    }

    #[test]
    fn commit_not_on_main_is_stale() {
        let r = repo(false, true, false);
        let absent = "0123456789abcdef0123456789abcdef01234567";
        let file = r
            .root
            .join(Corpus::Pulp.results_dir())
            .join("sc-elaborate/20261102T000000Z-sc-elaborate.json");
        std::fs::write(&file, elaborate_text("20261102T000000Z", absent, false)).unwrap();
        assert_eq!(reasons(&r, false)[0].1, Some(Reason::NotOnMain));
        // A commit that exists but is on another branch is not on main either.
        git_ok(&r.root, &["checkout", "-q", "-b", "side"]);
        let side = commit_file(&r.root, "side.txt", "s\n");
        git_ok(&r.root, &["checkout", "-q", "main"]);
        std::fs::write(&file, elaborate_text("20261102T000000Z", &side, false)).unwrap();
        assert_eq!(reasons(&r, false)[0].1, Some(Reason::NotOnMain));
    }

    #[test]
    fn newest_ignores_other_files() {
        let r = repo(false, true, false);
        let d = r.root.join(Corpus::Pulp.results_dir()).join("sc-elaborate");
        // An older stamped file that is dirty, a newer one that is clean, and junk.
        std::fs::write(
            d.join("20260101T000000Z-sc-elaborate.json"),
            elaborate_text("20260101T000000Z", &r.base, true),
        )
        .unwrap();
        std::fs::write(d.join(".DS_Store"), "junk").unwrap();
        std::fs::write(d.join("notes.json"), "not a sweep").unwrap();
        assert_eq!(reasons(&r, false)[0].1, None);
        // A stamped file later than the clean one is the one read.
        std::fs::write(
            d.join("20271231T000000Z-sc-elaborate.json"),
            elaborate_text("20271231T000000Z", &r.base, true),
        )
        .unwrap();
        assert_eq!(reasons(&r, false)[0].1, Some(Reason::Dirty));
    }

    #[test]
    fn an_unparsable_newest_file_is_an_error() {
        let r = repo(false, true, true);
        let d = r.root.join(Corpus::Pulp.results_dir()).join("sc-elaborate");
        std::fs::write(d.join("20271231T000000Z-sc-elaborate.json"), "{}").unwrap();
        let e = stale(&r.root, "main", false).unwrap_err();
        assert!(format!("{e:#}").contains("20271231T000000Z-sc-elaborate.json"));
    }

    #[test]
    fn an_unknown_main_is_an_error() {
        let r = repo(false, true, true);
        let e = stale(&r.root, "origin/nope", false).unwrap_err();
        assert_eq!(e.to_string(), "cannot resolve origin/nope");
    }

    #[test]
    fn output_lines() {
        let states = [
            Stale {
                corpus: Corpus::Pulp,
                subcommand: "elaborate",
                target_id: "sc-elaborate",
                reason: None,
            },
            Stale {
                corpus: Corpus::Pulp,
                subcommand: "synth",
                target_id: "sc-synth-sky130",
                reason: Some(Reason::NoResult),
            },
            Stale {
                corpus: Corpus::Pulp,
                subcommand: "pnr",
                target_id: "sc-pnr-sky130",
                reason: None,
            },
        ];
        assert_eq!(
            github_output(&states, "abc"),
            "run=true\nelaborate=false\nsynth=true\npnr=false\nsha=abc\n"
        );
        assert_eq!(
            github_output(&states[..1], "abc"),
            "run=false\nelaborate=false\nsha=abc\n"
        );
        assert_eq!(
            Reason::Changed(vec!["a".into(), "b".into()]).to_string(),
            "changed: a, b"
        );
    }
    /// The elaborate sweep runs for both corpora: a missing or older result of the rtl-bench
    /// corpus alone makes `elaborate` true, so the nightly records it.
    #[test]
    fn a_missing_rtl_bench_result_makes_elaborate_stale() {
        let r = repo(false, true, true);
        let current = github_output(&stale(&r.root, "main", false).unwrap(), "abc");
        assert!(
            current.contains("run=false\nelaborate=false\n"),
            "{current}"
        );
        std::fs::remove_dir_all(r.root.join(Corpus::RtlBench.results_dir())).unwrap();
        git_ok(&r.root, &["add", "-A"]);
        git_ok(&r.root, &["commit", "-q", "-m", "no rtl-bench result"]);
        let got = reasons(&r, false);
        assert_eq!(got[0].1, None);
        assert_eq!(
            got[1],
            ("rtl-bench/sc-elaborate".to_owned(), Some(Reason::NoResult))
        );
        let text = github_output(&stale(&r.root, "main", false).unwrap(), "abc");
        assert_eq!(
            text,
            "run=true\nelaborate=true\nsynth=false\npnr=false\nsha=abc\n"
        );
    }

    #[test]
    fn stale_knows_three_targets() {
        let r = repo(false, true, true);
        let text = github_output(&stale(&r.root, "main", false).unwrap(), "abc");
        let keys: Vec<&str> = text
            .lines()
            .filter_map(|l| l.split_once('='))
            .map(|(k, _)| k)
            .collect();
        assert_eq!(keys, ["run", "elaborate", "synth", "pnr", "sha"]);
    }
}
