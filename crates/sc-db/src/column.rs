//! A chunked copy-on-write column.

use std::borrow::Cow;
use std::sync::{Arc, OnceLock};

use thiserror::Error;

/// Errors from chunk-level column operations.
#[derive(Debug, Clone, PartialEq, Eq, Error)]
pub enum ColumnError {
    /// The chunk index is past the last chunk.
    #[error("chunk {index} is out of range")]
    ChunkOutOfRange {
        /// The requested chunk index.
        index: usize,
    },
    /// The new chunk data does not have the length of the chunk it replaces.
    #[error("chunk length mismatch: expected {expected}, got {got}")]
    ChunkLength {
        /// Length of the existing chunk.
        expected: usize,
        /// Length of the supplied data.
        got: usize,
    },
    /// The chunks hold more than `u32::MAX` rows in all.
    #[error("column would have {rows} rows, more than u32::MAX")]
    TooManyRows {
        /// The total row count.
        rows: usize,
    },
}

/// The unit number of chunk `chunk` of column `column`: the column in the upper 16 bits and
/// the chunk in the lower 16. A column of the default chunk size has at most 65 536 chunks.
///
/// # Panics
///
/// In a debug build, when `chunk` does not fit 16 bits.
#[must_use]
pub fn unit(column: u16, chunk: usize) -> u32 {
    debug_assert!(chunk <= 0xFFFF, "chunk {chunk} does not fit a unit");
    (u32::from(column) << 16) | u32::try_from(chunk & 0xFFFF).unwrap_or(0xFFFF)
}

/// The column and the chunk of a unit made by [`unit()`].
#[must_use]
pub fn unit_parts(unit: u32) -> (u16, usize) {
    (
        u16::try_from(unit >> 16).unwrap_or(u16::MAX),
        (unit & 0xFFFF) as usize,
    )
}

/// Where the rows of the chunks of a column come from when they are not in memory: an open
/// checkpoint, or a file a reader spills a large table to. The rows of a chunk are read the
/// first time they are used and kept from then on.
pub trait ChunkSource<T>: Send + Sync {
    /// The rows of chunk `i`.
    fn rows(&self, i: usize) -> Vec<T>;

    /// The bytes of chunk `i` as the checkpoint section `section` stores them, when this
    /// source reads that section: a checkpoint written from a chunk that was never read copies
    /// them.
    fn bytes(&self, i: usize, section: &str) -> Option<Vec<u8>>;

    /// The whole section `section` of an open checkpoint, when this source reads it and a
    /// column of `len` rows holds all of it unread.
    fn stored(&self, section: &str, len: u32) -> Option<crate::checkpoint::reader::Stored> {
        let _ = (section, len);
        None
    }

    /// The section `section` of an open checkpoint when this source reads it, to copy some
    /// of its leading chunks.
    fn stored_chunks(&self, section: &str) -> Option<crate::checkpoint::reader::Stored> {
        let _ = section;
        None
    }

    /// The stored bytes of row `row` of chunk `i`, when the source can give them without
    /// reading the chunk.
    fn peek(&self, i: usize, row: usize) -> Option<&[u8]> {
        let _ = (i, row);
        None
    }

    /// Lets the pages that hold chunk `i` go: a pass over the column is done with it. The
    /// rows stay readable.
    fn let_go(&self, i: usize) {
        let _ = i;
    }

    /// Lets the pages that hold the chunks `run` go, as [`ChunkSource::let_go`] does for each
    /// of them, in as few steps as the source can: each one interrupts every thread of the
    /// process.
    fn let_go_run(&self, run: std::ops::Range<usize>) {
        for i in run {
            self.let_go(i);
        }
    }
}

/// The rows of one chunk: in memory, or read from a [`ChunkSource`] the first time they are
/// used. It reads as the vector of its rows.
pub struct Rows<T> {
    rows: OnceLock<Vec<T>>,
    source: Option<(Arc<dyn ChunkSource<T>>, usize)>,
}

impl<T> Rows<T> {
    /// Rows in memory.
    #[must_use]
    pub fn new(rows: Vec<T>) -> Self {
        Self {
            rows: OnceLock::from(rows),
            source: None,
        }
    }

    /// Chunk `i` of `source`, read when it is first used.
    #[must_use]
    pub fn lazy(source: Arc<dyn ChunkSource<T>>, i: usize) -> Self {
        Self {
            rows: OnceLock::new(),
            source: Some((source, i)),
        }
    }

    fn rows(&self) -> &Vec<T> {
        self.rows.get_or_init(|| match &self.source {
            Some((s, i)) => s.rows(*i),
            None => Vec::new(),
        })
    }

    /// The rows, read for this call only when they are not in memory.
    fn cold(&self) -> Cow<'_, [T]>
    where
        T: Clone,
    {
        match (self.rows.get(), &self.source) {
            (Some(rows), _) => Cow::Borrowed(rows),
            (None, Some((s, i))) => Cow::Owned(s.rows(*i)),
            (None, None) => Cow::Borrowed(&[]),
        }
    }

    /// The stored bytes of row `row`, when the chunk was never read.
    fn peek(&self, row: usize) -> Option<&[u8]> {
        if self.rows.get().is_some() {
            return None;
        }
        let (s, i) = self.source.as_ref()?;
        s.peek(*i, row)
    }

    /// Lets the stored pages of the chunk go, when it was never read.
    fn let_go(&self) {
        if self.rows.get().is_none()
            && let Some((s, i)) = &self.source
        {
            s.let_go(*i);
        }
    }

    /// The stored bytes of the chunk for `section`, when it was never read.
    fn bytes(&self, section: &str) -> Option<Vec<u8>> {
        if self.rows.get().is_some() {
            return None;
        }
        let (s, i) = self.source.as_ref()?;
        s.bytes(*i, section)
    }
}

impl<T: Clone> Clone for Rows<T> {
    fn clone(&self) -> Self {
        match self.rows.get() {
            Some(rows) => Self::new(rows.clone()),
            None => Self {
                rows: OnceLock::new(),
                source: self.source.clone(),
            },
        }
    }
}

impl<T: std::fmt::Debug> std::fmt::Debug for Rows<T> {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self.rows.get() {
            Some(rows) => rows.fmt(f),
            None => f.write_str("[not read]"),
        }
    }
}

impl<T> std::ops::Deref for Rows<T> {
    type Target = Vec<T>;

    fn deref(&self) -> &Vec<T> {
        self.rows()
    }
}

impl<T> std::ops::DerefMut for Rows<T> {
    fn deref_mut(&mut self) -> &mut Vec<T> {
        self.rows();
        self.source = None;
        match self.rows.get_mut() {
            Some(rows) => rows,
            None => unreachable!("the rows were read just above"),
        }
    }
}

type Chunk<T> = Arc<Rows<T>>;
type Node<T> = Arc<Vec<Chunk<T>>>;

/// The least spare rows of the copy of a shared chunk that is appended to
/// (`Column::for_append`).
const APPEND_ROOM: usize = 64;

/// A column of rows stored in chunks of `CHUNK` rows, grouped into directory nodes
/// of `FANOUT` chunks.
///
/// Cloning is one `Arc` clone. A write copies the top vector, one directory node and
/// one chunk, so snapshots share every untouched chunk.
#[derive(Debug)]
pub struct Column<T: Clone, const CHUNK: usize = 65_536, const FANOUT: usize = 1_024> {
    top: Arc<Vec<Node<T>>>,
    len: u32,
}

impl<T: Clone, const CHUNK: usize, const FANOUT: usize> Clone for Column<T, CHUNK, FANOUT> {
    fn clone(&self) -> Self {
        Self {
            top: Arc::clone(&self.top),
            len: self.len,
        }
    }
}

impl<T: Clone, const CHUNK: usize, const FANOUT: usize> Default for Column<T, CHUNK, FANOUT> {
    fn default() -> Self {
        Self::new()
    }
}

impl<T: Clone, const CHUNK: usize, const FANOUT: usize> Column<T, CHUNK, FANOUT> {
    /// Creates an empty column.
    #[must_use]
    pub fn new() -> Self {
        Self {
            top: Arc::new(Vec::new()),
            len: 0,
        }
    }

    // Charge just the directory path a mutation may change. Ignoring decreases
    // keeps the result conservative even when truncated allocations disappear.
    /// Number of rows.
    #[must_use]
    pub fn len(&self) -> u32 {
        self.len
    }

    /// True when the column has no rows.
    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.len == 0
    }

    /// Appends a row and returns its row number.
    ///
    /// # Panics
    ///
    /// Panics when the column already has `u32::MAX` rows.
    pub fn push(&mut self, v: T) -> u32 {
        let row = self.len;
        let Some(new_len) = row.checked_add(1) else {
            panic!("column is full: row numbers are limited to u32");
        };
        let top = Arc::make_mut(&mut self.top);
        if (row as usize).is_multiple_of(CHUNK) {
            // The last chunk is full (or there is none): start a new one.
            if top.last().is_none_or(|n| n.len() == FANOUT) {
                top.push(Arc::new(Vec::new()));
            }
            if let Some(node) = top.last_mut() {
                Arc::make_mut(node).push(Arc::new(Rows::new(Vec::new())));
            }
        }
        if let Some(node) = top.last_mut()
            && let Some(chunk) = Arc::make_mut(node).last_mut()
        {
            Self::for_append(chunk).push(v);
        }
        self.len = new_len;
        row
    }

    /// The rows of `chunk` to append to. A chunk that a clone shares is copied first, into a
    /// vector with room for a few more rows and not more (the room of the copy ends at the
    /// chunk): the copy of `Arc::make_mut` has no spare room, so the first row appended to it
    /// would double it, and a snapshot that keeps the chunk (each commit of the journal does)
    /// would hold twice its rows. A chunk that outgrows the room of its copy grows as a vector
    /// does, by doubling, so many appends in one transaction stay linear.
    fn for_append(chunk: &mut Chunk<T>) -> &mut Vec<T> {
        if Arc::get_mut(chunk).is_none() {
            let len = chunk.len();
            let room = (len / 16).max(APPEND_ROOM).min(CHUNK.saturating_sub(len));
            let mut copy = Vec::with_capacity(len + room);
            copy.extend_from_slice(chunk);
            *chunk = Arc::new(Rows::new(copy));
        }
        Arc::<Rows<T>>::make_mut(chunk)
    }

    /// Builds a column from whole chunks.
    ///
    /// # Errors
    ///
    /// [`ColumnError::ChunkLength`] when a chunk but the last does not have `CHUNK` rows,
    /// when the last has no rows or more than `CHUNK`. [`ColumnError::TooManyRows`] when
    /// there are more than `u32::MAX` rows in all.
    pub fn from_chunks(chunks: Vec<Vec<T>>) -> Result<Self, ColumnError> {
        let n = chunks.len();
        let mut total: usize = 0;
        for (i, c) in chunks.iter().enumerate() {
            let ok = if i + 1 == n {
                (1..=CHUNK).contains(&c.len())
            } else {
                c.len() == CHUNK
            };
            if !ok {
                return Err(ColumnError::ChunkLength {
                    expected: CHUNK,
                    got: c.len(),
                });
            }
            total += c.len();
        }
        let len = u32::try_from(total).map_err(|_| ColumnError::TooManyRows { rows: total })?;
        let mut top: Vec<Node<T>> = Vec::with_capacity(n.div_ceil(FANOUT));
        let mut node: Vec<Chunk<T>> = Vec::new();
        for c in chunks {
            if node.len() == FANOUT {
                top.push(Arc::new(std::mem::take(&mut node)));
            }
            node.push(Arc::new(Rows::new(c)));
        }
        if !node.is_empty() {
            top.push(Arc::new(node));
        }
        Ok(Self {
            top: Arc::new(top),
            len,
        })
    }

    /// A column of `len` rows whose chunks `source` reads when they are first used.
    #[must_use]
    pub fn lazy(len: u32, source: &Arc<dyn ChunkSource<T>>) -> Self {
        let n = (len as usize).div_ceil(CHUNK);
        let mut top: Vec<Node<T>> = Vec::with_capacity(n.div_ceil(FANOUT));
        let mut node: Vec<Chunk<T>> = Vec::new();
        for i in 0..n {
            if node.len() == FANOUT {
                top.push(Arc::new(std::mem::take(&mut node)));
            }
            node.push(Arc::new(Rows::lazy(Arc::clone(source), i)));
        }
        if !node.is_empty() {
            top.push(Arc::new(node));
        }
        Self {
            top: Arc::new(top),
            len,
        }
    }

    /// The bytes of chunk `i` as the checkpoint section `section` stores them, when the chunk
    /// was read from such a section and has not been read since: writing them again needs no
    /// rows in memory.
    #[must_use]
    pub fn chunk_bytes(&self, i: usize, section: &str) -> Option<Vec<u8>> {
        if i >= self.chunk_count() {
            return None;
        }
        self.top[i / FANOUT][i % FANOUT].bytes(section)
    }

    /// The section `section` of an open checkpoint that holds every row of the column, when
    /// no chunk was read or changed since the column was read from it: a writer copies it.
    ///
    /// When only the leading chunks are such, and at least one later chunk is not, the
    /// result covers those leading chunks ([`Stored::prefix`]): a writer copies them and
    /// writes the rest.
    ///
    /// [`Stored::prefix`]: crate::checkpoint::reader::Stored
    #[must_use]
    pub fn stored(&self, section: &str) -> Option<crate::checkpoint::reader::Stored> {
        let mut first: Option<&Arc<dyn ChunkSource<T>>> = None;
        let mut lead = 0;
        for (k, c) in self.top.iter().flat_map(|n| n.iter()).enumerate() {
            let same = match (&c.source, first) {
                (Some((s, i)), f) if c.rows.get().is_none() && *i == k => {
                    f.is_none_or(|f| std::ptr::addr_eq(Arc::as_ptr(f), Arc::as_ptr(s)))
                }
                _ => false,
            };
            if !same {
                break;
            }
            if let Some((s, _)) = &c.source {
                first = Some(s);
            }
            lead = k + 1;
        }
        let source = first?;
        if lead == self.chunk_count() {
            source.stored(section, self.len)
        } else {
            source.stored_chunks(section).map(|s| s.prefix(lead))
        }
    }

    /// Lets the stored pages of chunk `i` go when it was never read: a pass over the column
    /// in order is done with it ([`ChunkSource::let_go`]).
    pub fn let_go(&self, i: usize) {
        if i < self.chunk_count() {
            self.top[i / FANOUT][i % FANOUT].let_go();
        }
    }

    /// Lets the stored pages of the chunks `run` that were never read go: each run of
    /// consecutive chunks of one source in one step ([`ChunkSource::let_go_run`]).
    pub fn let_go_run(&self, run: std::ops::Range<usize>) {
        let end = run.end.min(self.chunk_count());
        let unread = |i: usize| {
            let c = &self.top[i / FANOUT][i % FANOUT];
            match (&c.source, c.rows.get()) {
                (Some((s, k)), None) => Some((s, *k)),
                _ => None,
            }
        };
        let mut i = run.start;
        while i < end {
            let Some((s, k)) = unread(i) else {
                i += 1;
                continue;
            };
            let mut j = i + 1;
            while j < end && unread(j).is_some_and(|(t, m)| Arc::ptr_eq(s, t) && m == k + (j - i)) {
                j += 1;
            }
            s.let_go_run(k..k + (j - i));
            i = j;
        }
    }

    /// The column of the chunks of `self` from chunk `k` on.
    #[must_use]
    pub fn from_chunk(&self, k: usize) -> Self {
        let mut top: Vec<Node<T>> = Vec::new();
        let mut node: Vec<Chunk<T>> = Vec::new();
        for c in self.top.iter().flat_map(|n| n.iter()).skip(k) {
            if node.len() == FANOUT {
                top.push(Arc::new(std::mem::take(&mut node)));
            }
            node.push(Arc::clone(c));
        }
        if !node.is_empty() {
            top.push(Arc::new(node));
        }
        let skipped = u32::try_from(k.saturating_mul(CHUNK)).unwrap_or(u32::MAX);
        Self {
            top: Arc::new(top),
            len: self.len.saturating_sub(skipped),
        }
    }

    /// The number of leading chunks that came from a [`ChunkSource`], read since or not.
    #[must_use]
    pub fn lazy_lead(&self) -> usize {
        self.top
            .iter()
            .flat_map(|n| n.iter())
            .take_while(|c| c.source.is_some())
            .count()
    }

    /// The column of the first `k` chunks of `self`, which are full, followed by the chunks
    /// of `tail`.
    ///
    /// # Panics
    /// When `self` has fewer than `k` full chunks.
    #[must_use]
    pub fn spliced(&self, k: usize, tail: &Column<T, CHUNK, FANOUT>) -> Self {
        assert!(k * CHUNK <= self.len as usize, "{k} chunks are not full");
        let chunks = self.top.iter().flat_map(|n| n.iter()).take(k);
        let rest = tail.top.iter().flat_map(|n| n.iter());
        let mut top: Vec<Node<T>> = Vec::new();
        let mut node: Vec<Chunk<T>> = Vec::new();
        for c in chunks.chain(rest) {
            if node.len() == FANOUT {
                top.push(Arc::new(std::mem::take(&mut node)));
            }
            node.push(Arc::clone(c));
        }
        if !node.is_empty() {
            top.push(Arc::new(node));
        }
        let len = u32::try_from(k * CHUNK).unwrap_or(u32::MAX) + tail.len;
        Self {
            top: Arc::new(top),
            len,
        }
    }

    /// The rows of chunk `i`. A chunk that is not in memory is read for this call only and
    /// stays as it was, so a pass over a whole column read lazily keeps none of it.
    ///
    /// # Panics
    /// When `i` is not below [`Column::chunk_count`].
    #[must_use]
    pub fn cold_chunk(&self, i: usize) -> Cow<'_, [T]> {
        self.top[i / FANOUT][i % FANOUT].cold()
    }

    /// A reader of the rows that holds at most `keep` chunks it read: a pass over a column read
    /// lazily keeps none of it, as with [`Column::cold_chunk`].
    #[must_use]
    pub fn cold(&self, keep: usize) -> Cold<'_, T, CHUNK, FANOUT> {
        Cold {
            column: self,
            held: Vec::with_capacity(keep.max(1)),
            keep: keep.max(1),
        }
    }

    /// The row of element `j` of chunk `k`.
    #[must_use]
    pub fn row_of(k: usize, j: usize) -> u32 {
        u32::try_from(k * CHUNK + j).unwrap_or(u32::MAX)
    }

    /// The stored bytes of `row` when its chunk was read lazily and has not been read yet.
    #[must_use]
    pub fn peek(&self, row: u32) -> Option<&[u8]> {
        if row >= self.len {
            return None;
        }
        let i = row as usize / CHUNK;
        self.top[i / FANOUT][i % FANOUT].peek(row as usize % CHUNK)
    }

    /// How many chunks hold their rows in memory.
    #[cfg(test)]
    pub(crate) fn chunks_in_memory(&self) -> usize {
        self.top
            .iter()
            .flat_map(|n| n.iter())
            .filter(|c| c.rows.get().is_some())
            .count()
    }

    /// Returns the value at `row`.
    ///
    /// # Panics
    ///
    /// Panics when `row` is past the end.
    #[must_use]
    pub fn get(&self, row: u32) -> &T {
        assert!(row < self.len, "row {row} out of range (len {})", self.len);
        let r = row as usize;
        let c = r / CHUNK;
        &self.top[c / FANOUT][c % FANOUT][r % CHUNK]
    }

    /// Overwrites the value at `row`.
    ///
    /// # Panics
    ///
    /// Panics when `row` is past the end.
    pub fn set(&mut self, row: u32, v: T) {
        assert!(row < self.len, "row {row} out of range (len {})", self.len);
        let r = row as usize;
        let c = r / CHUNK;
        let node = &mut Arc::make_mut(&mut self.top)[c / FANOUT];
        let chunk = &mut Arc::make_mut(node)[c % FANOUT];
        Arc::make_mut(chunk)[r % CHUNK] = v;
    }

    /// Rows per chunk.
    pub const CHUNK_ROWS: usize = CHUNK;

    /// Calls `f(i, rows)` for each chunk `i` of `chunks` (ascending, no repeats) with the rows of
    /// the chunk to change. Only these chunks are made unique (a chunk that a clone shares is
    /// copied first, the directory path to it too); every other chunk stays the allocation it
    /// was, so a clone and the changed units still see exactly the chunks that were written.
    ///
    /// # Panics
    ///
    /// Panics when a chunk is past the last one or `chunks` is not ascending.
    pub fn chunks_mut(&mut self, chunks: &[usize], mut f: impl FnMut(usize, &mut [T])) {
        assert!(
            chunks.windows(2).all(|w| w[0] < w[1]),
            "the chunks are ascending and distinct"
        );
        let n = self.chunk_count();
        let top = Arc::make_mut(&mut self.top);
        for &i in chunks {
            assert!(i < n, "chunk {i} out of range ({n} chunks)");
            let node = &mut top[i / FANOUT];
            let chunk = &mut Arc::make_mut(node)[i % FANOUT];
            let rows: &mut Vec<T> = Arc::<Rows<T>>::make_mut(chunk);
            f(i, rows.as_mut_slice());
        }
    }

    /// The handles of the chunks in `chunks` (ascending, no repeats), in that order, for a caller
    /// that writes them from parallel tasks: the top vector and the directory nodes that hold them
    /// are made unique here, serially (O(chunks / FANOUT) copies of at most `FANOUT` pointers each,
    /// and only for the nodes that hold a named chunk), and a task then calls `Arc::make_mut` on its
    /// own handle, so a chunk that a clone shares is copied inside the task and every other chunk
    /// stays the allocation it was.
    ///
    /// # Panics
    ///
    /// Panics when a chunk is past the last one or `chunks` is not ascending.
    pub fn unique_chunks(&mut self, chunks: &[usize]) -> Vec<&mut Chunk<T>> {
        assert!(
            chunks.windows(2).all(|w| w[0] < w[1]),
            "the chunks are ascending and distinct"
        );
        let n = self.chunk_count();
        if let Some(&last) = chunks.last() {
            assert!(last < n, "chunk {last} out of range ({n} chunks)");
        }
        let mut out: Vec<&mut Chunk<T>> = Vec::with_capacity(chunks.len());
        if chunks.is_empty() {
            return out;
        }
        let top = Arc::make_mut(&mut self.top);
        let mut next = 0;
        for (ni, node) in top.iter_mut().enumerate() {
            if next == chunks.len() {
                break;
            }
            if chunks[next] / FANOUT != ni {
                continue;
            }
            for (ci, chunk) in Arc::make_mut(node).iter_mut().enumerate() {
                if next < chunks.len() && chunks[next] == ni * FANOUT + ci {
                    out.push(chunk);
                    next += 1;
                }
            }
        }
        out
    }

    fn next_len(len: u32) -> u32 {
        let Some(n) = len.checked_add(1) else {
            panic!("column is full: row numbers are limited to u32");
        };
        n
    }

    /// Appends the rows of `rows` and returns the number of the first one. The last chunk is
    /// filled, then whole chunks are added; each chunk is made unique once. The column stays
    /// below `u32::MAX` rows.
    ///
    /// # Panics
    ///
    /// Panics when the column would have more than `u32::MAX` rows.
    pub fn extend(&mut self, rows: impl IntoIterator<Item = T>) -> u32 {
        let first = self.len;
        let mut rows = rows.into_iter();
        let mut len = self.len;
        let top = Arc::make_mut(&mut self.top);
        loop {
            let at = len as usize % CHUNK;
            if at == 0 {
                // the last chunk is full (or there is none): start a new one when a row comes
                let Some(v) = rows.next() else { break };
                if top.last().is_none_or(|n| n.len() == FANOUT) {
                    top.push(Arc::new(Vec::new()));
                }
                if let Some(node) = top.last_mut() {
                    let mut c = Vec::with_capacity(CHUNK.min(1 << 16));
                    c.push(v);
                    Arc::make_mut(node).push(Arc::new(Rows::new(c)));
                }
                len = Self::next_len(len);
                continue;
            }
            let Some(node) = top.last_mut() else { break };
            let Some(chunk) = Arc::make_mut(node).last_mut() else {
                break;
            };
            let chunk = Self::for_append(chunk);
            while chunk.len() < CHUNK {
                let Some(v) = rows.next() else {
                    self.len = len;
                    return first;
                };
                chunk.push(v);
                len = Self::next_len(len);
            }
        }
        self.len = len;
        first
    }

    /// Iterates over all rows in order.
    pub fn iter(&self) -> impl Iterator<Item = &T> {
        self.top
            .iter()
            .flat_map(|n| n.iter())
            .flat_map(|c| c.iter())
    }

    /// Returns chunk `i` as a slice.
    ///
    /// # Panics
    ///
    /// Panics when `i >= chunk_count()`.
    #[must_use]
    pub fn chunk(&self, i: usize) -> &[T] {
        &self.top[i / FANOUT][i % FANOUT]
    }

    /// Number of chunks.
    #[must_use]
    pub fn chunk_count(&self) -> usize {
        (self.len as usize).div_ceil(CHUNK)
    }

    /// Replaces chunk `i` and returns the old data.
    ///
    /// # Errors
    ///
    /// [`ColumnError::ChunkOutOfRange`] when `i` is past the last chunk, and
    /// [`ColumnError::ChunkLength`] when `data` does not have the old chunk's length.
    #[cfg(test)]
    pub(crate) fn replace_chunk(
        &mut self,
        i: usize,
        data: Chunk<T>,
    ) -> Result<Chunk<T>, ColumnError> {
        if i >= self.chunk_count() {
            return Err(ColumnError::ChunkOutOfRange { index: i });
        }
        let expected = self.chunk(i).len();
        if data.len() != expected {
            return Err(ColumnError::ChunkLength {
                expected,
                got: data.len(),
            });
        }
        let node = &mut Arc::make_mut(&mut self.top)[i / FANOUT];
        let slot = &mut Arc::make_mut(node)[i % FANOUT];
        let old = std::mem::replace(slot, data);
        Ok(old)
    }

    /// Shortens the column to `len` rows. Does nothing when `len` is not smaller.
    /// Chunks that stay whole remain shared with clones.
    pub fn truncate(&mut self, len: u32) {
        if len >= self.len {
            return;
        }
        let chunks = (len as usize).div_ceil(CHUNK);
        let nodes = chunks.div_ceil(FANOUT);
        let top = Arc::make_mut(&mut self.top);
        top.truncate(nodes);
        if let Some(node) = top.last_mut() {
            let in_last = chunks - (nodes - 1) * FANOUT;
            if node.len() > in_last {
                Arc::make_mut(node).truncate(in_last);
            }
            let tail = len as usize - (chunks - 1) * CHUNK;
            if let Some(chunk) = Arc::make_mut(node).last_mut()
                && chunk.len() > tail
            {
                Arc::make_mut(chunk).truncate(tail);
            }
        }
        self.len = len;
    }

    /// The chunks of `self` that are not the same allocation as the chunk of `since`, in
    /// ascending order: a chunk past the end of either column counts as changed.
    ///
    /// A chunk that is the same allocation holds the same rows. The converse does not hold: a
    /// chunk that was written is a copy only while `since` still shares it, so `since` must be
    /// a clone taken before the edits (the write of a shared chunk copies it, and the copy is
    /// what this finds). Writing a row to its old value also counts as a change.
    #[must_use]
    pub fn changed_chunks(&self, since: &Self) -> Vec<usize> {
        let mut out = Vec::new();
        if Arc::ptr_eq(&self.top, &since.top) {
            return out;
        }
        let n = self.chunk_count().max(since.chunk_count());
        let mut i = 0;
        while i < n {
            let node = i / FANOUT;
            // Whole directory node shared: skip its chunks at once.
            if let (Some(a), Some(b)) = (self.top.get(node), since.top.get(node))
                && Arc::ptr_eq(a, b)
                && i % FANOUT == 0
                && (node + 1) * FANOUT <= n.min(self.chunk_count()).min(since.chunk_count())
            {
                i += FANOUT;
                continue;
            }
            if !self.shares_chunk_with(since, i) {
                out.push(i);
            }
            i += 1;
        }
        out
    }

    /// Appends the units of the chunks that [`Column::changed_chunks`] finds to `out`: the
    /// unit of chunk `i` of the column numbered `column` (the owner numbers its columns) is
    /// `column << 16 | i`, see [`unit()`].
    pub fn push_changed_units(&self, since: &Self, column: u16, out: &mut Vec<u32>) {
        out.extend(
            self.changed_chunks(since)
                .into_iter()
                .map(|i| unit(column, i)),
        );
    }

    /// True when chunk `i` is the same allocation in `self` and `other`.
    ///
    /// Returns false when either column has no chunk `i`.
    #[must_use]
    pub fn shares_chunk_with(&self, other: &Self, i: usize) -> bool {
        if i >= self.chunk_count() || i >= other.chunk_count() {
            return false;
        }
        Arc::ptr_eq(
            &self.top[i / FANOUT][i % FANOUT],
            &other.top[i / FANOUT][i % FANOUT],
        )
    }
}

impl<T: Clone + PartialEq, const CHUNK: usize, const FANOUT: usize> Column<T, CHUNK, FANOUT> {
    /// Writes `edits` (row, value; ascending rows, no repeats) and returns how many rows
    /// changed. A row that already holds its value is not written, and a chunk with no changed
    /// row is not made unique: the chunks a clone shares stay shared unless a value in them
    /// differs.
    ///
    /// # Panics
    ///
    /// Panics when a row is past the end or the rows are not ascending.
    pub fn set_sorted(&mut self, edits: &[(u32, T)]) -> usize {
        assert!(
            edits.windows(2).all(|w| w[0].0 < w[1].0),
            "the rows are ascending and distinct"
        );
        let mut chunks: Vec<usize> = Vec::new();
        let mut changed = 0;
        for (row, v) in edits {
            if self.get(*row) != v {
                changed += 1;
                let c = *row as usize / CHUNK;
                if chunks.last() != Some(&c) {
                    chunks.push(c);
                }
            }
        }
        let mut next = 0;
        self.chunks_mut(&chunks, |c, rows| {
            while next < edits.len() && edits[next].0 as usize / CHUNK < c {
                next += 1;
            }
            while next < edits.len() && edits[next].0 as usize / CHUNK == c {
                let (row, v) = &edits[next];
                let slot = &mut rows[*row as usize % CHUNK];
                if slot != v {
                    *slot = v.clone();
                }
                next += 1;
            }
        });
        changed
    }
}

/// Reads the rows of a column through the last few chunks it used ([`Column::cold`]). A chunk
/// that is not in memory is read for the reader only and let go when it is the least recently
/// used of more than `keep`; a chunk in memory is borrowed.
pub struct Cold<'a, T: Clone, const CHUNK: usize = 65_536, const FANOUT: usize = 1_024> {
    column: &'a Column<T, CHUNK, FANOUT>,
    /// The chunks and their rows, the one used last at the end.
    held: Vec<(usize, Cow<'a, [T]>)>,
    keep: usize,
}

impl<T: Clone, const CHUNK: usize, const FANOUT: usize> Cold<'_, T, CHUNK, FANOUT> {
    /// Returns the value at `row`.
    ///
    /// # Panics
    ///
    /// Panics when `row` is past the end.
    pub fn get(&mut self, row: u32) -> &T {
        let column = self.column;
        assert!(
            row < column.len,
            "row {row} out of range (len {})",
            column.len
        );
        let r = row as usize;
        let c = r / CHUNK;
        if self.held.last().is_none_or(|h| h.0 != c) {
            if let Some(at) = self.held.iter().position(|h| h.0 == c) {
                let h = self.held.remove(at);
                self.held.push(h);
            } else {
                if self.held.len() == self.keep {
                    self.held.remove(0);
                }
                self.held.push((c, column.cold_chunk(c)));
            }
        }
        let rows = &self.held[self.held.len() - 1].1;
        &rows[r % CHUNK]
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use proptest::prelude::*;

    /// Chunks of the rows `0..`, counting how often a chunk is read.
    struct Counted(std::sync::atomic::AtomicUsize);

    impl ChunkSource<u32> for Counted {
        fn rows(&self, i: usize) -> Vec<u32> {
            self.0.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
            let from = u32::try_from(i * 4).unwrap();
            (from..from + 4).collect()
        }

        fn bytes(&self, _: usize, _: &str) -> Option<Vec<u8>> {
            None
        }
    }

    #[test]
    fn a_cold_reader_reads_the_rows_and_keeps_none_of_a_lazy_column() {
        let counted = Arc::new(Counted(std::sync::atomic::AtomicUsize::new(0)));
        let source: Arc<dyn ChunkSource<u32>> = counted.clone();
        let a: Column<u32, 4, 2> = Column::lazy(20, &source);
        let mut cold = a.cold(2);
        let rows: Vec<u32> = (0..20).map(|r| *cold.get(r)).collect();
        assert_eq!(rows, (0..20).collect::<Vec<_>>());
        drop(cold);
        assert_eq!(a.chunks_in_memory(), 0);
        let reads = |c: &Counted| c.0.load(std::sync::atomic::Ordering::Relaxed);
        assert_eq!(reads(&counted), 5);
        // Two chunks are held: going back to the one before costs no read, the third does.
        let mut cold = a.cold(2);
        for r in [0, 5, 1, 6, 9, 0] {
            assert_eq!(*cold.get(r), r);
        }
        assert_eq!(reads(&counted), 5 + 4);
        // A chunk in memory is borrowed, not read again.
        assert_eq!(*a.get(13), 13);
        let before = reads(&counted);
        assert_eq!(*a.cold(1).get(14), 14);
        assert_eq!(reads(&counted), before);
    }

    /// Chunks of the rows `0..`, keeping the runs of chunks it is told to let go.
    #[derive(Default)]
    struct Runs(std::sync::Mutex<Vec<std::ops::Range<usize>>>);

    impl ChunkSource<u32> for Runs {
        fn rows(&self, i: usize) -> Vec<u32> {
            let from = u32::try_from(i * 4).unwrap();
            (from..from + 4).collect()
        }

        fn bytes(&self, _: usize, _: &str) -> Option<Vec<u8>> {
            None
        }

        fn let_go_run(&self, run: std::ops::Range<usize>) {
            self.0.lock().unwrap().push(run);
        }
    }

    #[test]
    fn the_unread_chunks_of_a_source_are_let_go_a_run_at_a_time() {
        let runs = Arc::new(Runs::default());
        let source: Arc<dyn ChunkSource<u32>> = runs.clone();
        let a: Column<u32, 4, 2> = Column::lazy(30, &source);
        // A chunk that was read holds its rows and splits the run.
        assert_eq!(*a.get(13), 13);
        a.let_go_run(1..7);
        // The column ends at chunk 8: the run stops there.
        a.let_go_run(6..20);
        assert_eq!(*runs.0.lock().unwrap(), vec![1..3, 4..7, 6..8]);
        // So does a chunk that was written.
        let mut b = a.clone();
        b.set(9, 0);
        runs.0.lock().unwrap().clear();
        b.let_go_run(0..8);
        assert_eq!(*runs.0.lock().unwrap(), vec![0..2, 4..8]);
    }

    #[test]
    fn chunks_mut_makes_only_the_named_chunks_unique() {
        let mut a: Column<u32, 4, 2> = Column::new();
        for i in 0..20u32 {
            a.push(i);
        }
        let since = a.clone();
        a.chunks_mut(&[1, 4], |c, rows| rows[0] = 100 + u32::try_from(c).unwrap());
        assert_eq!(*a.get(4), 101);
        assert_eq!(*a.get(16), 104);
        assert_eq!(*since.get(4), 4);
        assert_eq!(a.changed_chunks(&since), vec![1, 4]);
    }

    #[test]
    fn unique_chunks_hands_out_the_named_chunks_and_copies_only_when_written() {
        let mut a: Column<u32, 4, 2> = Column::new();
        for i in 0..40u32 {
            a.push(i);
        }
        let since = a.clone();
        {
            let mut hs = a.unique_chunks(&[1, 4, 9]);
            assert_eq!(hs.len(), 3);
            // nothing is copied until a task calls make_mut: the chunks are still shared
            for h in &mut hs {
                assert_eq!(Arc::strong_count(&**h), 2);
            }
            Arc::make_mut(hs[1])[0] = 400;
        }
        assert_eq!(*a.get(16), 400);
        assert_eq!(*since.get(16), 16);
        // only the chunk that was written is another allocation
        assert_eq!(a.changed_chunks(&since), vec![4]);
        assert_eq!(a.unique_chunks(&[]).len(), 0);
    }

    #[test]
    #[should_panic(expected = "out of range")]
    fn unique_chunks_refuses_a_chunk_past_the_end() {
        let mut a: Column<u32, 4, 2> = Column::new();
        a.push(1);
        let _ = a.unique_chunks(&[1]);
    }

    #[test]
    #[should_panic(expected = "ascending")]
    fn chunks_mut_refuses_unordered_chunks() {
        let mut a: Column<u32, 4, 2> = Column::new();
        for i in 0..20u32 {
            a.push(i);
        }
        a.chunks_mut(&[3, 1], |_, _| {});
    }

    #[test]
    fn set_sorted_skips_equal_values_and_untouched_chunks() {
        let mut a: Column<u32, 4, 2> = Column::new();
        for i in 0..20u32 {
            a.push(i);
        }
        let since = a.clone();
        // row 5 keeps its value, rows 9 and 10 (chunk 2) and 17 (chunk 4) change
        let n = a.set_sorted(&[(5, 5), (9, 90), (10, 100), (17, 170)]);
        assert_eq!(n, 3);
        assert_eq!(a.changed_chunks(&since), vec![2, 4]);
        assert_eq!((*a.get(9), *a.get(10), *a.get(17)), (90, 100, 170));
        assert_eq!(*a.get(5), 5);
    }

    #[test]
    fn extend_matches_push_across_chunk_and_node_edges() {
        for start in [0u32, 3, 4, 7, 8] {
            for count in [0u32, 1, 4, 5, 13] {
                let mut a: Column<u32, 4, 2> = Column::new();
                let mut b: Column<u32, 4, 2> = Column::new();
                for i in 0..start {
                    a.push(i);
                    b.push(i);
                }
                let first = a.extend(start..start + count);
                for i in start..start + count {
                    b.push(i);
                }
                assert_eq!(first, start);
                assert_eq!(a.len(), b.len());
                assert!(a.iter().eq(b.iter()), "start {start} count {count}");
                assert_eq!(a.chunk_count(), b.chunk_count());
            }
        }
    }

    #[test]
    fn extend_leaves_full_chunks_of_a_clone_shared() {
        let mut a: Column<u32, 4, 2> = Column::new();
        for i in 0..8u32 {
            a.push(i);
        }
        let since = a.clone();
        a.extend(8..10);
        assert!(a.shares_chunk_with(&since, 0) && a.shares_chunk_with(&since, 1));
        assert_eq!(a.changed_chunks(&since), vec![2]);
    }

    /// A snapshot keeps the chunk a commit appended to, so the copy must not hold twice its
    /// rows: the room is a sixteenth of the rows (at least `APPEND_ROOM`), never past the chunk.
    #[test]
    fn an_append_to_a_shared_chunk_copies_it_with_bounded_room() {
        let mut a: Column<u32> = Column::new();
        a.extend(0..10_000);
        let since = a.clone();
        a.push(7);
        assert_eq!(a.top[0][0].capacity(), 10_000 + 10_000 / 16);
        assert_eq!(since.top[0][0].len(), 10_000);
        let since = a.clone();
        a.extend(0..3);
        assert_eq!(a.top[0][0].capacity(), 10_001 + 10_001 / 16);
        assert_eq!((a.len(), since.len()), (10_004, 10_001));
        // A small chunk gets the least room, and no room past the end of the chunk.
        let mut b: Column<u32> = Column::new();
        b.extend(0..10);
        let _since = b.clone();
        b.push(1);
        assert_eq!(b.top[0][0].capacity(), 10 + APPEND_ROOM);
        let mut c: Column<u32, 8, 2> = Column::new();
        c.extend(0..7);
        let _since = c.clone();
        c.push(1);
        assert_eq!(c.top[0][0].capacity(), 8);
        // A chunk that no clone shares is appended to in place.
        let mut d: Column<u32> = Column::new();
        d.extend(0..100);
        let (at, room) = (d.top[0][0].as_ptr(), d.top[0][0].capacity());
        assert!(room > 100);
        d.push(1);
        assert_eq!((d.top[0][0].as_ptr(), d.top[0][0].capacity()), (at, room));
    }

    #[test]
    fn push_get_across_chunks() {
        let mut c: Column<u32> = Column::new();
        for i in 0..200_000u32 {
            assert_eq!(c.push(i), i);
        }
        for i in [0, 65_535, 65_536, 199_999] {
            assert_eq!(*c.get(i), i);
        }
        assert_eq!(c.chunk_count(), 4);
        assert_eq!(c.len(), 200_000);
        assert_eq!(c.iter().count(), 200_000);
    }

    #[test]
    fn clone_then_set_copies_one_chunk() {
        let mut a: Column<u32> = Column::new();
        for i in 0..200_000u32 {
            a.push(i);
        }
        let mut b = a.clone();
        b.set(70_000, 7);
        assert_eq!(*a.get(70_000), 70_000);
        assert_eq!(*b.get(70_000), 7);
        for (i, shared) in [(0, true), (1, false), (2, true), (3, true)] {
            assert_eq!(a.shares_chunk_with(&b, i), shared, "chunk {i}");
        }
    }

    #[test]
    fn changed_chunks_names_written_chunks_and_growth() {
        let mut a: Column<u32, 4, 2> = Column::new();
        for i in 0..20u32 {
            a.push(i);
        }
        let since = a.clone();
        assert_eq!(a.changed_chunks(&since), Vec::<usize>::new());
        a.set(5, 99); // chunk 1
        a.set(17, 99); // chunk 4, another directory node
        assert_eq!(a.changed_chunks(&since), vec![1, 4]);
        a.push(20); // chunk 5 is new
        a.push(21);
        a.push(22);
        a.push(23);
        a.push(24); // chunk 6 is new
        assert_eq!(a.changed_chunks(&since), vec![1, 4, 5, 6]);
        let mut b = since.clone();
        b.truncate(6);
        assert_eq!(b.changed_chunks(&since), vec![1, 2, 3, 4]);
    }

    #[test]
    #[should_panic(expected = "column is full")]
    fn push_past_u32_max_panics() {
        let mut c: Column<(), 65_536, 1_024> = Column::new();
        c.len = u32::MAX;
        c.push(());
    }

    #[test]
    fn replace_chunk_checks_length() {
        let mut c: Column<u32, 4, 2> = Column::new();
        for i in 0..6u32 {
            c.push(i);
        }
        let rows = |v: Vec<u32>| Arc::new(Rows::new(v));
        let old = c.replace_chunk(0, rows(vec![9, 9, 9, 9])).unwrap();
        assert_eq!(**old, vec![0, 1, 2, 3]);
        assert_eq!(*c.get(2), 9);
        assert_eq!(
            c.replace_chunk(0, rows(vec![1])).err(),
            Some(ColumnError::ChunkLength {
                expected: 4,
                got: 1
            })
        );
        assert_eq!(
            c.replace_chunk(5, rows(vec![])).err(),
            Some(ColumnError::ChunkOutOfRange { index: 5 })
        );
    }

    #[test]
    fn from_chunks_checks_lengths() {
        let ok: Column<u32, 4, 2> =
            Column::from_chunks(vec![vec![0, 1, 2, 3], vec![4, 5, 6, 7], vec![8]]).unwrap();
        let mut pushed: Column<u32, 4, 2> = Column::new();
        for i in 0..9 {
            pushed.push(i);
        }
        assert_eq!(ok.len(), 9);
        assert_eq!(ok.chunk_count(), 3);
        assert!(ok.iter().eq(pushed.iter()));
        assert_eq!(*ok.get(8), 8);
        let empty: Column<u32, 4, 2> = Column::from_chunks(vec![]).unwrap();
        assert!(empty.is_empty());
        let full: Column<u32, 4, 2> = Column::from_chunks(vec![vec![0; 4]]).unwrap();
        assert_eq!(full.len(), 4);
        let bad = |chunks: Vec<Vec<u32>>, got: usize| {
            assert_eq!(
                Column::<u32, 4, 2>::from_chunks(chunks).err(),
                Some(ColumnError::ChunkLength { expected: 4, got })
            );
        };
        bad(vec![vec![0; 4], vec![0; 1], vec![0; 1]], 1);
        bad(vec![vec![0; 4], vec![]], 0);
        bad(vec![vec![0; 5]], 5);
        bad(vec![vec![]], 0);
    }

    #[test]
    fn from_chunks_rejects_too_many_rows() {
        let chunks: Vec<Vec<()>> = (0..65_536).map(|_| vec![(); 65_536]).collect();
        assert_eq!(
            Column::<()>::from_chunks(chunks).err(),
            Some(ColumnError::TooManyRows { rows: 1 << 32 })
        );
    }

    #[test]
    fn truncate_keeps_untouched_chunks_shared() {
        let mut a: Column<u32, 4, 2> = Column::new();
        for i in 0..20u32 {
            a.push(i);
        }
        let mut b = a.clone();
        b.truncate(9);
        assert_eq!(b.len(), 9);
        assert!(a.shares_chunk_with(&b, 0));
        assert!(a.shares_chunk_with(&b, 1));
        assert!(!a.shares_chunk_with(&b, 2));
        assert_eq!(a.len(), 20);
        b.truncate(0);
        assert!(b.is_empty());
        assert_eq!(b.chunk_count(), 0);
    }

    #[derive(Debug, Clone)]
    enum Op {
        Push(u32),
        Set(usize, u32),
        CloneMutate(bool, Vec<Op>),
        Truncate(usize),
    }

    fn simple_op() -> impl Strategy<Value = Op> {
        prop_oneof![
            10 => any::<u32>().prop_map(Op::Push),
            2 => (any::<usize>(), any::<u32>()).prop_map(|(i, v)| Op::Set(i, v)),
            1 => any::<usize>().prop_map(Op::Truncate),
        ]
    }

    fn op() -> impl Strategy<Value = Op> {
        prop_oneof![
            4 => simple_op(),
            1 => (any::<bool>(), proptest::collection::vec(simple_op(), 0..8))
                .prop_map(|(side, ops)| Op::CloneMutate(side, ops)),
        ]
    }

    type Col = Column<u32, 4, 2>;

    fn apply(col: &mut Col, model: &mut Vec<u32>, op: &Op) {
        match op {
            Op::Push(v) => {
                assert_eq!(col.push(*v) as usize, model.len());
                model.push(*v);
            }
            Op::Set(i, v) => {
                if !model.is_empty() {
                    let i = i % model.len();
                    col.set(u32::try_from(i).unwrap(), *v);
                    model[i] = *v;
                }
            }
            Op::Truncate(n) => {
                // Remove only a few rows so columns stay long.
                let n = model.len() - (n % 5).min(model.len());
                col.truncate(u32::try_from(n).unwrap());
                model.truncate(n);
            }
            Op::CloneMutate(..) => unreachable!("handled in run"),
        }
    }

    fn check(col: &Col, model: &[u32]) {
        assert_eq!(col.len() as usize, model.len());
        for (i, v) in model.iter().enumerate() {
            assert_eq!(col.get(u32::try_from(i).unwrap()), v);
        }
        assert!(col.iter().eq(model.iter()));
        assert_eq!(col.chunk_count(), model.len().div_ceil(4));
    }

    proptest! {
        #[test]
        fn small_column_matches_vec(rest in proptest::collection::vec(op(), 0..170)) {
            // 30 leading pushes guarantee 8 chunks and 4 directory nodes (4 rows per
            // chunk, 2 chunks per node), so chunk and directory boundaries are crossed.
            let ops: Vec<Op> = (0..30).map(Op::Push).chain(rest).collect();
            let mut col = Col::new();
            let mut model: Vec<u32> = Vec::new();
            for o in &ops {
                if let Op::CloneMutate(mutate_clone, inner) = o {
                    let mut other = col.clone();
                    let mut other_model = model.clone();
                    for i in inner {
                        if *mutate_clone {
                            apply(&mut other, &mut other_model, i);
                        } else {
                            apply(&mut col, &mut model, i);
                        }
                    }
                    check(&other, &other_model);
                } else {
                    apply(&mut col, &mut model, o);
                }
                check(&col, &model);
            }
        }
    }
}
