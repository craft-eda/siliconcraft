//! Views: immutable struct-of-arrays exports of a snapshot.

use craft_api::diag::Diagnostic;
use craft_db::{Column, Epoch, Snapshot};

/// An immutable export of a snapshot, cut to what one kernel needs.
pub trait View: Sized + Send + Sync {
    /// Builds the view from a snapshot. Views take no parameters.
    ///
    /// # Errors
    ///
    /// A diagnostic when the snapshot cannot be exported, for example when a table the
    /// kernel needs is missing or inconsistent.
    fn build(snap: &Snapshot) -> Result<Self, Diagnostic>;

    /// The epoch of the snapshot the view was built from.
    fn epoch(&self) -> Epoch;
}

/// A read-only view of a column that shares its chunks. Nothing is copied.
///
/// Later writes to the column copy the touched chunk, so the view keeps reading the
/// values it was built from.
#[derive(Debug, Clone)]
pub struct Chunked<T: Clone> {
    col: Column<T>,
}

impl<T: Clone> Chunked<T> {
    /// Shares the chunks of `col`.
    #[must_use]
    pub fn new(col: &Column<T>) -> Self {
        Self { col: col.clone() }
    }

    /// Number of rows.
    #[must_use]
    pub fn len(&self) -> u32 {
        self.col.len()
    }

    /// True when there are no rows.
    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.col.is_empty()
    }

    /// The value at row `i`.
    ///
    /// # Panics
    ///
    /// Panics when `i` is past the end.
    #[must_use]
    pub fn get(&self, i: u32) -> &T {
        self.col.get(i)
    }

    /// The chunks in row order, as slices.
    pub fn chunks(&self) -> impl Iterator<Item = &[T]> {
        (0..self.col.chunk_count()).map(|i| self.col.chunk(i))
    }

    /// Packs all rows into one vector. This copies the data once.
    #[must_use]
    pub fn to_vec(&self) -> Vec<T> {
        let mut v = Vec::with_capacity(self.col.len() as usize);
        for c in self.chunks() {
            v.extend_from_slice(c);
        }
        v
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use craft_db::Db;

    fn column(n: u32) -> Column<u32> {
        let mut c = Column::new();
        for i in 0..n {
            c.push(i.wrapping_mul(7));
        }
        c
    }

    #[test]
    fn chunked_shares_memory() {
        let mut col = column(200_000);
        let view = Chunked::new(&col);
        assert_eq!(view.len(), 200_000);
        assert_eq!(view.chunks().count(), 4);
        for i in [0, 1, 65_535, 65_536, 199_999] {
            assert_eq!(view.get(i), col.get(i));
        }
        assert!(view.col.shares_chunk_with(&col, 1));
        let before = *view.get(70_000);
        let mut other = col.clone();
        other.set(70_000, before + 1);
        col.set(5, 99);
        assert!(!view.col.shares_chunk_with(&col, 0));
        assert!(view.col.shares_chunk_with(&col, 1));
        assert_eq!(*view.get(70_000), before);
        assert_eq!(*view.get(5), 35);
        assert_eq!(view.to_vec().len(), 200_000);
        assert_eq!(view.to_vec()[65_536], 65_536 * 7);
    }

    struct XView {
        x: Chunked<craft_core::geom::Dbu>,
        epoch: Epoch,
    }

    impl View for XView {
        fn build(snap: &Snapshot) -> Result<Self, Diagnostic> {
            Ok(XView {
                x: Chunked::new(&snap.design.insts.x),
                epoch: snap.epoch,
            })
        }

        fn epoch(&self) -> Epoch {
            self.epoch
        }
    }

    #[test]
    fn view_trait_builds() {
        use craft_core::geom::{Orient, Point};
        use craft_db::{MasterRef, PlaceStatus};
        let mut db = Db::new();
        let mut txn = db.begin();
        let m = txn.add_module("top");
        let i = txn
            .add_inst(craft_db::ROOT_SCOPE, "u0", m, MasterRef::Module(m))
            .unwrap();
        let at = Point { x: 1234, y: 5 };
        txn.place(i, at, Orient::N, PlaceStatus::Placed).unwrap();
        let _ = txn.commit("place");
        let snap = db.snapshot();
        let v = XView::build(&snap).unwrap();
        assert_eq!(v.epoch(), snap.epoch);
        assert_ne!(v.epoch(), Epoch(0));
        assert_eq!(*v.x.get(0), 1234);
    }
}
