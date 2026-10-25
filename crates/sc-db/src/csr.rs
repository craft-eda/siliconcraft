//! Compressed sparse row connectivity.

use sc_core::id::PinId;

/// Rows of pin IDs in one flat array.
///
/// Row `i` is `items[offsets[i]..offsets[i + 1]]`. `offsets` has one more entry than
/// there are rows.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Csr {
    /// Start of each row in `items`, plus the end of the last row.
    pub offsets: Vec<u32>,
    /// All pins, grouped by row.
    pub items: Vec<PinId>,
}

impl Csr {
    /// The pins of row `i`.
    ///
    /// # Panics
    /// Panics when `i` is not a row of this table.
    #[must_use]
    pub fn row(&self, i: usize) -> &[PinId] {
        let start = self.offsets[i] as usize;
        let end = self.offsets[i + 1] as usize;
        &self.items[start..end]
    }

    /// The number of rows.
    #[must_use]
    pub fn rows(&self) -> usize {
        self.offsets.len().saturating_sub(1)
    }

    /// Builds a table of `rows` rows by counting sort over `(row, pin)` pairs.
    ///
    /// `pairs` is visited twice and must yield the same sequence both times. Pins keep
    /// the order in which they are yielded within a row.
    ///
    /// # Panics
    /// Panics when a pair names a row `>= rows` or there are more than `u32::MAX` pairs.
    pub fn from_pairs<I>(rows: usize, pairs: impl Fn() -> I) -> Self
    where
        I: Iterator<Item = (usize, PinId)>,
    {
        let mut offsets = vec![0u32; rows + 1];
        for (r, _) in pairs() {
            offsets[r + 1] += 1;
        }
        for i in 0..rows {
            offsets[i + 1] += offsets[i];
        }
        let total = offsets[rows] as usize;
        let mut items = vec![PinId::new(0); total];
        let mut next: Vec<u32> = offsets[..rows].to_vec();
        for (r, p) in pairs() {
            items[next[r] as usize] = p;
            next[r] += 1;
        }
        Self { offsets, items }
    }
}
