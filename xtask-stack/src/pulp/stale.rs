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

pub(super) mod orfs;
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
    /// The state could not be decided; holds the error.
    Error(String),
}

impl fmt::Display for Reason {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Reason::Forced => f.write_str("forced"),
            Reason::NoResult => f.write_str("no result"),
            Reason::Dirty => f.write_str("result from a dirty tree"),
            Reason::NotOnMain => f.write_str("result commit is not on main"),
            Reason::Unknown(e) => write!(f, "cannot look for the result commit on main: {e}"),
            Reason::Error(e) => write!(f, "cannot decide: {e}"),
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

/// Why the target with this recorded commit and dirty flag is stale. `changed` gives the inputs
/// that changed from the commit of the result to `main` (empty: none).
fn reason_for(
    root: &Path,
    main: &str,
    recorded: Option<Recorded>,
    force: bool,
    changed: impl FnOnce(&str) -> Result<Vec<String>>,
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
    let files = changed(&commit)?;
    Ok((!files.is_empty()).then_some(Reason::Changed(files)))
}

/// The files of `paths` (git pathspecs) that differ between `commit` and `main`.
fn changed_files(root: &Path, main: &str, commit: &str, paths: &[&str]) -> Result<Vec<String>> {
    // With `-z` git writes each path as it is, without quotes, and ends it with a zero byte.
    let mut args = vec!["diff", "--name-only", "-z", commit, main, "--"];
    args.extend(paths);
    let Some(diff) = git(root, &args)? else {
        bail!("cannot compare {commit} with {main}");
    };
    Ok(diff.split_terminator('\0').map(str::to_owned).collect())
}

/// The state of the place-and-route target. `main` is the branch the results are compared with.
pub(crate) fn stale(root: &Path, main: &str, force: bool) -> Result<Stale> {
    main_sha(root, main)?;
    let target_id = pnr::target(Kit::SKY130);
    let recorded = newest(root, target_id)?;
    Ok(Stale {
        target_id,
        reason: reason_for(root, main, recorded, force, |c| {
            changed_files(root, main, c, INPUTS)
        })?,
    })
}

/// The state of every ORFS target (`orfs-pnr-<kit>`, `orfs-front-<kit>`, those of the tables
/// `[orfs.<kit>]` of `bench/corpus/nightly.toml`):
/// out of date when a path of `ORFS_INPUTS` or the table or the periods of its kit changed since
/// its newest result (see `orfs`). An error of one target is its reason and stops no other.
///
/// # Errors
/// The tables do not parse: the list is the one built in, so this is an error of the command.
pub(crate) fn stale_orfs(root: &Path, main: &str, force: bool) -> Result<Vec<Stale>> {
    stale_orfs_of(orfs::targets(), root, main, force)
}

/// [`stale_orfs`] of the given targets (the result of `orfs::targets`).
fn stale_orfs_of(
    targets: Result<Vec<(Kit, &'static str)>>,
    root: &Path,
    main: &str,
    force: bool,
) -> Result<Vec<Stale>> {
    let targets = targets.context("cannot read the ORFS tables of bench/corpus/nightly.toml")?;
    Ok(targets
        .into_iter()
        .map(|(kit, target_id)| {
            let state = newest(root, target_id).and_then(|recorded| {
                reason_for(root, main, recorded, force, |c| {
                    orfs::changed(root, c, main, kit)
                })
            });
            Stale {
                target_id,
                reason: state.unwrap_or_else(|e| Some(Reason::Error(format!("{e:#}")))),
            }
        })
        .collect())
}

/// The state of the place-and-route target and of the ORFS targets. An error of the first is the
/// error of the command, and so is an ORFS list that does not parse; the error of one ORFS target
/// is its reason.
fn plan(root: &Path, main: &str, force: bool) -> Result<(Stale, Vec<Stale>)> {
    let state = stale(root, main, force)?;
    Ok((state, stale_orfs(root, main, force)?))
}

/// The text appended to `GITHUB_OUTPUT`: `pnr` is true when the target is stale, `orfs` lists the
/// ORFS targets that are (comma separated, empty when none). The job `bench` follows `pnr` only:
/// its sweep runs on the shell of the synthesis flow, which has no ORFS (`SC_ORFS`,
/// `SC_OPENROAD`), and a step in the shell `.#ref` after it records the stale ORFS targets
/// (`bench corpus orfs-nightly`).
fn github_output(state: &Stale, orfs: &[Stale], sha: &str) -> String {
    let due: Vec<&str> = orfs
        .iter()
        .filter(|s| s.reason.is_some())
        .map(|s| s.target_id)
        .collect();
    format!(
        "pnr={}\nsha={sha}\norfs={}\n",
        state.reason.is_some(),
        due.join(",")
    )
}

/// The command: prints the state of the target and writes `GITHUB_OUTPUT` when it is set.
pub(crate) fn run(root: &Path, main: &str, force: bool) -> Result<()> {
    let (state, orfs) = plan(root, main, force)?;
    for s in std::iter::once(&state).chain(&orfs) {
        match &s.reason {
            Some(r) => println!("{}: stale ({r})", s.target_id),
            None => println!("{}: current", s.target_id),
        }
    }
    if let Some(path) = std::env::var_os("GITHUB_OUTPUT") {
        let text = github_output(&state, &orfs, &main_sha(root, main)?);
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
        pnr_text_of("sc-pnr-sky130", stamp, commit, dirty)
    }

    /// The text of a result of `target`.
    fn pnr_text_of(target: &str, stamp: &str, commit: &str, dirty: bool) -> String {
        pnr::Sweep {
            missing: Vec::new(),
            schema_version: pnr::SCHEMA_VERSION,
            id: format!("{stamp}-{target}"),
            target_id: target.into(),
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
        commit_file(&r.root, "crates/craft-db/src/lib.rs", "y\n");
        assert_eq!(
            reason(&r, false),
            Some(Reason::Changed(vec!["crates/craft-db/src/lib.rs".into()]))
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
        commit_file(&r.root, "crates/craft-db/src/lib.rs", "y\n");
        assert_eq!(
            reason(&r, false),
            Some(Reason::Changed(vec!["crates/craft-db/src/lib.rs".into()]))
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
        let orfs = |reason| Stale {
            target_id: "orfs-pnr-sky130",
            reason,
        };
        assert_eq!(
            github_output(&state(None), &[orfs(None)], "abc"),
            "pnr=false\nsha=abc\norfs=\n"
        );
        assert_eq!(
            github_output(
                &state(Some(Reason::NoResult)),
                &[orfs(Some(Reason::Dirty)), orfs(None)],
                "abc"
            ),
            "pnr=true\nsha=abc\norfs=orfs-pnr-sky130\n"
        );
        assert_eq!(
            Reason::Changed(vec!["a".into(), "b".into()]).to_string(),
            "changed: a, b"
        );
    }

    /// The files the ORFS inputs are read from, as in the repository.
    const ORFS_FILES: &[&str] = &[
        "bench/reference/synth.toml",
        "bench/corpus/rtl-bench-periods.toml",
        "nix/orfs.nix",
        "nix/openroad-rev.nix",
        "flake.lock",
    ];

    /// A repository with those files, a clean result for every ORFS target at its first commit
    /// and one commit more with the results.
    fn orfs_repo() -> Repo {
        let tmp = tempfile::tempdir().unwrap();
        let root = tmp.path().canonicalize().unwrap();
        git_ok(&root, &["init", "-q", "-b", "main"]);
        let top = PathBuf::from(std::env::var("CARGO_MANIFEST_DIR").unwrap()).join("..");
        for f in ORFS_FILES {
            let to = root.join(f);
            std::fs::create_dir_all(to.parent().unwrap()).unwrap();
            std::fs::copy(top.join(f), to).unwrap();
        }
        git_ok(&root, &["add", "-A"]);
        git_ok(&root, &["commit", "-q", "-m", "inputs"]);
        let base = git_ok(&root, &["rev-parse", "HEAD"]);
        for (_, t) in orfs::targets().unwrap() {
            let d = root.join(crate::pulp::set::RESULTS_DIR).join(t);
            std::fs::create_dir_all(&d).unwrap();
            std::fs::write(
                d.join(format!("20261101T000000Z-{t}.json")),
                pnr_text_of(t, "20261101T000000Z", &base, false),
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

    /// The ORFS targets that are out of date, each with its changed inputs.
    fn orfs_stale(r: &Repo) -> BTreeMap<&'static str, Vec<String>> {
        stale_orfs(&r.root, "main", false)
            .unwrap()
            .into_iter()
            .filter_map(|s| match s.reason {
                None => None,
                Some(Reason::Changed(c)) => Some((s.target_id, c)),
                Some(other) => panic!("{}: {other}", s.target_id),
            })
            .collect()
    }

    /// Changes `file` of the repository by `from` -> `to` and commits it.
    fn edit(r: &Repo, file: &str, from: &str, to: &str) {
        let text = std::fs::read_to_string(r.root.join(file)).unwrap();
        assert!(text.contains(from), "{file} has no `{from}`");
        commit_file(&r.root, file, &text.replacen(from, to, 1));
    }

    fn of_kit(kit: Kit) -> Vec<&'static str> {
        orfs::targets()
            .unwrap()
            .into_iter()
            .filter(|(k, _)| *k == kit)
            .map(|(_, t)| t)
            .collect()
    }

    #[test]
    fn the_orfs_targets_are_those_of_the_nightly_tables() {
        assert_eq!(
            of_kit(Kit::SKY130),
            ["orfs-pnr-sky130", "orfs-front-sky130"]
        );
        // No `[orfs.asap7]` table, and nothing records the runs of `--front-at`.
        assert_eq!(of_kit(Kit::ASAP7).len(), 0);
        assert!(
            orfs::targets()
                .unwrap()
                .iter()
                .all(|(_, t)| !t.contains("frontat"))
        );
    }

    #[test]
    fn unchanged_orfs_inputs_are_current() {
        let r = orfs_repo();
        assert!(orfs_stale(&r).is_empty());
        // Our crates and the docs are no input of a result of ORFS.
        commit_file(&r.root, "crates/craft-db/src/lib.rs", "y\n");
        commit_file(&r.root, "docs/x.md", "y\n");
        assert!(orfs_stale(&r).is_empty());
    }

    /// Every ORFS target is stale, with exactly `files` as the reason.
    fn assert_all_changed(r: &Repo, files: &[&str]) {
        let got = orfs_stale(r);
        assert_eq!(got.len(), orfs::targets().unwrap().len(), "{got:?}");
        assert!(got.values().all(|c| c == files), "{got:?}");
    }

    /// Exactly the targets of `kit` are stale, for the reason `why`.
    fn assert_kit_only(r: &Repo, kit: Kit, why: &str) {
        let got = orfs_stale(r);
        let want = of_kit(kit);
        assert_eq!(got.len(), want.len(), "{got:?}");
        for t in want {
            assert_eq!(got[t], [why], "{t}");
        }
    }

    #[test]
    fn a_pin_or_a_nix_file_marks_every_orfs_target() {
        let r = orfs_repo();
        edit(&r, "nix/orfs.nix", "rev = \"", "rev = \"0");
        assert_all_changed(&r, &["nix/orfs.nix"]);
        let r = orfs_repo();
        commit_file(&r.root, "nix/openroad-rev.nix", "\"0000\"\n");
        assert_all_changed(&r, &["nix/openroad-rev.nix"]);
        let r = orfs_repo();
        commit_file(&r.root, "nix/sky130.nix", "{ }\n");
        assert_all_changed(&r, &["nix/sky130.nix"]);
        let r = orfs_repo();
        edit(&r, "flake.lock", "\"rev\": \"", "\"rev\": \"0");
        assert_all_changed(&r, &["flake.lock"]);
    }

    #[test]
    fn a_change_of_the_code_of_the_orfs_job_marks_every_orfs_target() {
        let r = orfs_repo();
        commit_file(&r.root, "xtask-stack/src/pulp/pnr/orfs/runner.rs", "y\n");
        assert_all_changed(&r, &["xtask-stack/src/pulp/pnr/orfs/runner.rs"]);
    }

    #[test]
    fn a_corpus_table_marks_every_orfs_target() {
        let r = orfs_repo();
        commit_file(&r.root, "bench/corpus/macros.toml", "x = 1\n");
        assert_all_changed(&r, &["bench/corpus/macros.toml"]);
    }

    #[test]
    fn a_kit_table_marks_the_targets_of_that_kit_only() {
        let r = orfs_repo();
        edit(
            &r,
            "bench/reference/synth.toml",
            "[kit.sky130]\n",
            "[kit.sky130]\nsetting = 1\n",
        );
        assert_kit_only(&r, Kit::SKY130, "bench/reference/synth.toml (sky130)");
    }

    #[test]
    fn a_library_table_marks_the_kit_that_uses_it_only() {
        let r = orfs_repo();
        edit(
            &r,
            "bench/reference/synth.toml",
            "[library.sky130_hd]\n",
            "[library.sky130_hd]\nsetting = 1\n",
        );
        assert_kit_only(&r, Kit::SKY130, "bench/reference/synth.toml (sky130)");
    }

    const EARL: &str = "period_ps = { sky130 = 10000, asap7 = 10000 }";

    #[test]
    fn a_period_marks_the_targets_of_its_kit_only() {
        let periods = "bench/corpus/rtl-bench-periods.toml";
        // A kit that has no target takes no part.
        let r = orfs_repo();
        edit(
            &r,
            periods,
            EARL,
            "period_ps = { sky130 = 10000, asap7 = 10001 }",
        );
        assert!(orfs_stale(&r).is_empty());
        let r = orfs_repo();
        edit(
            &r,
            periods,
            EARL,
            "period_ps = { sky130 = 10001, asap7 = 10000 }",
        );
        assert_kit_only(
            &r,
            Kit::SKY130,
            "bench/corpus/rtl-bench-periods.toml (sky130)",
        );
    }

    #[test]
    fn the_keys_of_our_flow_in_a_period_row_leave_the_orfs_targets_current() {
        let periods = "bench/corpus/rtl-bench-periods.toml";
        let r = orfs_repo();
        edit(
            &r,
            periods,
            EARL,
            &format!("{EARL}\nsky130_min_ps = 1\nsky130_best_ps = 2\nmin_source = \"x\""),
        );
        assert!(orfs_stale(&r).is_empty());
    }

    #[test]
    fn an_orfs_target_without_result_is_stale() {
        let r = orfs_repo();
        std::fs::remove_dir_all(
            r.root
                .join(crate::pulp::set::RESULTS_DIR)
                .join("orfs-front-sky130"),
        )
        .unwrap();
        let s = stale_orfs(&r.root, "main", false).unwrap();
        let s = s
            .iter()
            .find(|s| s.target_id == "orfs-front-sky130")
            .unwrap();
        assert_eq!(s.reason, Some(Reason::NoResult));
    }

    #[test]
    fn an_orfs_error_is_the_reason_of_its_target_and_the_output_is_written() {
        let r = repo(false, true);
        let d = r
            .root
            .join(crate::pulp::set::RESULTS_DIR)
            .join("orfs-pnr-sky130");
        std::fs::create_dir_all(&d).unwrap();
        std::fs::write(d.join("20271231T000000Z-orfs-pnr-sky130.json"), "{}").unwrap();
        let (state, orfs) = plan(&r.root, "main", false).unwrap();
        assert_eq!(state.reason, None);
        let bad = orfs
            .iter()
            .find(|s| s.target_id == "orfs-pnr-sky130")
            .unwrap();
        let Some(Reason::Error(e)) = &bad.reason else {
            panic!("{bad:?}");
        };
        assert!(e.contains("20271231T000000Z-orfs-pnr-sky130.json"), "{e}");
        let text = github_output(&state, &orfs, "abc");
        assert!(text.starts_with("pnr=false\nsha=abc\norfs="), "{text}");
        assert!(text.contains("orfs-pnr-sky130"), "{text}");
    }

    #[test]
    fn an_orfs_list_that_does_not_parse_is_an_error_of_the_command() {
        let r = repo(false, true);
        let bad = Err(anyhow::anyhow!(
            "parsing bench/corpus/nightly.toml: bad list"
        ));
        let e = stale_orfs_of(bad, &r.root, "main", false).unwrap_err();
        let e = format!("{e:#}");
        assert!(e.contains("bench/corpus/nightly.toml: bad list"), "{e}");
        assert!(e.contains("cannot read the ORFS tables"), "{e}");
    }
}
