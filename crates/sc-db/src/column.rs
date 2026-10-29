//! A chunked copy-on-write column.

use std::sync::Arc;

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

type Chunk<T> = Arc<Vec<T>>;
type Node<T> = Arc<Vec<Chunk<T>>>;

/// A column of rows stored in chunks of `CHUNK` rows, grouped into directory nodes
/// of `FANOUT` chunks.
///
/// Cloning is one `Arc` clone. A write copies the top vector, one directory node and
/// one chunk, so snapshots share every untouched chunk.
#[derive(Debug)]
pub struct Column<T: Clone, const CHUNK: usize = 65_536, const FANOUT: usize = 1_024> {
    top: Arc<Vec<Node<T>>>,
    len: u32,
    retained: Result<usize, crate::accounting::AccountingError>,
}

impl<T: Clone, const CHUNK: usize, const FANOUT: usize> Clone for Column<T, CHUNK, FANOUT> {
    fn clone(&self) -> Self {
        Self {
            top: Arc::clone(&self.top),
            len: self.len,
            retained: self.retained.clone(),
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
            retained: Self::measure_empty(),
        }
    }

    fn measure_empty() -> Result<usize, crate::accounting::AccountingError> {
        let mut a = crate::accounting::Accounting::new(2);
        if !cfg!(sc_db_supported_layout) {
            return Err(crate::accounting::AccountingError::UnsupportedLayout);
        }
        a.arc::<Vec<Node<T>>>()?;
        Ok(a.bytes())
    }

    /// Cached allocation bound for the column's inline backing. Owned element allocations
    /// must be accounted separately.
    ///
    /// # Errors
    /// Returns an error if accounting is unavailable or overflows.
    pub fn cached_retained_size(&self) -> Result<usize, crate::accounting::AccountingError> {
        self.retained.clone()
    }

    fn refresh_retained(&mut self) {
        let mut a = crate::accounting::Accounting::new(usize::MAX);
        self.retained = self.account_retained(&mut a).map(|()| a.bytes());
    }

    // Charge just the directory path a mutation may change. Ignoring decreases
    // keeps the result conservative even when truncated allocations disappear.
    fn path_size(&self, chunk: usize) -> Result<usize, crate::accounting::AccountingError> {
        let mut a = crate::accounting::Accounting::new(6);
        a.arc::<Vec<Node<T>>>()?;
        a.vec(&self.top)?;
        if let Some(node) = self.top.get(chunk / FANOUT) {
            a.arc::<Vec<Chunk<T>>>()?;
            a.vec(node)?;
            if let Some(data) = node.get(chunk % FANOUT) {
                a.arc::<Vec<T>>()?;
                a.vec(data)?;
            }
        }
        Ok(a.bytes())
    }

    fn charge_growth(
        &mut self,
        before: Result<usize, crate::accounting::AccountingError>,
        chunk: usize,
    ) {
        self.retained = self.retained.clone().and_then(|total| {
            let before = before?;
            let after = self.path_size(chunk)?;
            total
                .checked_add(after.saturating_sub(before))
                .ok_or(crate::accounting::AccountingError::Overflow)
        });
    }

    /// Count directory and chunk allocations, including unused vector capacity.
    /// Elements with owned allocations must be counted separately.
    ///
    /// # Errors
    /// Returns an error on overflow or work exhaustion.
    pub fn account_retained(
        &self,
        a: &mut crate::accounting::Accounting,
    ) -> Result<(), crate::accounting::AccountingError> {
        if !cfg!(sc_db_supported_layout) {
            return Err(crate::accounting::AccountingError::UnsupportedLayout);
        }
        a.arc::<Vec<Node<T>>>()?;
        a.vec(&self.top)?;
        for node in self.top.iter() {
            a.arc::<Vec<Chunk<T>>>()?;
            a.vec(node)?;
            for chunk in node.iter() {
                a.arc::<Vec<T>>()?;
                a.vec(chunk)?;
            }
        }
        Ok(())
    }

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
        let index = row as usize / CHUNK;
        let before = self.path_size(index);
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
                Arc::make_mut(node).push(Arc::new(Vec::new()));
            }
        }
        if let Some(node) = top.last_mut()
            && let Some(chunk) = Arc::make_mut(node).last_mut()
        {
            Arc::make_mut(chunk).push(v);
        }
        self.len = new_len;
        self.charge_growth(before, index);
        row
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
            node.push(Arc::new(c));
        }
        if !node.is_empty() {
            top.push(Arc::new(node));
        }
        let mut result = Self {
            top: Arc::new(top),
            len,
            retained: Self::measure_empty(),
        };
        result.refresh_retained();
        Ok(result)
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
        let before = self.path_size(c);
        let node = &mut Arc::make_mut(&mut self.top)[c / FANOUT];
        let chunk = &mut Arc::make_mut(node)[c % FANOUT];
        Arc::make_mut(chunk)[r % CHUNK] = v;
        self.charge_growth(before, c);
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
    pub fn replace_chunk(
        &mut self,
        i: usize,
        data: Arc<Vec<T>>,
    ) -> Result<Arc<Vec<T>>, ColumnError> {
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
        let before = self.path_size(i);
        let node = &mut Arc::make_mut(&mut self.top)[i / FANOUT];
        let slot = &mut Arc::make_mut(node)[i % FANOUT];
        let old = std::mem::replace(slot, data);
        self.charge_growth(before, i);
        Ok(old)
    }

    /// Shortens the column to `len` rows. Does nothing when `len` is not smaller.
    /// Chunks that stay whole remain shared with clones.
    pub fn truncate(&mut self, len: u32) {
        if len >= self.len {
            return;
        }
        let tail_index = (len as usize).saturating_sub(1) / CHUNK;
        let before = self.path_size(tail_index);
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
        self.charge_growth(before, tail_index);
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

#[cfg(test)]
mod tests {
    use super::*;
    use proptest::prelude::*;

    #[test]
    fn cache_overflow_is_refused_and_mutation_still_succeeds() {
        let mut column: Column<u32, 4, 2> = Column::new();
        column.retained = Ok(usize::MAX);
        column.push(7);
        assert_eq!(*column.get(0), 7);
        assert_eq!(
            column.cached_retained_size(),
            Err(crate::accounting::AccountingError::Overflow)
        );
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
        let old = c.replace_chunk(0, Arc::new(vec![9, 9, 9, 9])).unwrap();
        assert_eq!(*old, vec![0, 1, 2, 3]);
        assert_eq!(*c.get(2), 9);
        assert_eq!(
            c.replace_chunk(0, Arc::new(vec![1])),
            Err(ColumnError::ChunkLength {
                expected: 4,
                got: 1
            })
        );
        assert_eq!(
            c.replace_chunk(5, Arc::new(vec![])),
            Err(ColumnError::ChunkOutOfRange { index: 5 })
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
