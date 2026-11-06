//! The delays of all arcs, stored compactly.
//!
//! An arc has a delay for each analysis kind, input edge and output edge, but a unate arc has
//! delays at two of the four edge pairs only (rise to rise and fall to fall, or the crossed
//! pairs), and a clock-to-output arc at the two pairs of its active edge. So each arc keeps the
//! values of at most two edge pairs (32 bytes) and a mask of the pairs that hold a value; an
//! arc with values at more pairs (a non-unate arc between data pins) is kept whole in a side
//! table. A pair holds no value when both analysis kinds are the canonical NaN, so the delays
//! read back are bit for bit the delays stored.

use std::collections::BTreeMap;

use super::{ArcDelay, NAN_DELAY};

/// The mask of an arc kept whole in the side table.
const WHOLE: u8 = 0xFF;

/// The two values of an arc by `[el][k]`, `k` the k-th edge pair of its mask.
type Pairs = [[f64; 2]; 2];

/// No value at either pair.
const NAN_PAIRS: Pairs = [[f64::NAN; 2]; 2];

/// The delays of every arc by `[el][input edge][output edge]`, indexed by arc ID.
#[derive(Clone, Debug, Default)]
pub struct ArcDelays {
    /// The values of the edge pairs of each arc that hold one.
    pairs: Vec<Pairs>,
    /// The edge pairs (bit `input * 2 + output`) of each arc that hold a value, or [`WHOLE`].
    mask: Vec<u8>,
    /// The arcs with values at more than two edge pairs.
    whole: BTreeMap<u32, ArcDelay>,
}

/// Whether `x` is the NaN that stands for no delay.
fn unset(x: f64) -> bool {
    x.to_bits() == f64::NAN.to_bits()
}

/// The edge pairs (`input * 2 + output`) of `mask`, in increasing order.
fn pairs_of(mask: u8) -> impl Iterator<Item = usize> {
    (0..4).filter(move |pair| mask & (1 << pair) != 0)
}

impl ArcDelays {
    /// Delays for `n` arcs, none set.
    #[must_use]
    pub fn new(n: usize) -> Self {
        ArcDelays {
            pairs: vec![NAN_PAIRS; n],
            mask: vec![0; n],
            whole: BTreeMap::new(),
        }
    }

    /// The number of arcs.
    #[must_use]
    pub fn len(&self) -> usize {
        self.mask.len()
    }

    /// Whether there are no arcs.
    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.mask.is_empty()
    }

    /// Grows or shrinks to `n` arcs; new arcs have no delay.
    pub fn resize(&mut self, n: usize) {
        if n > self.mask.len() {
            // Exactly what is missing: a doubling copies the whole table.
            self.pairs.reserve_exact(n - self.pairs.len());
            self.mask.reserve_exact(n - self.mask.len());
        }
        self.pairs.resize(n, NAN_PAIRS);
        self.mask.resize(n, 0);
        if let Ok(n) = u32::try_from(n) {
            self.whole.split_off(&n);
        }
    }

    /// The delays of arc `arc`.
    #[must_use]
    pub fn get(&self, arc: usize) -> ArcDelay {
        let mask = self.mask[arc];
        if mask == WHOLE {
            return u32::try_from(arc)
                .ok()
                .and_then(|key| self.whole.get(&key))
                .copied()
                .unwrap_or(NAN_DELAY);
        }
        let mut out = NAN_DELAY;
        let kept = &self.pairs[arc];
        for (slot, pair) in pairs_of(mask).enumerate() {
            for (by_el, value) in out.iter_mut().zip(kept) {
                by_el[pair >> 1][pair & 1] = value[slot];
            }
        }
        out
    }

    /// The delays of every arc in arc order.
    pub fn iter(&self) -> impl Iterator<Item = ArcDelay> + '_ {
        (0..self.len()).map(|arc| self.get(arc))
    }

    /// Sets the delays of arc `arc` to `delay`.
    pub fn set(&mut self, arc: usize, delay: ArcDelay) {
        let mut mask = 0_u8;
        for pair in 0..4 {
            if delay.iter().any(|by_el| !unset(by_el[pair >> 1][pair & 1])) {
                mask |= 1 << pair;
            }
        }
        let key = u32::try_from(arc).unwrap_or(u32::MAX);
        if mask.count_ones() > 2 {
            self.mask[arc] = WHOLE;
            self.pairs[arc] = NAN_PAIRS;
            self.whole.insert(key, delay);
            return;
        }
        if self.mask[arc] == WHOLE {
            self.whole.remove(&key);
        }
        let mut kept = NAN_PAIRS;
        for (slot, pair) in pairs_of(mask).enumerate() {
            for (value, by_el) in kept.iter_mut().zip(&delay) {
                value[slot] = by_el[pair >> 1][pair & 1];
            }
        }
        self.pairs[arc] = kept;
        self.mask[arc] = mask;
    }

    /// The bytes the delays hold, the side table counted by its entries.
    #[must_use]
    pub fn bytes(&self) -> usize {
        use std::mem::size_of;
        self.pairs.len() * size_of::<Pairs>()
            + self.mask.len()
            + self.whole.len() * (size_of::<u32>() + size_of::<ArcDelay>())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A delay with values at the edge pairs `at` (`input * 2 + output`), distinct per entry.
    fn delay(at: &[u8]) -> ArcDelay {
        let mut d = NAN_DELAY;
        for &p in at {
            for (el, by_el) in d.iter_mut().enumerate() {
                let k = if el == 0 { 0.0 } else { 10.0 };
                by_el[usize::from(p >> 1)][usize::from(p & 1)] = k + f64::from(p) + 0.5;
            }
        }
        d
    }

    fn bits(d: &ArcDelay) -> Vec<u64> {
        d.iter().flatten().flatten().map(|x| x.to_bits()).collect()
    }

    fn pattern(m: u8) -> Vec<u8> {
        (0..4).filter(|b| m & (1 << b) != 0).collect()
    }

    #[test]
    fn every_pattern_reads_back_bit_for_bit() {
        let mut s = ArcDelays::new(16);
        for m in 0..16_u8 {
            s.set(usize::from(m), delay(&pattern(m)));
        }
        for m in 0..16_u8 {
            assert_eq!(
                bits(&s.get(usize::from(m))),
                bits(&delay(&pattern(m))),
                "mask {m}"
            );
        }
        // The masks with three or four pairs: 7, 11, 13, 14 and 15.
        assert_eq!(
            s.whole.keys().copied().collect::<Vec<_>>(),
            [7, 11, 13, 14, 15]
        );
    }

    #[test]
    fn a_value_at_one_kind_only_and_other_nans_are_kept() {
        let mut s = ArcDelays::new(2);
        let mut d = NAN_DELAY;
        d[1][0][1] = -0.0;
        d[0][1][1] = f64::from_bits(f64::NAN.to_bits() | 1);
        s.set(0, d);
        assert_eq!(s.mask[0], 0b1010);
        assert_eq!(bits(&s.get(0)), bits(&d));
        assert_eq!(bits(&s.get(1)), bits(&NAN_DELAY));
    }

    #[test]
    fn an_arc_leaves_the_side_table_when_it_becomes_unate_or_is_cut() {
        let mut s = ArcDelays::new(3);
        s.set(1, delay(&[0, 1, 2, 3]));
        assert_eq!(s.whole.len(), 1);
        s.set(1, delay(&[0, 3]));
        assert!(s.whole.is_empty());
        assert_eq!(bits(&s.get(1)), bits(&delay(&[0, 3])));
        s.set(2, delay(&[0, 1, 2]));
        s.resize(2);
        assert!(s.whole.is_empty());
        s.resize(3);
        assert_eq!(bits(&s.get(2)), bits(&NAN_DELAY));
    }
}
