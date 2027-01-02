//! The pyramid sidecar of a checkpoint: `DIR/tiles/<checkpoint hash>-<builder version>.sctiles`.

use std::fs;
use std::io::BufWriter;
use std::os::unix::fs::{DirBuilderExt, PermissionsExt};
use std::path::{Path, PathBuf};

use craft_api::diag::Diagnostic;
use craft_db::Design;
use sc_app::codes::{SERVE_PYRAMID, SERVE_PYRAMID_REBUILT};
use sc_tiles::{Archive, BuildOptions};

/// The sidecar and the notes of its build.
pub struct Pyramid {
    /// The opened archive.
    pub archive: Archive,
    /// Where it is.
    pub path: PathBuf,
    /// True when a sidecar of this checkpoint and builder version was reused.
    pub reused: bool,
    /// Notes of the build (omitted data), which the archive keeps, and of a replaced sidecar.
    pub notes: Vec<Diagnostic>,
}

fn fail(what: &str, path: &Path, e: impl std::fmt::Display) -> Diagnostic {
    Diagnostic::new(SERVE_PYRAMID, format!("{what} {}: {e}", path.display()))
}

/// The notes of the build of `archive`.
fn archive_notes(archive: &Archive) -> Vec<Diagnostic> {
    let notes = &archive.meta().notes;
    notes
        .iter()
        .filter_map(sc_tiles::Note::diagnostic)
        .collect()
}

/// The sidecar name for a checkpoint hash.
#[must_use]
pub fn sidecar_name(checkpoint_hash: &[u8]) -> String {
    format!(
        "{}-{}.sctiles",
        sc_tiles::hex(checkpoint_hash),
        sc_tiles::BUILDER_VERSION
    )
}

/// Reuses the sidecar of this checkpoint or builds it with `threads` threads (0 for all).
///
/// # Errors
/// `APP1405` when the folder, the build or the rename fails.
pub fn ensure(
    run: &Path,
    checkpoint_hash: &[u8],
    design: &Design,
    threads: usize,
) -> Result<Pyramid, Diagnostic> {
    let folder = run.join("tiles");
    match fs::DirBuilder::new().mode(0o700).create(&folder) {
        Ok(()) => {}
        Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => {}
        Err(e) => return Err(fail("cannot create", &folder, e)),
    }
    let path = folder.join(sidecar_name(checkpoint_hash));
    let mut notes = Vec::new();
    if path.exists() {
        match Archive::open(&path) {
            Ok(archive) => {
                return Ok(Pyramid {
                    notes: archive_notes(&archive),
                    archive,
                    path,
                    reused: true,
                });
            }
            Err(e) => notes.push(Diagnostic::new(
                SERVE_PYRAMID_REBUILT,
                format!("{} does not open ({e}); it is built again", path.display()),
            )),
        }
    }
    let temp = tempfile::NamedTempFile::new_in(&folder)
        .map_err(|e| fail("cannot create a file in", &folder, e))?;
    temp.as_file()
        .set_permissions(fs::Permissions::from_mode(0o600))
        .map_err(|e| fail("cannot set the mode of", temp.path(), e))?;
    let pool = rayon::ThreadPoolBuilder::new()
        .num_threads(threads)
        .build()
        .map_err(|e| fail("cannot start the build threads for", &path, e))?;
    let mut writer = BufWriter::with_capacity(1 << 20, temp.as_file());
    pool.install(|| sc_tiles::build(design, &mut writer, &BuildOptions::default()))
        .map_err(|e| fail("cannot build", &path, e))?;
    std::io::Write::flush(&mut writer).map_err(|e| fail("cannot write", &path, e))?;
    drop(writer);
    temp.as_file()
        .sync_all()
        .map_err(|e| fail("cannot write", &path, e))?;
    temp.persist(&path)
        .map_err(|e| fail("cannot store", &path, e.error))?;
    let archive = Archive::open(&path).map_err(|e| fail("cannot open the new", &path, e))?;
    notes.extend(archive_notes(&archive));
    Ok(Pyramid {
        archive,
        path,
        reused: false,
        notes,
    })
}

/// Builds the pyramid of `design` into `folder` and names the file by its content id
/// (`<content id>.sctiles`). A file of that name that opens is kept, since the content is the same.
///
/// # Errors
/// `APP1405` when the build, the write or the rename fails.
pub fn build_by_content(
    folder: &Path,
    design: &Design,
    threads: usize,
) -> Result<Pyramid, Diagnostic> {
    let temp = tempfile::NamedTempFile::new_in(folder)
        .map_err(|e| fail("cannot create a file in", folder, e))?;
    temp.as_file()
        .set_permissions(fs::Permissions::from_mode(0o600))
        .map_err(|e| fail("cannot set the mode of", temp.path(), e))?;
    let pool = rayon::ThreadPoolBuilder::new()
        .num_threads(threads)
        .build()
        .map_err(|e| fail("cannot start the build threads for", folder, e))?;
    let mut writer = BufWriter::with_capacity(1 << 20, temp.as_file());
    pool.install(|| sc_tiles::build(design, &mut writer, &BuildOptions::default()))
        .map_err(|e| fail("cannot build", folder, e))?;
    std::io::Write::flush(&mut writer).map_err(|e| fail("cannot write", folder, e))?;
    drop(writer);
    temp.as_file()
        .sync_all()
        .map_err(|e| fail("cannot write", folder, e))?;
    let built =
        Archive::open(temp.path()).map_err(|e| fail("cannot open the new", temp.path(), e))?;
    let path = folder.join(format!(
        "{}.sctiles",
        sc_tiles::hex(&built.meta().content_id)
    ));
    if let Ok(existing) = Archive::open(&path) {
        return Ok(Pyramid {
            notes: archive_notes(&existing),
            archive: existing,
            path,
            reused: true,
        });
    }
    temp.persist(&path)
        .map_err(|e| fail("cannot store", &path, e.error))?;
    let archive = Archive::open(&path).map_err(|e| fail("cannot open the new", &path, e))?;
    Ok(Pyramid {
        notes: archive_notes(&archive),
        archive,
        path,
        reused: false,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A sidecar of another builder version is not reused: the file name carries the version, so
    /// a pyramid built before a change of the builder (pads in the instance layer, say) is built
    /// again, and one of this version is reused.
    #[test]
    fn a_sidecar_of_another_builder_version_is_built_again() {
        let dir = tempfile::tempdir().unwrap();
        let design = craft_db::Db::new().snapshot().design;
        let hash = [7u8; 32];
        let name = sidecar_name(&hash);
        assert!(name.ends_with(&format!("-{}.sctiles", sc_tiles::BUILDER_VERSION)));
        let first = ensure(dir.path(), &hash, &design, 1).unwrap();
        assert!(!first.reused);
        let again = ensure(dir.path(), &hash, &design, 1).unwrap();
        assert!(again.reused);
        // The notes of the build are in the sidecar: a reader of it gets them too.
        assert!(
            first.notes.iter().any(|n| n.code().as_str() == "TIL0101"),
            "{:?}",
            first.notes
        );
        assert_eq!(again.notes, first.notes);
        // The same bytes under the name of the version before: they are not looked at.
        let old = dir.path().join("tiles").join(format!(
            "{}-{}.sctiles",
            sc_tiles::hex(&hash),
            sc_tiles::BUILDER_VERSION - 1
        ));
        fs::rename(&first.path, &old).unwrap();
        let rebuilt = ensure(dir.path(), &hash, &design, 1).unwrap();
        assert!(
            !rebuilt.reused,
            "the sidecar of the older version is not reused"
        );
        assert_ne!(rebuilt.path, old);
    }
}
