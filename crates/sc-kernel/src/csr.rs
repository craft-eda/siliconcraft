//! Deterministic CSR builder.

use rayon::prelude::*;
use sc_api::diag::Diagnostic;

use crate::codes;
use crate::scan::exclusive_scan;
use crate::sort::sort_by_key;

/// Rows of items in one flat array.
///
/// Row `i` is `items[offsets[i]..offsets[i + 1]]`. `offsets` has one more entry than
/// there are rows.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Csr<T> {
    /// Start of each row in `items`, plus the end of the last row.
    pub offsets: Vec<u32>,
    /// All items, grouped by row.
    pub items: Vec<T>,
}

impl<T> Csr<T> {
    /// The items of row `i`.
    ///
    /// # Panics
    ///
    /// When `i` is not a row of this table.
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
}

/// Builds a table of `rows` rows from `(row, item)` pairs.
///
/// The pairs are sorted stably by row, so items keep their input order within a row.
/// The result is the same at any thread count.
///
/// # Errors
///
/// `KRN0006` when a pair names a row `>= rows`. `KRN0007` when there are more than
/// `u32::MAX` pairs, so the offsets would overflow.
pub fn csr_from_pairs<T: Copy + Send + Sync>(
    rows: usize,
    pairs: &[(u32, T)],
) -> Result<Csr<T>, Diagnostic> {
    if u32::try_from(pairs.len()).is_err() {
        return Err(Diagnostic::error(
            codes::LIMIT,
            format!("{} pairs do not fit the u32 offsets", pairs.len()),
        ));
    }
    if let Some(i) = pairs
        .par_iter()
        .position_first(|&(r, _)| r as usize >= rows)
    {
        return Err(Diagnostic::error(
            codes::INVALID,
            format!(
                "pair {i} names row {} but there are {rows} rows",
                pairs[i].0
            ),
        ));
    }
    let mut sorted = pairs.to_vec();
    sort_by_key(&mut sorted, |p| p.0);
    let mut counts = vec![0_u32; rows];
    for &(r, _) in &sorted {
        counts[r as usize] += 1;
    }
    let offsets = exclusive_scan(&counts)
        .ok_or_else(|| Diagnostic::error(codes::LIMIT, "row counts do not fit the u32 offsets"))?;
    let items = sorted.into_par_iter().map(|p| p.1).collect();
    Ok(Csr { offsets, items })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::determinism_check;
    use crate::testing::splitmix64;
    use proptest::prelude::*;
    use sc_core::id::{LibCellId, PinId};
    use sc_db::{Db, MasterRef};

    #[test]
    fn csr_matches_db() {
        let mut db = Db::new();
        let mut txn = db.begin();
        let m = txn.add_module("top");
        let master = MasterRef::LibCell(LibCellId::new(0));
        let i0 = txn.add_inst("u0", m, master).unwrap();
        let i1 = txn.add_inst("u1", m, master).unwrap();
        let n0 = txn.add_net("n0", m).unwrap();
        let n1 = txn.add_net("n1", m).unwrap();
        let conn = |txn: &mut sc_db::Txn<'_>, inst, port: &str, net| {
            let p = txn.add_pin(inst, port).unwrap();
            txn.connect(p, net).unwrap();
        };
        conn(&mut txn, i0, "a", Some(n0));
        conn(&mut txn, i0, "b", Some(n1));
        conn(&mut txn, i1, "a", Some(n0));
        conn(&mut txn, i1, "b", Some(n0));
        conn(&mut txn, i0, "c", None);
        let dead = txn.add_inst("u2", m, master).unwrap();
        conn(&mut txn, dead, "a", Some(n1));
        conn(&mut txn, dead, "b", Some(n0));
        txn.delete_inst(dead).unwrap();
        let _ = txn.commit("build");
        let design = db.snapshot().design;
        let pairs: Vec<(u32, PinId)> = (0..design.pins.len())
            .filter(|&p| {
                *design.pins.alive.get(p) && design.insts.is_alive(*design.pins.inst.get(p))
            })
            .filter_map(|p| design.pins.net.get(p).map(|n| (n.raw(), PinId::new(p))))
            .collect();
        let want = design.net_pins();
        let got = csr_from_pairs(design.nets.len() as usize, &pairs).unwrap();
        assert_eq!(got.rows(), want.rows());
        assert_eq!(got.rows(), 2);
        for r in 0..want.rows() {
            assert_eq!(got.row(r), want.row(r));
        }
        assert_eq!(got.items.len(), 4);
    }

    #[test]
    fn csr_bad_row() {
        let err = csr_from_pairs(5, &[(0_u32, 1_u8), (5, 2)]).unwrap_err();
        assert_eq!(err.code.as_str(), "KRN0006");
        assert!(csr_from_pairs(6, &[(0_u32, 1_u8), (5, 2)]).is_ok());
    }

    #[test]
    fn csr_empty_rows() {
        let csr = csr_from_pairs::<u8>(3, &[]).unwrap();
        assert_eq!(csr.offsets, vec![0, 0, 0, 0]);
        assert_eq!(csr.rows(), 3);
    }

    #[test]
    fn csr_is_thread_invariant() {
        let mut s = 5_u64;
        #[allow(clippy::cast_possible_truncation)]
        let pairs: Vec<(u32, u32)> = (0..200_000_u32)
            .map(|i| ((splitmix64(&mut s) % 1_000) as u32, i))
            .collect();
        let csr = determinism_check(|| csr_from_pairs(1_000, &pairs).unwrap());
        for r in 0..csr.rows() {
            assert!(csr.row(r).windows(2).all(|w| w[0] < w[1]));
        }
    }

    proptest! {
        #![proptest_config(ProptestConfig::default())]
        #[test]
        fn csr_matches_serial(rows in 1_usize..200, len in 0_usize..5_000, seed in any::<u64>()) {
            let mut s = seed;
            #[allow(clippy::cast_possible_truncation)]
            let pairs: Vec<(u32, PinId)> = (0..len)
                .map(|i| ((splitmix64(&mut s) % rows as u64) as u32, PinId::new(i as u32)))
                .collect();
            let got = csr_from_pairs(rows, &pairs).unwrap();
            let want = sc_db::Csr::from_pairs(rows, || {
                pairs.iter().map(|&(r, p)| (r as usize, p))
            });
            prop_assert_eq!(got.rows(), want.rows());
            for r in 0..rows {
                prop_assert_eq!(got.row(r), want.row(r));
            }
        }
    }
}
