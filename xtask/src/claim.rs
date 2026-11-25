//! The claim of a cargo target folder by one source tree.
//!
//! Cargo takes a workspace crate as up to date when its build record is newer than its source
//! files, and the record does not say which tree it came from (its paths are relative to the
//! workspace root). In a target folder that two worktrees share, the binary of one tree then
//! links the crates that the other tree built last whenever the files of the first are older: a
//! placed run of one branch got an `sc` with the `sc-synth` of another worktree, which refused a
//! knob value that the branch adds (`API0004`).
//!
//! `cargo xtask ci` and the forwarded commands claim the folder before they build anything but
//! the driver, so a folder that starts empty is marked from the first build on. The build of the
//! driver itself is the only build the claim has to accept, because `cargo xtask` makes it
//! before any code runs.

use std::io::Write as _;
use std::path::{Path, PathBuf};

use anyhow::{Context, Result, bail};

/// The file in a target folder that names the source tree it builds.
pub const TARGET_OWNER: &str = "sc-source-tree";

/// The target folder of cargo for the workspace at `root`: `CARGO_TARGET_DIR` (relative to
/// `root`) or `root/target`.
#[must_use]
pub fn target_dir(root: &Path) -> PathBuf {
    std::env::var_os("CARGO_TARGET_DIR").map_or_else(|| root.join("target"), |d| root.join(d))
}

/// Claims the target folder of the tree at `root` ([`claim_target`]).
///
/// # Errors
/// As [`claim_target`].
pub fn claim_own(root: &Path) -> Result<()> {
    claim_target(root, &target_dir(root))
}

/// [`claim`] with the packages of the workspace at `root`.
///
/// # Errors
/// As [`claim`], or when `cargo metadata` fails.
pub fn claim_target(root: &Path, target: &Path) -> Result<()> {
    let out = std::process::Command::new("cargo")
        .args(["metadata", "--format-version", "1", "--no-deps", "--locked"])
        .current_dir(root)
        .output()
        .context("cannot start `cargo metadata`")?;
    if !out.status.success() {
        bail!(
            "`cargo metadata` failed: {}",
            String::from_utf8_lossy(&out.stderr)
        );
    }
    let meta: serde_json::Value =
        serde_json::from_slice(&out.stdout).context("invalid cargo metadata")?;
    let members: Vec<String> = meta["packages"]
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(|p| p["name"].as_str().map(str::to_owned))
        .collect();
    claim(root, target, &members)
}

/// Claims the target folder `target` for the source tree at `root`, or refuses it when it builds
/// another tree. `members` are the package names of the workspace.
///
/// The file [`TARGET_OWNER`] in the folder names the canonical `root` of the tree that builds
/// there. A folder inside `root` is that tree's (a clone from the donor copies the times of the
/// files, so cargo rebuilds what differs), and its file is written again on every claim. A
/// folder outside `root` is claimed when it names `root` or holds no build of a workspace crate
/// yet; a folder that names another tree, or holds a build of a workspace crate and names no
/// tree, is refused. The build of the driver `xtask` does not count: `cargo xtask` made it
/// before the claim and this process runs from it. Crates of registries do not count either:
/// their build records name their version and source, so another tree cannot confuse them.
///
/// A build of a workspace crate is a record `<profile>/.fingerprint/<package>-<hash>` (also
/// under a target triple folder).
///
/// # Errors
/// When the folder builds another tree or a tree it does not name, or the folder or file cannot
/// be made or read.
pub fn claim(root: &Path, target: &Path, members: &[String]) -> Result<()> {
    let root = root
        .canonicalize()
        .with_context(|| root.display().to_string())?;
    std::fs::create_dir_all(target).with_context(|| target.display().to_string())?;
    let target = target
        .canonicalize()
        .with_context(|| target.display().to_string())?;
    let file = target.join(TARGET_OWNER);
    let ours = root.display().to_string();
    if target.starts_with(&root) {
        return std::fs::write(&file, format!("{ours}\n"))
            .with_context(|| file.display().to_string());
    }
    let first = std::fs::OpenOptions::new()
        .write(true)
        .create_new(true)
        .open(&file);
    match first {
        Ok(mut f) => {
            if built_workspace_crate(&target, members) {
                drop(f);
                std::fs::remove_file(&file).with_context(|| file.display().to_string())?;
                bail!(
                    "the target folder {} holds a build and names no source tree: cargo takes a \
                     crate as up to date by the times of its files, so a build here could link \
                     crates of another tree into this `sc`; use an empty target folder for this \
                     tree (CARGO_TARGET_DIR)",
                    target.display()
                );
            }
            return f
                .write_all(format!("{ours}\n").as_bytes())
                .with_context(|| file.display().to_string());
        }
        Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => {}
        Err(e) => return Err(e).with_context(|| file.display().to_string()),
    }
    let text = std::fs::read_to_string(&file).with_context(|| file.display().to_string())?;
    let named = text.trim_end_matches('\n');
    if named != ours {
        bail!(
            "the target folder {} builds the source tree {named} ({}), not {ours}: cargo takes a \
             crate as up to date by the times of its files, so a build here would link crates \
             of the other tree into this `sc`; use an empty target folder for this tree \
             (CARGO_TARGET_DIR)",
            target.display(),
            file.display()
        );
    }
    Ok(())
}

/// Names the tree at `root` in the target folder `target` when the folder names no tree yet,
/// and returns the tree it names otherwise (the file is then left as it is). An empty file
/// names no tree and is written.
///
/// This is for a folder that one tree owns by setup, such as the target folder of the GitHub
/// runner: it lies outside the checkout, the runner checks out every run into the same tree,
/// and the folder may hold a build and name no tree, which [`claim`] refuses. `root` need not
/// exist yet: the name is [`resolved`], the form that [`claim`] compares once it exists.
///
/// # Errors
/// When the folder or the file cannot be made or read.
pub fn name_unclaimed(target: &Path, root: &Path) -> Result<Option<String>> {
    std::fs::create_dir_all(target).with_context(|| target.display().to_string())?;
    let file = target.join(TARGET_OWNER);
    let ours = format!("{}\n", resolved(root).display());
    let first = std::fs::OpenOptions::new()
        .write(true)
        .create_new(true)
        .open(&file);
    match first {
        Ok(mut f) => {
            f.write_all(ours.as_bytes())
                .with_context(|| file.display().to_string())?;
            Ok(None)
        }
        Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => {
            let text =
                std::fs::read_to_string(&file).with_context(|| file.display().to_string())?;
            let named = text.trim_end_matches('\n');
            if named.trim().is_empty() {
                std::fs::write(&file, &ours).with_context(|| file.display().to_string())?;
                return Ok(None);
            }
            Ok(Some(named.to_owned()))
        }
        Err(e) => Err(e).with_context(|| file.display().to_string()),
    }
}

/// What `cargo xtask target-name` does: names the tree at `root` in its own target folder
/// ([`target_dir`]) when the folder names no tree ([`name_unclaimed`]), and returns the line to
/// print. A folder that names another tree is left as it is and the line says so; the claim of
/// the next command then refuses it, as it always does.
///
/// A folder inside `root` needs no name (the claim rewrites it) and is left alone.
///
/// # Errors
/// As [`name_unclaimed`].
pub fn name_own(root: &Path) -> Result<String> {
    name_in(&target_dir(root), root)
}

fn name_in(target: &Path, root: &Path) -> Result<String> {
    let ours = resolved(root);
    if resolved(target).starts_with(&ours) {
        return Ok(format!(
            "target-name: {} is inside the checkout, nothing to name",
            target.display()
        ));
    }
    Ok(match name_unclaimed(target, root)? {
        Some(named) if named != ours.display().to_string() => format!(
            "target-name: warning: {} names the source tree {named}, not {}: the claim of the \
             next command will refuse it; use a target folder of this tree",
            target.display(),
            ours.display()
        ),
        _ => format!(
            "target-name: {} names the checkout {}",
            target.display(),
            ours.display()
        ),
    })
}

/// `path` with its longest existing ancestor canonicalised and the rest appended: the path
/// that `canonicalize` gives once the missing folders exist, if none of them is a link.
#[must_use]
pub fn resolved(path: &Path) -> PathBuf {
    let mut rest = Vec::new();
    let mut base = path;
    loop {
        if let Ok(found) = base.canonicalize() {
            return rest.iter().rev().fold(found, |p, name| p.join(name));
        }
        match (base.parent(), base.file_name()) {
            (Some(parent), Some(name)) => {
                rest.push(name.to_owned());
                base = parent;
            }
            _ => return path.to_path_buf(),
        }
    }
}

/// Whether `target` holds a build record of a workspace package other than the driver.
fn built_workspace_crate(target: &Path, members: &[String]) -> bool {
    let mut profiles = Vec::new();
    for top in read_dirs(target) {
        // `<triple>/<profile>` when cargo builds for a given target.
        profiles.extend(read_dirs(&top));
        profiles.push(top);
    }
    profiles.iter().any(|p| {
        read_dirs(&p.join(".fingerprint")).iter().any(|r| {
            let name = r.file_name().and_then(|n| n.to_str()).unwrap_or("");
            name.rsplit_once('-').is_some_and(|(pkg, hash)| {
                hash.len() == 16 && pkg != "xtask" && members.iter().any(|m| m == pkg)
            })
        })
    })
}

/// The folders directly inside `dir` (empty when it cannot be read).
fn read_dirs(dir: &Path) -> Vec<PathBuf> {
    let mut v: Vec<PathBuf> = std::fs::read_dir(dir)
        .into_iter()
        .flatten()
        .filter_map(Result::ok)
        .map(|e| e.path())
        .filter(|p| p.is_dir())
        .collect();
    v.sort();
    v
}

#[cfg(test)]
mod tests {
    use super::*;

    fn members() -> Vec<String> {
        ["xtask", "xtask-stack", "sc-core"]
            .map(String::from)
            .to_vec()
    }

    fn record(target: &Path, profile: &str, name: &str) {
        std::fs::create_dir_all(target.join(profile).join(".fingerprint").join(name)).unwrap();
    }

    /// The flow of `cargo xtask ci` in a folder that starts empty: cargo builds the driver
    /// before any claim, so the folder holds a build of `xtask` and of registry crates and the
    /// claim marks it; the later builds of workspace crates then pass the claim again.
    /// Mutation: counting `xtask` as a workspace build fails the first claim.
    #[test]
    fn an_empty_folder_with_the_driver_build_is_claimed_and_stays_claimed() {
        let dir = tempfile::tempdir().unwrap();
        let one = dir.path().join("one");
        std::fs::create_dir_all(&one).unwrap();
        let folder = dir.path().join("folder");
        record(&folder, "debug", "xtask-0123456789abcdef");
        record(&folder, "debug", "serde-fedcba9876543210");
        std::fs::write(folder.join(".rustc_info.json"), "{}").unwrap();
        claim(&one, &folder, &members()).unwrap();
        let named = std::fs::read_to_string(folder.join(TARGET_OWNER)).unwrap();
        assert_eq!(
            named.trim_end(),
            one.canonicalize().unwrap().display().to_string()
        );
        record(&folder, "debug", "sc-core-0123456789abcdef");
        claim(&one, &folder, &members()).unwrap();
    }

    /// A folder marked by another tree is refused, also when the other tree's builds are all
    /// there is; a folder that holds a workspace build and names no tree is refused and left
    /// unmarked, also under a target triple. Mutations: accepting a foreign name fails the first
    /// check; ignoring the triple level fails the last.
    #[test]
    fn a_foreign_or_unnamed_build_is_refused() {
        let dir = tempfile::tempdir().unwrap();
        let (one, two) = (dir.path().join("one"), dir.path().join("two"));
        std::fs::create_dir_all(&one).unwrap();
        std::fs::create_dir_all(&two).unwrap();
        let shared = dir.path().join("shared");
        claim(&one, &shared, &members()).unwrap();
        let refused = claim(&two, &shared, &members()).unwrap_err().to_string();
        assert!(refused.contains("builds the source tree"), "{refused}");
        assert!(
            refused.contains(&one.canonicalize().unwrap().display().to_string()),
            "{refused}"
        );

        let used = dir.path().join("used");
        record(&used, "release", "sc-core-0123456789abcdef");
        let refused = claim(&one, &used, &members()).unwrap_err().to_string();
        assert!(refused.contains("names no source tree"), "{refused}");
        assert!(!used.join(TARGET_OWNER).exists());

        let triple = dir.path().join("triple");
        record(
            &triple,
            "x86_64-unknown-linux-gnu/debug",
            "xtask-stack-0123456789abcdef",
        );
        let refused = claim(&one, &triple, &members()).unwrap_err().to_string();
        assert!(refused.contains("names no source tree"), "{refused}");
    }

    /// The target folder of the GitHub runner: outside the runner's checkout, holding a build
    /// made before claims existed. The claim refuses it until `runner install` names the
    /// checkout; then the claim of that checkout passes and another tree is still refused. A
    /// folder that already names a tree keeps its name. Mutation: writing nothing in
    /// `name_unclaimed` fails the second claim.
    #[test]
    fn a_runner_folder_with_an_old_build_passes_once_named() {
        let dir = tempfile::tempdir().unwrap();
        let (checkout, other) = (dir.path().join("checkout"), dir.path().join("other"));
        std::fs::create_dir_all(&checkout).unwrap();
        std::fs::create_dir_all(&other).unwrap();
        let folder = dir.path().join("ci-target");
        record(&folder, "debug", "sc-core-0123456789abcdef");
        let refused = claim(&checkout, &folder, &members())
            .unwrap_err()
            .to_string();
        assert!(refused.contains("names no source tree"), "{refused}");

        assert_eq!(name_unclaimed(&folder, &checkout).unwrap(), None);
        claim(&checkout, &folder, &members()).unwrap();
        let refused = claim(&other, &folder, &members()).unwrap_err().to_string();
        assert!(refused.contains("builds the source tree"), "{refused}");

        let named = checkout.canonicalize().unwrap().display().to_string();
        assert_eq!(name_unclaimed(&folder, &other).unwrap(), Some(named));
        claim(&checkout, &folder, &members()).unwrap();
    }

    /// A fresh runner: its checkout does not exist yet and its home is reached through a
    /// symbolic link. The name is the resolved path, so the claim passes once the checkout
    /// exists. An empty file names no tree and is written. Mutation: writing `root` as given
    /// fails the claim.
    #[test]
    fn a_missing_checkout_under_a_linked_home_is_named_by_its_resolved_path() {
        let dir = tempfile::tempdir().unwrap();
        let real = dir.path().join("real");
        std::fs::create_dir_all(&real).unwrap();
        let home = dir.path().join("home");
        std::os::unix::fs::symlink(&real, &home).unwrap();
        let checkout = home.join("runner/_work/sc/sc");
        let folder = dir.path().join("ci-target");
        record(&folder, "debug", "sc-core-0123456789abcdef");
        std::fs::write(folder.join(TARGET_OWNER), "\n").unwrap();
        assert_eq!(name_unclaimed(&folder, &checkout).unwrap(), None);
        let named = std::fs::read_to_string(folder.join(TARGET_OWNER)).unwrap();
        let want = real.canonicalize().unwrap().join("runner/_work/sc/sc");
        assert_eq!(named.trim_end(), want.display().to_string());
        std::fs::create_dir_all(&checkout).unwrap();
        claim(&checkout, &folder, &members()).unwrap();
    }

    /// A folder inside the tree names that tree on every claim, and another tree that points
    /// at it is refused.
    #[test]
    fn a_folder_inside_a_tree_names_that_tree() {
        let dir = tempfile::tempdir().unwrap();
        let (one, two) = (dir.path().join("one"), dir.path().join("two"));
        std::fs::create_dir_all(&one).unwrap();
        std::fs::create_dir_all(&two).unwrap();
        let inside = two.join("target");
        record(&inside, "debug", "sc-core-0123456789abcdef");
        claim(&two, &inside, &members()).unwrap();
        let named = std::fs::read_to_string(inside.join(TARGET_OWNER)).unwrap();
        assert_eq!(
            named.trim_end(),
            two.canonicalize().unwrap().display().to_string()
        );
        let refused = claim(&one, &inside, &members()).unwrap_err().to_string();
        assert!(
            refused.contains(&two.canonicalize().unwrap().display().to_string()),
            "{refused}"
        );
    }

    /// The GitHub jobs that run with a persistent `CARGO_TARGET_DIR` outside the checkout (the
    /// `home` scale set, the cache disk of the benchmark VM) name their checkout before the
    /// first build, so the folder that holds an old build and names no tree is accepted.
    /// Mutation: leaving out `name_unclaimed` leaves the claim refused.
    #[test]
    fn target_name_names_an_unnamed_folder_with_a_build_and_keeps_a_named_one() {
        let t = tempfile::tempdir().unwrap();
        let checkout = t.path().join("work/repo");
        let other = t.path().join("work/other");
        let folder = t.path().join("cache/target");
        std::fs::create_dir_all(&checkout).unwrap();
        std::fs::create_dir_all(&other).unwrap();
        std::fs::create_dir_all(folder.join("release/.fingerprint/sc-core-0123456789abcdef"))
            .unwrap();
        claim(&checkout, &folder, &members()).unwrap_err();
        let said = name_in(&folder, &checkout).unwrap();
        assert!(said.contains("names the checkout"), "{said}");
        claim(&checkout, &folder, &members()).unwrap();
        let said = name_in(&folder, &other).unwrap();
        assert!(
            said.contains("warning") && said.contains("names the source tree"),
            "{said}"
        );
        let kept = std::fs::read_to_string(folder.join(TARGET_OWNER)).unwrap();
        assert_eq!(
            kept.trim_end(),
            checkout.canonicalize().unwrap().display().to_string()
        );
    }

    #[test]
    fn target_name_leaves_a_folder_inside_the_checkout_alone() {
        let t = tempfile::tempdir().unwrap();
        let said = name_in(&t.path().join("target"), t.path()).unwrap();
        assert!(said.contains("inside the checkout"), "{said}");
        assert!(!t.path().join("target").join(TARGET_OWNER).exists());
    }
}
