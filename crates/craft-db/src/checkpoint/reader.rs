//! Reads a checkpoint lazily: the header and manifest are checked at open, each chunk is
//! verified against its blake3 hash the first time it is touched.

use std::path::Path;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, PoisonError};

use bytemuck::Pod;
use craft_api::fact::FactSet;
use craft_mmap::Mapped;

use super::error::CheckpointError;
use super::format::{
    ALIGN, CHUNK_ROWS, HEADER_LEN, Header, MAGIC, Manifest, SCHEMA_VERSION, SectionEntry,
};
use super::hash::{CheckpointHash, Digest};
use super::migrate::classify;
use super::writer::OwnedCheckpoint;
use crate::db::Db;
use crate::ext::SectionRegistry;

fn malformed(what: impl Into<String>) -> CheckpointError {
    CheckpointError::Malformed { what: what.into() }
}

/// Whether a chunk has been verified. The gate makes concurrent first touches hash once.
#[derive(Debug, Default)]
struct ChunkState {
    ok: AtomicBool,
    gate: Mutex<()>,
}

/// An open checkpoint. It can be shared between threads.
///
/// Opening checks the header, the manifest and the layout. The data hashes are checked
/// per chunk, on first access through [`Reader::chunk`].
///
/// A reader is a handle: clones share the open file, so columns read from it lazily can keep
/// it open.
#[derive(Clone, Debug)]
pub struct Reader(Arc<Opened>);

/// The state of an open checkpoint behind a [`Reader`].
#[derive(Debug)]
pub struct Opened {
    map: Mapped,
    manifest: Manifest,
    manifest_hash: Digest,
    /// One state per chunk, in manifest order.
    state: Vec<Vec<ChunkState>>,
    /// How many chunk hashes were computed, for tests.
    #[cfg(test)]
    hashed: std::sync::atomic::AtomicUsize,
}

pub(super) fn io_error(path: &str, e: &std::io::Error) -> CheckpointError {
    CheckpointError::Io {
        path: path.to_owned(),
        kind: e.kind(),
        message: e.to_string(),
    }
}

fn align_up(n: u64) -> Result<u64, CheckpointError> {
    n.checked_add(ALIGN - 1)
        .map(|v| v & !(ALIGN - 1))
        .ok_or_else(|| malformed("file is too large"))
}

fn index(n: u64) -> Result<usize, CheckpointError> {
    usize::try_from(n).map_err(|_| malformed("offset does not fit in memory"))
}

/// Checks that bytes `from..to` are all zero.
fn check_zero(data: &[u8], from: u64, to: u64, what: &str) -> Result<(), CheckpointError> {
    let pad = data
        .get(index(from)?..index(to)?)
        .ok_or_else(|| malformed(format!("{what} is outside the file")))?;
    if pad.iter().any(|&b| b != 0) {
        return Err(malformed(format!("{what} is not zero")));
    }
    Ok(())
}

/// Checks that sections follow each other in canonical order and that all padding is zero.
fn check_layout(data: &[u8], m: &Manifest, manifest_offset: u64) -> Result<(), CheckpointError> {
    let mut pos = HEADER_LEN as u64;
    for s in &m.sections {
        let at = align_up(pos)?;
        if s.offset != at {
            return Err(malformed(format!(
                "section {} is not at its canonical offset",
                s.name
            )));
        }
        check_zero(data, pos, at, "padding")?;
        let size = s
            .rows
            .checked_mul(s.kind.size() as u64)
            .and_then(|n| n.checked_add(at))
            .ok_or_else(|| malformed(format!("section {} overflows the file", s.name)))?;
        if size > manifest_offset {
            return Err(malformed(format!(
                "section {} overlaps the manifest",
                s.name
            )));
        }
        pos = size;
    }
    if align_up(pos)? != manifest_offset {
        return Err(malformed("manifest is not at its canonical offset"));
    }
    check_zero(data, pos, manifest_offset, "padding")
}

/// A whole section of an open checkpoint, which a writer copies from the file without
/// reading it into memory.
#[derive(Clone, Debug)]
pub struct Stored {
    r: Reader,
    at: usize,
    /// The leading chunks to copy, when not the whole section.
    prefix: Option<usize>,
}

impl Stored {
    /// The manifest entry of the section.
    pub(crate) fn entry(&self) -> &SectionEntry {
        &self.r.manifest.sections[self.at]
    }

    /// Only the first `chunks` chunks, which are full.
    #[must_use]
    pub(crate) fn prefix(mut self, chunks: usize) -> Stored {
        self.prefix = Some(chunks);
        self
    }

    /// The chunks to copy: all, or a prefix of full chunks.
    pub(crate) fn chunks(&self) -> usize {
        self.prefix.unwrap_or(self.entry().chunks.len())
    }

    /// The rows the copied chunks hold.
    pub(crate) fn rows(&self) -> u64 {
        let e = self.entry();
        match self.prefix {
            None => e.rows,
            Some(k) => (k as u64 * u64::from(CHUNK_ROWS)).min(e.rows),
        }
    }

    /// Copies the data of the copied chunks to the end of `out`.
    pub(crate) fn copy_to(&self, out: &mut craft_mmap::OwnedWriter) -> std::io::Result<()> {
        let e = self.entry();
        let len = self.rows().saturating_mul(e.kind.size() as u64);
        self.r
            .map
            .copy_range(e.offset..e.offset.saturating_add(len), out)
    }
}

impl std::ops::Deref for Reader {
    type Target = Opened;

    fn deref(&self) -> &Opened {
        &self.0
    }
}

impl Reader {
    /// Opens a checkpoint this process wrote, mapping it directly.
    ///
    /// # Errors
    /// `Io` when the file cannot be mapped, otherwise as [`Reader::open_copy`].
    pub fn open_owned(file: &OwnedCheckpoint) -> Result<Reader, CheckpointError> {
        let path = file.path().to_string_lossy().into_owned();
        let map = Mapped::owned(file.file()).map_err(|e| io_error(&path, &e))?;
        Reader::open(map, &path)
    }

    /// Copies the file at `path` into `scratch`, maps the copy and opens it. Later changes
    /// to `path` do not affect the reader. This is the only way to open a path.
    ///
    /// # Errors
    /// `Io` when the file cannot be read or copied. `NotACheckpoint` for short input or a
    /// wrong magic. `OldSchema` or `NewerSchema` for another schema version. `Malformed`
    /// when the header, manifest or layout does not follow the format. `Corrupt` with
    /// section `manifest` when the manifest hash does not match.
    pub fn open_copy(path: &Path, scratch: &Path) -> Result<Reader, CheckpointError> {
        let name = path.to_string_lossy().into_owned();
        let map = Mapped::copy_of(path, scratch).map_err(|e| io_error(&name, &e))?;
        Reader::open(map, &name)
    }

    fn open(map: Mapped, path: &str) -> Result<Reader, CheckpointError> {
        Reader::open_with(map, path, SCHEMA_VERSION)
    }

    /// Opens with an explicit current schema version.
    pub(super) fn open_with(
        map: Mapped,
        path: &str,
        current: u32,
    ) -> Result<Reader, CheckpointError> {
        let data = map.bytes();
        // The schema version comes before every other check, so an old or new file
        // always gets the version diagnostic.
        if data.len() >= HEADER_LEN && data[0..8] == MAGIC {
            let found = u32::from_le_bytes([data[8], data[9], data[10], data[11]]);
            classify(Path::new(path), found, current)?;
        }
        let header = Header::decode(data).map_err(|e| match e {
            CheckpointError::NotACheckpoint { .. } => CheckpointError::NotACheckpoint {
                path: path.to_owned(),
            },
            other => other,
        })?;
        let (start, len) = (header.manifest_offset, header.manifest_len);
        if start < HEADER_LEN as u64
            || !start.is_multiple_of(ALIGN)
            || start.checked_add(len) != Some(data.len() as u64)
        {
            return Err(malformed("manifest range does not match the file"));
        }
        let bytes = data
            .get(index(start)?..)
            .ok_or_else(|| malformed("manifest is outside the file"))?;
        if blake3::hash(bytes).as_bytes() != &header.manifest_hash.0 {
            return Err(CheckpointError::Corrupt {
                section: "manifest".into(),
                chunk: 0,
            });
        }
        let manifest = Manifest::decode(bytes)?;
        check_layout(data, &manifest, start)?;
        let state = manifest
            .sections
            .iter()
            .map(|s| s.chunks.iter().map(|_| ChunkState::default()).collect())
            .collect();
        Ok(Reader(Arc::new(Opened {
            map,
            manifest,
            manifest_hash: header.manifest_hash,
            state,
            #[cfg(test)]
            hashed: std::sync::atomic::AtomicUsize::new(0),
        })))
    }

    /// The bytes of the verified file.
    pub(super) fn bytes(&self) -> &[u8] {
        self.map.bytes()
    }

    /// The checkpoint hash.
    #[must_use]
    pub fn hash(&self) -> CheckpointHash {
        self.manifest.hash
    }

    /// The version of the tool that wrote the file.
    #[must_use]
    pub fn tool_version(&self) -> &str {
        &self.manifest.tool_version
    }

    /// The design facts that held when the file was written.
    ///
    /// # Panics
    /// Never: the manifest decoder rejects an unknown fact bit.
    #[must_use]
    #[allow(
        clippy::expect_used,
        reason = "the manifest decoder rejects an unknown fact bit"
    )]
    pub fn facts(&self) -> FactSet {
        FactSet::from_bits(self.manifest.facts).expect("the manifest holds only known fact bits")
    }

    /// The blake3 hash of the manifest, which identifies the file content.
    #[must_use]
    pub fn manifest_hash(&self) -> Digest {
        self.manifest_hash
    }

    /// The manifest.
    #[must_use]
    pub fn manifest(&self) -> &Manifest {
        &self.manifest
    }

    /// The number of chunks verified so far.
    #[must_use]
    #[cfg(test)]
    pub(crate) fn verified_chunks(&self) -> usize {
        self.state
            .iter()
            .flatten()
            .filter(|c| c.ok.load(Ordering::Acquire))
            .count()
    }

    fn find(&self, section: &str) -> Result<(usize, &SectionEntry), CheckpointError> {
        let at = self
            .manifest
            .sections
            .binary_search_by(|s| s.name.as_str().cmp(section))
            .map_err(|_| malformed(format!("section {section} is missing")))?;
        Ok((at, &self.manifest.sections[at]))
    }

    /// Verifies every chunk of `section` as [`Reader::verify`] does, and lets the pages of
    /// each run of chunks go once they are hashed, so a large section is never resident all
    /// at once.
    pub(super) fn verify_and_release(&self, section: &str) -> Result<(), CheckpointError> {
        use rayon::prelude::*;
        /// The bytes hashed before their pages are let go: each release interrupts every
        /// thread of the process.
        const RUN_BYTES: u64 = 2 << 20;
        let n =
            u32::try_from(self.chunk_count(section)?).map_err(|_| malformed("too many chunks"))?;
        let bytes = u64::from(CHUNK_ROWS) * self.find(section)?.1.kind.size() as u64;
        let per_run = u32::try_from((RUN_BYTES / bytes.max(1)).max(1)).unwrap_or(u32::MAX);
        let done: Vec<Result<(), CheckpointError>> = (0..n.div_ceil(per_run))
            .into_par_iter()
            .map(|run| {
                let first = run * per_run;
                let last = first.saturating_add(per_run).min(n);
                for i in first..last {
                    self.chunk(section, i)?;
                }
                self.release_bytes(section, u64::from(first) * bytes, u64::from(last) * bytes);
                Ok(())
            })
            .collect();
        done.into_iter().collect()
    }

    /// Verifies every chunk of `section`, in parallel; the error is the one of the first bad
    /// chunk.
    pub(super) fn verify(&self, section: &str) -> Result<(), CheckpointError> {
        use rayon::prelude::*;
        let n =
            u32::try_from(self.chunk_count(section)?).map_err(|_| malformed("too many chunks"))?;
        let done: Vec<Result<(), CheckpointError>> = (0..n)
            .into_par_iter()
            .map(|i| self.chunk(section, i).map(|_| ()))
            .collect();
        done.into_iter().collect()
    }

    /// The section `section`, to copy whole.
    pub(crate) fn stored(&self, section: &str) -> Option<Stored> {
        let (at, _) = self.find(section).ok()?;
        Some(Stored {
            r: self.clone(),
            at,
            prefix: None,
        })
    }

    /// The number of rows in a section.
    pub(super) fn rows(&self, section: &str) -> Result<u64, CheckpointError> {
        Ok(self.find(section)?.1.rows)
    }

    /// Elements `start..end` of a section of bytes, with every chunk they touch verified.
    pub(super) fn span(
        &self,
        section: &str,
        start: u64,
        end: u64,
    ) -> Result<&[u8], CheckpointError> {
        let (_, s) = self.find(section)?;
        if s.kind.size() != 1 || start > end || end > s.rows {
            return Err(malformed(format!(
                "section {section} has no bytes {start}..{end}"
            )));
        }
        let rows = u64::from(CHUNK_ROWS);
        if start < end {
            for c in start / rows..=(end - 1) / rows {
                self.chunk(
                    section,
                    u32::try_from(c).map_err(|_| malformed("chunk overflows"))?,
                )?;
            }
        }
        let at = |n: u64| {
            n.checked_add(s.offset)
                .ok_or_else(|| malformed("offset overflows"))
        };
        self.map
            .bytes()
            .get(index(at(start)?)?..index(at(end)?)?)
            .ok_or_else(|| malformed(format!("section {section} is outside the file")))
    }

    /// Where section `section` is in the file ([`Reader::file`]), with all its chunks
    /// verified: a reader that looks at it many times need not find it each time.
    pub(super) fn verified_range(
        &self,
        section: &str,
    ) -> Result<std::ops::Range<usize>, CheckpointError> {
        self.verify(section)?;
        let (_, s) = self.find(section)?;
        let len = s
            .rows
            .checked_mul(s.kind.size() as u64)
            .ok_or_else(|| malformed("section is too large"))?;
        let end = s
            .offset
            .checked_add(len)
            .ok_or_else(|| malformed("offset overflows"))?;
        let range = index(s.offset)?..index(end)?;
        if range.end > self.map.bytes().len() {
            return Err(malformed(format!("section {section} is outside the file")));
        }
        Ok(range)
    }

    /// The whole mapped file.
    pub(super) fn file(&self) -> &[u8] {
        self.map.bytes()
    }

    /// The number of chunks in a section.
    pub(super) fn chunk_count(&self, section: &str) -> Result<usize, CheckpointError> {
        Ok(self.find(section)?.1.chunks.len())
    }

    /// Chunk `i` of `section` as bytes, verified against its hash.
    ///
    /// The first successful call for a chunk hashes it, even when several threads ask at
    /// once. Later calls only read a flag. A mismatch is not recorded, so it is reported
    /// again.
    ///
    /// # Errors
    /// `Malformed` when the section or chunk does not exist, `Corrupt` when the hash does
    /// not match.
    pub fn chunk(&self, section: &str, i: u32) -> Result<&[u8], CheckpointError> {
        let (at, s) = self.find(section)?;
        let i = i as usize;
        let state = self.state[at]
            .get(i)
            .ok_or_else(|| malformed(format!("section {section} has no chunk {i}")))?;
        let size = s.kind.size() as u64;
        let first = (i as u64) * u64::from(CHUNK_ROWS);
        let rows = s.rows.saturating_sub(first).min(u64::from(CHUNK_ROWS));
        let start = first
            .checked_mul(size)
            .and_then(|n| n.checked_add(s.offset))
            .ok_or_else(|| malformed("chunk offset overflows"))?;
        let end = rows
            .checked_mul(size)
            .and_then(|n| n.checked_add(start))
            .ok_or_else(|| malformed("chunk offset overflows"))?;
        let bytes = self
            .map
            .bytes()
            .get(index(start)?..index(end)?)
            .ok_or_else(|| malformed(format!("section {section} chunk {i} is outside the file")))?;
        if !state.ok.load(Ordering::Acquire) {
            let _gate = state.gate.lock().unwrap_or_else(PoisonError::into_inner);
            if !state.ok.load(Ordering::Acquire) {
                #[cfg(test)]
                self.hashed.fetch_add(1, Ordering::Relaxed);
                if blake3::hash(bytes).as_bytes() != &s.chunks[i].0 {
                    return Err(CheckpointError::Corrupt {
                        section: s.name.clone(),
                        chunk: u32::try_from(i).unwrap_or(u32::MAX),
                    });
                }
                state.ok.store(true, Ordering::Release);
            }
        }
        Ok(bytes)
    }

    /// Lets the pages of the bytes `start..end` of section `section` go, as
    /// [`Reader::release`] does for a whole section.
    pub(crate) fn release_bytes(&self, section: &str, start: u64, end: u64) {
        let Ok((_, s)) = self.find(section) else {
            return;
        };
        let (Some(a), Some(b)) = (s.offset.checked_add(start), s.offset.checked_add(end)) else {
            return;
        };
        if let (Ok(a), Ok(b)) = (index(a), index(b)) {
            // The pages only stay resident when the kernel refuses: nothing else changes.
            let _ = self.map.release(a..b);
        }
    }

    /// Lets the resident pages of `section` go, once its values are copied out. Reading it
    /// again still works and gives the same bytes; its chunks stay verified, since the file
    /// cannot change under the reader. A section that does not exist is ignored.
    pub(crate) fn release(&self, section: &str) {
        let Ok((_, s)) = self.find(section) else {
            return;
        };
        let end = s
            .rows
            .checked_mul(s.kind.size() as u64)
            .and_then(|n| n.checked_add(s.offset));
        if let (Ok(start), Some(Ok(end))) = (index(s.offset), end.map(index)) {
            // The pages only stay resident when the kernel refuses: nothing else changes.
            let _ = self.map.release(start..end);
        }
    }

    /// Chunk `i` of `section` as values of type `T`, verified.
    pub(super) fn chunk_as<T: Pod>(&self, section: &str, i: u32) -> Result<&[T], CheckpointError> {
        let (_, s) = self.find(section)?;
        if size_of::<T>() != s.kind.size() {
            return Err(malformed(format!(
                "section {section} holds {}, not elements of {} bytes",
                s.kind.name(),
                size_of::<T>()
            )));
        }
        bytemuck::try_cast_slice(self.chunk(section, i)?)
            .map_err(|_| malformed(format!("section {section} is misaligned")))
    }
}

/// Loads a checkpoint this process wrote.
///
/// # Errors
/// As [`Reader::open_owned`], plus `Corrupt` or `Malformed` for bad contents, and `Library`
/// (DB0107) when a library file of the recorded library set cannot be read or has another
/// digest, and `UnknownSection` (DB0108) when a section belongs to no extension of `reg`.
pub fn read_owned(
    file: &OwnedCheckpoint,
    reg: &SectionRegistry,
) -> Result<(Db, CheckpointHash), CheckpointError> {
    let r = Reader::open_owned(file)?;
    Ok((Db::from_checkpoint(&r, reg)?, r.hash()))
}

/// Copies the file at `path` into `scratch` and loads the copy.
///
/// # Errors
/// As [`Reader::open_copy`], plus `Corrupt` or `Malformed` for bad contents, and `Library`
/// (DB0107) when a library file of the recorded library set cannot be read or has another
/// digest, and `UnknownSection` (DB0108) when a section belongs to no extension of `reg`.
pub fn read(
    path: &Path,
    scratch: &Path,
    reg: &SectionRegistry,
) -> Result<(Db, CheckpointHash), CheckpointError> {
    let r = Reader::open_copy(path, scratch)?;
    Ok((Db::from_checkpoint(&r, reg)?, r.hash()))
}

#[cfg(test)]
mod tests {
    use std::path::Path;
    use std::sync::Arc;

    use craft_api::diag::Diagnostic;
    use craft_api::fact::{Fact, FactSet};
    use craft_core::geom::Point;
    use craft_core::id::{NameId, NetId};
    use proptest::prelude::*;

    use super::*;
    use crate::Column;
    use crate::checkpoint::sections::{RawSection, design_sections, orient_from_code};
    use crate::checkpoint::writer::{write, write_sections};
    use crate::checkpoint::{CheckpointHash, ElemKind};
    use crate::db::{Db, HighWater};
    use crate::design::Design;
    use crate::tables::MasterRef;
    use crate::test_ops::{arb_ops, run};

    fn hash() -> CheckpointHash {
        CheckpointHash::root(b"reader")
    }

    fn dir() -> tempfile::TempDir {
        tempfile::tempdir().unwrap()
    }

    fn bytes(path: &Path) -> Vec<u8> {
        std::fs::read(path).unwrap()
    }

    /// Module `top`, instance `u0`, net `n`, pin `a` on `n`.
    fn small_db() -> Db {
        let mut db = Db::new();
        let mut txn = db.begin();
        let top = txn.add_module("top");
        let u0 = txn
            .add_inst(crate::ROOT_SCOPE, "u0", top, MasterRef::Module(top))
            .unwrap();
        let n = txn.add_net(crate::ROOT_SCOPE, "n", top).unwrap();
        let pin = txn.add_pin(u0, "a").unwrap();
        txn.connect(pin, Some(n)).unwrap();
        let _ = txn.commit("x");
        db
    }

    /// A design with `count` instances and the given names.
    fn big_db(count: u32, names: &[&str]) -> Db {
        let mut design = Design::new();
        let mut col = Column::new();
        for n in names {
            col.push(Arc::<str>::from(*n));
        }
        let top = design.modules.push(NameId::new(0));
        for i in 0..count {
            let name = NameId::new(i % u32::try_from(names.len()).unwrap());
            design
                .insts
                .push(crate::ROOT_SCOPE, name, top, MasterRef::Module(top));
        }
        let hwm = HighWater {
            modules: 1,
            insts: count,
            nets: 0,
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
        };
        Db::from_parts(design, col, hwm)
    }

    fn columns_equal(a: &Design, b: &Design) -> bool {
        fn eq<T: Clone + PartialEq>(x: &Column<T>, y: &Column<T>) -> bool {
            x.len() == y.len() && x.iter().eq(y.iter())
        }
        eq(&a.names, &b.names)
            && eq(&a.modules.name, &b.modules.name)
            && eq(&a.modules.alive, &b.modules.alive)
            && eq(&a.insts.name, &b.insts.name)
            && eq(&a.insts.parent, &b.insts.parent)
            && eq(&a.insts.master, &b.insts.master)
            && eq(&a.insts.alive, &b.insts.alive)
            && eq(&a.insts.x, &b.insts.x)
            && eq(&a.insts.y, &b.insts.y)
            && eq(&a.insts.orient, &b.insts.orient)
            && eq(&a.insts.status, &b.insts.status)
            && eq(&a.nets.name, &b.nets.name)
            && eq(&a.nets.parent, &b.nets.parent)
            && eq(&a.nets.alive, &b.nets.alive)
            && eq(&a.pins.inst, &b.pins.inst)
            && eq(&a.pins.port, &b.pins.port)
            && eq(&a.pins.net, &b.pins.net)
            && eq(&a.pins.alive, &b.pins.alive)
            && eq(&a.rows.site, &b.rows.site)
            && eq(&a.rows.origin, &b.rows.origin)
            && eq(&a.rows.orient, &b.rows.orient)
            && eq(&a.rows.count, &b.rows.count)
            && eq(&a.rows.step, &b.rows.step)
    }

    proptest! {
        #![proptest_config(ProptestConfig::with_cases(32))]

        #[test]
        fn roundtrip_is_byte_identical(
            ops in arb_ops(60),
            rows in proptest::collection::vec(
                (0u8..8, any::<u32>(), -9i32..9, -9i32..9), 0..=3),
        ) {
            let mut db = Db::new();
            run(&mut db, &ops);
            let mut design = db.snapshot().design;
            let mut names = db.names_column().clone();
            if !rows.is_empty() {
                let site = NameId::new(names.push(Arc::from("site")));
                for (o, count, x, y) in rows {
                    design.rows.push(
                        site,
                        site,
                        Point { x, y },
                        orient_from_code(o).unwrap(),
                        count,
                        Point { x: y, y: x },
                    );
                }
            }
            let hwm = HighWater {
                rows: design.rows.len(),
                ..db.high_water()
            };
            let db = Db::from_parts(design, names, hwm);
            let tmp = dir();
            let (a, b) = (tmp.path().join("a.sccp"), tmp.path().join("b.sccp"));
            let written = write(&db, hash(), "t", FactSet::new(), &a).unwrap();
            let (loaded, h) = read_owned(&written.file, &SectionRegistry::core()).unwrap();
            prop_assert_eq!(h, hash());
            write(&loaded, hash(), "t", FactSet::new(), &b).unwrap();
            prop_assert_eq!(bytes(&a), bytes(&b));
            let (orig, got) = (db.snapshot().design, loaded.snapshot().design);
            prop_assert!(orig.content_eq(&got));
            prop_assert!(columns_equal(&orig, &got));
            prop_assert_eq!(loaded.high_water(), db.high_water());
            prop_assert!(loaded.names_column().iter().eq(db.names_column().iter()));
        }

        #[test]
        fn any_flipped_byte_is_detected(at in any::<prop::sample::Index>(), mask in 1u8..=255) {
            let tmp = dir();
            let path = tmp.path().join("a.sccp");
            write(&small_db(), hash(), "t", FactSet::new(), &path).unwrap();
            let mut data = bytes(&path);
            let i = at.index(data.len());
            data[i] ^= mask;
            let bad = tmp.path().join("bad.sccp");
            std::fs::write(&bad, &data).unwrap();
            prop_assert!(read(&bad, tmp.path(), &SectionRegistry::core()).is_err());
        }
    }

    #[test]
    fn names_and_large_tables_roundtrip() {
        let texts = ["", "\\bus[3] ", "a[0]", "größe", "日本"];
        let db = big_db(70_000, &texts);
        let tmp = dir();
        let (a, b) = (tmp.path().join("a.sccp"), tmp.path().join("b.sccp"));
        let written = write(&db, hash(), "t", FactSet::new(), &a).unwrap();
        let (loaded, _) = read_owned(&written.file, &SectionRegistry::core()).unwrap();
        write(&loaded, hash(), "t", FactSet::new(), &b).unwrap();
        assert_eq!(bytes(&a), bytes(&b));
        for (i, t) in texts.iter().enumerate() {
            assert_eq!(loaded.name(NameId::new(u32::try_from(i).unwrap())), *t);
        }
        let d = loaded.snapshot().design;
        assert_eq!(d.insts.len(), 70_000);
        assert_eq!(d.insts.name.chunk_count(), 2);
        assert!(columns_equal(&db.snapshot().design, &d));
    }

    /// Instances, nets and pins made in one transaction, which spills its tables into
    /// `spill` once the first and the second chunk are full, when given.
    fn grown_db(spill: Option<&Path>) -> Db {
        let mut db = Db::new();
        let mut txn = db.begin();
        txn.bulk();
        let top = txn.add_module("top");
        for i in 0..140_000 {
            let u = txn
                .add_inst(
                    crate::ROOT_SCOPE,
                    &format!("u{i}"),
                    top,
                    MasterRef::Module(top),
                )
                .unwrap();
            let n = txn
                .add_net(crate::ROOT_SCOPE, &format!("n{i}"), top)
                .unwrap();
            let p = txn.add_pin(u, "a").unwrap();
            txn.connect(p, Some(n)).unwrap();
            if let (Some(dir), 66_000 | 132_000) = (spill, i) {
                txn.spill(dir).unwrap();
            }
        }
        if let Some(dir) = spill {
            // Again with no new rows: the last chunk on disk is not full.
            txn.spill(dir).unwrap();
            txn.spill(dir).unwrap();
        }
        let _ = txn.commit("x");
        db
    }

    #[test]
    fn a_transaction_that_spills_its_tables_saves_what_one_in_memory_saves() {
        let tmp = dir();
        let (a, b) = (tmp.path().join("a.sccp"), tmp.path().join("b.sccp"));
        write(&grown_db(None), hash(), "t", FactSet::new(), &a).unwrap();
        let spilled = grown_db(Some(tmp.path()));
        let d = spilled.snapshot().design;
        assert!(d.insts.x.chunks_in_memory() < d.insts.x.chunk_count());
        assert!(d.pins.net.chunks_in_memory() < d.pins.net.chunk_count());
        // The names are on disk too, and the index finds them without reading them back.
        let names = spilled.names_column();
        assert_eq!(names.chunks_in_memory(), 0);
        assert!(names.chunk_count() > 4);
        assert_eq!(spilled.find_name("u139999"), Some(NameId::new(280_000)));
        assert_eq!(spilled.find_name("u140000"), None);
        assert_eq!(names.chunks_in_memory(), 0);
        write(&spilled, hash(), "t", FactSet::new(), &b).unwrap();
        assert_eq!(bytes(&a), bytes(&b));
        let spills = std::fs::read_dir(tmp.path()).unwrap().count();
        assert_eq!(spills, 2, "the spill file has no name once it is mapped");
    }

    #[test]
    fn rows_added_to_an_opened_checkpoint_save_as_rows_in_memory_do() {
        let texts: Vec<String> = (0..1000).map(|i| format!("n{i}")).collect();
        let refs: Vec<&str> = texts.iter().map(String::as_str).collect();
        let tmp = dir();
        let (a, b, c) = (
            tmp.path().join("a.sccp"),
            tmp.path().join("b.sccp"),
            tmp.path().join("c.sccp"),
        );
        let written = write(&big_db(140_000, &refs), hash(), "t", FactSet::new(), &a).unwrap();
        let (loaded, _) = read_owned(&written.file, &SectionRegistry::core()).unwrap();
        let mut design = loaded.snapshot().design;
        let top = craft_core::id::ModuleId::new(0);
        design.insts.push(
            crate::ROOT_SCOPE,
            NameId::new(140_000 % 1000),
            top,
            MasterRef::Module(top),
        );
        let stored = design.insts.x.stored("insts.x").unwrap();
        assert_eq!(stored.chunks(), 2);
        let mut hwm = loaded.high_water();
        hwm.insts += 1;
        let grown = Db::from_parts(design, loaded.names_column().clone(), hwm);
        write(&grown, hash(), "t", FactSet::new(), &b).unwrap();
        write(&big_db(140_001, &refs), hash(), "t", FactSet::new(), &c).unwrap();
        assert_eq!(bytes(&b), bytes(&c));
    }

    #[test]
    fn an_opened_checkpoint_saves_again_without_reading_its_rows() {
        let texts: Vec<String> = (0..70_000).map(|i| format!("n{i}")).collect();
        let refs: Vec<&str> = texts.iter().map(String::as_str).collect();
        let db = big_db(140_000, &refs);
        let tmp = dir();
        let (a, b) = (tmp.path().join("a.sccp"), tmp.path().join("b.sccp"));
        let written = write(&db, hash(), "t", FactSet::new(), &a).unwrap();
        let (loaded, _) = read_owned(&written.file, &SectionRegistry::core()).unwrap();
        write(&loaded, hash(), "t", FactSet::new(), &b).unwrap();
        assert_eq!(bytes(&a), bytes(&b));
        let d = loaded.snapshot().design;
        assert_eq!(d.insts.name.chunks_in_memory(), 0);
        assert!(d.insts.name.stored("insts.name").is_some());
        assert!(d.insts.x.stored("insts.x").is_some());
        assert!(loaded.names_column().stored("names.bytes").is_some());
        assert_eq!(d.insts.alive.chunks_in_memory(), 0);
        assert_eq!(d.insts.status.chunks_in_memory(), 0);
        assert_eq!(d.insts.master.chunks_in_memory(), 0);
        assert_eq!(loaded.names_column().chunks_in_memory(), 0);
        assert_eq!(loaded.find_name("n69999"), Some(NameId::new(69_999)));
        assert_eq!(loaded.names_column().chunks_in_memory(), 0);
        assert_eq!(*d.insts.name.get(70_001), NameId::new(1));
        assert_eq!(d.insts.name.chunks_in_memory(), 1);
        assert_eq!(loaded.name(NameId::new(65_537)), "n65537");
        assert_eq!(loaded.names_column().chunks_in_memory(), 1);
    }

    fn section_range(r: &Reader, name: &str) -> (usize, usize) {
        let s = r
            .manifest()
            .sections
            .iter()
            .find(|s| s.name == name)
            .unwrap();
        (
            usize::try_from(s.offset).unwrap(),
            usize::try_from(s.rows).unwrap() * s.kind.size(),
        )
    }

    #[test]
    fn lazy_reads_verify_only_touched_chunks() {
        let db = big_db(70_000, &["top"]);
        let tmp = dir();
        let path = tmp.path().join("a.sccp");
        let written = write(&db, hash(), "t", FactSet::new(), &path).unwrap();
        let (start, _) = section_range(&Reader::open_owned(&written.file).unwrap(), "insts.x");
        let mut data = bytes(&path);
        data[start + 65_536 * 4 + 5] ^= 0x40;
        std::fs::write(&path, &data).unwrap();
        let r = Reader::open_copy(&path, tmp.path()).unwrap();
        assert_eq!(r.verified_chunks(), 0);
        assert!(r.chunk("insts.x", 0).is_ok());
        assert_eq!(r.verified_chunks(), 1);
        assert!(r.chunk("insts.x", 0).is_ok());
        assert_eq!(r.verified_chunks(), 1);
        let want = CheckpointError::Corrupt {
            section: "insts.x".into(),
            chunk: 1,
        };
        assert_eq!(r.chunk("insts.x", 1), Err(want.clone()));
        assert_eq!(r.verified_chunks(), 1);
        assert_eq!(
            read(&path, tmp.path(), &SectionRegistry::core()).err(),
            Some(want)
        );
    }

    #[test]
    fn a_released_section_reads_the_same_and_stays_verified() {
        let db = big_db(70_000, &["top"]);
        let tmp = dir();
        let path = tmp.path().join("a.sccp");
        let _ = write(&db, hash(), "t", FactSet::new(), &path).unwrap();
        let r = Reader::open_copy(&path, tmp.path()).unwrap();
        let before: Vec<Vec<u8>> = (0..2)
            .map(|i| r.chunk("insts.x", i).unwrap().to_vec())
            .collect();
        assert_eq!(r.verified_chunks(), 2);
        r.release("insts.x");
        r.release("no.such.section");
        for (i, want) in (0..2).zip(&before) {
            assert_eq!(r.chunk("insts.x", i).unwrap(), want.as_slice());
        }
        assert_eq!(r.verified_chunks(), 2);
        let loaded = Db::from_checkpoint(&r, &SectionRegistry::core()).unwrap();
        assert_eq!(
            loaded.snapshot().design.insts.len(),
            db.snapshot().design.insts.len()
        );
    }

    #[test]
    fn truncated_file_is_rejected() {
        let tmp = dir();
        let path = tmp.path().join("a.sccp");
        write(&small_db(), hash(), "t", FactSet::new(), &path).unwrap();
        let data = bytes(&path);
        for len in [0, 10, 63, 64, data.len() - 1] {
            let cut = tmp.path().join(format!("cut{len}"));
            std::fs::write(&cut, &data[..len]).unwrap();
            let r = Reader::open_copy(&cut, tmp.path());
            if len < 64 {
                assert!(
                    matches!(&r, Err(CheckpointError::NotACheckpoint { path }) if path == &cut.to_string_lossy()),
                    "{len}: {:?}",
                    r.err()
                );
            } else {
                assert!(r.is_err(), "{len}");
            }
        }
    }

    #[test]
    fn schema_versions_are_reported() {
        let tmp = dir();
        let path = tmp.path().join("a.sccp");
        write(&small_db(), hash(), "t", FactSet::new(), &path).unwrap();
        let data = bytes(&path);
        for (v, old) in [(2u32, false), (u32::MAX, false)] {
            let mut d = data.clone();
            d[8..12].copy_from_slice(&v.to_le_bytes());
            let p = tmp.path().join(format!("v{v}"));
            std::fs::write(&p, &d).unwrap();
            match Reader::open_copy(&p, tmp.path()) {
                Err(CheckpointError::OldSchema { found, current, .. }) if old => {
                    assert_eq!((found, current), (v, 1));
                }
                Err(CheckpointError::NewerSchema { found, current, .. }) if !old => {
                    assert_eq!((found, current), (v, 1));
                }
                other => panic!("{other:?}"),
            }
        }
    }

    #[test]
    fn schema_is_checked_before_flags() {
        let tmp = dir();
        let path = tmp.path().join("a.sccp");
        write(&small_db(), hash(), "t", FactSet::new(), &path).unwrap();
        let mut d = bytes(&path);
        d[8..12].copy_from_slice(&2u32.to_le_bytes());
        d[12] = 1;
        let p = tmp.path().join("flags");
        std::fs::write(&p, &d).unwrap();
        assert!(matches!(
            Reader::open_copy(&p, tmp.path()),
            Err(CheckpointError::NewerSchema {
                found: 2,
                current: 1,
                ..
            })
        ));
        d[8..12].copy_from_slice(&0u32.to_le_bytes());
        std::fs::write(&p, &d).unwrap();
        assert!(matches!(
            Reader::open_copy(&p, tmp.path()),
            Err(CheckpointError::Malformed { .. })
        ));
    }

    #[test]
    fn copied_checkpoint_survives_overwrite() {
        let tmp = dir();
        let path = tmp.path().join("a.sccp");
        let first = small_db();
        write(&first, hash(), "t", FactSet::new(), &path).unwrap();
        let r = Reader::open_copy(&path, tmp.path()).unwrap();
        let other = tmp.path().join("other.sccp");
        write(&Db::new(), hash(), "t", FactSet::new(), &other).unwrap();
        std::fs::write(&path, bytes(&other)).unwrap();
        let loaded = Db::from_checkpoint(&r, &SectionRegistry::core()).unwrap();
        assert_ne!(loaded.id(), first.id());
        assert!(loaded.history_state().groups.is_empty());
        assert_eq!(loaded.history_state().applied, 0);
        assert_eq!(loaded.snapshot().epoch, craft_core::id::Epoch(0));
        assert_eq!(
            loaded.changes_since(craft_core::id::Epoch(0)),
            Some(crate::Dirty::default())
        );
        assert!(
            loaded
                .snapshot()
                .design
                .content_eq(&first.snapshot().design)
        );
        assert_eq!(loaded.snapshot().design.insts.len(), 1);
    }

    #[test]
    fn owned_and_copied_reads_agree() {
        let tmp = dir();
        let path = tmp.path().join("a.sccp");
        let written = write(&small_db(), hash(), "t", FactSet::new(), &path).unwrap();
        let (a, ha) = read_owned(&written.file, &SectionRegistry::core()).unwrap();
        let (b, hb) = read(&path, tmp.path(), &SectionRegistry::core()).unwrap();
        assert_eq!(ha, hb);
        let (pa, pb) = (tmp.path().join("pa"), tmp.path().join("pb"));
        write(&a, ha, "t", FactSet::new(), &pa).unwrap();
        write(&b, hb, "t", FactSet::new(), &pb).unwrap();
        assert_eq!(bytes(&pa), bytes(&pb));
        assert_eq!(bytes(&pa), bytes(&path));
    }

    #[test]
    fn reader_accessors() {
        let tmp = dir();
        let path = tmp.path().join("a.sccp");
        let written = write(&small_db(), hash(), "tool 1", FactSet::new(), &path).unwrap();
        let r = Reader::open_owned(&written.file).unwrap();
        assert_eq!(r.hash(), hash());
        assert_eq!(r.tool_version(), "tool 1");
        assert_eq!(r.manifest_hash(), written.manifest_hash);
        assert_eq!(r.manifest().hwm.insts, 1);
        assert!(matches!(
            r.chunk("nope", 0),
            Err(CheckpointError::Malformed { .. })
        ));
        assert!(matches!(
            r.chunk("insts.x", 7),
            Err(CheckpointError::Malformed { .. })
        ));
    }

    #[test]
    fn facts_recorded_in_checkpoint() {
        let tmp = dir();
        let facts: FactSet = [Fact::Netlist, Fact::Placed].into_iter().collect();
        let (a, b) = (tmp.path().join("a.sccp"), tmp.path().join("b.sccp"));
        let wa = write(&small_db(), hash(), "t", facts, &a).unwrap();
        let wb = write(&small_db(), hash(), "t", FactSet::new(), &b).unwrap();
        let ra = Reader::open_owned(&wa.file).unwrap();
        let rb = Reader::open_owned(&wb.file).unwrap();
        assert_eq!(ra.facts(), facts);
        assert_eq!(rb.facts(), FactSet::new());
        // The facts are in the manifest hash, not in the checkpoint hash.
        assert_eq!(ra.hash(), rb.hash());
        assert_ne!(wa.manifest_hash, wb.manifest_hash);
        let loaded = Reader::open_copy(&a, tmp.path()).unwrap();
        assert_eq!(loaded.facts(), facts);

        // A manifest with an unknown fact bit is malformed, even with a valid hash.
        let mut d = bytes(&a);
        let hdr = Header::decode(&d).unwrap();
        let off = usize::try_from(hdr.manifest_offset).unwrap();
        let at = off + 32 + 2 + "t".len() + std::mem::size_of::<HighWater>() + 4;
        d[at..at + 8].copy_from_slice(&(1u64 << 63).to_le_bytes());
        let hash = *blake3::hash(&d[off..]).as_bytes();
        d[32..64].copy_from_slice(&hash);
        let bad = tmp.path().join("bad.sccp");
        std::fs::write(&bad, &d).unwrap();
        let err = Reader::open_copy(&bad, tmp.path()).err().unwrap();
        assert!(matches!(err, CheckpointError::Malformed { .. }), "{err:?}");
        assert_eq!(Diagnostic::from(err).code().as_str(), "DB0106");
    }

    #[test]
    fn concurrent_first_touches_verify_once() {
        fn assert_send_sync<T: Send + Sync>() {}
        assert_send_sync::<Reader>();
        let db = big_db(70_000, &["top"]);
        let tmp = dir();
        let written = write(&db, hash(), "t", FactSet::new(), &tmp.path().join("a.sccp")).unwrap();
        let r = Reader::open_owned(&written.file).unwrap();
        #[allow(clippy::disallowed_methods, reason = "test checks concurrent reads")]
        std::thread::scope(|s| {
            for _ in 0..8 {
                s.spawn(|| {
                    for i in 0..2 {
                        assert!(r.chunk("insts.x", i).is_ok());
                        assert!(r.chunk("insts.name", i).is_ok());
                    }
                });
            }
        });
        assert_eq!(r.verified_chunks(), 4);
        assert_eq!(r.hashed.load(Ordering::Relaxed), 4);
    }

    type Mutate = Box<dyn Fn(Vec<u8>) -> Vec<u8>>;

    fn mutated<'a>(mut secs: Vec<RawSection<'a>>, name: &str, f: Mutate) -> Vec<RawSection<'a>> {
        let s = secs.iter_mut().find(|s| s.name == name).unwrap();
        let old = std::mem::replace(&mut s.chunk, Box::new(|_| Vec::new()));
        s.chunk = Box::new(move |i| f(old(i)));
        secs
    }

    /// Gives `name` `rows` rows of 8 bytes: the first rows of the old chunk, padded with zeros.
    fn resized<'a>(secs: Vec<RawSection<'a>>, name: &str, rows: u64) -> Vec<RawSection<'a>> {
        resized_of(secs, name, rows, 8)
    }

    /// [`resized`] for a section with rows of `width` bytes.
    fn resized_of<'a>(
        mut secs: Vec<RawSection<'a>>,
        name: &str,
        rows: u64,
        width: u64,
    ) -> Vec<RawSection<'a>> {
        let s = secs.iter_mut().find(|s| s.name == name).unwrap();
        let old = std::mem::replace(&mut s.chunk, Box::new(|_| Vec::new()));
        let len = usize::try_from(rows * width).unwrap();
        s.rows = rows;
        s.chunk = Box::new(move |i| {
            let mut b = old(i);
            b.resize(len, 0);
            b
        });
        secs
    }

    /// The section a malformed case must name in its error.
    fn expected_section(what: &str) -> &str {
        match what {
            "alive" => "insts.alive",
            "orient" => "insts.orient",
            "name id" => "nets.name",
            "master tag" => "insts.master",
            "offsets start" | "offsets end" | "offsets decrease" => "names.offsets",
            "utf8" => "names.bytes",
            "twice" => "name 3 appears twice",
            "missing" => "rows.step",
            "extra" => "zzz",
            "hwm" => "hwm.insts",
            other => other,
        }
    }

    #[test]
    #[allow(clippy::too_many_lines, reason = "one case per rule")]
    fn malformed_values_are_rejected() {
        let db = small_db();
        let snap = db.snapshot();
        let tmp = dir();
        let base = || design_sections(&snap.design, db.names_column()).unwrap();
        let hwm = db.high_water();
        let set = |i: usize, v: Vec<u8>| -> Mutate {
            Box::new(move |mut b: Vec<u8>| {
                b[i..i + v.len()].copy_from_slice(&v);
                b
            })
        };
        let mut cases: Vec<(&str, Vec<RawSection<'_>>, HighWater)> = vec![
            (
                "alive",
                mutated(base(), "insts.alive", set(0, vec![2])),
                hwm,
            ),
            (
                "orient",
                mutated(base(), "insts.orient", set(0, vec![8])),
                hwm,
            ),
            (
                "pins.inst",
                mutated(base(), "pins.inst", set(0, 5u32.to_le_bytes().to_vec())),
                hwm,
            ),
            (
                "pins.net",
                mutated(base(), "pins.net", set(0, 5u32.to_le_bytes().to_vec())),
                hwm,
            ),
            (
                "name id",
                mutated(base(), "nets.name", set(0, 99u32.to_le_bytes().to_vec())),
                hwm,
            ),
            (
                "master tag",
                mutated(base(), "insts.master", set(0, 2u32.to_le_bytes().to_vec())),
                hwm,
            ),
            (
                "offsets start",
                mutated(base(), "names.offsets", set(0, 1u64.to_le_bytes().to_vec())),
                hwm,
            ),
            (
                "offsets end",
                mutated(
                    base(),
                    "names.offsets",
                    set(32, 99u64.to_le_bytes().to_vec()),
                ),
                hwm,
            ),
            (
                "offsets decrease",
                mutated(
                    base(),
                    "names.offsets",
                    set(16, 0u64.to_le_bytes().to_vec()),
                ),
                hwm,
            ),
            (
                "utf8",
                mutated(base(), "names.bytes", set(0, vec![0xff])),
                hwm,
            ),
            // The names are `top`, `u0`, `n`, `a`: `a` becomes a second `n`.
            (
                "twice",
                mutated(base(), "names.bytes", set(6, b"n".to_vec())),
                hwm,
            ),
        ];
        let mut missing = base();
        missing.retain(|s| s.name != "rows.step");
        cases.push(("missing", missing, hwm));
        let mut extra = base();
        extra.push(RawSection {
            stored: None,
            name: "zzz",
            kind: ElemKind::U8,
            rows: 0,
            chunk: Box::new(|_| Vec::new()),
        });
        cases.push(("extra", extra, hwm));
        cases.push(("hwm", base(), HighWater { insts: 0, ..hwm }));
        for (what, secs, hwm) in cases {
            let path = tmp.path().join(format!("{}.sccp", what.replace(' ', "_")));
            let written = write_sections(&secs, hash(), "t", FactSet::new(), hwm, &path);
            let written = match written {
                Ok(w) => w,
                Err(e) => panic!("{what}: write failed {e:?}"),
            };
            let want = expected_section(what);
            let r = read_owned(&written.file, &SectionRegistry::core());
            if what == "extra" {
                let section = want.to_owned();
                assert_eq!(r.err(), Some(CheckpointError::UnknownSection { section }));
                continue;
            }
            match &r {
                Err(CheckpointError::Malformed { what: msg }) => {
                    assert!(msg.contains(want), "{what}: {msg}");
                }
                other => panic!("{what}: {other:?}"),
            }
        }
    }

    /// Module `top` with nets `a[1]`, `a[0]`, `y`, ports on them, a bus, a constant net
    /// and the top module set.
    fn ports_db() -> Db {
        use crate::tables::{BusKind, PortDir};
        let mut db = Db::new();
        let mut t = db.begin();
        let top = t.add_module("top");
        let a1 = t.add_net_bit(crate::ROOT_SCOPE, "a", Some(1), top).unwrap();
        let a0 = t.add_net_bit(crate::ROOT_SCOPE, "a", Some(0), top).unwrap();
        let y = t.add_net(crate::ROOT_SCOPE, "y", top).unwrap();
        let p1 = t.add_port(top, "a", Some(1), PortDir::Input).unwrap();
        let p0 = t.add_port(top, "a", Some(0), PortDir::Input).unwrap();
        let py = t.add_port(top, "y", None, PortDir::Output).unwrap();
        t.add_port(top, "z", None, PortDir::Inout).unwrap();
        t.connect_port(p1, Some(a1)).unwrap();
        t.connect_port(p0, Some(a0)).unwrap();
        t.connect_port(py, Some(y)).unwrap();
        t.add_bus(top, "a", 1, 0, BusKind::Port).unwrap();
        t.add_bus(top, "w", 0, 3, BusKind::Net).unwrap();
        let u = t
            .add_inst(crate::ROOT_SCOPE, "u", top, MasterRef::Module(top))
            .unwrap();
        t.add_pin_bit(u, "a", Some(1)).unwrap();
        // A second module that only the crafted cases refer to.
        let spare = t.add_module("spare");
        t.add_net(crate::ROOT_SCOPE, "s", spare).unwrap();
        t.add_const_net(top, true).unwrap();
        t.set_net_constant(y, Some(false)).unwrap();
        t.set_top(Some(top)).unwrap();
        let _ = t.commit("logic");
        db
    }

    #[test]
    fn ports_round_trip_checkpoint() {
        let db = ports_db();
        let tmp = dir();
        let written = write(&db, hash(), "t", FactSet::new(), &tmp.path().join("a.sccp")).unwrap();
        let (loaded, _) = read_owned(&written.file, &SectionRegistry::core()).unwrap();
        let (a, b) = (db.snapshot().design, loaded.snapshot().design);
        assert!(a.content_eq(&b));
        assert_eq!(b.top, Some(craft_core::id::ModuleId::new(0)));
        assert_eq!(b.ports.len(), 4);
        assert_eq!(b.buses.len(), 2);
        let bits: Vec<_> = (0..b.ports.len())
            .map(|i| b.ports.bit_of(craft_core::id::PortId::new(i)))
            .collect();
        assert_eq!(bits, [Some(1), Some(0), None, None]);
        assert_eq!(b.nets.bit_of(NetId::new(0)), Some(1));
        assert_eq!(b.nets.constant_of(NetId::new(2)), Some(false));
        assert_eq!(b.pins.bit_of(craft_core::id::PinId::new(0)), Some(1));
        assert_eq!(loaded.high_water(), db.high_water());
        assert_eq!(db.high_water().ports, 4);
        assert_eq!(db.high_water().buses, 2);
    }

    #[test]
    fn crafted_port_net_rejected() {
        let db = ports_db();
        let snap = db.snapshot();
        let tmp = dir();
        let base = || design_sections(&snap.design, db.names_column()).unwrap();
        let set = |i: usize, v: Vec<u8>| -> Mutate {
            Box::new(move |mut b: Vec<u8>| {
                b[i..i + v.len()].copy_from_slice(&v);
                b
            })
        };
        let word = |v: u32| set(0, v.to_le_bytes().to_vec());
        let dead_spare = |secs| mutated(secs, "modules.alive", set(1, vec![0]));
        let cases: Vec<(&str, Vec<RawSection<'_>>)> = vec![
            // Out of range.
            ("ports.net", mutated(base(), "ports.net", word(99))),
            // In range but dead.
            ("ports.net", mutated(base(), "nets.alive", set(0, vec![0]))),
            // A net of another module (net 3 is in `spare`).
            ("ports.net", mutated(base(), "ports.net", word(3))),
            ("ports.module", mutated(base(), "ports.module", word(7))),
            // A dead module that a live port names.
            (
                "ports.module",
                mutated(base(), "modules.alive", set(0, vec![0])),
            ),
            ("ports.dir", mutated(base(), "ports.dir", set(0, vec![3]))),
            ("buses.module", mutated(base(), "buses.module", word(7))),
            // The dead `spare` module is named by the first bus only.
            (
                "buses.module",
                dead_spare(mutated(base(), "buses.module", word(1))),
            ),
            ("buses.kind", mutated(base(), "buses.kind", set(0, vec![2]))),
            (
                "nets.constant",
                mutated(base(), "nets.constant", set(0, vec![3])),
            ),
            ("design.top", mutated(base(), "design.top", word(9))),
            // The dead `spare` module is named by the top only.
            (
                "design.top",
                dead_spare(mutated(base(), "design.top", word(1))),
            ),
        ];
        for (k, (want, secs)) in cases.into_iter().enumerate() {
            let path = tmp.path().join(format!("c{k}.sccp"));
            let written =
                write_sections(&secs, hash(), "t", FactSet::new(), db.high_water(), &path).unwrap();
            let err = read_owned(&written.file, &SectionRegistry::core())
                .err()
                .unwrap_or_else(|| panic!("{k} loaded"));
            let CheckpointError::Malformed { what } = &err else {
                panic!("{k}: {err:?}");
            };
            assert!(what.contains(want), "{k}: {what}");
            assert_eq!(
                Diagnostic::from(err).code().as_str(),
                "DB0106",
                "{k} {want}"
            );
        }
    }

    /// Module `top` with the scopes `a` (id 1), `a/b` (id 2) and `c` (id 3), module `other` with
    /// the scope `t` (id 4), a live instance `u` in `a/b`, a net `n` in `a` and a constant net.
    fn scopes_db() -> Db {
        let mut db = Db::new();
        let mut t = db.begin();
        let top = t.add_module("top");
        let other = t.add_module("other");
        let a = t
            .add_scope(crate::ROOT_SCOPE, top, "a", &crate::ScopeInfo::default())
            .unwrap();
        let ab = t
            .add_scope(a, top, "b", &crate::ScopeInfo::default())
            .unwrap();
        t.add_scope(crate::ROOT_SCOPE, top, "c", &crate::ScopeInfo::default())
            .unwrap();
        t.add_scope(crate::ROOT_SCOPE, other, "t", &crate::ScopeInfo::default())
            .unwrap();
        t.add_inst(ab, "u", top, MasterRef::Module(top)).unwrap();
        t.add_net(a, "n", top).unwrap();
        t.add_const_net(top, true).unwrap();
        t.set_top(Some(top)).unwrap();
        let _ = t.commit("scopes");
        db
    }

    #[test]
    fn scopes_round_trip_checkpoint() {
        let db = scopes_db();
        let tmp = dir();
        let written = write(&db, hash(), "t", FactSet::new(), &tmp.path().join("s.sccp")).unwrap();
        let (loaded, _) = read_owned(&written.file, &SectionRegistry::core()).unwrap();
        let (a, b) = (db.snapshot().design, loaded.snapshot().design);
        assert!(a.content_eq(&b));
        assert_eq!(b.scopes.len(), 4);
        assert_eq!(b.insts.scope.get(0).raw(), 2);
        assert_eq!(b.nets.scope.get(0).raw(), 1);
        assert_eq!(
            craft_core::names::NameLookup::name(
                &b,
                b.scopes.path_of(craft_core::id::ScopeId::new(2)).unwrap()
            ),
            "a/b"
        );
    }

    /// A record whose row names the scope `t` of the module `other`, not one of the top module:
    /// the checkpoint is written and does not load.
    #[test]
    fn a_record_row_in_a_scope_of_another_module_is_rejected() {
        let mut db = scopes_db();
        let mut b = crate::hierarchy::TreeBuilder {
            rooted: true,
            ..Default::default()
        };
        let name = b.pool.id("p");
        b.ports.push(crate::hierarchy::HPort {
            inst: 4,
            name,
            bit: None,
            dir: 0,
            local: None,
        });
        let mut t = db.begin();
        t.set_extension(std::sync::Arc::new(
            crate::HierRecord::default().with_tree(b.finish()),
        ))
        .unwrap();
        let _ = t.commit("record");
        let tmp = dir();
        let written = write(&db, hash(), "t", FactSet::new(), &tmp.path().join("r.sccp")).unwrap();
        let mut reg = SectionRegistry::core();
        reg.register(&crate::hierarchy::HIER).unwrap();
        let Err(err) = read_owned(&written.file, &reg) else {
            panic!("the record names a scope of another module and loaded");
        };
        let CheckpointError::Malformed { what } = &err else {
            panic!("{err:?}");
        };
        assert!(what.contains("hier.record"), "{what}");
        assert_eq!(Diagnostic::from(err).code().as_str(), "DB0106");
    }

    #[test]
    fn crafted_scope_rejected() {
        let db = scopes_db();
        let snap = db.snapshot();
        let tmp = dir();
        let base = || design_sections(&snap.design, db.names_column()).unwrap();
        let set = |i: usize, v: Vec<u8>| -> Mutate {
            Box::new(move |mut b: Vec<u8>| {
                b[i..i + v.len()].copy_from_slice(&v);
                b
            })
        };
        let word = |row: usize, v: u32| set(row * 4, v.to_le_bytes().to_vec());
        let name_of = |text: &str| -> u32 {
            (0..db.names_column().len())
                .find(|&i| &**db.names_column().get(i) == text)
                .unwrap()
        };
        let cases: Vec<(&str, Vec<RawSection<'_>>)> = vec![
            // A scope that is not a row.
            ("insts.scope", mutated(base(), "insts.scope", word(0, 99))),
            ("nets.scope", mutated(base(), "nets.scope", word(0, 99))),
            // A dead row is range checked too.
            (
                "insts.scope",
                mutated(
                    mutated(base(), "insts.alive", set(0, vec![0])),
                    "insts.scope",
                    word(0, 99),
                ),
            ),
            // A live instance and a live net in the scope `t` of the module `other`.
            ("insts.scope", mutated(base(), "insts.scope", word(0, 4))),
            ("nets.scope", mutated(base(), "nets.scope", word(0, 4))),
            // The constant net (net 1) in a scope of its module.
            ("nets.scope", mutated(base(), "nets.scope", word(1, 1))),
            // The owner is not a module.
            ("scopes.owner", mutated(base(), "scopes.owner", word(0, 99))),
            // A parent that does not come before its child, and a parent of another module.
            (
                "scopes.parent",
                mutated(base(), "scopes.parent", word(0, 1)),
            ),
            (
                "scopes.parent",
                mutated(base(), "scopes.parent", word(3, 1)),
            ),
            // Out of range name and path.
            ("scopes.name", mutated(base(), "scopes.name", word(0, 9999))),
            ("scopes.path", mutated(base(), "scopes.path", word(0, 9999))),
            // An empty name, and a path that is not the join.
            (
                "scopes.name",
                mutated(base(), "scopes.name", word(0, name_of(""))),
            ),
            (
                "scopes.path",
                mutated(base(), "scopes.path", word(1, name_of("c"))),
            ),
            // A state that is neither dissolved nor kept, and a module or definition that is
            // not a name.
            (
                "scopes.state",
                mutated(base(), "scopes.state", set(0, vec![2])),
            ),
            (
                "scopes.module",
                mutated(base(), "scopes.module", word(0, 9999)),
            ),
            ("scopes.def", mutated(base(), "scopes.def", word(1, 9999))),
            // Two scopes of one module with the path `a`.
            (
                "scopes.path",
                mutated(
                    mutated(base(), "scopes.name", word(2, name_of("a"))),
                    "scopes.path",
                    word(2, name_of("a")),
                ),
            ),
        ];
        for (k, (want, secs)) in cases.into_iter().enumerate() {
            let path = tmp.path().join(format!("c{k}.sccp"));
            let written =
                write_sections(&secs, hash(), "t", FactSet::new(), db.high_water(), &path).unwrap();
            let err = read_owned(&written.file, &SectionRegistry::core())
                .err()
                .unwrap_or_else(|| panic!("{k} loaded"));
            let CheckpointError::Malformed { what } = &err else {
                panic!("{k}: {err:?}");
            };
            assert!(what.contains(want), "{k}: {what}");
            assert_eq!(
                Diagnostic::from(err).code().as_str(),
                "DB0106",
                "{k} {want}"
            );
        }
    }

    /// Top module with ports `a` and `y`, module `sub` with port `s`, a die, two named
    /// rows, a vertical row, two tracks and two I/O pins, one shaped and placed.
    fn floorplan_db() -> Db {
        use crate::tables::{PortDir, TrackDir};
        use craft_core::geom::{Orient, Point, Rect};
        use craft_core::id::LayerId;
        let pt = |x, y| Point { x, y };
        let mut db = Db::new();
        let mut t = db.begin();
        let top = t.add_module("top");
        let sub = t.add_module("sub");
        let a = t.add_port(top, "a", None, PortDir::Input).unwrap();
        let y = t.add_port(top, "y", None, PortDir::Output).unwrap();
        t.add_port(sub, "s", None, PortDir::Input).unwrap();
        t.set_top(Some(top)).unwrap();
        t.set_die(Some(Rect::new(pt(0, 0), pt(1000, 800)))).unwrap();
        t.add_row("row0", "core", pt(0, 0), Orient::N, 10, pt(100, 0));
        t.add_row("row1", "core", pt(0, 100), Orient::FS, 10, pt(100, 0));
        t.add_row("col0", "core", pt(5, 0), Orient::N, 4, pt(0, 100));
        t.add_track(LayerId::new(1), TrackDir::X, 50, 20, 100)
            .unwrap();
        t.add_track(LayerId::new(2), TrackDir::Y, 40, 16, 100)
            .unwrap();
        let p = t.add_io_pin(a).unwrap();
        t.set_io_pin_shape(p, Some(LayerId::new(3)), Rect::new(pt(-5, -5), pt(5, 5)))
            .unwrap();
        t.place_io_pin(p, pt(0, 400), Orient::W, crate::tables::PlaceStatus::Fixed)
            .unwrap();
        t.add_io_pin(y).unwrap();
        let _ = t.commit("floorplan");
        db
    }

    /// #147: an unplaced instance or I/O pin that stores a location or an orientation, and a
    /// row of one site that stores a step, make the file malformed, dead rows included.
    #[test]
    fn crafted_unplaced_values_rejected() {
        let phys = physical_db();
        let flo = floorplan_db();
        let (psnap, fsnap) = (phys.snapshot(), flo.snapshot());
        let pbase = || design_sections(&psnap.design, phys.names_column()).unwrap();
        let fbase = || design_sections(&fsnap.design, flo.names_column()).unwrap();
        let dead = |secs, name: &str| mutated(secs, name, bytes_at(0, vec![0]));
        let seven = || 7i32.to_le_bytes().to_vec();
        let cases: Vec<(&str, Vec<RawSection<'_>>, &Db)> = vec![
            ("insts.x", mutated(pbase(), "insts.x", word_at(4, 5)), &phys),
            ("insts.y", mutated(pbase(), "insts.y", word_at(0, 5)), &phys),
            (
                "insts.orient",
                mutated(pbase(), "insts.orient", bytes_at(2, vec![1])),
                &phys,
            ),
            // A dead row counts too.
            (
                "insts.x",
                dead(mutated(pbase(), "insts.x", word_at(0, 5)), "insts.alive"),
                &phys,
            ),
            // Pin 1 is unplaced.
            (
                "iopins.at",
                mutated(fbase(), "iopins.at", bytes_at(8, seven())),
                &flo,
            ),
            (
                "iopins.at",
                mutated(fbase(), "iopins.at", bytes_at(12, seven())),
                &flo,
            ),
            (
                "iopins.orient",
                mutated(fbase(), "iopins.orient", bytes_at(1, vec![2])),
                &flo,
            ),
            (
                "iopins.at",
                dead(
                    mutated(fbase(), "iopins.at", bytes_at(8, seven())),
                    "iopins.alive",
                ),
                &flo,
            ),
            // Row 0 has ten sites and a step; one site and a step is not allowed.
            (
                "rows.step",
                mutated(fbase(), "rows.count", word_at(0, 1)),
                &flo,
            ),
        ];
        let tmp = dir();
        for (k, (want, secs, db)) in cases.into_iter().enumerate() {
            let path = tmp.path().join(format!("u{k}.sccp"));
            let written =
                write_sections(&secs, hash(), "t", FactSet::new(), db.high_water(), &path).unwrap();
            let err = read_owned(&written.file, &SectionRegistry::core())
                .err()
                .unwrap_or_else(|| panic!("{k} loaded"));
            let CheckpointError::Malformed { what } = &err else {
                panic!("{k}: {err:?}");
            };
            assert!(what.contains(want), "{k}: {what}");
            assert_eq!(
                Diagnostic::from(err).code().as_str(),
                "DB0106",
                "{k} {want}"
            );
        }
    }

    /// Track masks have their own optional sections: none without a mask, and a round trip
    /// keeps both forms; crafted values are refused.
    #[test]
    fn track_masks_round_trip_and_are_checked() {
        use crate::checkpoint::sections::all_sections;
        use crate::tables::TrackDir;
        use crate::tracks::{TrackMask, TrackPattern};
        use craft_core::id::LayerId;
        let plain = floorplan_db();
        let names = |secs: &[RawSection<'_>]| -> Vec<&str> {
            secs.iter()
                .map(|s| s.name)
                .filter(|n| n.contains("mask") && n.starts_with("tracks"))
                .collect()
        };
        let snap = plain.snapshot();
        let secs = all_sections(&snap.design, plain.names_column()).unwrap();
        assert_eq!(names(&secs), [] as [&str; 0]);

        let mut db = floorplan_db();
        let mut t = db.begin();
        for (first, same) in [(3, false), (2, true)] {
            let pattern = TrackPattern {
                start: 7,
                count: 3,
                step: 11,
                mask: Some(TrackMask {
                    first: std::num::NonZeroU8::new(first).unwrap(),
                    same,
                }),
            };
            t.add_track_pattern(LayerId::new(1), TrackDir::Y, &pattern)
                .unwrap();
        }
        let _ = t.commit("masks");
        let snap = db.snapshot();
        let secs = || all_sections(&snap.design, db.names_column()).unwrap();
        assert_eq!(names(&secs()), ["tracks.mask", "tracks.same_mask"]);
        let tmp = dir();
        let path = tmp.path().join("m.sccp");
        let written =
            write_sections(&secs(), hash(), "t", FactSet::new(), db.high_water(), &path).unwrap();
        let (back, _) = read_owned(&written.file, &SectionRegistry::core()).unwrap();
        let back = back.snapshot();
        assert!(back.design.content_eq(&snap.design));
        assert_eq!(
            back.design.tracks.mask.get(2),
            snap.design.tracks.mask.get(2)
        );
        assert_eq!(
            back.design.tracks.mask.get(3),
            snap.design.tracks.mask.get(3)
        );

        let cases: Vec<(&str, Vec<RawSection<'_>>)> = vec![
            (
                "is not allowed",
                mutated(secs(), "tracks.same_mask", bytes_at(2, vec![2])),
            ),
            (
                "is set on a pattern without a mask",
                mutated(secs(), "tracks.same_mask", bytes_at(0, vec![1])),
            ),
            (
                "has no mask in any row",
                mutated(
                    mutated(secs(), "tracks.mask", bytes_at(0, vec![0; 4])),
                    "tracks.same_mask",
                    bytes_at(0, vec![0; 4]),
                ),
            ),
        ];
        for (k, (why, secs)) in cases.into_iter().enumerate() {
            let path = tmp.path().join(format!("m{k}.sccp"));
            let written =
                write_sections(&secs, hash(), "t", FactSet::new(), db.high_water(), &path).unwrap();
            let err = read_owned(&written.file, &SectionRegistry::core())
                .err()
                .unwrap_or_else(|| panic!("{k} loaded"));
            let CheckpointError::Malformed { what } = &err else {
                panic!("{k}: {err:?}");
            };
            assert!(what.contains(why), "{k}: {what}");
        }
    }

    #[test]
    fn floorplan_round_trip_checkpoint() {
        use craft_core::geom::{Orient, Point, Rect};
        use craft_core::id::{IoPinId, LayerId, RowId, TrackId};
        use craft_core::names::NameLookup;
        let db = floorplan_db();
        let tmp = dir();
        let written = write(&db, hash(), "t", FactSet::new(), &tmp.path().join("a.sccp")).unwrap();
        let (loaded, _) = read_owned(&written.file, &SectionRegistry::core()).unwrap();
        let (a, b) = (db.snapshot().design, loaded.snapshot().design);
        assert!(a.content_eq(&b));
        let pt = |x, y| Point { x, y };
        assert_eq!(b.die, Some(Rect::new(pt(0, 0), pt(1000, 800))));
        assert_eq!(b.rows.len(), 3);
        assert_eq!(b.name(*b.rows.name.get(1)), "row1");
        assert_eq!(*b.rows.orient.get(1), Orient::FS);
        assert_eq!(*b.rows.step.get(RowId::new(2).raw()), pt(0, 100));
        assert_eq!(b.tracks.len(), 2);
        assert_eq!(*b.tracks.step.get(TrackId::new(1).raw()), 100);
        let p = IoPinId::new(0);
        assert_eq!(b.io_pins.layer_of(p), Some(LayerId::new(3)));
        assert_eq!(*b.io_pins.at.get(p.raw()), pt(0, 400));
        assert_eq!(b.io_pins.layer_of(IoPinId::new(1)), None);
        assert_eq!(loaded.high_water(), db.high_water());
        let hwm = db.high_water();
        assert_eq!((hwm.rows, hwm.tracks, hwm.iopins), (3, 2, 2));
        // No die is written as no rows and loads as none.
        let empty = write(
            &Db::new(),
            hash(),
            "t",
            FactSet::new(),
            &tmp.path().join("b.sccp"),
        )
        .unwrap();
        let (none, _) = read_owned(&empty.file, &SectionRegistry::core()).unwrap();
        assert_eq!(none.snapshot().design.die, None);
    }

    #[test]
    fn crafted_iopin_port_rejected() {
        let db = floorplan_db();
        let snap = db.snapshot();
        let tmp = dir();
        let base = || design_sections(&snap.design, db.names_column()).unwrap();
        let set = |i: usize, v: Vec<u8>| -> Mutate {
            Box::new(move |mut b: Vec<u8>| {
                b[i..i + v.len()].copy_from_slice(&v);
                b
            })
        };
        let cases: Vec<(&str, &str, Vec<RawSection<'_>>)> = vec![
            // Out of range.
            (
                "iopins.port",
                "is out of range",
                mutated(base(), "iopins.port", set(0, 99u32.to_le_bytes().to_vec())),
            ),
            // In range but dead.
            (
                "iopins.port",
                "names a deleted port",
                mutated(base(), "ports.alive", set(0, vec![0])),
            ),
            // Alive, but a port of another module than the top module.
            (
                "iopins.port",
                "outside the top module",
                mutated(base(), "iopins.port", set(0, 2u32.to_le_bytes().to_vec())),
            ),
            (
                "design.die",
                "is not a normalised rectangle",
                mutated(base(), "design.die", set(0, 5000i32.to_le_bytes().to_vec())),
            ),
            (
                "iopins.shape_lo/shape_hi",
                "is not a normalised rectangle",
                // Live pin 0: shape_lo.x above shape_hi.x.
                mutated(
                    base(),
                    "iopins.shape_lo",
                    set(0, 100i32.to_le_bytes().to_vec()),
                ),
            ),
            (
                "design.die",
                "does not have 0 or 2 rows",
                resized(base(), "design.die", 1),
            ),
            (
                "design.die",
                "does not have 0 or 2 rows",
                resized(base(), "design.die", 3),
            ),
            (
                "iopins.shape_hi",
                "has a different row count",
                resized(base(), "iopins.shape_hi", 1),
            ),
            (
                "iopins.status",
                "not allowed",
                mutated(base(), "iopins.status", set(0, vec![3])),
            ),
            (
                "iopins.orient",
                "not allowed",
                mutated(base(), "iopins.orient", set(0, vec![8])),
            ),
            (
                "tracks.dir",
                "not allowed",
                mutated(base(), "tracks.dir", set(0, vec![2])),
            ),
            (
                "rows.orient",
                "not allowed",
                mutated(base(), "rows.orient", set(0, vec![8])),
            ),
        ];
        for (k, (want, why, secs)) in cases.into_iter().enumerate() {
            let path = tmp.path().join(format!("c{k}.sccp"));
            let written =
                write_sections(&secs, hash(), "t", FactSet::new(), db.high_water(), &path).unwrap();
            let err = read_owned(&written.file, &SectionRegistry::core())
                .err()
                .unwrap_or_else(|| panic!("{k} loaded"));
            let CheckpointError::Malformed { what } = &err else {
                panic!("{k}: {err:?}");
            };
            assert!(what.contains(want) && what.contains(why), "{k}: {what}");
            assert_eq!(
                Diagnostic::from(err).code().as_str(),
                "DB0106",
                "{k} {want}"
            );
        }
    }

    /// Module `top` with nets `n0`, `n1` and instances `u0` to `u2`; one blockage of each
    /// kind; a fence region with two rects and groups `g0` (in the fence, with `u0` and
    /// `u1`), `g1` (in the rect-less guide region, with `u2`); a plain region with one
    /// rect and no group; three segments on two layers.
    fn physical_db() -> Db {
        use crate::tables::{BlockageKind, RegionKind};
        use craft_core::geom::{Point, Rect};
        use craft_core::id::LayerId;
        let pt = |x, y| Point { x, y };
        let mut db = Db::new();
        let mut t = db.begin();
        let top = t.add_module("top");
        let n0 = t.add_net(crate::ROOT_SCOPE, "n0", top).unwrap();
        let n1 = t.add_net(crate::ROOT_SCOPE, "n1", top).unwrap();
        let u0 = t
            .add_inst(crate::ROOT_SCOPE, "u0", top, MasterRef::Module(top))
            .unwrap();
        let u1 = t
            .add_inst(crate::ROOT_SCOPE, "u1", top, MasterRef::Module(top))
            .unwrap();
        let u2 = t
            .add_inst(crate::ROOT_SCOPE, "u2", top, MasterRef::Module(top))
            .unwrap();
        let r = Rect::new(pt(0, 0), pt(40, 30));
        t.add_blockage(BlockageKind::Placement, r, 0.0, None)
            .unwrap();
        t.add_blockage(BlockageKind::PlacementSoft, r, 0.0, None)
            .unwrap();
        t.add_blockage(BlockageKind::PlacementPartial, r, 25.0, None)
            .unwrap();
        t.add_blockage(BlockageKind::Routing, r, 0.0, Some(LayerId::new(2)))
            .unwrap();
        let fence = t.add_region("fence", RegionKind::Fence);
        t.add_region_rect(fence, Rect::new(pt(0, 0), pt(10, 10)))
            .unwrap();
        t.add_region_rect(fence, Rect::new(pt(10, 0), pt(20, 10)))
            .unwrap();
        let guide = t.add_region("guide", RegionKind::Guide);
        let plain = t.add_region("plain", RegionKind::Plain);
        t.add_region_rect(plain, r).unwrap();
        let g0 = t.add_group("g0", Some(fence)).unwrap();
        let g1 = t.add_group("g1", Some(guide)).unwrap();
        t.add_group("g2", None).unwrap();
        t.set_inst_group(u0, Some(g0)).unwrap();
        t.set_inst_group(u1, Some(g0)).unwrap();
        t.set_inst_group(u2, Some(g1)).unwrap();
        t.add_seg(crate::Seg::wire(n0, LayerId::new(1), pt(0, 0), pt(0, 8), 2))
            .unwrap();
        t.add_seg(crate::Seg::wire(n1, LayerId::new(2), pt(3, 4), pt(9, 4), 5))
            .unwrap();
        t.add_seg(crate::Seg::wire(n0, LayerId::new(1), pt(1, 0), pt(1, 8), 2))
            .unwrap();
        let _ = t.commit("physical");
        db
    }

    #[test]
    fn physical_round_trip_checkpoint() {
        use crate::tables::{BlockageKind, RegionKind};
        use craft_core::geom::Point;
        use craft_core::id::{BlockageId, GroupId, InstId, LayerId, RegionId};
        let db = physical_db();
        let tmp = dir();
        let written = write(&db, hash(), "t", FactSet::new(), &tmp.path().join("a.sccp")).unwrap();
        let (loaded, _) = read_owned(&written.file, &SectionRegistry::core()).unwrap();
        let (a, b) = (db.snapshot().design, loaded.snapshot().design);
        assert!(a.content_eq(&b));
        assert_eq!(b.blockages.len(), 4);
        assert_eq!(*b.blockages.kind.get(1), BlockageKind::PlacementSoft);
        assert_eq!(*b.blockages.max_density.get(2), 25.0);
        assert_eq!(
            b.blockages.layer_of(BlockageId::new(3)),
            Some(LayerId::new(2))
        );
        assert_eq!(b.blockages.layer_of(BlockageId::new(0)), None);
        assert_eq!(b.regions.len(), 3);
        assert_eq!(*b.regions.kind.get(1), RegionKind::Guide);
        assert_eq!(b.region_rects.len(), 3);
        assert_eq!(*b.region_rects.region.get(2), RegionId::new(2));
        assert_eq!(b.groups.len(), 3);
        assert_eq!(b.groups.region_of(GroupId::new(1)), Some(RegionId::new(1)));
        assert_eq!(b.groups.region_of(GroupId::new(2)), None);
        assert_eq!(b.insts.group_of(InstId::new(2)), Some(GroupId::new(1)));
        assert_eq!(b.segs.len(), 3);
        assert_eq!(*b.segs.b.get(1), Point { x: 9, y: 4 });
        assert_eq!(*b.segs.width.get(1), 5);
        assert_eq!(b.segs_by_layer().of(LayerId::new(1)).len(), 2);
        assert_eq!(loaded.high_water(), db.high_water());
        let h = db.high_water();
        assert_eq!(
            (h.blockages, h.regions, h.region_rects, h.groups, h.segs),
            (4, 3, 3, 3, 3)
        );
        // Written again, the loaded database gives the same bytes.
        let again = write(
            &loaded,
            hash(),
            "t",
            FactSet::new(),
            &tmp.path().join("b.sccp"),
        )
        .unwrap();
        assert_eq!(bytes(written.file.path()), bytes(again.file.path()));
    }

    /// Writes the sections with the database's marks and checks the error: DB0106, a message
    /// that names `want` and says `why`.
    fn expect_physical_error(
        cases: Vec<(&str, &str, Vec<RawSection<'_>>)>,
        hwm_of: impl Fn(usize) -> HighWater,
    ) {
        let tmp = dir();
        for (k, (want, why, secs)) in cases.into_iter().enumerate() {
            let path = tmp.path().join(format!("c{k}.sccp"));
            let written =
                write_sections(&secs, hash(), "t", FactSet::new(), hwm_of(k), &path).unwrap();
            let err = read_owned(&written.file, &SectionRegistry::core())
                .err()
                .unwrap_or_else(|| panic!("{k} loaded"));
            let CheckpointError::Malformed { what } = &err else {
                panic!("{k}: {err:?}");
            };
            assert!(what.contains(want) && what.contains(why), "{k}: {what}");
            assert_eq!(
                Diagnostic::from(err).code().as_str(),
                "DB0106",
                "{k} {want}"
            );
        }
    }

    fn word_at(i: usize, v: u32) -> Mutate {
        Box::new(move |mut b: Vec<u8>| {
            b[i..i + 4].copy_from_slice(&v.to_le_bytes());
            b
        })
    }

    fn bytes_at(i: usize, v: Vec<u8>) -> Mutate {
        Box::new(move |mut b: Vec<u8>| {
            b[i..i + v.len()].copy_from_slice(&v);
            b
        })
    }

    #[test]
    fn crafted_seg_net_rejected() {
        let db = physical_db();
        let snap = db.snapshot();
        let base = || design_sections(&snap.design, db.names_column()).unwrap();
        let cases: Vec<(&str, &str, Vec<RawSection<'_>>)> = vec![
            // Out of range.
            (
                "segs.net",
                "is out of range",
                mutated(base(), "segs.net", word_at(0, 99)),
            ),
            // In range but dead: net 0 is the net of segment 0.
            (
                "segs.net",
                "names a deleted net",
                mutated(base(), "nets.alive", bytes_at(0, vec![0])),
            ),
            (
                "segs.b",
                "is not horizontal or vertical",
                mutated(base(), "segs.b", word_at(0, 5)),
            ),
            (
                "segs.width",
                "is below 1",
                mutated(base(), "segs.width", word_at(0, 0)),
            ),
            (
                "segs.width",
                "is below 1",
                mutated(
                    base(),
                    "segs.width",
                    word_at(4, u32::from_le_bytes((-3i32).to_le_bytes())),
                ),
            ),
            ("segs.b", "has 1 rows", resized(base(), "segs.b", 1)),
        ];
        expect_physical_error(cases, |_| db.high_water());
    }

    /// The route tables round-trip, and every rule of their loader rejects a crafted value
    /// with DB0106 naming the section.
    #[test]
    #[allow(clippy::too_many_lines, reason = "a table of cases")]
    fn crafted_route_rejected() {
        let db = crate::fuzz::rich_db();
        let snap = db.snapshot();
        let d = &snap.design;
        // The rich design: segment 2 a rectangle, segment 3 a path with extensions; via
        // definition 0 fixed, 1 generated, 2 deleted; via 0 live on definition 0.
        assert_eq!(*d.segs.form.get(2), crate::SegForm::Rect);
        assert_eq!(*d.segs.ext_a.get(3), Some(0));
        assert!(!d.via_defs.is_alive(craft_core::id::ViaDefId::new(2)));
        let name0 = d.via_defs.name.get(0).raw();
        let base = || design_sections(d, db.names_column()).unwrap();
        let neg = |v: i32| u32::from_le_bytes(v.to_le_bytes());
        let cases: Vec<(&str, &str, Vec<RawSection<'_>>)> = vec![
            (
                "segs",
                "route extension is negative",
                mutated(base(), "segs.ext_a", word_at(12, neg(-5))),
            ),
            (
                "segs.form",
                "has a value that is not allowed",
                mutated(base(), "segs.form", bytes_at(0, vec![7])),
            ),
            (
                "segs",
                "route rectangle or virtual connection has a width",
                mutated(base(), "segs.width", word_at(8, 3)),
            ),
            (
                "segs.shape",
                "has a value that is not allowed",
                mutated(base(), "segs.shape", bytes_at(0, vec![13])),
            ),
            (
                "segs.mask",
                "has 1 rows",
                resized_of(base(), "segs.mask", 1, 1),
            ),
            (
                "vias.mask",
                "has 1 rows",
                resized_of(base(), "vias.mask", 1, 4),
            ),
            (
                "vias.mask",
                "has a value that is not allowed",
                mutated(base(), "vias.mask", word_at(0, 0x1000)),
            ),
            (
                "via_defs",
                "masks on some of its cuts only",
                mutated(base(), "via_def_rects.mask", word_at(0, 0)),
            ),
            (
                "vias.net",
                "is out of range",
                mutated(base(), "vias.net", word_at(0, 99)),
            ),
            (
                "vias.def",
                "is out of range",
                mutated(base(), "vias.def", word_at(0, 99)),
            ),
            (
                "vias.def",
                "names a deleted via definition",
                mutated(base(), "vias.def", word_at(0, 2)),
            ),
            (
                "vias.def",
                "names a via outside the library set",
                mutated(base(), "vias.def_kind", bytes_at(0, vec![0])),
            ),
            (
                "vias.orient",
                "has a value that is not allowed",
                mutated(base(), "vias.orient", bytes_at(0, vec![99])),
            ),
            (
                "via_defs.rect_count",
                "runs past the rectangle pool",
                mutated(base(), "via_defs.rect_count", word_at(0, 99)),
            ),
            (
                "via_def_rects.layer",
                "has rows no definition counts",
                mutated(base(), "via_defs.rect_count", word_at(0, 0)),
            ),
            (
                "via_defs.rowcol",
                "has parameters for a via that is not generated",
                mutated(base(), "via_defs.rowcol", word_at(0, 1)),
            ),
            (
                "via_defs",
                "via definition has no cuts or no rectangles",
                mutated(base(), "via_defs.rowcol", word_at(8, 0)),
            ),
            (
                "via_defs.name",
                "repeats the name of a live definition",
                mutated(base(), "via_defs.name", word_at(4, name0)),
            ),
            (
                "gcell_grid.count",
                "or step is below 1",
                mutated(base(), "gcell_grid.count", word_at(0, 0)),
            ),
        ];
        expect_physical_error(cases, |_| db.high_water());
        // The marks of the new tables are checked like the others.
        let hwm = db.high_water();
        let cases: Vec<(&str, &str, Vec<RawSection<'_>>)> = vec![
            ("hwm.vias", "", base()),
            ("hwm.via_defs", "", base()),
            ("hwm.gcell_grid", "", base()),
        ];
        expect_physical_error(cases, |k| match k {
            0 => HighWater { vias: 1, ..hwm },
            1 => HighWater { via_defs: 0, ..hwm },
            _ => HighWater {
                gcell_grid: 1,
                ..hwm
            },
        });
    }

    #[test]
    fn route_tables_round_trip() {
        let db = crate::fuzz::rich_db();
        let tmp = dir();
        let written = write(&db, hash(), "t", FactSet::new(), &tmp.path().join("a.sccp")).unwrap();
        let (loaded, _) = read_owned(&written.file, &SectionRegistry::core()).unwrap();
        let (a, b) = (db.snapshot().design, loaded.snapshot().design);
        assert!(a.content_eq(&b));
        assert_eq!(
            (b.vias.len(), b.via_defs.len(), b.gcell_grid.len()),
            (2, 3, 2)
        );
        assert_eq!(
            b.via_defs.row(craft_core::id::ViaDefId::new(0)).rects.len(),
            2
        );
        let g = b.via_defs.row(craft_core::id::ViaDefId::new(1));
        assert_eq!(g.params.unwrap().cols, 2);
        let pattern = g.params.unwrap().pattern.unwrap();
        assert_eq!(craft_core::names::NameLookup::name(&b, pattern), "1_C");
        assert_eq!(loaded.high_water(), db.high_water());
    }

    #[test]
    fn crafted_group_region_rejected() {
        let db = physical_db();
        let snap = db.snapshot();
        let base = || design_sections(&snap.design, db.names_column()).unwrap();
        let cases: Vec<(&str, &str, Vec<RawSection<'_>>)> = vec![
            // Out of range.
            (
                "groups.region",
                "is out of range",
                mutated(base(), "groups.region", word_at(0, 99)),
            ),
            // In range but dead: region 1 (the guide) is the region of group 1 only.
            (
                "groups.region",
                "names a deleted region",
                mutated(base(), "regions.alive", bytes_at(1, vec![0])),
            ),
            // A rect of a dead region: region 2 has one rect and no group.
            (
                "region_rects.region",
                "names a deleted region",
                mutated(base(), "regions.alive", bytes_at(2, vec![0])),
            ),
            (
                "region_rects.region",
                "is out of range",
                mutated(base(), "region_rects.region", word_at(0, 99)),
            ),
            (
                "region_rects.rect_lo/rect_hi",
                "is not a normalised rectangle",
                mutated(base(), "region_rects.rect_lo", word_at(0, 500)),
            ),
            (
                "region_rects.rect_hi",
                "has a different row count",
                resized(base(), "region_rects.rect_hi", 1),
            ),
            (
                "regions.kind",
                "not allowed",
                mutated(base(), "regions.kind", bytes_at(0, vec![4])),
            ),
        ];
        expect_physical_error(cases, |_| db.high_water());
    }

    #[test]
    fn crafted_inst_group_rejected() {
        let db = physical_db();
        let snap = db.snapshot();
        let base = || design_sections(&snap.design, db.names_column()).unwrap();
        let cases: Vec<(&str, &str, Vec<RawSection<'_>>)> = vec![
            (
                "insts.group",
                "is out of range",
                mutated(base(), "insts.group", word_at(0, 99)),
            ),
            // Group 1 holds instance 2.
            (
                "insts.group",
                "names a deleted group",
                mutated(base(), "groups.alive", bytes_at(1, vec![0])),
            ),
            (
                "groups.name",
                "not allowed",
                mutated(base(), "groups.name", word_at(0, 99)),
            ),
        ];
        expect_physical_error(cases, |_| db.high_water());
    }

    #[test]
    fn dead_physical_rows_keep_any_reference() {
        let db = physical_db();
        let snap = db.snapshot();
        let tmp = dir();
        let secs = design_sections(&snap.design, db.names_column()).unwrap();
        // Instance 0, group 2, segment 0, region rect 2 and blockage 3 are dead; each holds
        // a reference to a row that does not exist, or a value the live rows may not have.
        let secs = mutated(secs, "insts.alive", bytes_at(0, vec![0]));
        let secs = mutated(secs, "insts.group", word_at(0, 99));
        let secs = mutated(secs, "groups.alive", bytes_at(2, vec![0]));
        let secs = mutated(secs, "groups.region", word_at(8, 99));
        let secs = mutated(secs, "segs.alive", bytes_at(0, vec![0]));
        let secs = mutated(secs, "segs.net", word_at(0, 99));
        let secs = mutated(secs, "segs.width", word_at(0, 0));
        let secs = mutated(secs, "region_rects.alive", bytes_at(2, vec![0]));
        let secs = mutated(secs, "region_rects.region", word_at(8, 99));
        let secs = mutated(secs, "blockages.alive", bytes_at(3, vec![0]));
        let secs = mutated(secs, "blockages.layer", word_at(12, u32::MAX));
        let path = tmp.path().join("dead.sccp");
        let written =
            write_sections(&secs, hash(), "t", FactSet::new(), db.high_water(), &path).unwrap();
        let (loaded, _) = read_owned(&written.file, &SectionRegistry::core()).unwrap();
        let d = loaded.snapshot().design;
        assert_eq!((d.segs.len(), d.groups.len()), (3, 3));
        assert!(!d.segs.is_alive(craft_core::id::SegId::new(0)));
    }

    #[test]
    fn crafted_blockage_rejected() {
        let db = physical_db();
        let snap = db.snapshot();
        let base = || design_sections(&snap.design, db.names_column()).unwrap();
        let cases: Vec<(&str, &str, Vec<RawSection<'_>>)> = vec![
            (
                "blockages.rect_lo/rect_hi",
                "is not a normalised rectangle",
                mutated(base(), "blockages.rect_lo", word_at(0, 500)),
            ),
            (
                "blockages.kind",
                "not allowed",
                mutated(base(), "blockages.kind", bytes_at(0, vec![4])),
            ),
            // Blockage 2 is partial with density 25.
            (
                "blockages.max_density",
                "is outside 0 to 100",
                mutated(
                    base(),
                    "blockages.max_density",
                    bytes_at(16, 150.0f64.to_bits().to_le_bytes().to_vec()),
                ),
            ),
            (
                "blockages.max_density",
                "is not a finite number",
                mutated(
                    base(),
                    "blockages.max_density",
                    bytes_at(16, f64::NAN.to_bits().to_le_bytes().to_vec()),
                ),
            ),
            (
                "blockages.max_density",
                "is not 0 for a kind that has no density",
                mutated(
                    base(),
                    "blockages.max_density",
                    bytes_at(0, 5.0f64.to_bits().to_le_bytes().to_vec()),
                ),
            ),
            // A negative zero density (blockage 2 is partial; blockage 0 is not).
            (
                "blockages.max_density",
                "negative zero",
                mutated(
                    base(),
                    "blockages.max_density",
                    bytes_at(16, (-0.0f64).to_bits().to_le_bytes().to_vec()),
                ),
            ),
            (
                "blockages.max_density",
                "is not 0 for a kind that has no density",
                mutated(
                    base(),
                    "blockages.max_density",
                    bytes_at(0, (-0.0f64).to_bits().to_le_bytes().to_vec()),
                ),
            ),
            // Blockage 3 is the routing blockage.
            (
                "blockages.layer",
                "is missing for a routing blockage",
                mutated(base(), "blockages.layer", word_at(12, u32::MAX)),
            ),
            (
                "blockages.layer",
                "is set for a placement blockage",
                mutated(base(), "blockages.layer", word_at(0, 7)),
            ),
            (
                "blockages.rect_hi",
                "has a different row count",
                resized(base(), "blockages.rect_hi", 1),
            ),
        ];
        expect_physical_error(cases, |_| db.high_water());
    }

    #[test]
    fn live_seg_on_the_reserved_layer_rejected() {
        let db = physical_db();
        let snap = db.snapshot();
        let secs = mutated(
            design_sections(&snap.design, db.names_column()).unwrap(),
            "segs.layer",
            word_at(0, u32::MAX),
        );
        expect_physical_error(vec![("segs.layer", "reserved", secs)], |_| db.high_water());
    }

    #[test]
    fn large_seg_layer_loads_without_large_allocation() {
        let db = physical_db();
        let snap = db.snapshot();
        let tmp = dir();
        let high = u32::MAX - 1;
        let secs = design_sections(&snap.design, db.names_column()).unwrap();
        let secs = mutated(secs, "segs.layer", word_at(0, high));
        let path = tmp.path().join("big.sccp");
        let written =
            write_sections(&secs, hash(), "t", FactSet::new(), db.high_water(), &path).unwrap();
        let (loaded, _) = read_owned(&written.file, &SectionRegistry::core()).unwrap();
        let by = loaded.snapshot().design.segs_by_layer();
        let big = craft_core::id::LayerId::new(high);
        assert_eq!(
            by.layers,
            vec![
                craft_core::id::LayerId::new(1),
                craft_core::id::LayerId::new(2),
                big
            ]
        );
        assert_eq!(by.of(big), [craft_core::id::SegId::new(0)]);
    }

    /// Instances `u0` (untagged) and `u1` (tagged `r`), regions `r` and a dissolved `gone`.
    fn dp_region_db() -> Db {
        let mut db = Db::new();
        let mut t = db.begin();
        let top = t.add_module("top");
        t.add_inst(crate::ROOT_SCOPE, "u0", top, MasterRef::Module(top))
            .unwrap();
        let u1 = t
            .add_inst(crate::ROOT_SCOPE, "u1", top, MasterRef::Module(top))
            .unwrap();
        let r = t.add_dp_region("r");
        let gone = t.add_dp_region("gone");
        t.dissolve_dp_region(gone).unwrap();
        t.set_inst_dp_region(u1, Some(r)).unwrap();
        let _ = t.commit("dp");
        db
    }

    #[test]
    fn dp_region_sections_round_trip() {
        let db = dp_region_db();
        let snap = db.snapshot();
        let secs = design_sections(&snap.design, db.names_column()).unwrap();
        let chunk = |name: &str| (secs.iter().find(|s| s.name == name).unwrap().chunk)(0);
        let want: Vec<u8> = [u32::MAX, 0]
            .into_iter()
            .flat_map(u32::to_le_bytes)
            .collect();
        // u0 has no region and u1 has region 0.
        assert_eq!(chunk("insts.dp_region"), want);
        assert_eq!(chunk("dp_regions.alive"), [1, 0]);
        let tmp = dir();
        let written = write(&db, hash(), "t", FactSet::new(), &tmp.path().join("a.sccp")).unwrap();
        let (loaded, _) = read_owned(&written.file, &SectionRegistry::core()).unwrap();
        assert!(snap.design.content_eq(&loaded.snapshot().design));
        assert_eq!(loaded.high_water().dp_regions, 2);
        assert_eq!(loaded.high_water(), db.high_water());
        let again = write(
            &loaded,
            hash(),
            "t",
            FactSet::new(),
            &tmp.path().join("b.sccp"),
        )
        .unwrap();
        assert_eq!(bytes(written.file.path()), bytes(again.file.path()));
    }

    #[test]
    fn dp_region_value_out_of_range_is_malformed() {
        let mut db = Db::new();
        let mut t = db.begin();
        let top = t.add_module("top");
        t.add_inst(crate::ROOT_SCOPE, "u0", top, MasterRef::Module(top))
            .unwrap();
        t.add_dp_region("r");
        let _ = t.commit("dp");
        let snap = db.snapshot();
        let base = || design_sections(&snap.design, db.names_column()).unwrap();
        let cases: Vec<(&str, &str, Vec<RawSection<'_>>)> = vec![
            (
                "insts.dp_region",
                "is out of range",
                mutated(base(), "insts.dp_region", word_at(0, 5)),
            ),
            (
                "insts.dp_region",
                "names a dead region",
                mutated(
                    mutated(base(), "insts.dp_region", word_at(0, 0)),
                    "dp_regions.alive",
                    bytes_at(0, vec![0]),
                ),
            ),
            (
                "dp_regions.alive",
                "has a value that is not allowed",
                mutated(base(), "dp_regions.alive", bytes_at(0, vec![2])),
            ),
            (
                "dp_regions.name",
                "has a value that is not allowed",
                mutated(base(), "dp_regions.name", word_at(0, 999)),
            ),
        ];
        expect_physical_error(cases, |_| db.high_water());
        let hwm = db.high_water();
        let cases: Vec<(&str, &str, Vec<RawSection<'_>>)> =
            vec![("hwm.dp_regions", "below the row count", base())];
        expect_physical_error(cases, |_| HighWater {
            dp_regions: hwm.dp_regions - 1,
            ..hwm
        });
    }

    /// Region 0 is the operator, 1 its `Sum` region (addends, fused roles and the sum bit),
    /// 2 the final adder in it (operands, sum, carry-out and the architecture), 3 a carry chain.
    fn arith_db() -> Db {
        use crate::dp_region::{ArithKind, ArithRecord, Role};
        let mut db = Db::new();
        let mut t = db.begin();
        let top = t.add_module("top");
        let n0 = t.add_net(crate::ROOT_SCOPE, "n0", top).unwrap();
        let n1 = t.add_net(crate::ROOT_SCOPE, "n1", top).unwrap();
        let outer = t.add_dp_region("mul");
        let sum = ArithRecord {
            kind: ArithKind::Sum,
            width: 8,
            parent: Some(outer),
            arch: 0,
        };
        let s = t.add_dp_region_with("sum", sum);
        t.set_dp_addends(s, crate::dp_region::sample_fused().to_vec())
            .unwrap();
        t.set_dp_ports(
            s,
            vec![
                (Role::Sum(0), Some(n1), false),
                (Role::FuseB(0, 1), Some(n0), true),
                (Role::FuseA(1, 2), None, true),
            ],
        )
        .unwrap();
        let add = ArithRecord {
            kind: ArithKind::Add,
            width: 8,
            parent: Some(s),
            arch: 0x1_0102,
        };
        let r = t.add_dp_region_with("add", add);
        t.set_dp_ports(
            r,
            vec![
                (Role::Sum(0), Some(n1), false),
                (Role::A(0), Some(n0), false),
                (Role::Cout, Some(n1), false),
            ],
        )
        .unwrap();
        let carry = ArithRecord {
            kind: ArithKind::CarryOut,
            width: 4,
            parent: Some(outer),
            arch: 0,
        };
        t.add_dp_region_with("carry", carry);
        let _ = t.commit("arith");
        db
    }

    #[test]
    fn arith_record_and_ports_round_trip() {
        use crate::dp_region::{ArithKind, Role};
        let db = arith_db();
        let snap = db.snapshot();
        let tmp = dir();
        let written = write(&db, hash(), "t", FactSet::new(), &tmp.path().join("a.sccp")).unwrap();
        let (loaded, _) = read_owned(&written.file, &SectionRegistry::core()).unwrap();
        let d = &loaded.snapshot().design;
        assert!(snap.design.content_eq(d));
        let id = craft_core::id::DpRegionId::new;
        // The sum region: its record, its parent, its addends and the fused roles.
        let rec = d.dp_regions.record(id(1)).unwrap();
        assert_eq!(
            (rec.kind, rec.width, rec.parent),
            (ArithKind::Sum, 8, Some(id(0)))
        );
        let roles: Vec<Role> = d.dp_regions.ports(id(1)).iter().map(|p| p.0).collect();
        assert_eq!(
            roles,
            vec![Role::Sum(0), Role::FuseA(1, 2), Role::FuseB(0, 1)]
        );
        assert_eq!(
            d.dp_regions.addends(id(1)),
            &crate::dp_region::sample_fused()[..]
        );
        // The final adder: its parent is the sum region, and it has no addends.
        let rec = d.dp_regions.record(id(2)).unwrap();
        assert_eq!(
            (rec.kind, rec.parent, rec.arch),
            (ArithKind::Add, Some(id(1)), 0x1_0102)
        );
        let roles: Vec<Role> = d.dp_regions.ports(id(2)).iter().map(|p| p.0).collect();
        assert_eq!(roles, vec![Role::A(0), Role::Sum(0), Role::Cout]);
        assert_eq!(d.dp_regions.addends(id(2)).len(), 0);
        assert_eq!(d.dp_regions.addends(id(0)).len(), 0);
        assert!(d.dp_regions.record(id(0)).is_none());
    }

    #[test]
    fn an_array_region_and_its_roles_round_trip() {
        use crate::dp_region::{ArithKind, ArithRecord, Role};
        let mut db = Db::new();
        let mut t = db.begin();
        let top = t.add_module("top");
        let sel = t.add_net(crate::ROOT_SCOPE, "sel", top).unwrap();
        let q = t.add_net(crate::ROOT_SCOPE, "q", top).unwrap();
        let rec = ArithRecord {
            kind: ArithKind::ArrayRead,
            width: 78,
            parent: None,
            arch: 0,
        };
        let r = t.add_dp_region_with("mem.array0", rec);
        t.set_dp_ports(
            r,
            vec![
                (Role::RData(77), Some(q), false),
                (Role::Row(0, 255), Some(sel), true),
            ],
        )
        .unwrap();
        let _ = t.commit("array");
        let snap = db.snapshot();
        let tmp = dir();
        let written = write(&db, hash(), "t", FactSet::new(), &tmp.path().join("a.sccp")).unwrap();
        let (loaded, _) = read_owned(&written.file, &SectionRegistry::core()).unwrap();
        let d = &loaded.snapshot().design;
        assert!(snap.design.content_eq(d));
        let id = craft_core::id::DpRegionId::new(0);
        assert_eq!(d.dp_regions.record(id).unwrap().kind, ArithKind::ArrayRead);
        let roles: Vec<Role> = d.dp_regions.ports(id).iter().map(|p| p.0).collect();
        assert_eq!(roles, vec![Role::Row(0, 255), Role::RData(77)]);
    }

    #[test]
    fn crafted_arith_sections_rejected() {
        let db = arith_db();
        let snap = db.snapshot();
        let base = || design_sections(&snap.design, db.names_column()).unwrap();
        let cases: Vec<(&str, &str, Vec<RawSection<'_>>)> = vec![
            (
                "dp_regions.kind",
                "has a value that is not allowed",
                mutated(base(), "dp_regions.kind", word_at(4, 9)),
            ),
            (
                "dp_regions.parent",
                "is out of range",
                mutated(base(), "dp_regions.parent", word_at(4, 77)),
            ),
            (
                "dp_regions.port_count",
                "runs past the boundary pool",
                mutated(base(), "dp_regions.port_count", word_at(4, 9)),
            ),
            (
                "dp_regions.parent",
                "is the region itself",
                mutated(base(), "dp_regions.parent", word_at(4, 1)),
            ),
            (
                "dp_ports.inverted",
                "has a value that is not allowed",
                mutated(base(), "dp_ports.inverted", word_at(0, 5)),
            ),
            (
                "dp_ports.net",
                "is out of range",
                mutated(base(), "dp_ports.net", word_at(0, 99)),
            ),
            (
                "dp_ports.role_tag",
                "has a role that is not allowed",
                mutated(base(), "dp_ports.role_tag", word_at(0, 9)),
            ),
            (
                "dp_addends.flags",
                "has an addend that is not allowed",
                mutated(base(), "dp_addends.flags", word_at(0, 0x40)),
            ),
            (
                "dp_addends.flags",
                "has an addend that is not allowed",
                mutated(base(), "dp_addends.flags", word_at(0, 2 | 4)),
            ),
            (
                "dp_addends.flags",
                "has an addend that is not allowed",
                mutated(base(), "dp_addends.width_a", word_at(0, 0)),
            ),
            (
                "dp_addends.flags",
                "has an addend that is not allowed",
                mutated(base(), "dp_addends.width_b", word_at(4, 3)),
            ),
            (
                "dp_regions.addend_count",
                "runs past the addend pool",
                mutated(base(), "dp_regions.addend_count", word_at(4, 9)),
            ),
            (
                "dp_regions.addend_count",
                "is not 0 on a region that is no sum region",
                mutated(base(), "dp_regions.addend_count", word_at(0, 1)),
            ),
            // The final adder takes the addends no more: they are on its sum region.
            (
                "dp_regions.addend_count",
                "is not 0 on a region that is no sum region",
                mutated(base(), "dp_regions.addend_count", word_at(8, 1)),
            ),
            (
                "dp_regions.arch",
                "is not 0 on a region that is no adder",
                mutated(base(), "dp_regions.kind", word_at(8, 2)),
            ),
            (
                "dp_ports.role_addend",
                "names an addend or a bit the region does not have",
                mutated(base(), "dp_ports.role_addend", word_at(8, 5)),
            ),
        ];
        expect_physical_error(cases, |_| db.high_water());
    }

    /// A region with a record sits in a sum region only as its final adder: a carry chain in a
    /// sum region, a sum region in an adder and an adder in a carry chain are refused.
    #[test]
    fn crafted_parent_links_of_sum_regions_rejected() {
        let db = arith_db();
        let snap = db.snapshot();
        let base = || design_sections(&snap.design, db.names_column()).unwrap();
        let msg = "is a region with a record that is no sum region of an adder";
        let cases: Vec<(&str, &str, Vec<RawSection<'_>>)> = vec![
            (
                "dp_regions.parent",
                msg,
                mutated(base(), "dp_regions.parent", word_at(12, 1)),
            ),
            (
                "dp_regions.parent",
                msg,
                mutated(base(), "dp_regions.parent", word_at(4, 2)),
            ),
            (
                "dp_regions.parent",
                msg,
                mutated(base(), "dp_regions.parent", word_at(8, 3)),
            ),
        ];
        expect_physical_error(cases, |_| db.high_water());
    }

    /// `u0` from the netlist, `u1` inserted by a repair.
    fn origin_db() -> Db {
        let mut db = Db::new();
        let mut t = db.begin();
        let top = t.add_module("top");
        t.add_inst(crate::ROOT_SCOPE, "u0", top, MasterRef::Module(top))
            .unwrap();
        let u1 = t
            .add_inst(crate::ROOT_SCOPE, "u1", top, MasterRef::Module(top))
            .unwrap();
        t.set_inst_origin(u1, crate::InstOrigin::Repair).unwrap();
        let _ = t.commit("origin");
        db
    }

    #[test]
    fn origin_section_round_trips() {
        let db = origin_db();
        let snap = db.snapshot();
        let secs = design_sections(&snap.design, db.names_column()).unwrap();
        let chunk = |name: &str| (secs.iter().find(|s| s.name == name).unwrap().chunk)(0);
        assert_eq!(chunk("insts.origin"), [0, 1]);
        let tmp = dir();
        let written = write(&db, hash(), "t", FactSet::new(), &tmp.path().join("a.sccp")).unwrap();
        let (loaded, _) = read_owned(&written.file, &SectionRegistry::core()).unwrap();
        let d = &loaded.snapshot().design;
        assert!(snap.design.content_eq(d));
        assert_eq!(
            d.insts.origin_of(craft_core::id::InstId::new(1)),
            crate::InstOrigin::Repair
        );
    }

    #[test]
    fn crafted_origin_rejected() {
        let db = origin_db();
        let snap = db.snapshot();
        let base = || design_sections(&snap.design, db.names_column()).unwrap();
        let cases: Vec<(&str, &str, Vec<RawSection<'_>>)> = vec![(
            "insts.origin",
            "has a value that is not allowed",
            mutated(base(), "insts.origin", bytes_at(0, vec![3])),
        )];
        expect_physical_error(cases, |_| db.high_water());
    }

    #[test]
    fn crafted_constraints_rejected() {
        use crate::constraints::{Cmd, Constraint, Constraints, SrcSpan};
        let clock = |period: f64, file: u32| Constraint {
            file,
            at: SrcSpan { start: 0, end: 3 },
            cmd: Cmd::CreateClock {
                name: None,
                period,
                waveform: None,
                sources: Vec::new(),
                add: false,
            },
        };
        let db = small_db();
        let snap = db.snapshot();
        let ok = Constraints {
            files: vec!["a.sdc".into()],
            file_modes: vec!["default".to_owned()],
            cmds: vec![clock(1.0, 0)],
        };
        let good = ok.to_bytes().unwrap();
        // The section `constraints.bytes` holding exactly `bytes`.
        let with_bytes = |bytes: Vec<u8>| {
            let mut secs = design_sections(&snap.design, db.names_column()).unwrap();
            let s = secs
                .iter_mut()
                .find(|s| s.name == "constraints.bytes")
                .unwrap();
            s.rows = bytes.len() as u64;
            s.chunk = Box::new(move |i| if i == 0 { bytes.clone() } else { Vec::new() });
            secs
        };
        let mut trailing = good.clone();
        trailing.push(0);
        let nan = Constraints {
            cmds: vec![clock(f64::NAN, 0)],
            ..ok.clone()
        };
        let no_file = Constraints {
            cmds: vec![clock(1.0, 1)],
            ..ok.clone()
        };
        let neg_zero = Constraints {
            cmds: vec![clock(-0.0, 0)],
            ..ok.clone()
        };
        let mut backwards = ok.clone();
        backwards.cmds[0].at = SrcSpan { start: 4, end: 3 };
        let mut unknown = good.clone();
        unknown[0] = 4;
        let cases: Vec<(&str, &str, Vec<RawSection<'_>>)> = vec![
            (
                "constraints.bytes",
                "unknown constraints format",
                with_bytes(unknown),
            ),
            (
                "constraints.bytes",
                "negative zero",
                with_bytes(neg_zero.to_bytes().unwrap()),
            ),
            (
                "constraints.bytes",
                "ends before it starts",
                with_bytes(backwards.to_bytes().unwrap()),
            ),
            (
                "constraints.bytes",
                "does not decode",
                with_bytes(Vec::new()),
            ),
            (
                "constraints.bytes",
                "does not decode",
                with_bytes(good[..good.len() - 1].to_vec()),
            ),
            ("constraints.bytes", "canonical form", with_bytes(trailing)),
            (
                "constraints.bytes",
                "not finite",
                with_bytes(nan.to_bytes().unwrap()),
            ),
            (
                "constraints.bytes",
                "file that does not exist",
                with_bytes(no_file.to_bytes().unwrap()),
            ),
        ];
        expect_physical_error(cases, |_| db.high_water());
    }

    #[test]
    fn crafted_physical_hwm_rejected() {
        let db = physical_db();
        let snap = db.snapshot();
        let base = || design_sections(&snap.design, db.names_column()).unwrap();
        let hwm = db.high_water();
        let marks = [
            (
                "hwm.blockages",
                HighWater {
                    blockages: 3,
                    ..hwm
                },
            ),
            ("hwm.regions", HighWater { regions: 2, ..hwm }),
            (
                "hwm.region_rects",
                HighWater {
                    region_rects: 2,
                    ..hwm
                },
            ),
            ("hwm.groups", HighWater { groups: 2, ..hwm }),
            ("hwm.segs", HighWater { segs: 2, ..hwm }),
        ];
        let cases: Vec<(&str, &str, Vec<RawSection<'_>>)> = marks
            .iter()
            .map(|(name, _)| (*name, "below the row count", base()))
            .collect();
        expect_physical_error(cases, |k| marks[k].1);
    }

    #[test]
    fn dead_rows_and_none_nets_load() {
        let mut db = Db::new();
        let mut t = db.begin();
        let top = t.add_module("top");
        let i = t
            .add_inst(crate::ROOT_SCOPE, "u", top, MasterRef::Module(top))
            .unwrap();
        let p = t.add_pin(i, "a").unwrap();
        t.connect(p, None::<NetId>).unwrap();
        t.delete_inst(i).unwrap();
        let _ = t.commit("g");
        let tmp = dir();
        let written = write(&db, hash(), "t", FactSet::new(), &tmp.path().join("a.sccp")).unwrap();
        let (loaded, _) = read_owned(&written.file, &SectionRegistry::core()).unwrap();
        assert!(columns_equal(
            &db.snapshot().design,
            &loaded.snapshot().design
        ));
    }

    /// A database with a library set of `a.sclib` (cells AND, BUF; layers met1, met2),
    /// instance `u0` of BUF, and a track on layer 1. Returns the path of the library.
    fn libs_db(dir: &Path) -> (Db, String) {
        use crate::libset::LibSet;
        use crate::libset::testlib::{tiny, write_lib};
        use crate::tables::TrackDir;
        use craft_core::id::{LayerId, LibCellId};
        let a = write_lib(
            dir,
            "a.sclib",
            &tiny("a", &["AND", "BUF"], &["met1", "met2"]),
        );
        let mut db = Db::new();
        let mut t = db.begin();
        t.set_libs(LibSet::load("tt", std::slice::from_ref(&a)).unwrap())
            .unwrap();
        let top = t.add_module("top");
        t.add_inst(
            crate::ROOT_SCOPE,
            "u0",
            top,
            MasterRef::LibCell(LibCellId::new(1)),
        )
        .unwrap();
        t.add_track(LayerId::new(1), TrackDir::X, 0, 1, 1).unwrap();
        let pt = |x, y| craft_core::geom::Point { x, y };
        let r = craft_core::geom::Rect::new(pt(0, 0), pt(1, 1));
        let net = t.add_net(crate::ROOT_SCOPE, "n", top).unwrap();
        let port = t
            .add_port(top, "p", None, crate::tables::PortDir::Input)
            .unwrap();
        t.set_top(Some(top)).unwrap();
        let pin = t.add_io_pin(port).unwrap();
        t.set_io_pin_shape(pin, Some(LayerId::new(1)), r).unwrap();
        t.add_blockage(
            crate::tables::BlockageKind::Routing,
            r,
            0.0,
            Some(LayerId::new(1)),
        )
        .unwrap();
        t.add_seg(crate::Seg::wire(
            net,
            LayerId::new(1),
            pt(0, 0),
            pt(0, 5),
            1,
        ))
        .unwrap();
        let _ = t.commit("libs");
        (db, a)
    }

    #[test]
    fn checkpoint_records_library() {
        let tmp = dir();
        let (db, a) = libs_db(tmp.path());
        let written = write(&db, hash(), "t", FactSet::new(), &tmp.path().join("a.sccp")).unwrap();
        let (loaded, _) = read_owned(&written.file, &SectionRegistry::core()).unwrap();
        let (want, got) = (db.snapshot().design, loaded.snapshot().design);
        let (want_set, got_set) = (want.libs.clone().unwrap(), got.libs.clone().unwrap());
        assert_eq!(got_set.corner, "tt");
        assert_eq!(got_set.libs.len(), 1);
        assert_eq!(got_set.libs[0].path, a);
        assert_eq!(got_set.libs[0].digest, want_set.libs[0].digest);
        assert_eq!(got_set.cell("BUF"), want_set.cell("BUF"));
        let id = craft_core::id::LibCellId::new(1);
        assert_eq!(got_set.master(id).name, "BUF");
        assert_eq!(got_set.master(id).name, want_set.master(id).name);
        assert!(want.content_eq(&got));
        // Written again, the loaded database gives the same bytes.
        let again = write(
            &loaded,
            hash(),
            "t",
            FactSet::new(),
            &tmp.path().join("b.sccp"),
        )
        .unwrap();
        assert_eq!(bytes(written.file.path()), bytes(again.file.path()));
        // A design without a library set loads without one.
        let plain = write(
            &small_db(),
            hash(),
            "t",
            FactSet::new(),
            &tmp.path().join("c.sccp"),
        )
        .unwrap();
        assert!(
            read_owned(&plain.file, &SectionRegistry::core())
                .unwrap()
                .0
                .snapshot()
                .design
                .libs
                .is_none()
        );
    }

    #[test]
    fn checkpoint_library_changed() {
        use crate::libset::testlib::{tiny, write_lib};
        let tmp = dir();
        let (db, a) = libs_db(tmp.path());
        let digest = db.snapshot().design.libs.as_ref().unwrap().libs[0].digest;
        let written = write(&db, hash(), "t", FactSet::new(), &tmp.path().join("a.sccp")).unwrap();
        // Another library under the same name.
        let other = tiny("a", &["AND", "BUF", "XOR"], &["met1", "met2"]);
        write_lib(tmp.path(), "a.sclib", &other);
        let found = other.digest().unwrap();
        assert_ne!(found, digest);
        let err = read_owned(&written.file, &SectionRegistry::core())
            .err()
            .unwrap();
        assert_eq!(
            err,
            CheckpointError::Library {
                path: a.clone(),
                expected: digest,
                found: Some(found)
            }
        );
        let d = Diagnostic::from(err);
        assert_eq!(d.code().as_str(), "DB0107");
        let hex = crate::checkpoint::hash::blake3_text;
        assert!(d.message.contains(&a), "{}", d.message);
        assert!(d.message.contains(&hex(digest)), "{}", d.message);
        assert!(d.message.contains(&hex(found)), "{}", d.message);
    }

    #[test]
    fn checkpoint_library_missing() {
        let tmp = dir();
        let (db, a) = libs_db(tmp.path());
        let digest = db.snapshot().design.libs.as_ref().unwrap().libs[0].digest;
        let written = write(&db, hash(), "t", FactSet::new(), &tmp.path().join("a.sccp")).unwrap();
        std::fs::remove_file(&a).unwrap();
        let err = read_owned(&written.file, &SectionRegistry::core())
            .err()
            .unwrap();
        assert_eq!(
            err,
            CheckpointError::Library {
                path: a,
                expected: digest,
                found: None
            }
        );
        assert_eq!(Diagnostic::from(err).code().as_str(), "DB0107");
    }

    #[test]
    fn checkpoint_library_header_only_reports_found_digest() {
        let tmp = dir();
        let (db, a) = libs_db(tmp.path());
        let digest = db.snapshot().design.libs.as_ref().unwrap().libs[0].digest;
        let written = write(&db, hash(), "t", FactSet::new(), &tmp.path().join("a.sccp")).unwrap();
        // A valid header with another digest, followed by no body at all: the digest is
        // reported without reading or decoding the rest.
        let mut head = std::fs::read(&a).unwrap();
        head.truncate(88);
        head[44..76].copy_from_slice(&[7u8; 32]);
        std::fs::write(&a, head).unwrap();
        let err = read_owned(&written.file, &SectionRegistry::core())
            .err()
            .unwrap();
        assert_eq!(
            err,
            CheckpointError::Library {
                path: a,
                expected: digest,
                found: Some([7u8; 32])
            }
        );
    }

    #[test]
    fn checkpoint_library_directory_and_fifo() {
        let tmp = dir();
        let (db, a) = libs_db(tmp.path());
        let digest = db.snapshot().design.libs.as_ref().unwrap().libs[0].digest;
        let written = write(&db, hash(), "t", FactSet::new(), &tmp.path().join("a.sccp")).unwrap();
        let expect = CheckpointError::Library {
            path: a.clone(),
            expected: digest,
            found: None,
        };
        // A directory under the recorded path.
        std::fs::remove_file(&a).unwrap();
        std::fs::create_dir(&a).unwrap();
        let err = read_owned(&written.file, &SectionRegistry::core())
            .err()
            .unwrap();
        assert_eq!(err, expect);
        assert_eq!(Diagnostic::from(err).code().as_str(), "DB0107");
        // A pipe with no writer: opening it for reading would block.
        std::fs::remove_dir(&a).unwrap();
        let made = std::process::Command::new("mkfifo").arg(&a).status();
        assert!(made.unwrap().success());
        let err = read_owned(&written.file, &SectionRegistry::core())
            .err()
            .unwrap();
        assert_eq!(err, expect);
    }

    #[test]
    fn checkpoint_keeps_paths_as_given() {
        use crate::libset::testlib::tiny;
        use crate::libset::{LibSet, LoadedLib};
        // A relative path is stored as it is. Loading from another directory cannot find it.
        let lib = tiny("a", &["AND"], &["met1"]);
        let digest = lib.digest().unwrap();
        let set = LibSet::from_libraries(
            "ss",
            vec![LoadedLib {
                path: "lib/a.sclib".into(),
                digest,
                library: Arc::new(lib),
            }],
        )
        .unwrap();
        let mut db = Db::new();
        let mut t = db.begin();
        t.set_libs(set).unwrap();
        let _ = t.commit("libs");
        let tmp = dir();
        let written = write(&db, hash(), "t", FactSet::new(), &tmp.path().join("a.sccp")).unwrap();
        let r = Reader::open_owned(&written.file).unwrap();
        let names = std::str::from_utf8(r.chunk("names.bytes", 0).unwrap())
            .unwrap()
            .to_owned();
        assert!(names.contains("lib/a.sclib") && !names.contains(&*tmp.path().to_string_lossy()));
        let err = read_owned(&written.file, &SectionRegistry::core())
            .err()
            .unwrap();
        assert!(
            matches!(&err, CheckpointError::Library { path, found: None, .. } if path == "lib/a.sclib"),
            "{err:?}"
        );
    }

    #[test]
    fn crafted_lib_cell_out_of_range() {
        let tmp = dir();
        let (db, _) = libs_db(tmp.path());
        let snap = db.snapshot();
        let base = || design_sections(&snap.design, db.names_column()).unwrap();
        // Instance 0 is cell 1 of 2. Cell 2 is past the end.
        let cases: Vec<(&str, &str, Vec<RawSection<'_>>)> = vec![
            (
                "insts.master",
                "outside the library set",
                mutated(base(), "insts.master", word_at(4, 2)),
            ),
            (
                "tracks.layer",
                "outside the library set",
                mutated(base(), "tracks.layer", word_at(0, 2)),
            ),
            (
                "iopins.layer",
                "outside the library set",
                mutated(base(), "iopins.layer", word_at(0, 2)),
            ),
            (
                "blockages.layer",
                "outside the library set",
                mutated(base(), "blockages.layer", word_at(0, 2)),
            ),
            (
                "segs.layer",
                "outside the library set",
                mutated(base(), "segs.layer", word_at(0, 2)),
            ),
            (
                "libset.corner",
                "0 or 1 rows",
                resized_u32(base(), "libset.corner", 2),
            ),
            (
                "libset.digest",
                "32 rows per library",
                truncated(base(), "libset.digest", 31),
            ),
        ];
        expect_physical_error(cases, |_| db.high_water());
        // A library cell with no library set at all.
        let plain = small_db();
        let snap = plain.snapshot();
        let secs = mutated(
            design_sections(&snap.design, plain.names_column()).unwrap(),
            "insts.master",
            word_at(0, 0),
        );
        expect_physical_error(
            vec![("insts.master", "outside the library set", secs)],
            |_| plain.high_water(),
        );
    }

    /// Keeps the first `rows` rows of the section `name`.
    fn truncated<'a>(mut secs: Vec<RawSection<'a>>, name: &str, rows: u64) -> Vec<RawSection<'a>> {
        let s = secs.iter_mut().find(|s| s.name == name).unwrap();
        let old = std::mem::replace(&mut s.chunk, Box::new(|_| Vec::new()));
        let len = usize::try_from(rows).unwrap() * s.kind.size();
        s.rows = rows;
        s.chunk = Box::new(move |i| {
            let mut b = old(i);
            b.truncate(len);
            b
        });
        secs
    }

    /// Gives the `u32` section `name` `rows` rows by repeating its first row.
    fn resized_u32<'a>(
        mut secs: Vec<RawSection<'a>>,
        name: &str,
        rows: u64,
    ) -> Vec<RawSection<'a>> {
        let s = secs.iter_mut().find(|s| s.name == name).unwrap();
        let old = std::mem::replace(&mut s.chunk, Box::new(|_| Vec::new()));
        s.rows = rows;
        s.chunk = Box::new(move |i| {
            let one = old(i);
            one.repeat(usize::try_from(rows).unwrap())
        });
        secs
    }

    /// `libs_db` and two more corners: `ss` with the same cells and `ff` without BUF. Returns
    /// the database and the three library paths.
    fn corners_db(dir: &Path) -> (Db, [String; 3]) {
        use crate::libset::LibSet;
        use crate::libset::testlib::{tiny, write_lib};
        let (mut db, a) = libs_db(dir);
        let ss = write_lib(
            dir,
            "ss.sclib",
            &tiny("a_ss", &["AND", "BUF"], &["met1", "met2"]),
        );
        let ff = write_lib(dir, "ff.sclib", &tiny("a_ff", &["AND"], &["met1", "met2"]));
        let mut t = db.begin();
        t.add_corner(
            "ss",
            "rc_slow",
            LibSet::load("ss", std::slice::from_ref(&ss)).unwrap(),
        )
        .unwrap();
        t.add_corner(
            "ff",
            "ff",
            LibSet::load("ff", std::slice::from_ref(&ff)).unwrap(),
        )
        .unwrap();
        let _ = t.commit("corners");
        (db, [a, ss, ff])
    }

    fn section_names(file: &OwnedCheckpoint) -> Vec<String> {
        Reader::open_owned(file)
            .unwrap()
            .manifest()
            .sections
            .iter()
            .map(|s| s.name.clone())
            .collect()
    }

    #[test]
    fn one_corner_checkpoint_has_no_corner_sections() {
        let tmp = dir();
        let (db, _) = libs_db(tmp.path());
        let written = write(&db, hash(), "t", FactSet::new(), &tmp.path().join("a.sccp")).unwrap();
        assert!(
            section_names(&written.file)
                .iter()
                .all(|n| !n.starts_with("corner."))
        );
        let (loaded, _) = read_owned(&written.file, &SectionRegistry::core()).unwrap();
        let d = loaded.snapshot().design;
        assert_eq!(d.corners.len(), 1);
        assert_eq!(d.corners[0].name, "tt");
        assert_eq!(d.corners[0].rc, "tt");
        assert!(db.snapshot().design.content_eq(&d));
    }

    /// A design of one corner writes the sections it wrote before corners existed, so its
    /// hash does not change.
    #[test]
    fn one_corner_writes_the_sections_of_a_design_without_corners() {
        use crate::checkpoint::sections::all_sections;
        let tmp = dir();
        let (db, _) = libs_db(tmp.path());
        let snap = db.snapshot();
        let mut bare = Design::clone(&snap.design);
        assert_eq!(bare.corners.len(), 1);
        bare.corners.clear();
        let list = |d: &Design| {
            all_sections(d, db.names_column())
                .unwrap()
                .into_iter()
                .map(|s| (s.name, s.rows, (s.chunk)(0)))
                .collect::<Vec<_>>()
        };
        assert_eq!(list(&snap.design), list(&bare));
    }

    #[test]
    fn checkpoint_keeps_corners() {
        let tmp = dir();
        let (db, paths) = corners_db(tmp.path());
        let written = write(&db, hash(), "t", FactSet::new(), &tmp.path().join("a.sccp")).unwrap();
        let names = section_names(&written.file);
        let have: Vec<&str> = names
            .iter()
            .map(String::as_str)
            .filter(|n| n.starts_with("corner."))
            .collect();
        assert_eq!(
            have,
            [
                "corner.digest",
                "corner.lib_count",
                "corner.name",
                "corner.path",
                "corner.rc"
            ]
        );
        let (loaded, _) = read_owned(&written.file, &SectionRegistry::core()).unwrap();
        let (want, got) = (db.snapshot().design, loaded.snapshot().design);
        assert!(want.content_eq(&got));
        let list: Vec<(&str, &str)> = got
            .corners
            .iter()
            .map(|c| (c.name.as_str(), c.rc.as_str()))
            .collect();
        assert_eq!(list, [("tt", "tt"), ("ss", "rc_slow"), ("ff", "ff")]);
        assert_eq!(got.corners[2].libs.libs[0].path, paths[2]);
        // ff lacks BUF (cell 1 of corner 0).
        assert_eq!(
            &*got.corners[2].map,
            &[Some(craft_core::id::LibCellId::new(0)), None]
        );
        let again = write(
            &loaded,
            hash(),
            "t",
            FactSet::new(),
            &tmp.path().join("b.sccp"),
        )
        .unwrap();
        assert_eq!(bytes(written.file.path()), bytes(again.file.path()));
    }

    #[test]
    fn crafted_corner_sections_rejected() {
        use crate::checkpoint::sections::all_sections;
        let tmp = dir();
        let (db, _) = corners_db(tmp.path());
        let snap = db.snapshot();
        let base = || all_sections(&snap.design, db.names_column()).unwrap();
        let without = |name: &str| {
            let mut s = base();
            s.retain(|x| x.name != name);
            s
        };
        // The name of the second extra corner is the name of the first one.
        let repeat: Mutate = Box::new(|mut b: Vec<u8>| {
            let first = b[0..4].to_vec();
            b[4..8].copy_from_slice(&first);
            b
        });
        let cases: Vec<(&str, &str, Vec<RawSection<'_>>)> = vec![
            ("corner.rc", "is missing", without("corner.rc")),
            // Two libraries for ss, which both define AND.
            (
                "corner.path",
                "does not make a library set",
                mutated(base(), "corner.lib_count", word_at(0, 2)),
            ),
            (
                "corner.lib_count",
                "does not match corner.path",
                mutated(base(), "corner.lib_count", word_at(0, 0)),
            ),
            (
                "corner.digest",
                "32 rows per library",
                truncated(base(), "corner.digest", 63),
            ),
            (
                "corner.rc",
                "one row per corner",
                truncated(base(), "corner.rc", 1),
            ),
            (
                "corner.name",
                "repeats a corner name",
                mutated(base(), "corner.name", repeat),
            ),
            (
                "corner.path",
                "has a value that is not allowed",
                mutated(base(), "corner.path", word_at(0, 99_999)),
            ),
        ];
        expect_physical_error(cases, |_| db.high_water());
    }

    fn clock_cmd() -> crate::constraints::Constraint {
        use crate::constraints::{Cmd, Constraint, SrcSpan};
        Constraint {
            file: 0,
            at: SrcSpan { start: 0, end: 3 },
            cmd: Cmd::CreateClock {
                name: None,
                period: 1.0,
                waveform: None,
                sources: Vec::new(),
                add: false,
            },
        }
    }

    /// `small_db` with the constraint files `a.sdc` in the first of `modes` and `b.sdc` in the
    /// second.
    fn modes_db(modes: [&str; 2]) -> Db {
        let mut db = small_db();
        for (file, mode) in ["a.sdc", "b.sdc"].into_iter().zip(modes) {
            let mut t = db.begin();
            t.add_constraints(file, mode, vec![clock_cmd()]).unwrap();
            let _ = t.commit(file);
        }
        db
    }

    fn sections_of(d: &Design, db: &Db) -> Vec<(&'static str, u64, Vec<u8>)> {
        crate::checkpoint::sections::all_sections(d, db.names_column())
            .unwrap()
            .into_iter()
            .map(|s| (s.name, s.rows, (s.chunk)(0)))
            .collect()
    }

    /// A design with its files all in `default` writes the sections and the bytes of a design
    /// before modes, so its hash does not change.
    #[test]
    fn one_mode_writes_the_sections_of_a_design_without_modes() {
        let db = modes_db(["default", "default"]);
        let snap = db.snapshot();
        let list = sections_of(&snap.design, &db);
        assert!(list.iter().all(|(n, _, _)| *n != "constraints.modes"));
        let bytes_of = |l: &[(&str, u64, Vec<u8>)]| {
            l.iter()
                .find(|s| s.0 == "constraints.bytes")
                .unwrap()
                .2
                .clone()
        };
        assert_eq!(bytes_of(&list), snap.design.constraints.to_bytes().unwrap());
        // The same files and commands in other modes write only one more section.
        let other = modes_db(["func", "scan"]);
        let more = sections_of(&other.snapshot().design, &other);
        assert_eq!(bytes_of(&more), bytes_of(&list));
        let extra: Vec<&str> = more
            .iter()
            .map(|s| s.0)
            .filter(|n| !list.iter().any(|l| l.0 == *n))
            .collect();
        assert_eq!(extra, ["constraints.modes"]);
        assert!(more.windows(2).all(|w| w[0].0 < w[1].0));
    }

    #[test]
    fn checkpoint_keeps_modes() {
        let tmp = dir();
        let db = modes_db(["func", "scan"]);
        let written = write(&db, hash(), "t", FactSet::new(), &tmp.path().join("a.sccp")).unwrap();
        assert!(section_names(&written.file).contains(&"constraints.modes".to_owned()));
        let (loaded, _) = read_owned(&written.file, &SectionRegistry::core()).unwrap();
        let (want, got) = (db.snapshot().design, loaded.snapshot().design);
        assert!(want.content_eq(&got));
        assert_eq!(got.constraints.file_modes, ["func", "scan"]);
        let again = write(
            &loaded,
            hash(),
            "t",
            FactSet::new(),
            &tmp.path().join("b.sccp"),
        )
        .unwrap();
        assert_eq!(bytes(written.file.path()), bytes(again.file.path()));
    }

    #[test]
    fn crafted_mode_sections_rejected() {
        use crate::checkpoint::sections::all_sections;
        let db = modes_db(["func", "scan"]);
        let snap = db.snapshot();
        let base = || all_sections(&snap.design, db.names_column()).unwrap();
        let enc = |modes: &[&str]| postcard::to_stdvec(&modes.to_vec()).unwrap();
        let with = |bytes: Vec<u8>| {
            let mut secs = base();
            let s = secs
                .iter_mut()
                .find(|s| s.name == "constraints.modes")
                .unwrap();
            s.rows = bytes.len() as u64;
            s.chunk = Box::new(move |i| if i == 0 { bytes.clone() } else { Vec::new() });
            secs
        };
        let mut trailing = enc(&["func", "scan"]);
        trailing.push(0);
        let cases: Vec<(&str, &str, Vec<RawSection<'_>>)> = vec![
            (
                "constraints.modes",
                "only the mode default",
                with(enc(&["default", "default"])),
            ),
            (
                "constraints.modes",
                "3 modes for 2 constraint files",
                with(enc(&["func", "scan", "scan"])),
            ),
            (
                "constraints.modes",
                "empty mode name",
                with(enc(&["func", ""])),
            ),
            ("constraints.modes", "canonical form", with(trailing)),
            ("constraints.modes", "does not decode", with(Vec::new())),
        ];
        expect_physical_error(cases, |_| db.high_water());
    }

    /// The names of `corners_db` and a second mode: constraint files `a.sdc` in `func` and
    /// `b.sdc` in `scan`, and three scenarios.
    fn scenarios_db(dir: &Path) -> Db {
        use crate::scenarios::ScenarioDef;
        let (mut db, _) = corners_db(dir);
        for (file, mode) in [("a.sdc", "func"), ("b.sdc", "scan")] {
            let mut t = db.begin();
            t.add_constraints(file, mode, vec![clock_cmd()]).unwrap();
            let _ = t.commit(file);
        }
        let def = |name: &str, corner: &str, mode: &str, setup, hold| ScenarioDef {
            name: name.into(),
            corner: corner.into(),
            mode: mode.into(),
            setup,
            hold,
        };
        let mut t = db.begin();
        t.set_scenarios(vec![
            def("slow_func", "ss", "func", true, false),
            def("fast_scan", "ff", "scan", false, true),
            def("typ_func", "tt", "func", true, true),
        ])
        .unwrap();
        let _ = t.commit("scenarios");
        db
    }

    #[test]
    fn a_file_that_removes_the_mode_of_a_scenario_is_refused() {
        use crate::scenarios::ScenarioDef;
        let tmp = dir();
        let (mut db, _) = corners_db(tmp.path());
        // No constraint files yet: the scenario is in the mode `default`.
        let mut t = db.begin();
        t.set_scenarios(vec![ScenarioDef {
            name: "s".into(),
            corner: "tt".into(),
            mode: "default".into(),
            setup: true,
            hold: true,
        }])
        .unwrap();
        let _ = t.commit("scenarios");
        let mut t = db.begin();
        let e = t
            .add_constraints("a.sdc", "func", vec![clock_cmd()])
            .unwrap_err();
        let d = craft_api::diag::Diagnostic::from(e);
        assert_eq!(d.code().as_str(), "DB0220");
        for part in ["scenario s", "default", "a.sdc", "func"] {
            assert!(d.message.contains(part), "{part}: {}", d.message);
        }
        // The same mode is fine, and the design stays readable from a checkpoint.
        t.add_constraints("b.sdc", "default", vec![clock_cmd()])
            .unwrap();
        let _ = t.commit("sdc");
        let written = write(&db, hash(), "t", FactSet::new(), &tmp.path().join("a.sccp")).unwrap();
        let (loaded, _) = read_owned(&written.file, &SectionRegistry::core()).unwrap();
        assert!(db.snapshot().design.content_eq(&loaded.snapshot().design));
    }

    #[test]
    fn no_scenarios_writes_no_scenario_sections() {
        let tmp = dir();
        let (db, _) = corners_db(tmp.path());
        let written = write(&db, hash(), "t", FactSet::new(), &tmp.path().join("a.sccp")).unwrap();
        assert!(
            section_names(&written.file)
                .iter()
                .all(|n| !n.starts_with("scenario."))
        );
        let (loaded, _) = read_owned(&written.file, &SectionRegistry::core()).unwrap();
        assert_eq!(loaded.snapshot().design.scenarios, Vec::new());
    }

    #[test]
    fn checkpoint_keeps_scenarios() {
        let tmp = dir();
        let db = scenarios_db(tmp.path());
        let written = write(&db, hash(), "t", FactSet::new(), &tmp.path().join("a.sccp")).unwrap();
        let have: Vec<String> = section_names(&written.file)
            .into_iter()
            .filter(|n| n.starts_with("scenario."))
            .collect();
        assert_eq!(
            have,
            [
                "scenario.checks",
                "scenario.corner",
                "scenario.mode",
                "scenario.name"
            ]
        );
        let (loaded, _) = read_owned(&written.file, &SectionRegistry::core()).unwrap();
        let (want, got) = (db.snapshot().design, loaded.snapshot().design);
        assert!(want.content_eq(&got));
        let list: Vec<(&str, &str, &str, bool, bool)> = got
            .scenarios
            .iter()
            .map(|s| (&*s.name, &*s.corner, &*s.mode, s.setup, s.hold))
            .collect();
        assert_eq!(
            list,
            [
                ("slow_func", "ss", "func", true, false),
                ("fast_scan", "ff", "scan", false, true),
                ("typ_func", "tt", "func", true, true),
            ]
        );
        let again = write(
            &loaded,
            hash(),
            "t",
            FactSet::new(),
            &tmp.path().join("b.sccp"),
        )
        .unwrap();
        assert_eq!(bytes(written.file.path()), bytes(again.file.path()));
    }

    #[test]
    fn crafted_scenario_sections_rejected() {
        use crate::checkpoint::sections::all_sections;
        let tmp = dir();
        let db = scenarios_db(tmp.path());
        let snap = db.snapshot();
        let base = || all_sections(&snap.design, db.names_column()).unwrap();
        let id = |text: &str| {
            let names = db.names_column();
            (0..names.len()).find(|&i| &**names.get(i) == text).unwrap()
        };
        let without = |name: &str| {
            let mut s = base();
            s.retain(|x| x.name != name);
            s
        };
        let repeat: Mutate = Box::new(|mut b: Vec<u8>| {
            let first = b[0..4].to_vec();
            b[4..8].copy_from_slice(&first);
            b
        });
        let cases: Vec<(&str, &str, Vec<RawSection<'_>>)> = vec![
            ("scenario.mode", "is missing", without("scenario.mode")),
            (
                "scenario.checks",
                "has a value that is not allowed",
                mutated(base(), "scenario.checks", bytes_at(0, vec![0])),
            ),
            (
                "scenario.checks",
                "has a value that is not allowed",
                mutated(base(), "scenario.checks", bytes_at(1, vec![4])),
            ),
            (
                "scenario.name",
                "same number of rows",
                truncated(base(), "scenario.mode", 2),
            ),
            (
                "scenario.name",
                "declared twice",
                mutated(base(), "scenario.name", repeat),
            ),
            (
                "scenario.name",
                "the corner func, which the design does not have",
                mutated(base(), "scenario.corner", word_at(0, id("func"))),
            ),
            (
                "scenario.name",
                "the mode ss, which the constraints do not have",
                mutated(base(), "scenario.mode", word_at(0, id("ss"))),
            ),
            (
                "scenario.mode",
                "has a value that is not allowed",
                mutated(base(), "scenario.mode", word_at(0, 99_999)),
            ),
        ];
        expect_physical_error(cases, |_| db.high_water());
    }

    #[test]
    fn dead_rows_keep_any_library_reference() {
        let tmp = dir();
        let (db, _) = libs_db(tmp.path());
        let snap = db.snapshot();
        let secs = design_sections(&snap.design, db.names_column()).unwrap();
        let secs = mutated(secs, "insts.alive", bytes_at(0, vec![0]));
        let secs = mutated(secs, "insts.master", word_at(4, 99));
        let secs = mutated(secs, "tracks.alive", bytes_at(0, vec![0]));
        let secs = mutated(secs, "tracks.layer", word_at(0, 99));
        let path = tmp.path().join("dead.sccp");
        let written =
            write_sections(&secs, hash(), "t", FactSet::new(), db.high_water(), &path).unwrap();
        assert!(read_owned(&written.file, &SectionRegistry::core()).is_ok());
    }
}
