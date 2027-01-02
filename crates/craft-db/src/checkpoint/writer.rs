//! Writes a checkpoint file.

use std::io::{BufWriter, Seek, SeekFrom, Write};
use std::path::Path;

use craft_api::fact::FactSet;
use craft_mmap::{OwnedFile, OwnedWriter};

use super::error::CheckpointError;
use super::format::{
    ALIGN, CHUNK_ROWS, HEADER_LEN, Header, Manifest, SCHEMA_VERSION, SectionEntry,
};
use super::hash::{CheckpointHash, Digest};
use super::reader::Stored;
use super::sections::{RawSection, all_sections};
use crate::db::{Db, HighWater};

/// A checkpoint file this process wrote and still holds open.
///
/// It is not `Clone`. Keep it in the session's private run directory: nothing else may
/// write there.
#[derive(Debug)]
pub struct OwnedCheckpoint {
    file: OwnedFile,
}

impl OwnedCheckpoint {
    /// Completes durability of a first publication retained after a sync failure.
    /// # Errors
    /// Returns the directory open or sync error.
    pub fn sync_parent(&self) -> std::io::Result<()> {
        self.file.sync_parent()
    }
    /// Where the file is.
    #[must_use]
    pub fn path(&self) -> &Path {
        self.file.path()
    }

    pub(crate) fn file(&self) -> &OwnedFile {
        &self.file
    }
}

/// The result of a write.
#[derive(Debug)]
pub struct Written {
    /// The blake3 hash of the manifest, which identifies the content.
    pub manifest_hash: Digest,
    /// The file.
    pub file: OwnedCheckpoint,
}

/// A first-publication failure with exact partial-publication ownership.
#[derive(Debug)]
pub struct FirstWriteError {
    /// The encoding, I/O or publication error.
    pub error: CheckpointError,
    /// The file created by this write, only if publication succeeded.
    pub published: Option<OwnedCheckpoint>,
}

/// Hashes canonical serialized state, including allocator reservations and facts.
/// Recipe hash, tool version, source identity, epochs and journal are excluded.
/// # Errors
/// Returns the same encoding and layout errors as [`write()`].
pub fn state_seed(db: &Db, facts: FactSet) -> Result<CheckpointHash, CheckpointError> {
    let snap = db.snapshot();
    let sections = all_sections(&snap.design, db.names_column())?;
    let (manifest, _) = layout(
        &sections,
        CheckpointHash(Digest([0; 32])),
        "",
        facts,
        db.high_water(),
        |_, _| Ok(()),
    )?;
    let mut hasher = blake3::Hasher::new_derive_key("siliconcraft checkpoint state seed v1");
    hasher.update(&SCHEMA_VERSION.to_le_bytes());
    hasher.update(&manifest.encode()?);
    Ok(CheckpointHash(Digest(*hasher.finalize().as_bytes())))
}

/// Writes a first checkpoint without replacing any existing destination.
/// # Errors
/// Encoding and I/O failures retain an owner only after successful publication.
pub fn write_noclobber(
    db: &Db,
    hash: CheckpointHash,
    tool_version: &str,
    facts: FactSet,
    path: &Path,
) -> Result<Written, FirstWriteError> {
    let unpublished = |error| FirstWriteError {
        error,
        published: None,
    };
    let snap = db.snapshot();
    let sections = all_sections(&snap.design, db.names_column()).map_err(unpublished)?;
    let (writer, manifest_hash) =
        encode_sections(&sections, hash, tool_version, facts, db.high_water(), path)
            .map_err(unpublished)?;
    match writer.finish_noclobber() {
        Ok(file) => Ok(Written {
            manifest_hash,
            file: OwnedCheckpoint { file },
        }),
        Err(error) => Err(FirstWriteError {
            error: io_error(path, &error.error),
            published: error.published.map(|file| OwnedCheckpoint { file }),
        }),
    }
}

/// Writes `db` to `path` and replaces any file there in one step.
///
/// Tables come from the latest snapshot. Names and high-water marks come from the
/// database itself, so IDs and names used by dropped transactions are kept. Nothing is
/// compacted. The file holds every extension of the design, sections sorted by name. `facts`
/// are the design facts that hold; they go into the manifest but not into `hash`. `path` should be in the session's run directory.
///
/// # Errors
/// `Io` when the file cannot be written, `Malformed` when the design does not fit the format.
pub fn write(
    db: &Db,
    hash: CheckpointHash,
    tool_version: &str,
    facts: FactSet,
    path: &Path,
) -> Result<Written, CheckpointError> {
    let snap = db.snapshot();
    let sections = all_sections(&snap.design, db.names_column())?;
    write_sections(&sections, hash, tool_version, facts, db.high_water(), path)
}

fn malformed(what: &str) -> CheckpointError {
    CheckpointError::Malformed { what: what.into() }
}

fn align_up(n: u64) -> Result<u64, CheckpointError> {
    n.checked_add(ALIGN - 1)
        .map(|v| v & !(ALIGN - 1))
        .ok_or_else(|| malformed("file is too large"))
}

/// The byte length chunk `i` of `s` must have.
fn expected_len(s: &RawSection<'_>, i: usize) -> Result<u64, CheckpointError> {
    let rows = u64::from(CHUNK_ROWS);
    let before = (i as u64)
        .checked_mul(rows)
        .ok_or_else(|| malformed("section is too large"))?;
    s.rows
        .saturating_sub(before)
        .min(rows)
        .checked_mul(s.kind.size() as u64)
        .ok_or_else(|| malformed("section is too large"))
}

fn pad(w: &mut impl Write, mut n: u64) -> std::io::Result<()> {
    const ZEROS: [u8; 64] = [0; 64];
    const _: () = assert!(ALIGN == 64);
    while n > 0 {
        let k = n.min(ALIGN);
        let len = usize::try_from(k).map_err(std::io::Error::other)?;
        w.write_all(&ZEROS[..len])?;
        n -= k;
    }
    Ok(())
}

pub(crate) fn write_sections(
    sections: &[RawSection<'_>],
    hash: CheckpointHash,
    tool_version: &str,
    facts: FactSet,
    hwm: HighWater,
    path: &Path,
) -> Result<Written, CheckpointError> {
    let (writer, manifest_hash) = encode_sections(sections, hash, tool_version, facts, hwm, path)?;
    let file = writer.finish().map_err(|e| io_error(path, &e))?;
    Ok(Written {
        manifest_hash,
        file: OwnedCheckpoint { file },
    })
}

/// [`write_sections`] for a file of the scratch folder that only this process reads: it is
/// not synced to the disk.
pub(crate) fn write_scratch_sections(
    sections: &[RawSection<'_>],
    hwm: HighWater,
    path: &Path,
) -> Result<Written, CheckpointError> {
    let hash = CheckpointHash::root(b"spill");
    let (writer, manifest_hash) = encode_sections(sections, hash, "", FactSet::new(), hwm, path)?;
    let file = writer.finish_unsynced().map_err(|e| io_error(path, &e))?;
    Ok(Written {
        manifest_hash,
        file: OwnedCheckpoint { file },
    })
}

fn io_error(path: &Path, e: &std::io::Error) -> CheckpointError {
    CheckpointError::Io {
        path: path.to_string_lossy().into_owned(),
        kind: e.kind(),
        message: e.to_string(),
    }
}

/// What the layout puts at an offset: bytes, or a whole stored section.
enum Piece<'b> {
    Bytes(&'b [u8]),
    Copy(&'b Stored),
}

/// The stored section a writer can copy for `s`, whole or its leading chunks: one with its
/// kind, and its row count when whole.
fn copyable<'b>(s: &'b RawSection<'_>) -> Option<&'b Stored> {
    s.stored.as_ref().filter(|st| {
        let whole = st.chunks() == st.entry().chunks.len();
        st.entry().kind == s.kind && st.rows() <= s.rows && (!whole || st.entry().rows == s.rows)
    })
}

fn layout(
    sections: &[RawSection<'_>],
    hash: CheckpointHash,
    tool_version: &str,
    facts: FactSet,
    hwm: HighWater,
    mut emit: impl FnMut(u64, Piece<'_>) -> Result<(), CheckpointError>,
) -> Result<(Manifest, u64), CheckpointError> {
    let mut pos = HEADER_LEN as u64;
    let mut entries = Vec::with_capacity(sections.len());
    for s in sections {
        let offset = align_up(pos)?;
        pos = offset;
        let mut chunks = Vec::new();
        let mut copied = 0;
        if let Some(st) = copyable(s) {
            emit(pos, Piece::Copy(st))?;
            let len = st
                .rows()
                .checked_mul(s.kind.size() as u64)
                .ok_or_else(|| malformed("section is too large"))?;
            pos = pos
                .checked_add(len)
                .ok_or_else(|| malformed("file is too large"))?;
            copied = st.chunks();
            chunks.extend_from_slice(&st.entry().chunks[..copied]);
        }
        let count = usize::try_from(s.rows.div_ceil(u64::from(CHUNK_ROWS)))
            .map_err(|_| malformed("section is too large"))?;
        for i in copied..count {
            let bytes = (s.chunk)(i);
            if bytes.len() as u64 != expected_len(s, i)? {
                return Err(malformed(&format!(
                    "section {} chunk {i} has the wrong length",
                    s.name
                )));
            }
            chunks.push(Digest(*blake3::hash(&bytes).as_bytes()));
            emit(pos, Piece::Bytes(&bytes))?;
            pos = pos
                .checked_add(bytes.len() as u64)
                .ok_or_else(|| malformed("file is too large"))?;
        }
        entries.push(SectionEntry {
            name: s.name.to_owned(),
            kind: s.kind,
            rows: s.rows,
            offset,
            chunks,
        });
    }
    let manifest_offset = align_up(pos)?;
    let manifest = Manifest {
        hash,
        tool_version: tool_version.to_owned(),
        hwm,
        facts: facts.bits(),
        sections: entries,
    };
    Ok((manifest, manifest_offset))
}

fn encode_sections(
    sections: &[RawSection<'_>],
    hash: CheckpointHash,
    tool_version: &str,
    facts: FactSet,
    hwm: HighWater,
    path: &Path,
) -> Result<(OwnedWriter, Digest), CheckpointError> {
    let io = |e| io_error(path, &e);
    let mut w = BufWriter::new(OwnedWriter::create(path).map_err(io)?);
    pad(&mut w, HEADER_LEN as u64).map_err(io)?;
    let mut pos = HEADER_LEN as u64;
    let (manifest, manifest_offset) =
        layout(sections, hash, tool_version, facts, hwm, |offset, piece| {
            pad(&mut w, offset - pos).map_err(io)?;
            match piece {
                Piece::Bytes(bytes) => {
                    w.write_all(bytes).map_err(io)?;
                    pos = offset + bytes.len() as u64;
                }
                Piece::Copy(st) => {
                    w.flush().map_err(io)?;
                    st.copy_to(w.get_mut()).map_err(io)?;
                    pos = offset + st.rows() * st.entry().kind.size() as u64;
                }
            }
            Ok(())
        })?;
    pad(&mut w, manifest_offset - pos).map_err(io)?;
    let manifest = manifest.encode()?;
    w.write_all(&manifest).map_err(io)?;
    let manifest_hash = Digest(*blake3::hash(&manifest).as_bytes());
    let header = Header {
        schema: SCHEMA_VERSION,
        manifest_offset,
        manifest_len: manifest.len() as u64,
        manifest_hash,
    };
    w.seek(SeekFrom::Start(0)).map_err(io)?;
    w.write_all(&header.encode()).map_err(io)?;
    let writer = w.into_inner().map_err(|e| io(e.into_error()))?;
    Ok((writer, manifest_hash))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::Column;
    use crate::checkpoint::{CHUNK_ROWS, HEADER_LEN, Header, Manifest, SCHEMA_VERSION};
    use crate::db::{Db, HighWater};
    use crate::design::Design;
    use crate::libset::testlib::tiny;
    use crate::libset::{LibSet, LoadedLib};
    use crate::tables::{
        BlockageKind, BusKind, MasterRef, PlaceStatus, PortDir, RegionKind, TrackDir,
    };
    use craft_api::fact::Fact;
    use craft_core::geom::{Orient, Point, Rect};
    use craft_core::id::{LayerId, NameId, PortId};
    use std::path::PathBuf;
    use std::sync::Arc;

    fn hash() -> CheckpointHash {
        CheckpointHash::root(b"test")
    }

    fn dir() -> tempfile::TempDir {
        tempfile::tempdir().unwrap()
    }

    fn file_bytes(path: &Path) -> Vec<u8> {
        std::fs::read(path).unwrap()
    }

    /// Module `top`, instance `u0`, net `n`, pin `a` on `n`.
    fn commit_x(db: &mut Db) {
        let mut txn = db.begin();
        let top = txn.add_module("top");
        let u0 = txn
            .add_inst(crate::ROOT_SCOPE, "u0", top, MasterRef::Module(top))
            .unwrap();
        let n = txn.add_net(crate::ROOT_SCOPE, "n", top).unwrap();
        let pin = txn.add_pin(u0, "a").unwrap();
        txn.connect(pin, Some(n)).unwrap();
        let _ = txn.commit("x");
    }

    fn manifest_of(bytes: &[u8]) -> (Header, Manifest) {
        let hdr = Header::decode(bytes).unwrap();
        let off = usize::try_from(hdr.manifest_offset).unwrap();
        let len = usize::try_from(hdr.manifest_len).unwrap();
        (hdr, Manifest::decode(&bytes[off..off + len]).unwrap())
    }

    fn section<'man>(man: &'man Manifest, name: &str) -> &'man crate::checkpoint::SectionEntry {
        man.sections.iter().find(|s| s.name == name).unwrap()
    }

    fn section_bytes<'data>(data: &'data [u8], man: &Manifest, name: &str) -> &'data [u8] {
        let s = section(man, name);
        let start = usize::try_from(s.offset).unwrap();
        let len = usize::try_from(s.rows).unwrap() * s.kind.size();
        &data[start..start + len]
    }

    #[test]
    fn dropped_txn_names_and_ids_are_written() {
        let mut db = Db::new();
        let mut txn = db.begin();
        let top = txn.add_module("top");
        let _ = txn.commit("top");
        {
            let mut txn = db.begin();
            txn.add_inst(crate::ROOT_SCOPE, "tmp", top, MasterRef::Module(top))
                .unwrap();
        }
        let tmp = dir();
        let path = tmp.path().join("a.sccp");
        write(&db, hash(), "t", FactSet::new(), &path).unwrap();
        let data = file_bytes(&path);
        let (_, man) = manifest_of(&data);
        assert_eq!(man.hwm.insts, 1);
        let names = section_bytes(&data, &man, "names.bytes");
        assert!(names.windows(3).any(|written| written == b"tmp"));
    }

    #[test]
    fn same_design_same_bytes() {
        let mut db = Db::new();
        commit_x(&mut db);
        let tmp = dir();
        let (path, path2) = (tmp.path().join("a"), tmp.path().join("b"));
        write(&db, hash(), "t", FactSet::new(), &path).unwrap();
        write(&db, hash(), "t", FactSet::new(), &path2).unwrap();
        assert_eq!(file_bytes(&path), file_bytes(&path2));
    }

    #[test]
    fn state_seed_covers_reservations_facts_and_canonical_manifest() {
        let mut db = Db::new();
        commit_x(&mut db);
        let before = state_seed(&db, FactSet::new()).unwrap();
        {
            let mut txn = db.begin();
            txn.add_module("rejected");
        }
        let reserved = state_seed(&db, FactSet::new()).unwrap();
        assert_ne!(before, reserved);
        let facts = [Fact::Netlist].into_iter().collect();
        assert_ne!(reserved, state_seed(&db, facts).unwrap());
        let tmp = dir();
        let path = tmp.path().join("state");
        write(&db, hash(), "arbitrary recipe metadata", facts, &path).unwrap();
        let (_, mut manifest) = manifest_of(&file_bytes(&path));
        manifest.hash = CheckpointHash(Digest([0; 32]));
        manifest.tool_version.clear();
        let mut expected = blake3::Hasher::new_derive_key("siliconcraft checkpoint state seed v1");
        expected.update(&SCHEMA_VERSION.to_le_bytes());
        expected.update(&manifest.encode().unwrap());
        assert_eq!(
            state_seed(&db, facts).unwrap(),
            CheckpointHash(Digest(*expected.finalize().as_bytes()))
        );
        let r = crate::checkpoint::Reader::open_owned(
            &write(&db, reserved, "t", FactSet::new(), &path)
                .unwrap()
                .file,
        )
        .unwrap();
        let mut loaded = Db::from_checkpoint(&r, &crate::SectionRegistry::core()).unwrap();
        assert_eq!(state_seed(&loaded, FactSet::new()).unwrap(), reserved);
        assert_eq!(loaded.high_water(), db.high_water());
        assert_eq!(loaded.name_count(), db.name_count());
        let expected_module = db.high_water().modules;
        let expected_name = db.name_count();
        let mut transaction = loaded.begin();
        let id = transaction.add_module("next_allocation");
        assert_eq!(id.raw(), expected_module);
        let _ = transaction.commit("next");
        assert_eq!(
            loaded.snapshot().design.modules.name.get(id.raw()).raw() as usize,
            expected_name
        );
    }

    #[test]
    fn state_seed_and_writer_reject_the_same_malformed_extension_chunk() {
        use crate::checkpoint::{ElemKind, SectionDoc};
        use crate::{ExtReader, Extension, ExtensionDef};
        use craft_core::id::DpRegionId;
        #[derive(Debug)]
        struct Broken;
        static DEF: ExtensionDef = ExtensionDef {
            name: "broken",
            about: "Malformed encoding fixture.",
            sections: &[SectionDoc {
                name: "broken.word",
                kind: ElemKind::U32,
                doc: "One word.",
            }],
            load: |_: &ExtReader<'_>| Err(malformed("fixture is not loaded")),
        };
        impl Extension for Broken {
            fn def(&self) -> &'static ExtensionDef {
                &DEF
            }
            fn sections(&self) -> Result<Vec<RawSection<'_>>, CheckpointError> {
                Ok(vec![RawSection {
                    stored: None,
                    name: "broken.word",
                    kind: ElemKind::U32,
                    rows: 1,
                    chunk: Box::new(|_| vec![0; 3]),
                }])
            }
            fn content_eq(&self, _: &dyn Extension) -> bool {
                false
            }
            fn retag(&self, _: DpRegionId, _: Option<DpRegionId>) -> Option<Arc<dyn Extension>> {
                None
            }
            fn dp_region_modules(&self, _: DpRegionId) -> Vec<u32> {
                Vec::new()
            }
            fn dp_region_tag_end(&self) -> u32 {
                0
            }
        }
        let mut db = Db::new();
        let mut transaction = db.begin();
        transaction.set_extension(Arc::new(Broken)).unwrap();
        let _ = transaction.commit("broken");
        let seed_error = state_seed(&db, FactSet::new()).unwrap_err();
        let temp = dir();
        let path = temp.path().join("broken");
        let write_error = write(&db, hash(), "t", FactSet::new(), &path).unwrap_err();
        assert_eq!(seed_error.to_string(), write_error.to_string());
        assert!(
            seed_error
                .to_string()
                .contains("section broken.word chunk 0 has the wrong length")
        );
        assert!(!path.exists());
    }

    #[test]
    fn bytes_ignore_epoch_and_generation() {
        let mut plain = Db::new();
        commit_x(&mut plain);
        let mut placed = Db::new();
        commit_x(&mut placed);
        let mut txn = placed.begin();
        txn.place(
            craft_core::id::InstId::new(0),
            Point { x: 1, y: 2 },
            Orient::S,
            PlaceStatus::Placed,
        )
        .unwrap();
        let _ = txn.commit("place");
        placed.undo().unwrap();
        let mut compacted = Db::new();
        commit_x(&mut compacted);
        compacted.compact().unwrap();
        assert_ne!(plain.snapshot().epoch, placed.snapshot().epoch);
        assert_ne!(
            plain.snapshot().design.generation,
            compacted.snapshot().design.generation
        );
        let tmp = dir();
        let mut all = Vec::new();
        for (i, db) in [&plain, &placed, &compacted].into_iter().enumerate() {
            let path = tmp.path().join(format!("{i}"));
            write(db, hash(), "t", FactSet::new(), &path).unwrap();
            all.push(file_bytes(&path));
        }
        assert_eq!(all[0], all[1]);
        assert_eq!(all[0], all[2]);
    }

    fn align(n: usize) -> usize {
        n.next_multiple_of(64)
    }

    /// A design with a table longer than one chunk.
    fn long_db() -> Db {
        let mut design = Design::new();
        let mut names = Column::new();
        names.push(Arc::<str>::from("top"));
        let top = design.modules.push(NameId::new(0));
        for _ in 0..70_000 {
            design.nets.push(crate::ROOT_SCOPE, NameId::new(0), top);
        }
        Db::from_parts(
            design,
            names,
            HighWater {
                modules: 1,
                insts: 0,
                nets: 70_000,
                pins: 0,
                ports: 0,
                buses: 0,
                rows: 0,
                tracks: 0,
                iopins: 0,
                blockages: 0,
                regions: 0,
                region_rects: 0,
                groups: 0,
                segs: 0,
                dp_regions: 0,
                vias: 0,
                via_defs: 0,
                gcell_grid: 0,
            },
        )
    }

    #[test]
    fn layout_is_canonical() {
        let mut small = Db::new();
        commit_x(&mut small);
        for db in [small, long_db()] {
            let tmp = dir();
            let path = tmp.path().join("c");
            let written = write(&db, hash(), "t", FactSet::new(), &path).unwrap();
            let data = file_bytes(&path);
            let (hdr, man) = manifest_of(&data);
            assert_eq!(hdr.schema, SCHEMA_VERSION);
            assert_eq!(man.hash, hash());
            let mut pos = HEADER_LEN;
            for s in &man.sections {
                let off = usize::try_from(s.offset).unwrap();
                assert_eq!(off, align(pos), "{}", s.name);
                assert!(data[pos..off].iter().all(|&x| x == 0));
                let size = s.kind.size();
                let len = usize::try_from(s.rows).unwrap() * size;
                let per = CHUNK_ROWS as usize * size;
                for (k, want) in s.chunks.iter().enumerate() {
                    let lo = off + k * per;
                    let hi = (lo + per).min(off + len);
                    assert_eq!(want.0, *blake3::hash(&data[lo..hi]).as_bytes());
                }
                pos = off + len;
            }
            let mo = usize::try_from(hdr.manifest_offset).unwrap();
            assert_eq!(mo, align(pos));
            assert!(data[pos..mo].iter().all(|&x| x == 0));
            let ml = usize::try_from(hdr.manifest_len).unwrap();
            assert_eq!(data.len(), mo + ml);
            let mh = *blake3::hash(&data[mo..]).as_bytes();
            assert_eq!(hdr.manifest_hash.0, mh);
            assert_eq!(written.manifest_hash.0, mh);
            assert_eq!(written.file.path(), path);
        }
        let long = long_db();
        let tmp = dir();
        let path = tmp.path().join("c");
        write(&long, hash(), "t", FactSet::new(), &path).unwrap();
        let (_, man) = manifest_of(&file_bytes(&path));
        assert_eq!(section(&man, "nets.alive").chunks.len(), 2);
    }

    #[test]
    fn empty_design_writes() {
        let tmp = dir();
        let path = tmp.path().join("e");
        write(&Db::new(), hash(), "t", FactSet::new(), &path).unwrap();
        let (_, man) = manifest_of(&file_bytes(&path));
        assert_eq!(
            man.sections.len(),
            crate::checkpoint::sections::SECTIONS.len()
        );
        for s in &man.sections {
            if s.name == "names.offsets" || s.name == "design.top" {
                assert_eq!(s.rows, 1);
                assert_eq!(s.chunks.len(), 1);
            } else if s.name == "constraints.bytes" {
                // The format byte and two zero lengths.
                assert_eq!(s.rows, 3);
                assert_eq!(s.chunks.len(), 1);
            } else {
                assert_eq!(s.rows, 0, "{}", s.name);
                assert_eq!(s.chunks.len(), 0);
            }
        }
    }

    #[test]
    fn write_replaces_atomically() {
        let mut db = Db::new();
        commit_x(&mut db);
        let tmp = dir();
        let path = tmp.path().join("r.sccp");
        write(&Db::new(), hash(), "t", FactSet::new(), &path).unwrap();
        let old = file_bytes(&path);
        let written = write(&db, hash(), "t", FactSet::new(), &path).unwrap();
        let new = file_bytes(&path);
        assert_ne!(old, new);
        let (hdr, _) = manifest_of(&new);
        assert_eq!(hdr.manifest_hash, written.manifest_hash);
        let n = std::fs::read_dir(tmp.path()).unwrap().count();
        assert_eq!(n, 1);
    }

    #[allow(clippy::too_many_lines, reason = "one row per table")]
    fn golden_db() -> Db {
        let mut design = Design::new();
        let mut names = Column::new();
        for n in [
            "top",
            "u0",
            "n",
            "a",
            "core",
            "tt",
            "lib/g.sclib",
            "s1",
            "s2",
            "s1/s2",
        ] {
            names.push(Arc::<str>::from(n));
        }
        let top = design.modules.push(NameId::new(0));
        let u0 = design.insts.push(
            crate::ROOT_SCOPE,
            NameId::new(1),
            top,
            MasterRef::Module(top),
        );
        design
            .insts
            .place(u0, Point { x: 10, y: 20 }, Orient::N, PlaceStatus::Placed);
        let n = design
            .nets
            .push_bit(crate::ROOT_SCOPE, NameId::new(2), Some(1), top);
        design.nets.constant.set(n.raw(), Some(true));
        let s1 = design.scopes.push(
            crate::ROOT_SCOPE,
            NameId::new(7),
            NameId::new(7),
            top,
            crate::tables::NO_INFO,
        );
        let s2 = design.scopes.push(
            s1,
            NameId::new(8),
            NameId::new(9),
            top,
            crate::tables::NO_INFO,
        );
        design.insts.scope.set(u0.raw(), s2);
        design.nets.scope.set(n.raw(), s1);
        design.pins.push_bit(u0, NameId::new(3), Some(1), Some(n));
        design
            .ports
            .push(top, NameId::new(3), Some(1), PortDir::Output, Some(n));
        design.buses.push(top, NameId::new(3), 1, 0, BusKind::Port);
        design.top = Some(top);
        design.rows.push(
            NameId::new(0),
            NameId::new(4),
            Point { x: 0, y: 0 },
            Orient::N,
            4,
            Point { x: 1, y: 0 },
        );
        design.die = Some(Rect::new(Point { x: 0, y: 0 }, Point { x: 40, y: 30 }));
        design
            .tracks
            .push(LayerId::new(1), TrackDir::Y, 2, 3, 4, None);
        let pin = design.io_pins.push(PortId::new(0));
        design.io_pins.layer.set(pin.raw(), 2);
        design.io_pins.shape.set(
            pin.raw(),
            Rect::new(Point { x: -1, y: -1 }, Point { x: 1, y: 1 }),
        );
        design.io_pins.at.set(pin.raw(), Point { x: 5, y: 6 });
        design.io_pins.orient.set(pin.raw(), Orient::W);
        design.io_pins.status.set(pin.raw(), PlaceStatus::Fixed);
        let r = Rect::new(Point { x: 1, y: 2 }, Point { x: 8, y: 9 });
        design
            .blockages
            .push(BlockageKind::PlacementPartial, r, 12.5, None);
        design
            .blockages
            .push(BlockageKind::Routing, r, 0.0, Some(LayerId::new(2)));
        let region = design.regions.push(NameId::new(0), RegionKind::Fence);
        design.region_rects.push(region, r);
        let group = design.groups.push(NameId::new(1), Some(region));
        design.insts.group.set(u0.raw(), group.raw());
        let dp = design.dp_regions.push(NameId::new(1));
        design.insts.dp_region.set(u0.raw(), Some(dp));
        design.insts.origin.set(u0.raw(), crate::InstOrigin::Repair);
        design.segs.push(&crate::Seg::wire(
            n,
            LayerId::new(1),
            Point { x: 3, y: 4 },
            Point { x: 3, y: 12 },
            2,
        ));
        let via_def = design.via_defs.push(&crate::ViaDef {
            name: NameId::new(4),
            bottom: LayerId::new(0),
            cut: LayerId::new(1),
            top: LayerId::new(2),
            rects: Arc::from([crate::library::Shape {
                layer: LayerId::new(1),
                rect: r,
                mask: Some(2),
            }]),
            params: None,
        });
        let via = |via, at| crate::Via {
            net: n,
            via,
            at,
            orient: Orient::FS,
            kind: crate::RouteKind::Special,
            status: crate::RouteStatus::Fixed,
            shape: crate::RouteShape::Stripe,
            mask: craft_core::mask::ViaMask::from_bits(0x120).unwrap(),
        };
        design
            .vias
            .push(&via(crate::ViaRef::Design(via_def), Point { x: 3, y: 12 }));
        design
            .vias
            .push(&via(crate::ViaRef::Lib(0), Point { x: 3, y: 4 }));
        design.gcell_grid.push(TrackDir::X, 0, 5, 10);
        design.libs = Some(Arc::new(
            LibSet::from_libraries(
                "tt",
                vec![LoadedLib {
                    path: "lib/g.sclib".to_owned(),
                    digest: [7; 32],
                    library: Arc::new({
                        let mut l = tiny("g", &["AND"], &["met1", "met2", "met3"]);
                        l.route.vias.push(crate::library::ViaDef {
                            name: "v12".into(),
                            default: true,
                            bottom: LayerId::new(0),
                            cut: LayerId::new(1),
                            top: LayerId::new(2),
                            shapes: Vec::new(),
                            r_kohm: None,
                            generated: None,
                        });
                        l
                    }),
                }],
            )
            .unwrap(),
        ));
        design.constraints = Arc::new(golden_constraints());
        let hwm = HighWater {
            modules: 1,
            insts: 1,
            nets: 1,
            pins: 1,
            ports: 1,
            buses: 1,
            rows: 1,
            tracks: 1,
            iopins: 1,
            blockages: 2,
            regions: 1,
            region_rects: 1,
            groups: 1,
            segs: 1,
            dp_regions: 1,
            vias: 2,
            via_defs: 1,
            gcell_grid: 1,
        };
        Db::from_parts(design, names, hwm)
    }

    fn golden_constraints() -> crate::constraints::Constraints {
        use crate::constraints::{Cmd, Constraint, Constraints, SrcSpan};
        Constraints {
            files: vec!["a.sdc".to_owned()],
            file_modes: vec!["default".to_owned()],
            cmds: vec![Constraint {
                file: 0,
                at: SrcSpan { start: 0, end: 20 },
                cmd: Cmd::CreateClock {
                    name: Some("clk".to_owned()),
                    period: 10.0,
                    waveform: Some(vec![0.0, 5.0]),
                    sources: Vec::new(),
                    add: false,
                },
            }],
        }
    }

    const GOLDEN: &str = "53c1a97222ca0e79548d64c086a5d18ed37b111364f0f4138129717669f4d645";

    #[test]
    fn golden_file_bytes() {
        let tmp = dir();
        let path = tmp.path().join("g");
        write(
            &golden_db(),
            CheckpointHash::root(b"golden"),
            "golden",
            [Fact::Netlist, Fact::Placed].into_iter().collect(),
            &path,
        )
        .unwrap();
        let got = Digest(*blake3::hash(&file_bytes(&path)).as_bytes()).to_string();
        assert_eq!(got, GOLDEN);
    }

    #[test]
    fn tool_version_changes_metadata_not_hash() {
        let mut db = Db::new();
        commit_x(&mut db);
        let tmp = dir();
        let mut out = Vec::new();
        for v in ["a", "b"] {
            let path = tmp.path().join(v);
            let written = write(&db, hash(), v, FactSet::new(), &path).unwrap();
            let (_, man) = manifest_of(&file_bytes(&path));
            assert_eq!(man.hash, hash());
            assert_eq!(man.tool_version, v);
            out.push(written.manifest_hash);
        }
        assert_ne!(out[0], out[1]);
    }

    #[test]
    fn wrong_chunk_length_is_rejected_and_leaves_no_file() {
        let tmp = dir();
        let path = tmp.path().join("bad.sccp");
        let bad = RawSection {
            stored: None,
            name: "x",
            kind: crate::checkpoint::ElemKind::U32,
            rows: 3,
            chunk: Box::new(|_| vec![0u8; 11]),
        };
        let r = write_sections(
            &[bad],
            hash(),
            "t",
            FactSet::new(),
            HighWater::default(),
            &path,
        );
        assert!(matches!(r, Err(CheckpointError::Malformed { .. })), "{r:?}");
        assert_eq!(std::fs::read_dir(tmp.path()).unwrap().count(), 0);
    }

    #[test]
    fn write_to_missing_dir_is_io_error() {
        let tmp = dir();
        let want: PathBuf = tmp.path().join("missing").join("x.sccp");
        match write(&Db::new(), hash(), "t", FactSet::new(), &want) {
            Err(CheckpointError::Io { path, .. }) => {
                assert_eq!(path, want.to_string_lossy());
            }
            other => panic!("{other:?}"),
        }
    }
}
