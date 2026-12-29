//! `cargo xtask bench corpus stale`: whether the target needs a new run.
//!
//! The target is stale when its newest recorded result is missing, was made on a dirty tree, names
//! a commit that is not on the main branch, or names a commit from which the inputs of the
//! sweeps changed on the main branch. Result files are read with the types of their writers.

use std::fmt;
use std::path::Path;
use std::process::{Command, Output};

use anyhow::{Context, Result, bail};

use super::kit::Kit;
use super::pnr;
use crate::result_store::{self, Run};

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
    /// Git cannot tell whether the commit of the newest result is on the main branch, for example
    /// because this clone does not have the commit. Holds what git says.
    Unknown(String),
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
            Reason::Unknown(e) => write!(f, "cannot look for the result commit on main: {e}"),
            Reason::Changed(files) => write!(f, "changed: {}", files.join(", ")),
        }
    }
}

/// The state of one target.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Stale {
    pub target_id: &'static str,
    /// `None` when the newest result is current.
    pub reason: Option<Reason>,
}

/// The commit and the dirty flag of a result file.
type Recorded = (String, bool);

/// Reads the commit and dirty flag from the text of a result file.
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

/// The newest stamped result of `target` (the greatest stamped name) other than the one called
/// `except`, in either form (a file or an entry, see `result_store`), or `None` when there is
/// none.
pub(crate) fn newest_run(root: &Path, target: &str, except: Option<&str>) -> Result<Option<Run>> {
    let dir = root.join(super::set::RESULTS_DIR).join(target);
    Ok(result_store::list(&dir)?
        .into_iter()
        .filter(|r| is_stamped(&r.name()) && Some(r.name().as_str()) != except)
        .max_by_key(Run::name))
}

/// The commit and dirty flag of the newest result of `target`, or `None` when there is none.
/// An entry has both, so no object is read.
fn newest(root: &Path, target: &str) -> Result<Option<Recorded>> {
    let Some(run) = newest_run(root, target, None)? else {
        return Ok(None);
    };
    if let Some(e) = run.entry() {
        return match (e.commit.clone(), e.dirty) {
            (Some(c), Some(d)) => Ok(Some((c, d))),
            _ => bail!(
                "cannot parse {}: the entry has no commit or dirty flag",
                run.path.display()
            ),
        };
    }
    let text = std::fs::read_to_string(&run.path)
        .with_context(|| format!("cannot read {}", run.path.display()))?;
    read_pnr(&text)
        .with_context(|| format!("cannot parse {}", run.path.display()))
        .map(Some)
}

/// Runs git in `root`.
fn git_output(root: &Path, args: &[&str]) -> Result<Output> {
    Command::new("git")
        .arg("-C")
        .arg(root)
        .args(args)
        .output()
        .context("cannot run git")
}

/// The output of git in `root`; `Ok(None)` on a non-zero exit.
fn git(root: &Path, args: &[&str]) -> Result<Option<String>> {
    let out = git_output(root, args)?;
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
    // The exit is 0 for an ancestor and 1 for a commit that is none; every other one is an error.
    let on_main = git_output(root, &["merge-base", "--is-ancestor", &commit, main])?;
    match on_main.status.code() {
        Some(0) => {}
        Some(1) => return Ok(Some(Reason::NotOnMain)),
        _ => {
            let e = String::from_utf8_lossy(&on_main.stderr).trim().to_owned();
            return Ok(Some(Reason::Unknown(e)));
        }
    }
    // With `-z` git writes each path as it is, without quotes, and ends it with a zero byte.
    let mut args = vec!["diff", "--name-only", "-z", &commit, main, "--"];
    args.extend(INPUTS);
    let Some(diff) = git(root, &args)? else {
        bail!("cannot compare {commit} with {main}");
    };
    let files: Vec<String> = diff.split_terminator('\0').map(str::to_owned).collect();
    Ok((!files.is_empty()).then_some(Reason::Changed(files)))
}

/// The state of the place-and-route target. `main` is the branch the results are compared with.
pub(crate) fn stale(root: &Path, main: &str, force: bool) -> Result<Stale> {
    main_sha(root, main)?;
    let target_id = pnr::target(Kit::SKY130);
    let recorded = newest(root, target_id)?;
    Ok(Stale {
        target_id,
        reason: reason_for(root, main, recorded, force)?,
    })
}

/// The text appended to `GITHUB_OUTPUT`: `pnr` is true when the target is stale.
fn github_output(state: &Stale, sha: &str) -> String {
    format!("pnr={}\nsha={sha}\n", state.reason.is_some())
}

/// The command: prints the state of the target and writes `GITHUB_OUTPUT` when it is set.
pub(crate) fn run(root: &Path, main: &str, force: bool) -> Result<()> {
    let state = stale(root, main, force)?;
    let label = state.target_id;
    match &state.reason {
        Some(r) => println!("{label}: stale ({r})"),
        None => println!("{label}: current"),
    }
    if let Some(path) = std::env::var_os("GITHUB_OUTPUT") {
        let text = github_output(&state, &main_sha(root, main)?);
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

    use super::super::results;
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

    /// The text of a pnr result for `commit`.
    fn pnr_text(stamp: &str, commit: &str, dirty: bool) -> String {
        pnr::Sweep {
            missing: Vec::new(),
            schema_version: pnr::SCHEMA_VERSION,
            id: format!("{stamp}-sc-pnr-sky130"),
            target_id: pnr::target(Kit::SKY130).into(),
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
        /// The commit the result names.
        base: String,
    }

    /// A repository whose first commit is `base`; the result names it and is committed second
    /// (unless `result` is false); branch `main`.
    fn repo(dirty: bool, result: bool) -> Repo {
        let tmp = tempfile::tempdir().unwrap();
        let root = tmp.path().canonicalize().unwrap();
        git_ok(&root, &["init", "-q", "-b", "main"]);
        let base = commit_file(&root, "README", "x\n");
        if result {
            let d = root
                .join(crate::pulp::set::RESULTS_DIR)
                .join("sc-pnr-sky130");
            std::fs::create_dir_all(&d).unwrap();
            std::fs::write(
                d.join("20261101T000000Z-sc-pnr-sky130.json"),
                pnr_text("20261101T000000Z", &base, dirty),
            )
            .unwrap();
        }
        if result {
            git_ok(&root, &["add", "-A"]);
            git_ok(&root, &["commit", "-q", "-m", "results"]);
        }
        Repo {
            _tmp: tmp,
            root,
            base,
        }
    }

    fn reason(r: &Repo, force: bool) -> Option<Reason> {
        stale(&r.root, "main", force).unwrap().reason
    }

    #[test]
    fn docs_change_is_current() {
        let r = repo(false, true);
        commit_file(&r.root, "docs/x.md", "y\n");
        let s = stale(&r.root, "main", false).unwrap();
        assert_eq!(s.target_id, "sc-pnr-sky130");
        assert_eq!(s.reason, None);
    }

    #[test]
    fn crate_change_is_stale() {
        let r = repo(false, true);
        commit_file(&r.root, "crates/sc-db/src/lib.rs", "y\n");
        assert_eq!(
            reason(&r, false),
            Some(Reason::Changed(vec!["crates/sc-db/src/lib.rs".into()]))
        );
    }

    #[test]
    fn a_changed_path_is_named_as_it_is() {
        let r = repo(false, true);
        commit_file(&r.root, "crates/a/ü \"b\".rs", "y\n");
        commit_file(&r.root, "crates/a/c.rs", "y\n");
        assert_eq!(
            reason(&r, false),
            Some(Reason::Changed(vec![
                "crates/a/c.rs".into(),
                "crates/a/ü \"b\".rs".into()
            ]))
        );
    }

    #[test]
    fn dirty_result_is_stale() {
        let r = repo(true, true);
        assert_eq!(reason(&r, false), Some(Reason::Dirty));
    }

    #[test]
    fn missing_result_is_stale() {
        let r = repo(false, false);
        assert_eq!(reason(&r, false), Some(Reason::NoResult));
    }

    /// Replaces the result file of `repo` by its entry. No store is configured in the temporary
    /// repository and the object is nowhere, so a read of the object would fail.
    fn as_entry(r: &Repo) {
        let d = r
            .root
            .join(crate::pulp::set::RESULTS_DIR)
            .join("sc-pnr-sky130");
        let file = d.join("20261101T000000Z-sc-pnr-sky130.json");
        let text = std::fs::read_to_string(&file).unwrap();
        let e = crate::result_store::Entry::of(
            "sc-pnr-sky130",
            "20261101T000000Z-sc-pnr-sky130",
            &text,
        )
        .unwrap();
        std::fs::remove_file(&file).unwrap();
        std::fs::write(
            d.join("20261101T000000Z-sc-pnr-sky130.toml"),
            e.text().unwrap(),
        )
        .unwrap();
    }

    #[test]
    fn stale_reads_entries_and_needs_no_network() {
        let r = repo(false, true);
        as_entry(&r);
        assert_eq!(reason(&r, false), None);
        commit_file(&r.root, "crates/sc-db/src/lib.rs", "y\n");
        assert_eq!(
            reason(&r, false),
            Some(Reason::Changed(vec!["crates/sc-db/src/lib.rs".into()]))
        );
        let r = repo(true, true);
        as_entry(&r);
        assert_eq!(reason(&r, false), Some(Reason::Dirty));
        // A newer file next to the entry of an older run is the newest.
        let d = r
            .root
            .join(crate::pulp::set::RESULTS_DIR)
            .join("sc-pnr-sky130");
        std::fs::write(
            d.join("20271231T000000Z-sc-pnr-sky130.json"),
            pnr_text("20271231T000000Z", &r.base, false),
        )
        .unwrap();
        assert_eq!(reason(&r, false), None);
    }

    #[test]
    fn an_entry_without_commit_is_an_error_naming_it() {
        let r = repo(false, true);
        as_entry(&r);
        let p = r
            .root
            .join(crate::pulp::set::RESULTS_DIR)
            .join("sc-pnr-sky130/20261101T000000Z-sc-pnr-sky130.toml");
        let text = std::fs::read_to_string(&p).unwrap();
        let cut: String = text
            .lines()
            .filter(|l| !l.starts_with("commit"))
            .collect::<Vec<_>>()
            .join("\n");
        std::fs::write(&p, cut + "\n").unwrap();
        let e = stale(&r.root, "main", false).unwrap_err();
        assert!(
            format!("{e:#}").contains("no commit or dirty flag"),
            "{e:#}"
        );
    }

    #[test]
    fn forced_is_stale() {
        let r = repo(false, true);
        assert_eq!(reason(&r, true), Some(Reason::Forced));
    }

    #[test]
    fn commit_not_on_main_is_stale() {
        let r = repo(false, true);
        let absent = "0123456789abcdef0123456789abcdef01234567";
        let file = r
            .root
            .join(crate::pulp::set::RESULTS_DIR)
            .join("sc-pnr-sky130/20261102T000000Z-sc-pnr-sky130.json");
        std::fs::write(&file, pnr_text("20261102T000000Z", absent, false)).unwrap();
        // The repository does not have the commit: git gives an error, which the reason names.
        let Some(Reason::Unknown(e)) = reason(&r, false) else {
            panic!("a commit that is not in the repository has the reason `Unknown`");
        };
        assert!(e.contains(absent), "{e}");
        // A commit that exists but is on another branch is not on main.
        git_ok(&r.root, &["checkout", "-q", "-b", "side"]);
        let side = commit_file(&r.root, "side.txt", "s\n");
        git_ok(&r.root, &["checkout", "-q", "main"]);
        std::fs::write(&file, pnr_text("20261102T000000Z", &side, false)).unwrap();
        assert_eq!(reason(&r, false), Some(Reason::NotOnMain));
    }

    #[test]
    fn newest_ignores_other_files() {
        let r = repo(false, true);
        let d = r
            .root
            .join(crate::pulp::set::RESULTS_DIR)
            .join("sc-pnr-sky130");
        // An older stamped file that is dirty, a newer one that is clean, and junk.
        std::fs::write(
            d.join("20260101T000000Z-sc-pnr-sky130.json"),
            pnr_text("20260101T000000Z", &r.base, true),
        )
        .unwrap();
        std::fs::write(d.join(".DS_Store"), "junk").unwrap();
        std::fs::write(d.join("notes.json"), "not a sweep").unwrap();
        assert_eq!(reason(&r, false), None);
        // A stamped file later than the clean one is the one read.
        std::fs::write(
            d.join("20271231T000000Z-sc-pnr-sky130.json"),
            pnr_text("20271231T000000Z", &r.base, true),
        )
        .unwrap();
        assert_eq!(reason(&r, false), Some(Reason::Dirty));
    }

    #[test]
    fn an_unparsable_newest_file_is_an_error() {
        let r = repo(false, true);
        let d = r
            .root
            .join(crate::pulp::set::RESULTS_DIR)
            .join("sc-pnr-sky130");
        std::fs::write(d.join("20271231T000000Z-sc-pnr-sky130.json"), "{}").unwrap();
        let e = stale(&r.root, "main", false).unwrap_err();
        assert!(format!("{e:#}").contains("20271231T000000Z-sc-pnr-sky130.json"));
    }

    #[test]
    fn an_unknown_main_is_an_error() {
        let r = repo(false, true);
        let e = stale(&r.root, "origin/nope", false).unwrap_err();
        assert_eq!(e.to_string(), "cannot resolve origin/nope");
    }

    #[test]
    fn output_lines_are_the_pnr_flag_and_the_sha() {
        let state = |reason| Stale {
            target_id: "sc-pnr-sky130",
            reason,
        };
        assert_eq!(github_output(&state(None), "abc"), "pnr=false\nsha=abc\n");
        assert_eq!(
            github_output(&state(Some(Reason::NoResult)), "abc"),
            "pnr=true\nsha=abc\n"
        );
        assert_eq!(
            Reason::Changed(vec!["a".into(), "b".into()]).to_string(),
            "changed: a, b"
        );
    }
}
