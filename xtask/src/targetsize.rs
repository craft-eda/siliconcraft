//! The size bound of `target/` folders: one rule for the merge worktree and the donor.
//!
//! Cargo never removes the artifacts of an older commit, so a `target/` that is built again and
//! again only grows. Measured on this host: the donor reached 432 GB and one agent worktree
//! 533 GB on a 945 GB disk. Every new worktree clones the donor, so the clone passed the 300 s
//! limit of the worktree hook and filled the metadata of the file system ("No space left on
//! device"). A removed `target/` is rebuilt from sccache.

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

/// Empties `target` when its size is above `limit` bytes, and returns the size it had then.
/// The entries named in `keep` stay (the donor keeps the lock file it holds); with no entry
/// kept, the folder itself goes too. A missing folder is left alone.
///
/// # Errors
/// The size cannot be read or an entry cannot be removed.
pub fn trim(target: &Path, limit: u64, keep: &[&str]) -> Result<Option<u64>> {
    if !target.is_dir() {
        return Ok(None);
    }
    let size = disk_size(target)?;
    if !should_trim(size, limit, false) {
        return Ok(None);
    }
    if keep.is_empty() {
        fs::remove_dir_all(target)?;
        return Ok(Some(size));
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
    Ok(Some(size))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn fake_target(wt: &Path) {
        let deep = wt.join("target/debug/deps");
        fs::create_dir_all(&deep).unwrap();
        fs::write(deep.join("big.rlib"), vec![1u8; 64 * 1024]).unwrap();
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
        assert!(trim(&t, 1024, &[]).unwrap().unwrap() >= 64 * 1024);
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
    fn a_missing_folder_is_fine() {
        let tmp = tempfile::tempdir().unwrap();
        assert_eq!(trim(&tmp.path().join("none"), 0, &[]).unwrap(), None);
    }
}
