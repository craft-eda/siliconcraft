//! Columns written to a scratch file as they grow and read back a chunk at a time, so that a
//! reader can build a table larger than memory. A chunk that is never read is copied from the
//! file when a checkpoint is written.

use std::io::{self, Write};
use std::marker::PhantomData;
use std::path::Path;
use std::sync::Arc;

use bytemuck::Pod;
use craft_mmap::{Mapped, Spill};

use crate::checkpoint::CHUNK_ROWS;
use crate::column::{ChunkSource, Column};

/// The rows of a column as checkpoint section elements of type `P`, written to a scratch
/// file a chunk at a time.
#[derive(Debug)]
pub struct SpillColumn<P: Pod> {
    out: Spill,
    chunk: Vec<P>,
    len: u32,
}

impl<P: Pod> SpillColumn<P> {
    /// An empty column whose file is in `scratch`.
    ///
    /// # Errors
    /// Fails when the file cannot be made.
    pub fn new(scratch: &Path) -> io::Result<Self> {
        Ok(Self {
            out: Spill::new(scratch)?,
            chunk: Vec::with_capacity(CHUNK_ROWS as usize),
            len: 0,
        })
    }

    /// Adds a row.
    ///
    /// # Errors
    /// Fails when a full chunk cannot be written, or the column has 2^32 - 1 rows.
    pub fn push(&mut self, v: P) -> io::Result<()> {
        self.len = self
            .len
            .checked_add(1)
            .filter(|&n| n < u32::MAX)
            .ok_or_else(|| io::Error::other("a column holds fewer than 2^32 - 1 rows"))?;
        self.chunk.push(v);
        if self.chunk.len() == CHUNK_ROWS as usize {
            self.out.write_all(bytemuck::cast_slice(&self.chunk))?;
            self.chunk.clear();
        }
        Ok(())
    }

    /// The number of rows.
    #[must_use]
    pub fn len(&self) -> u32 {
        self.len
    }

    /// True when there are no rows.
    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.len == 0
    }

    /// The column, its rows `f` of the stored elements. Its chunks are read when they are
    /// first used; written to `section` of a checkpoint without being read, they are copied.
    /// `f` must be the inverse of how the checkpoint writes the column to `section`.
    ///
    /// # Errors
    /// Fails when the last chunk cannot be written or the file cannot be mapped.
    pub fn finish<T, F>(mut self, section: &str, f: F) -> io::Result<Column<T>>
    where
        T: Clone + Send + Sync + 'static,
        F: Fn(P) -> T + Send + Sync + 'static,
    {
        self.out.write_all(bytemuck::cast_slice(&self.chunk))?;
        let map = self.out.map()?;
        let source: Arc<dyn ChunkSource<T>> = Arc::new(Spilled {
            map,
            section: section.to_owned(),
            len: self.len,
            f,
            p: PhantomData,
        });
        Ok(Column::lazy(self.len, &source))
    }
}

/// The mapped file of a finished [`SpillColumn`].
struct Spilled<P, F> {
    map: Mapped,
    section: String,
    len: u32,
    f: F,
    p: PhantomData<fn() -> P>,
}

impl<P: Pod, F> Spilled<P, F> {
    fn range(&self, i: usize) -> std::ops::Range<usize> {
        let rows = CHUNK_ROWS as usize;
        let first = (i * rows).min(self.len as usize);
        let last = (first + rows).min(self.len as usize);
        first * size_of::<P>()..last * size_of::<P>()
    }
}

impl<P: Pod, T, F> ChunkSource<T> for Spilled<P, F>
where
    F: Fn(P) -> T + Send + Sync,
{
    fn rows(&self, i: usize) -> Vec<T> {
        let range = self.range(i);
        let bytes = &self.map.bytes()[range.clone()];
        let rows = bytes
            .chunks_exact(size_of::<P>())
            .map(|b| (self.f)(bytemuck::pod_read_unaligned(b)))
            .collect();
        // The pages only stay resident when the kernel refuses: nothing else changes.
        let _ = self.map.release(range);
        rows
    }

    fn bytes(&self, i: usize, section: &str) -> Option<Vec<u8>> {
        if section != self.section {
            return None;
        }
        let range = self.range(i);
        let bytes = self.map.bytes()[range.clone()].to_vec();
        let _ = self.map.release(range);
        Some(bytes)
    }
}

#[cfg(test)]
mod tests {
    use std::sync::Arc;

    use craft_api::fact::FactSet;
    use craft_core::id::NameId;

    use super::*;
    use crate::checkpoint::{CheckpointHash, write};
    use crate::db::{Db, HighWater};
    use crate::design::Design;
    use crate::tables::MasterRef;

    fn db(count: u32, x: Column<i32>) -> Db {
        let mut design = Design::new();
        let mut names = Column::new();
        names.push(Arc::<str>::from("top"));
        let top = design.modules.push(NameId::new(0));
        for _ in 0..count {
            design.insts.push(
                crate::ROOT_SCOPE,
                NameId::new(0),
                top,
                MasterRef::Module(top),
            );
        }
        design.insts.x = x;
        let hwm = HighWater {
            modules: 1,
            insts: count,
            ..HighWater::default()
        };
        Db::from_parts(design, names, hwm)
    }

    #[test]
    fn a_spilled_column_writes_the_checkpoint_a_column_in_memory_writes() {
        let tmp = tempfile::tempdir().unwrap();
        let count = 2 * CHUNK_ROWS + 5;
        let value = |i: u32| i32::try_from(i).unwrap() * 7 - 1000;
        let mut spill = SpillColumn::<i32>::new(tmp.path()).unwrap();
        let mut memory = Column::new();
        for i in 0..count {
            spill.push(value(i)).unwrap();
            memory.push(value(i));
        }
        assert_eq!(spill.len(), count);
        let spilled = spill.finish("insts.x", |v| v).unwrap();
        let (a, b) = (tmp.path().join("a"), tmp.path().join("b"));
        let hash = CheckpointHash::root(b"spill");
        write(&db(count, memory), hash, "t", FactSet::new(), &a).unwrap();
        let from_spill = db(count, spilled);
        write(&from_spill, hash, "t", FactSet::new(), &b).unwrap();
        assert_eq!(std::fs::read(&a).unwrap(), std::fs::read(&b).unwrap());
        let x = &from_spill.snapshot().design.insts.x;
        assert_eq!(x.chunks_in_memory(), 0);
        assert_eq!(*x.get(count - 1), value(count - 1));
        assert_eq!(*x.get(CHUNK_ROWS), value(CHUNK_ROWS));
        assert_eq!(x.chunks_in_memory(), 2);
    }

    #[test]
    fn an_empty_spilled_column_has_no_rows() {
        let tmp = tempfile::tempdir().unwrap();
        let spill = SpillColumn::<u32>::new(tmp.path()).unwrap();
        assert!(spill.is_empty());
        let c = spill.finish("insts.group", |v| v).unwrap();
        assert_eq!(c.len(), 0);
    }
}
