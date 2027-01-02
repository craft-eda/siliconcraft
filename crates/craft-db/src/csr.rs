//! Compressed sparse row connectivity.

use craft_core::id::PinId;

/// Rows of IDs in one flat array. The IDs are pins unless `T` says otherwise.
///
/// Row `i` is `items[offsets[i]..offsets[i + 1]]`. `offsets` has one more entry than
/// there are rows.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Csr<T = PinId> {
    /// Start of each row in `items`, plus the end of the last row.
    pub offsets: Vec<u32>,
    /// All items, grouped by row.
    pub items: Vec<T>,
}

impl<T> Default for Csr<T> {
    fn default() -> Self {
        Self {
            offsets: Vec::new(),
            items: Vec::new(),
        }
    }
}

impl<T: Copy> Csr<T> {
    /// The items of row `i`.
    ///
    /// # Panics
    /// Panics when `i` is not a row of this table.
    #[must_use]
    pub fn row(&self, i: usize) -> &[T] {
        let start = self.offsets[i] as usize;
        let end = self.offsets[i + 1] as usize;
        &self.items[start..end]
    }

    /// The number of rows.
    #[must_use]
    pub fn rows(&self) -> usize {
        self.offsets.len().saturating_sub(1)
    }

    /// Builds a table of `rows` rows by counting sort over `(row, item)` pairs.
    ///
    /// `pairs` is visited twice and must yield the same sequence both times. Items keep
    /// the order in which they are yielded within a row.
    ///
    /// # Panics
    /// Panics when a pair names a row `>= rows` or there are more than `u32::MAX` pairs.
    pub fn from_pairs<I>(rows: usize, pairs: impl Fn() -> I) -> Self
    where
        I: Iterator<Item = (usize, T)>,
    {
        let mut offsets = vec![0u32; rows + 1];
        for (r, _) in pairs() {
            assert!(r < rows, "row {r} is out of range for {rows} rows");
            offsets[r + 1] += 1;
        }
        for i in 0..rows {
            offsets[i + 1] += offsets[i];
        }
        let total = offsets[rows] as usize;
        let mut next: Vec<u32> = offsets[..rows].to_vec();
        let mut pairs = pairs();
        let Some((r0, first)) = pairs.next() else {
            return Self {
                offsets,
                items: Vec::new(),
            };
        };
        // The first item fills the array; every slot is overwritten below.
        let mut items = vec![first; total];
        items[next[r0] as usize] = first;
        next[r0] += 1;
        for (r, p) in pairs {
            items[next[r] as usize] = p;
            next[r] += 1;
        }
        Self { offsets, items }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn pin(r: u32) -> PinId {
        PinId::new(r)
    }

    #[test]
    fn zero_rows_no_pairs() {
        let csr = Csr::<PinId>::from_pairs(0, std::iter::empty);
        assert_eq!(csr.rows(), 0);
        assert_eq!(csr.offsets, vec![0]);
        assert_eq!(csr.items.len(), 0);
    }

    #[test]
    fn default_has_zero_rows() {
        assert_eq!(Csr::<PinId>::default().rows(), 0);
    }

    #[test]
    fn rows_without_pairs_are_all_empty() {
        let csr = Csr::<PinId>::from_pairs(3, std::iter::empty);
        assert_eq!(csr.rows(), 3);
        assert_eq!(csr.offsets, vec![0, 0, 0, 0]);
        for i in 0..3 {
            assert_eq!(csr.row(i).len(), 0);
        }
    }

    #[test]
    fn empty_rows_between_filled_rows() {
        let pairs = [(3, pin(9)), (0, pin(1)), (3, pin(2)), (0, pin(5))];
        let csr = Csr::from_pairs(5, || pairs.iter().copied());
        assert_eq!(csr.rows(), 5);
        assert_eq!(csr.row(0), [pin(1), pin(5)]);
        assert_eq!(csr.row(1).len(), 0);
        assert_eq!(csr.row(2).len(), 0);
        assert_eq!(csr.row(3), [pin(9), pin(2)]);
        assert_eq!(csr.row(4).len(), 0);
        assert_eq!(csr.offsets, vec![0, 2, 2, 2, 4, 4]);
    }

    #[test]
    #[should_panic(expected = "row 2 is out of range for 2 rows")]
    fn row_out_of_range_panics() {
        let pairs = [(2, pin(0))];
        let _ = Csr::from_pairs(2, || pairs.iter().copied());
    }
}
