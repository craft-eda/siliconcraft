//! Schema versions and the migration hook.

use std::io::{Read, Write};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};

use sc_mmap::OwnedWriter;

use super::error::CheckpointError;
use super::format::{HEADER_LEN, MAGIC, SCHEMA_VERSION};
use super::reader::{Reader, io_error};
use crate::db::Db;

/// Turns the checkpoint at `from` into the next schema version at `to`.
pub type Migration = fn(from: &Path, to: &Path) -> Result<(), CheckpointError>;

/// Entry `i` turns schema `i + 1` into `i + 2`. Adding a schema version means bumping
/// `SCHEMA_VERSION` and appending one entry.
pub(crate) const MIGRATIONS: &[Migration] = &[];

/// Checks a schema version from a header. Version 0 never existed, so it is `Malformed`.
///
/// # Errors
/// `Malformed` for 0, `OldSchema` below `current`, `NewerSchema` above it.
pub(crate) fn classify(path: &Path, found: u32, current: u32) -> Result<(), CheckpointError> {
    let path = path.to_string_lossy().into_owned();
    if found == 0 {
        Err(CheckpointError::Malformed {
            what: "schema version 0 does not exist".into(),
        })
    } else if found < current {
        Err(CheckpointError::OldSchema {
            path,
            found,
            current,
        })
    } else if found > current {
        Err(CheckpointError::NewerSchema {
            path,
            found,
            current,
        })
    } else {
        Ok(())
    }
}

static COUNTER: AtomicU64 = AtomicU64::new(0);

/// A scratch file name that no other call in this process uses.
fn scratch_file(scratch: &Path) -> PathBuf {
    let n = COUNTER.fetch_add(1, Ordering::Relaxed);
    scratch.join(format!("migrate-{}-{n}.tmp", std::process::id()))
}

/// Reads the schema version from the first bytes of the file at `from`.
fn found_version(from: &Path) -> Result<u32, CheckpointError> {
    let name = from.to_string_lossy().into_owned();
    let mut file = std::fs::File::open(from).map_err(|e| io_error(&name, &e))?;
    let mut head = Vec::with_capacity(HEADER_LEN);
    Read::take(&mut file, HEADER_LEN as u64)
        .read_to_end(&mut head)
        .map_err(|e| io_error(&name, &e))?;
    if head.len() < HEADER_LEN || head[0..8] != MAGIC {
        return Err(CheckpointError::NotACheckpoint { path: name });
    }
    Ok(u32::from_le_bytes([head[8], head[9], head[10], head[11]]))
}

/// Migrates with an explicit current version and table.
fn migrate_with(
    from: &Path,
    to: &Path,
    scratch: &Path,
    current: u32,
    table: &[Migration],
) -> Result<u32, CheckpointError> {
    let found = found_version(from)?;
    match classify(from, found, current) {
        Ok(()) | Err(CheckpointError::OldSchema { .. }) => {}
        Err(e) => return Err(e),
    }
    let mut made: Vec<PathBuf> = Vec::new();
    let result = run_chain(from, found, current, table, scratch, &mut made);
    let verified = result.and_then(|last| {
        let r = Reader::open_copy(&last, scratch)?;
        Db::from_checkpoint(&r)?;
        write_bytes(to, r.bytes())
    });
    for p in &made {
        let _ = std::fs::remove_file(p);
    }
    verified.map(|()| found)
}

/// Runs the migrations from `found` to `current`; returns the path of the last file.
fn run_chain(
    from: &Path,
    found: u32,
    current: u32,
    table: &[Migration],
    scratch: &Path,
    made: &mut Vec<PathBuf>,
) -> Result<PathBuf, CheckpointError> {
    let mut at = from.to_path_buf();
    for v in found..current {
        let step = usize::try_from(v - 1).ok().and_then(|i| table.get(i));
        let Some(step) = step else {
            return Err(CheckpointError::Malformed {
                what: format!("no migration from schema version {v}"),
            });
        };
        let next = scratch_file(scratch);
        made.push(next.clone());
        step(&at, &next)?;
        at = next;
    }
    Ok(at)
}

/// Writes `bytes` to a new file at `to` through `OwnedWriter`.
fn write_bytes(to: &Path, bytes: &[u8]) -> Result<(), CheckpointError> {
    let name = to.to_string_lossy().into_owned();
    let mut w = OwnedWriter::create(to).map_err(|e| io_error(&name, &e))?;
    w.write_all(bytes).map_err(|e| io_error(&name, &e))?;
    w.finish().map_err(|e| io_error(&name, &e))?;
    Ok(())
}

/// Brings the checkpoint at `from` to the current schema and writes it to `to`.
/// Returns the version found in `from`. A current checkpoint is copied byte for byte
/// after full verification: every chunk is hashed and every value is checked.
///
/// # Errors
/// `NotACheckpoint` for a short file or wrong magic. `Malformed` for version 0 or a
/// missing migration. `NewerSchema` for a newer file. Any error from a migration or
/// from verifying the result. `Io` when `to` cannot be written.
pub fn migrate(from: &Path, to: &Path, scratch: &Path) -> Result<u32, CheckpointError> {
    migrate_with(from, to, scratch, SCHEMA_VERSION, MIGRATIONS)
}

#[cfg(test)]
mod tests {
    use sc_api::diag::Diagnostic;

    use super::*;
    use crate::checkpoint::reader::read;
    use crate::checkpoint::writer::write;
    use crate::checkpoint::{CheckpointHash, Digest};

    fn sample(dir: &Path) -> PathBuf {
        let path = dir.join("a.sccp");
        write(&Db::new(), CheckpointHash(Digest([0; 32])), "t", &path).unwrap();
        path
    }

    fn patched(dir: &Path, src: &Path, v: u32) -> PathBuf {
        let mut d = std::fs::read(src).unwrap();
        d[8..12].copy_from_slice(&v.to_le_bytes());
        let p = dir.join(format!("v{v}.sccp"));
        std::fs::write(&p, d).unwrap();
        p
    }

    #[test]
    fn flipped_data_byte_is_rejected_without_output() {
        let tmp = tempfile::tempdir().unwrap();
        let path = tmp.path().join("d.sccp");
        let mut db = Db::new();
        let mut txn = db.begin();
        let top = txn.add_module("top");
        txn.add_net("n", top).unwrap();
        let _ = txn.commit("x");
        write(&db, CheckpointHash(Digest([0; 32])), "t", &path).unwrap();
        let r = Reader::open_copy(&path, tmp.path()).unwrap();
        let at = r
            .manifest()
            .sections
            .iter()
            .find(|s| s.rows > 0)
            .map(|s| usize::try_from(s.offset).unwrap())
            .unwrap();
        drop(r);
        let mut d = std::fs::read(&path).unwrap();
        d[at] ^= 0xff;
        std::fs::write(&path, d).unwrap();
        let out = tmp.path().join("out.sccp");
        assert!(matches!(
            migrate(&path, &out, tmp.path()).unwrap_err(),
            CheckpointError::Corrupt { .. }
        ));
        assert!(!out.exists());
    }

    #[test]
    fn valid_hashes_with_invalid_value_are_rejected_without_output() {
        use crate::checkpoint::sections::design_sections;
        use crate::checkpoint::writer::write_sections;
        use crate::tables::MasterRef;

        let tmp = tempfile::tempdir().unwrap();
        let mut db = Db::new();
        let mut txn = db.begin();
        let top = txn.add_module("top");
        txn.add_inst("u", top, MasterRef::Module(top)).unwrap();
        let _ = txn.commit("x");
        let snap = db.snapshot();
        let mut secs = design_sections(&snap.design, db.names_column()).unwrap();
        let s = secs.iter_mut().find(|s| s.name == "insts.orient").unwrap();
        s.chunk = Box::new(|_| vec![9]);
        let path = tmp.path().join("bad.sccp");
        let hash = CheckpointHash(Digest([0; 32]));
        write_sections(&secs, hash, "t", db.high_water(), &path).unwrap();
        let out = tmp.path().join("out.sccp");
        let e = migrate(&path, &out, tmp.path()).unwrap_err();
        assert!(matches!(e, CheckpointError::Malformed { .. }), "{e:?}");
        assert!(!out.exists());
    }

    #[test]
    fn reader_open_reports_old_schema_with_fixit() {
        let tmp = tempfile::tempdir().unwrap();
        let src = sample(tmp.path());
        let map = sc_mmap::Mapped::copy_of(&src, tmp.path()).unwrap();
        let e = Reader::open_with(map, &src.to_string_lossy(), 2)
            .err()
            .unwrap();
        assert!(matches!(
            e,
            CheckpointError::OldSchema {
                found: 1,
                current: 2,
                ..
            }
        ));
        let d: Diagnostic = e.into();
        assert_eq!(d.fixits.len(), 1);
        assert_eq!(d.fixits[0].command, "db.migrate");
        assert_eq!(
            d.fixits[0].params,
            serde_json::json!({"path": src.to_string_lossy()})
        );
    }

    #[test]
    fn migration_table_covers_every_old_version() {
        assert_eq!(MIGRATIONS.len(), SCHEMA_VERSION as usize - 1);
    }

    #[test]
    fn current_version_migrates_to_identical_bytes() {
        let tmp = tempfile::tempdir().unwrap();
        let src = sample(tmp.path());
        let out = tmp.path().join("out.sccp");
        assert_eq!(migrate(&src, &out, tmp.path()).unwrap(), 1);
        assert_eq!(std::fs::read(&src).unwrap(), std::fs::read(&out).unwrap());
    }

    #[test]
    fn newer_version_is_rejected() {
        let tmp = tempfile::tempdir().unwrap();
        let p = patched(tmp.path(), &sample(tmp.path()), 2);
        let out = tmp.path().join("out.sccp");
        for e in [
            read(&p, tmp.path()).err().unwrap(),
            migrate(&p, &out, tmp.path()).unwrap_err(),
        ] {
            assert!(matches!(
                e,
                CheckpointError::NewerSchema {
                    found: 2,
                    current: 1,
                    ..
                }
            ));
            let m = e.to_string();
            assert!(m.contains('2') && m.contains('1'), "{m}");
        }
        assert!(!out.exists());
    }

    #[test]
    fn version_zero_is_malformed() {
        let tmp = tempfile::tempdir().unwrap();
        let p = patched(tmp.path(), &sample(tmp.path()), 0);
        let out = tmp.path().join("out.sccp");
        assert!(matches!(
            read(&p, tmp.path()).err().unwrap(),
            CheckpointError::Malformed { .. }
        ));
        assert!(matches!(
            migrate(&p, &out, tmp.path()).unwrap_err(),
            CheckpointError::Malformed { .. }
        ));
    }

    #[test]
    fn old_version_suggests_migrate() {
        let path = Path::new("old.sccp");
        let e = classify(path, 1, 2).unwrap_err();
        assert!(matches!(
            e,
            CheckpointError::OldSchema {
                found: 1,
                current: 2,
                ..
            }
        ));
        let d: Diagnostic = e.into();
        assert!(d.message.contains('1') && d.message.contains('2'));
        assert_eq!(d.fixits.len(), 1);
        assert_eq!(d.fixits[0].command, "db.migrate");
        assert_eq!(d.fixits[0].params, serde_json::json!({"path": "old.sccp"}));
    }

    #[test]
    fn missing_table_entry_is_malformed() {
        let tmp = tempfile::tempdir().unwrap();
        let src = sample(tmp.path());
        let out = tmp.path().join("out.sccp");
        let e = migrate_with(&src, &out, tmp.path(), 2, &[]).unwrap_err();
        assert!(matches!(e, CheckpointError::Malformed { .. }));
        assert!(!out.exists());
    }

    #[test]
    fn short_or_foreign_file_is_not_a_checkpoint() {
        let tmp = tempfile::tempdir().unwrap();
        let p = tmp.path().join("x");
        std::fs::write(&p, b"short").unwrap();
        let out = tmp.path().join("out.sccp");
        assert!(matches!(
            migrate(&p, &out, tmp.path()).unwrap_err(),
            CheckpointError::NotACheckpoint { .. }
        ));
    }
}
