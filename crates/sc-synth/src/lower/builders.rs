//! The builders that the architecture table ([`crate::arch`]) names. The lowering files call
//! them only through [`Lowerer::adder_graph`], [`Lowerer::reduce_columns`] and
//! [`Lowerer::shift_network`], which take no architecture: each reads its entry of the table
//! here, so no caller can pass another one.

#![allow(
    clippy::many_single_char_names,
    reason = "literals read best as a, b, c, p, x"
)]

use craft_bit::{BModuleId, Lit};
use craft_core::id::DpRegionId;
use craft_word::OpKind;

use super::logic::Gate;
use super::{Lowerer, R};
use crate::arch::{CANONICAL, ShiftArch, TreeArch};
use crate::prefix::PrefixGraph;

/// The greatest height in the Dadda series that is below `h` (for `h > 2`).
fn target(h: usize) -> usize {
    let mut d = 2;
    loop {
        let next = d * 3 / 2;
        if next >= h {
            return d;
        }
        d = next;
    }
}

impl Lowerer<'_> {
    /// The prefix graph of the adder of the table over `m` positions.
    pub(super) fn adder_graph(m: usize) -> PrefixGraph {
        CANONICAL.adder.graph(m)
    }

    /// The columns of `cols` reduced to at most two bits each by the tree of the table.
    pub(crate) fn reduce_columns(
        &mut self,
        m: BModuleId,
        mut cols: Vec<Vec<Lit>>,
        dp: Option<DpRegionId>,
    ) -> R<Vec<Vec<Lit>>> {
        match CANONICAL.tree {
            TreeArch::Dadda => {
                let mut h = cols.iter().map(Vec::len).max().unwrap_or(0);
                while h > 2 {
                    cols = self.dadda_stage(m, cols, target(h), dp)?;
                    h = cols.iter().map(Vec::len).max().unwrap_or(0);
                }
                Ok(cols)
            }
        }
    }

    /// One stage of the Dadda tree: every column of `cols` reduced to at most `d` bits.
    fn dadda_stage(
        &mut self,
        m: BModuleId,
        cols: Vec<Vec<Lit>>,
        d: usize,
        dp: Option<DpRegionId>,
    ) -> R<Vec<Vec<Lit>>> {
        let w = cols.len();
        let mut next: Vec<Vec<Lit>> = Vec::with_capacity(w);
        let mut carries: Vec<Lit> = Vec::new();
        for bits in cols {
            let incoming = std::mem::take(&mut carries);
            let mut n = bits.len() + incoming.len();
            let mut at = 0;
            let mut sums = Vec::new();
            while n > d && bits.len() - at >= 2 {
                if n == d + 1 || bits.len() - at < 3 {
                    let (s, c) = self.half_adder(m, bits[at], bits[at + 1], dp)?;
                    self.log_cell((bits[at], bits[at + 1], Lit::FALSE), (s, c));
                    at += 2;
                    n -= 1;
                    sums.push(s);
                    carries.push(c);
                } else {
                    let (s, c) = self.full_adder(m, bits[at], bits[at + 1], bits[at + 2], dp)?;
                    self.log_cell((bits[at], bits[at + 1], bits[at + 2]), (s, c));
                    at += 3;
                    n -= 2;
                    sums.push(s);
                    carries.push(c);
                }
            }
            let mut col = bits[at..].to_vec();
            col.extend(incoming);
            col.extend(sums);
            next.push(col);
        }
        Ok(next)
    }

    /// The shift of `x` by `amount` (`shl`, `shru` or `shrs` by `kind`) in the network of the
    /// table.
    pub(super) fn shift_network(
        &mut self,
        m: BModuleId,
        kind: OpKind,
        x: Vec<Lit>,
        amount: &[Lit],
        dp: Option<DpRegionId>,
    ) -> R<Vec<Lit>> {
        match CANONICAL.shifter {
            ShiftArch::LogBarrel => self.log_barrel(m, kind, x, amount, dp),
        }
    }

    /// The logarithmic barrel shifter: stage `j` shifts by `2^j` when bit `j` of the amount is
    /// set; an amount at or above the width gives the fill.
    fn log_barrel(
        &mut self,
        m: BModuleId,
        kind: OpKind,
        x: Vec<Lit>,
        amount: &[Lit],
        dp: Option<DpRegionId>,
    ) -> R<Vec<Lit>> {
        let w = x.len();
        let fill = if kind == OpKind::ShrS {
            x.last().copied().unwrap_or(Lit::FALSE)
        } else {
            Lit::FALSE
        };
        // The number of stages: the least k with 2^k >= width.
        let mut stages = 0usize;
        while (1usize << stages) < w {
            stages += 1;
        }
        let mut cur = x;
        for (j, sel) in amount.iter().take(stages).enumerate() {
            let sh = 1usize << j;
            let mut next = Vec::with_capacity(w);
            for i in 0..w {
                let moved = if kind == OpKind::Shl {
                    if i >= sh { cur[i - sh] } else { Lit::FALSE }
                } else if i + sh < w {
                    cur[i + sh]
                } else {
                    fill
                };
                next.push(self.mux(m, *sel, moved, cur[i], dp)?);
            }
            cur = next;
        }
        let high = amount.get(stages..).unwrap_or(&[]);
        let big = self.tree(Gate::Or, m, high, dp)?;
        let mut out = Vec::with_capacity(w);
        for l in &cur {
            out.push(self.mux(m, big, fill, *l, dp)?);
        }
        Ok(out)
    }
}

#[cfg(test)]
#[allow(
    clippy::cast_possible_truncation,
    clippy::manual_bit_width,
    clippy::unwrap_used,
    reason = "tests on small widths"
)]
mod tests {
    use craft_bit::{BitIr, Lit, NodeKind};
    use craft_db::LibSet;
    use craft_word::{OpKind, WordIr};

    use super::target;
    use crate::lower::Lowerer;
    use crate::matchlib::MatchLib;

    #[test]
    fn dadda_series() {
        // The target is the largest height of the series 2, 3, 4, 6, 9, 13, 19, 28, 42, 63 below the
        // tallest column.
        let want = [
            (3, 2),
            (4, 3),
            (5, 4),
            (6, 4),
            (7, 6),
            (9, 6),
            (10, 9),
            (14, 13),
        ];
        for (h, d) in want {
            assert_eq!(target(h), d, "height {h}");
        }
        assert_eq!(target(64), 63);
        assert_eq!(target(63), 42);
    }

    fn lowerer<'a>(w: &'a WordIr, libs: &'a LibSet, lib: &'a MatchLib) -> Lowerer<'a> {
        Lowerer::new(w, libs, lib)
    }

    fn libs() -> (WordIr, LibSet, MatchLib) {
        let libs = LibSet {
            corner: "tt".to_owned(),
            libs: Vec::new(),
        };
        (WordIr::new(), libs, MatchLib::cellless())
    }

    fn gates(bit: &BitIr, m: craft_bit::BModuleId) -> usize {
        bit.nodes_of(m)
            .into_iter()
            .filter(|n| matches!(bit.node_kind(*n), NodeKind::And | NodeKind::Xor))
            .count()
    }

    /// The columns of the `n` by `n` unsigned array: column `k` holds `a_i & b_j` for `i + j = k`.
    /// Every bit is the AND of two free inputs, so nothing folds or is shared at the edges.
    /// The reduction takes `n^2 - 4n + 3` full adders and `n - 1` half adders (Dadda 1965). A
    /// full adder is 5 gates (two xor, three and), a half adder 2. Mutation: a stage dropped
    /// from `reduce_columns`, or another stage rule, changes the counts.
    #[test]
    fn the_tree_of_the_table_takes_the_dadda_counts_on_an_array() {
        for n in [4usize, 8, 16] {
            let (w, l, ml) = libs();
            let mut lw = lowerer(&w, &l, &ml);
            let m = lw.bit.add_module("t");
            let a: Vec<Lit> = (0..n)
                .map(|i| lw.bit.add_input(m, "a", i as u32).unwrap())
                .collect();
            let b: Vec<Lit> = (0..n)
                .map(|i| lw.bit.add_input(m, "b", i as u32).unwrap())
                .collect();
            let mut cols: Vec<Vec<Lit>> = vec![Vec::new(); 2 * n];
            for (i, x) in a.iter().enumerate() {
                for (j, y) in b.iter().enumerate() {
                    let p = lw.and(m, *x, *y, None).unwrap();
                    cols[i + j].push(p);
                }
            }
            let before = gates(&lw.bit, m);
            assert_eq!(before, n * n, "partial products, n = {n}");
            lw.begin_cells();
            let rows = lw.reduce_columns(m, cols, None).unwrap();
            let (cells, _) = lw.end_cells();
            assert!(rows.iter().all(|c| c.len() <= 2), "two rows, n = {n}");
            let half = cells.iter().filter(|c| c.c == Lit::FALSE).count();
            let full = cells.len() - half;
            assert_eq!(full, n * n - 4 * n + 3, "full adders, n = {n}");
            assert_eq!(half, n - 1, "half adders, n = {n}");
            assert_eq!(
                gates(&lw.bit, m) - before,
                5 * full + 2 * half,
                "gates of the counters, n = {n}"
            );
        }
    }

    /// The gates of a barrel shift of `w` bits with all `S = ceil(log2 w)` amount bits and one
    /// bit above them (the fill select), on free inputs. The stage mux of a bit that takes the
    /// fill 0 is one gate (`!s & x`), any other mux three (`s & t`, `!s & f`, the or); the
    /// term `s & fill` of a stage is one gate for all its bits (hash; the bit `w - 1 - sh`
    /// also moves the sign bit), and a mux of equal arms is none (the sign bit stays the sign
    /// bit, also at the fill select).
    fn expected(kind: OpKind, w: usize) -> usize {
        let stages = (usize::BITS - (w - 1).leading_zeros()) as usize;
        let mut n = 0;
        for j in 0..stages {
            let sh = 1usize << j;
            if kind == OpKind::ShrS {
                n += 3 * (w - sh) + 2 * (sh - 1);
            } else {
                n += sh + 3 * (w - sh);
            }
        }
        // The fill select: one mux for each bit.
        n + if kind == OpKind::ShrS {
            2 * (w - 1) + 1
        } else {
            w
        }
    }

    /// `shl`, `shru` and `shrs` are `ceil(log2 w)` stages of one mux per bit and the fill mux.
    /// Mutation: a stage dropped (or the fill mux) fails every width.
    #[test]
    fn the_shifter_of_the_table_is_the_log_barrel() {
        for kind in [OpKind::Shl, OpKind::ShrU, OpKind::ShrS] {
            for w in [8usize, 13, 32] {
                let (wd, l, ml) = libs();
                let mut lw = lowerer(&wd, &l, &ml);
                let m = lw.bit.add_module("t");
                let x: Vec<Lit> = (0..w)
                    .map(|i| lw.bit.add_input(m, "x", i as u32).unwrap())
                    .collect();
                let stages = (usize::BITS - (w - 1).leading_zeros()) as usize;
                let amount: Vec<Lit> = (0..=stages)
                    .map(|i| lw.bit.add_input(m, "s", i as u32).unwrap())
                    .collect();
                let out = lw.shift_network(m, kind, x, &amount, None).unwrap();
                assert_eq!(out.len(), w);
                assert_eq!(gates(&lw.bit, m), expected(kind, w), "{kind:?} at {w} bits");
            }
        }
    }
}
