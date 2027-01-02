//! The rank of a value among the values of one module.
//!
//! A pass over a module numbers its values: the readers of a value, the node of a graph. The
//! values of a module come from its own ops, which a lowering builds one module after the
//! other, so their IDs lie in one dense run and the number of a value is a subtraction and a
//! table read. When the IDs are sparse (a hand-built or an edited IR), the table would be
//! larger than the module, so the rank is found by binary search instead. The table is
//! never more than a small multiple of the number of values, whatever the IDs are.

use craft_core::work::Probe;

use crate::ids::OpId;
use crate::ir::WordIr;

/// The table is used when the IDs span at most this many times the number of values (plus a
/// constant for tiny modules).
const DENSITY: usize = 4;
const SLACK: usize = 64;

const ABSENT: u32 = u32::MAX;

/// The values of a module in increasing order, each with its rank.
#[derive(Clone, Debug)]
pub struct ValueRank {
    probe: Probe,
    vals: Vec<u32>,
    /// The lowest value ID, when the table is used.
    base: u32,
    /// The rank of value `base + i`, or `ABSENT`; empty when binary search is used.
    table: Vec<u32>,
}

impl ValueRank {
    /// The ranks of `vals`, which must be sorted and without repeats.
    #[must_use]
    pub fn new(vals: Vec<u32>) -> ValueRank {
        ValueRank::counted(vals, &Probe::off())
    }

    /// [`ValueRank::new`], counting into `probe` each lookup that a table does not answer.
    #[must_use]
    pub fn counted(vals: Vec<u32>, probe: &Probe) -> ValueRank {
        debug_assert!(
            vals.windows(2).all(|w| w[0] < w[1]),
            "values must be increasing"
        );
        let mut table = Vec::new();
        let mut base = 0;
        if let (Some(&lo), Some(&hi)) = (vals.first(), vals.last()) {
            let span = (hi - lo) as usize + 1;
            if span <= vals.len().saturating_mul(DENSITY).saturating_add(SLACK) {
                base = lo;
                table = vec![ABSENT; span];
                for (i, v) in vals.iter().enumerate() {
                    table[(*v - lo) as usize] = u32::try_from(i).unwrap_or(ABSENT);
                }
            }
        }
        ValueRank {
            probe: probe.clone(),
            vals,
            base,
            table,
        }
    }

    /// The ranks of the results of the ops `ops` of one module.
    #[must_use]
    pub fn of_results(ir: &WordIr, ops: &[OpId]) -> ValueRank {
        let mut vals: Vec<u32> = ops.iter().flat_map(|o| ir.op_results(*o)).collect();
        if !vals.windows(2).all(|w| w[0] < w[1]) {
            vals.sort_unstable();
            vals.dedup();
        }
        ValueRank::counted(vals, &ir.probes().sparse)
    }

    /// The number of values.
    #[must_use]
    pub fn len(&self) -> usize {
        self.vals.len()
    }

    /// Whether there are no values.
    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.vals.is_empty()
    }

    /// The values, increasing.
    #[must_use]
    pub fn values(&self) -> &[u32] {
        &self.vals
    }

    /// The rank of value `v`, none for a value that is not in the set.
    #[must_use]
    #[inline]
    pub fn rank(&self, v: u32) -> Option<u32> {
        if self.table.is_empty() {
            self.probe.add(1);
            return self
                .vals
                .binary_search(&v)
                .ok()
                .and_then(|i| u32::try_from(i).ok());
        }
        let off = v.checked_sub(self.base)? as usize;
        self.table.get(off).copied().filter(|r| *r != ABSENT)
    }
}

/// A set of IDs: a bit table over their span when they are dense, a hash set when they are
/// not, so the table is never more than a small multiple of the number of IDs.
#[derive(Debug)]
pub(crate) struct IdSet {
    probe: Probe,
    base: u32,
    bits: Vec<u64>,
    spill: Option<std::collections::HashSet<u32>>,
}

impl IdSet {
    /// The set of `ids`, in any order and with repeats.
    pub(crate) fn new(ids: &[u32], probe: &Probe) -> IdSet {
        let probe = probe.clone();
        let (Some(&lo), Some(&hi)) = (ids.iter().min(), ids.iter().max()) else {
            return IdSet {
                probe,
                base: 0,
                bits: Vec::new(),
                spill: None,
            };
        };
        let span = (hi - lo) as usize + 1;
        if span <= ids.len().saturating_mul(DENSITY * 8).saturating_add(SLACK) {
            let mut bits = vec![0u64; span.div_ceil(64)];
            for id in ids {
                let off = (*id - lo) as usize;
                bits[off / 64] |= 1 << (off % 64);
            }
            IdSet {
                probe,
                base: lo,
                bits,
                spill: None,
            }
        } else {
            IdSet {
                probe,
                base: 0,
                bits: Vec::new(),
                spill: Some(ids.iter().copied().collect()),
            }
        }
    }

    /// Whether `id` is in the set.
    #[inline]
    pub(crate) fn contains(&self, id: u32) -> bool {
        if let Some(h) = &self.spill {
            self.probe.add(1);
            return h.contains(&id);
        }
        let Some(off) = id.checked_sub(self.base) else {
            return false;
        };
        let off = off as usize;
        self.bits
            .get(off / 64)
            .is_some_and(|w| w >> (off % 64) & 1 == 1)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn dense_values_never_search() {
        let probe = Probe::counting();
        let r = ValueRank::counted((1000..1000 + 5000).collect(), &probe);
        for v in 990..6010 {
            let want = (1000..6000).contains(&v).then(|| v - 1000);
            assert_eq!(r.rank(v), want);
        }
        assert_eq!(probe.get(), 0);
    }

    #[test]
    fn sparse_values_search_and_agree() {
        let probe = Probe::counting();
        let vals: Vec<u32> = (0..100).map(|i| i * 1_000_000).collect();
        let r = ValueRank::counted(vals, &probe);
        assert_eq!(r.rank(7_000_000), Some(7));
        assert_eq!(r.rank(7_000_001), None);
        assert_eq!(r.rank(u32::MAX), None);
        assert_eq!(probe.get(), 3);
    }

    #[test]
    fn id_sets_agree_dense_and_sparse() {
        let probe = Probe::counting();
        let dense = IdSet::new(&[10, 12, 12, 70, 11], &probe);
        let hits: Vec<u32> = (0..100).filter(|i| dense.contains(*i)).collect();
        assert_eq!(hits, [10, 11, 12, 70]);
        assert_eq!(probe.get(), 0);
        let sparse = IdSet::new(&[3, 4_000_000_000], &probe);
        assert!(sparse.contains(3) && sparse.contains(4_000_000_000) && !sparse.contains(4));
        assert_eq!(probe.get(), 3);
        assert!(!IdSet::new(&[], &probe).contains(0));
    }

    #[test]
    fn holes_are_absent() {
        let r = ValueRank::new(vec![5, 6, 9, 10]);
        assert_eq!(r.rank(7), None);
        assert_eq!(r.rank(9), Some(2));
        assert_eq!(r.rank(4), None);
        assert_eq!(r.rank(11), None);
        assert!(ValueRank::new(Vec::new()).rank(0).is_none());
    }
}
