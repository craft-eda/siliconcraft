//! The size bound of `target/` folders: one rule for the merge worktree and the donor.
//!
//! Cargo never removes the artifacts of an older commit, so a `target/` that is built again and
//! again only grows. A big donor makes every worktree clone slow (the worktree hook allows
//! 300 s) and fills the metadata of the file system ("No space left on device"). After a removal the dependencies come from sccache; the workspace crates build
//! incrementally, which sccache does not cache, so they compile again in full.

use std::fs;
use std::path::Path;

use anyhow::Result;

/// One GiB in bytes.
pub const GIB: u64 = 1 << 30;

/// Whether a `target/` of the size `size` is removed: not when kept, only above the limit.
pub fn should_trim(size: u64, limit: u64, keep: bool) -> bool {
    !keep && size > limit
}

/// Bytes on disk of a folder tree (allocated blocks, links not followed).
pub fn disk_size(dir: &Path) -> std::io::Result<u64> {
    use std::os::unix::fs::MetadataExt as _;
    let mut total = 0;
    let mut stack = vec![dir.to_path_buf()];
    while let Some(d) = stack.pop() {
        for e in fs::read_dir(&d)? {
            let path = e?.path();
            let m = path.symlink_metadata()?;
            total += m.blocks() * 512;
            if m.is_dir() {
                stack.push(path);
            }
        }
    }
    Ok(total)
}

/// What `trim` removed.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Trimmed {
    /// Only the `incremental` folders; the compiled dependencies and crates stay.
    Incremental { before: u64, after: u64 },
    /// The whole folder (its entries except the kept ones).
    All { before: u64 },
}

/// The `incremental` folders of a `target/`: `target/<profile>/incremental` and, with a
/// `--target` triple, `target/<triple>/<profile>/incremental`.
fn incremental_dirs(target: &Path) -> Vec<std::path::PathBuf> {
    let mut found = Vec::new();
    let Ok(top) = fs::read_dir(target) else {
        return found;
    };
    for e in top.flatten() {
        let p = e.path();
        if !p.is_dir() {
            continue;
        }
        if p.join("incremental").is_dir() {
            found.push(p.join("incremental"));
        }
        if let Ok(sub) = fs::read_dir(&p) {
            for s in sub.flatten() {
                if s.path().join("incremental").is_dir() {
                    found.push(s.path().join("incremental"));
                }
            }
        }
    }
    found.sort();
    found
}

/// Brings `target` under `limit` bytes. First the `incremental` folders go: they are most of a
/// grown `target/` (measured 69 of 107 GiB) and only cache the codegen of the workspace crates,
/// so cargo still finds every compiled unit fresh and rebuilds only the crates that changed.
/// If it is still above the limit, the folder goes (the entries named in `keep` stay; the donor
/// keeps the lock file it holds; with none kept the folder itself goes). A missing folder or one
/// at or below the limit is left alone.
///
/// # Errors
/// The size cannot be read or an entry cannot be removed.
pub fn trim(target: &Path, limit: u64, keep: &[&str]) -> Result<Option<Trimmed>> {
    if !target.is_dir() {
        return Ok(None);
    }
    let before = disk_size(target)?;
    if !should_trim(before, limit, false) {
        return Ok(None);
    }
    for d in incremental_dirs(target) {
        fs::remove_dir_all(d)?;
    }
    let after = disk_size(target)?;
    if !should_trim(after, limit, false) {
        return Ok(Some(Trimmed::Incremental { before, after }));
    }
    if keep.is_empty() {
        fs::remove_dir_all(target)?;
        return Ok(Some(Trimmed::All { before }));
    }
    for e in fs::read_dir(target)? {
        let e = e?;
        if keep.iter().any(|k| e.file_name() == *k) {
            continue;
        }
        let p = e.path();
        if e.file_type()?.is_dir() {
            fs::remove_dir_all(&p)?;
        } else {
            fs::remove_file(&p)?;
        }
    }
    Ok(Some(Trimmed::All { before }))
}

/// The one line that says what `trim` did, for `who` ("merge", "donor").
pub fn describe(who: &str, target: &Path, t: Trimmed, limit: u64) -> String {
    match t {
        Trimmed::Incremental { before, after } => format!(
            "{who}: removed the incremental folders of {} ({} GiB to {} GiB, above the limit of {} GiB)",
            target.display(),
            before / GIB,
            after / GIB,
            limit / GIB
        ),
        Trimmed::All { before } => format!(
            "{who}: removed {} ({} GiB, still above the limit of {} GiB after the incremental folders)",
            target.display(),
            before / GIB,
            limit / GIB
        ),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn fake_target(wt: &Path) {
        let deep = wt.join("target/debug/deps");
        fs::create_dir_all(&deep).unwrap();
        fs::write(deep.join("big.rlib"), vec![1u8; 64 * 1024]).unwrap();
        let inc = wt.join("target/debug/incremental/sc_x-1/s-2");
        fs::create_dir_all(&inc).unwrap();
        fs::write(inc.join("dep-graph.bin"), vec![1u8; 256 * 1024]).unwrap();
        let cross = wt.join("target/wasm32/debug/incremental/y");
        fs::create_dir_all(&cross).unwrap();
        fs::write(cross.join("q.bin"), vec![1u8; 4096]).unwrap();
        fs::write(wt.join("target/.lock"), "").unwrap();
    }

    #[test]
    fn decision_follows_limit_and_keep_flag() {
        assert!(!should_trim(100, 100, false), "at the limit stays");
        assert!(should_trim(101, 100, false), "above the limit goes");
        assert!(!should_trim(1, 100, false));
        assert!(!should_trim(u64::MAX, 100, true), "keep wins");
    }

    #[test]
    fn disk_size_counts_nested_files() {
        let tmp = tempfile::tempdir().unwrap();
        fake_target(tmp.path());
        assert!(disk_size(&tmp.path().join("target")).unwrap() >= 64 * 1024);
    }

    #[test]
    fn below_the_limit_nothing_is_removed() {
        let tmp = tempfile::tempdir().unwrap();
        fake_target(tmp.path());
        let t = tmp.path().join("target");
        assert_eq!(trim(&t, GIB, &[]).unwrap(), None);
        assert!(t.join("debug/deps/big.rlib").exists());
    }

    #[test]
    fn above_the_limit_the_folder_goes() {
        let tmp = tempfile::tempdir().unwrap();
        fake_target(tmp.path());
        let t = tmp.path().join("target");
        let got = trim(&t, 1024, &[]).unwrap().unwrap();
        assert!(
            matches!(got, Trimmed::All { before } if before >= 64 * 1024),
            "{got:?}"
        );
        assert!(!t.exists());
    }

    #[test]
    fn kept_entries_survive_and_the_rest_goes() {
        let tmp = tempfile::tempdir().unwrap();
        fake_target(tmp.path());
        let t = tmp.path().join("target");
        trim(&t, 1024, &[".lock"]).unwrap().unwrap();
        assert!(t.join(".lock").exists());
        assert!(!t.join("debug").exists());
    }

    #[test]
    fn incremental_goes_first_and_the_compiled_units_stay() {
        let tmp = tempfile::tempdir().unwrap();
        fake_target(tmp.path());
        let t = tmp.path().join("target");
        let all = disk_size(&t).unwrap();
        // The limit sits between the size with and without the incremental folders.
        let limit = all - 200 * 1024;
        let got = trim(&t, limit, &[]).unwrap().unwrap();
        assert!(
            matches!(got, Trimmed::Incremental { before, after } if before == all && after < limit),
            "{got:?}"
        );
        assert!(
            t.join("debug/deps/big.rlib").exists(),
            "compiled units stay"
        );
        assert!(!t.join("debug/incremental").exists());
        assert!(
            !t.join("wasm32/debug/incremental").exists(),
            "a target triple too"
        );
        assert!(describe("merge", &t, got, limit).contains("incremental folders"));
    }

    #[test]
    fn a_missing_folder_is_fine() {
        let tmp = tempfile::tempdir().unwrap();
        assert_eq!(trim(&tmp.path().join("none"), 0, &[]).unwrap(), None);
    }
}
