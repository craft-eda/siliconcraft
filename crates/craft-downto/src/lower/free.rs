//! The data of a latch for the bits that it keeps, which can be anything.
//!
//! What closes a latch is often what chooses its data, as the index in `if e = '1' then q(a) <= d;
//! end if;`. If the data of an element changed when `a` moves to another one, it would race with
//! the enable that closes at that moment. So a bit that the data keeps takes the value that it has
//! where it is written: an element has `d` for every `a`.

use craft_word::ValueId;
use std::collections::BTreeMap;

use super::R;
use super::emit::{Ops, Place};

/// How many runs of free bits are looked at for each bit of a latch and for each op of its data. The
/// bits of more are taken as written, so the work stays linear in the size of both.
const RUNS: usize = 16;

/// Bits from one up to, and without, another one.
pub(super) type Run = (u32, u32);

/// The bits of the data of a latch that can be anything.
#[derive(Default)]
pub(super) struct Free {
    /// Those of each value that has some. The runs go up.
    runs: BTreeMap<ValueId, Vec<Run>>,
    /// How many more runs are looked at.
    left: usize,
}

impl Free {
    /// Whether `count` more runs can be looked at.
    fn take(&mut self, count: usize) -> bool {
        let left = (self.left + RUNS).checked_sub(count);
        self.left = left.unwrap_or(0);
        left.is_some()
    }
}

/// Which of two values has a bit.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Side {
    First,
    /// Also where the bit is free in both.
    Second,
    Both,
}

/// The bits that are in the runs of `a` and in those of `b`. All runs go up.
fn both(a: &[Run], b: &[Run]) -> Vec<Run> {
    let (mut out, mut i, mut j) = (Vec::new(), 0, 0);
    while let (Some(x), Some(y)) = (a.get(i), b.get(j)) {
        let (low, end) = (x.0.max(y.0), x.1.min(y.1));
        if low < end {
            out.push((low, end));
        }
        if x.1 <= y.1 {
            i += 1;
        } else {
            j += 1;
        }
    }
    out
}

/// The runs of `a` without the bits of `b`. All runs go up.
fn without(a: &[Run], b: &[Run]) -> Vec<Run> {
    let (mut out, mut i) = (Vec::new(), 0);
    for &(mut low, end) in a {
        while b.get(i).is_some_and(|b| b.1 <= low) {
            i += 1;
        }
        let mut at = i;
        while let Some(&(from, to)) = b.get(at).filter(|b| b.0 < end) {
            if low < from {
                out.push((low, from));
            }
            low = to;
            at += 1;
        }
        if low < end {
            out.push((low, end));
        }
    }
    out
}

impl Ops<'_> {
    /// A value for the bits that a latch keeps, until [`Ops::end_free`].
    pub(super) fn free(&mut self, width: u32, at: Place<'_>) -> R<ValueId> {
        let value = self.undef(width, at)?;
        self.free.runs.insert(value, vec![(0, width)]);
        self.free.left = RUNS * width as usize;
        Ok(value)
    }

    /// Ends what [`Ops::free`] began.
    pub(super) fn end_free(&mut self) {
        self.free = Free::default();
    }

    /// Whether the data of a latch is worked out for what it writes.
    pub(super) fn has_free(&self) -> bool {
        !self.free.runs.is_empty()
    }

    /// The free bits of `v`.
    pub(super) fn free_in(&self, v: ValueId) -> &[Run] {
        self.free.runs.get(&v).map_or(&[], Vec::as_slice)
    }

    fn set_free(&mut self, v: ValueId, runs: Vec<Run>) {
        if !runs.is_empty() && self.free.take(runs.len()) {
            self.free.runs.insert(v, runs);
        }
    }

    /// A value of `width` bits with `v` from bit `low` up, and free bits beside it.
    pub(super) fn beside(&mut self, v: ValueId, low: u32, width: u32, at: Place<'_>) -> R<ValueId> {
        let end = low + self.width(v);
        let mut parts = vec![v];
        let mut runs: Vec<Run> = self
            .free_in(v)
            .iter()
            .map(|r| (r.0 + low, r.1 + low))
            .collect();
        if low > 0 {
            parts.push(self.undef(low, at)?);
            runs.insert(0, (0, low));
        }
        if end < width {
            parts.insert(0, self.undef(width - end, at)?);
            runs.push((end, width));
        }
        let all = self.concat(&parts, at)?;
        self.set_free(all, runs);
        Ok(all)
    }

    /// `v` again and again in a value of `width` bits.
    pub(super) fn spread(&mut self, v: ValueId, width: u32, at: Place<'_>) -> R<ValueId> {
        let own = self.width(v);
        let count = width.div_ceil(own);
        // A part of a concatenation is a part of `v`.
        let mut parts = vec![v; count as usize];
        parts[0] = self.extract(v, 0, width - (count - 1) * own, at)?;
        let all = self.concat(&parts, at)?;
        let runs = self.free_in(v);
        if count as usize * runs.len() <= self.free.left {
            let of = |i| runs.iter().map(move |r| (r.0 + i * own, r.1 + i * own));
            let runs: Vec<Run> = (0..count).flat_map(of).collect();
            self.set_free(all, both(&runs, &[(0, width)]));
        }
        Ok(all)
    }

    /// `v` turned up by `by` bits, as it is in a value of `width` bits that has `v` again and
    /// again from bit `by` up.
    pub(super) fn turned(
        &mut self,
        v: ValueId,
        by: ValueId,
        width: u32,
        at: Place<'_>,
    ) -> R<ValueId> {
        let (own, mut v) = (self.width(v), v);
        for i in (0..self.width(by).min(32)).take_while(|i| 1 << i < width) {
            let turned = self.turn(v, (1 << i) % own, at)?;
            if turned != v {
                let bit = self.extract(by, i, 1, at)?;
                v = self.mux(bit, [turned, v], at)?;
            }
        }
        Ok(v)
    }

    /// `v` turned up by `by` bits, fewer than it has.
    pub(super) fn turn(&mut self, v: ValueId, by: u32, at: Place<'_>) -> R<ValueId> {
        if by == 0 {
            return Ok(v);
        }
        let low = self.width(v) - by;
        let parts = [self.extract(v, 0, low, at)?, self.extract(v, low, by, at)?];
        self.concat(&parts, at)
    }

    /// Which of two values of the same width has each bit, if one of them has a free one. The runs
    /// go up.
    pub(super) fn sides(&mut self, [first, second]: [ValueId; 2]) -> Option<Vec<(Run, Side)>> {
        let (a, b) = (self.free_in(first), self.free_in(second));
        if a.is_empty() && b.is_empty() {
            return None;
        }
        let only_b = without(b, a);
        let rest = without(&without(&[(0, self.width(first))], a), &only_b);
        let of = |runs: &[Run], side| -> Vec<_> { runs.iter().map(|run| (*run, side)).collect() };
        let mut all = of(a, Side::Second);
        all.extend(of(&only_b, Side::First));
        all.extend(of(&rest, Side::Both));
        all.sort_unstable_by_key(|(run, _)| *run);
        all.dedup_by(|next, run| {
            let is_same = next.1 == run.1;
            if is_same {
                run.0.1 = next.0.1;
            }
            is_same
        });
        self.free.take(all.len()).then_some(all)
    }

    /// The bits of `first` and `second` as [`Ops::sides`] says, and those of `chosen` where both
    /// have one.
    pub(super) fn joined(
        &mut self,
        sides: &[(Run, Side)],
        [first, second, chosen]: [ValueId; 3],
        at: Place<'_>,
    ) -> R<ValueId> {
        let mut parts = Vec::with_capacity(sides.len());
        for ((low, end), side) in sides.iter().rev() {
            let of = match side {
                Side::First => first,
                Side::Second => second,
                Side::Both => chosen,
            };
            parts.push(self.extract(of, *low, end - low, at)?);
        }
        let value = self.concat(&parts, at)?;
        let free = both(self.free_in(first), self.free_in(second));
        self.set_free(value, free);
        Ok(value)
    }
}

#[cfg(test)]
mod tests {
    use super::{Run, both, without};

    #[test]
    fn runs_without_others() {
        let some: &[(&[Run], &[Run], &[Run])] = &[
            (&[(0, 8)], &[], &[(0, 8)]),
            (&[(0, 8)], &[(0, 8)], &[]),
            (&[(0, 8)], &[(2, 3), (5, 6)], &[(0, 2), (3, 5), (6, 8)]),
            (&[(0, 4), (6, 8)], &[(2, 7)], &[(0, 2), (7, 8)]),
            (&[(2, 3), (4, 5)], &[(0, 9)], &[]),
            (&[(0, 2), (3, 5)], &[(0, 1), (4, 9)], &[(1, 2), (3, 4)]),
            (&[], &[(0, 1)], &[]),
        ];
        for (a, b, left) in some {
            assert_eq!(without(a, b), *left, "{a:?} without {b:?}");
            // What is left and what is in both make the first one.
            let mut all = both(a, b);
            assert!(both(&all, left).is_empty(), "{a:?} and {b:?}");
            all.extend(left.iter());
            let bits = |runs: &[Run]| {
                (0..9)
                    .filter(|i| runs.iter().any(|r| r.0 <= *i && *i < r.1))
                    .collect::<Vec<u32>>()
            };
            assert_eq!(bits(&all), bits(a), "{a:?} and {b:?}");
        }
    }
}
