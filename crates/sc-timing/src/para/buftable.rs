//! The nets a buffered-net model times, in one flat table: a slot per flat net, a row per
//! selected net and one array of the sinks of the selected nets.
//!
//! Memory: 4 bytes a net, 40 a selected net (the load, the place of its sinks, the buffers, the
//! area and the fingerprint of its spec) and 32 a sink of a selected net (16 per edge). A
//! replaced net leaves its row and sinks behind as garbage until a compaction, which runs when
//! the garbage passes half of the sink array and an eighth of the nets (so that its pass over
//! the nets is paid for by the replaced nets), so the sink part is at most twice the live one
//! plus 32 bytes per eighth of a net. While a table is made anew the pieces, the old table and
//! the new one live together, so the peak of a bulk update is three times the live sinks. With the model off the table is empty: no byte per net.
//!
//! A full build fills its rows per task of a split by cost (`cost_ranges`) and assembles the
//! table in one parallel pass: offsets by a prefix sum over the tasks, then each task copies its
//! own range, so the result does not depend on the thread count. A local update appends in net
//! order, its work is the edit's. Readers widen `f32` to `f64`, which is exact, so every value
//! the timer computes is `f64` and the rounding is part of the model.

use sc_buffer::buffered::{BufNetEst, BufNetIn, BufOut, BufferedModel, SinkEst};

use super::estimator::Fingerprint;
use crate::types::Rf;

/// A slot of no row.
pub const NO_ROW: u32 = u32::MAX;

/// How the wire of a selected net reaches the model (`timing.buffered_wire`).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum BufWireKind {
    /// The net's Steiner tree.
    Tree,
    /// The strip bound of the bounding box of the pins: one pass over the pins, no tree.
    Bound,
}

/// The row of one selected net. `first` indexes the sink array: the sinks of a rising edge in
/// sink order, then those of a falling edge.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct BufRow {
    /// The load the driver sees, by edge at the sinks.
    pub load_ff: [f32; 2],
    /// The first sink of the net in the sink array.
    pub first: u32,
    /// The sinks of the net.
    pub sinks: u32,
    /// The buffers of the model on the net.
    pub buffers: u32,
    /// Their area in um^2.
    pub area_um2: f32,
    /// The fingerprint of the spec the row was made from; zero without a wire context, where
    /// the rows of the marked nets are always made again.
    pub spec: Fingerprint,
}

impl BufRow {
    /// The row of the estimate `e` for `sinks` sinks at `first`.
    #[allow(
        clippy::cast_possible_truncation,
        reason = "the model stores f32: the rounding is part of the model"
    )]
    fn of(e: &BufNetEst, first: u32, sinks: u32, spec: Fingerprint) -> BufRow {
        BufRow {
            load_ff: [e.driver_load_ff[0] as f32, e.driver_load_ff[1] as f32],
            first,
            sinks,
            buffers: e.buffers,
            area_um2: e.area_um2 as f32,
            spec,
        }
    }

    /// The length of the net's range in the sink array.
    fn span(&self) -> usize {
        self.sinks as usize * 2
    }
}

/// One selected net as the readers see it.
#[derive(Clone, Copy, Debug)]
pub struct BufRef<'a> {
    row: &'a BufRow,
    sinks: &'a [SinkEst],
}

impl BufRef<'_> {
    /// The load the driver sees for edge `rf` at the sinks, in fF.
    #[must_use]
    pub fn load_ff(&self, rf: Rf) -> f64 {
        f64::from(self.row.load_ff[rf.idx()])
    }

    /// The hop of sink `sink` for edge `rf` when the driver slew is `drv_slew`: delay and slew,
    /// no fallback; the model's numbers stand as they are.
    #[must_use]
    pub fn hop(&self, sink: usize, rf: Rf, drv_slew: f64) -> (f64, f64) {
        let e = &self.sinks[sink + rf.idx() * self.row.sinks as usize];
        (e.delay_ps(drv_slew), f64::from(e.slew_ps))
    }

    /// The buffers of the model on the net.
    #[must_use]
    pub fn buffers(&self) -> u32 {
        self.row.buffers
    }

    /// Their area in um^2.
    #[must_use]
    pub fn area_um2(&self) -> f64 {
        f64::from(self.row.area_um2)
    }

    /// The estimate of sink `sink` for edge `rf`.
    #[must_use]
    pub fn sink(&self, sink: usize, rf: Rf) -> SinkEst {
        self.sinks[sink + rf.idx() * self.row.sinks as usize]
    }

    /// The sinks of the net.
    #[must_use]
    pub fn sink_count(&self) -> usize {
        self.row.sinks as usize
    }
}

/// The rows one task made, in net order, with sinks of its own: `first` of a row indexes
/// [`BufPiece::sinks`].
#[derive(Debug, Default)]
pub struct BufPiece {
    /// The net and its row.
    pub rows: Vec<(u32, BufRow)>,
    /// The sinks of the rows.
    pub sinks: Vec<SinkEst>,
    area: Vec<(u32, f64)>,
}

impl BufPiece {
    /// Asks `model` for net `n` and keeps its row when the net is selected; returns whether it
    /// is. A rejected net leaves nothing behind.
    pub fn eval(
        &mut self,
        n: u32,
        spec: Fingerprint,
        model: &dyn BufferedModel,
        q: &BufNetIn<'_>,
    ) -> bool {
        let count = q.sinks.len();
        let base = self.sinks.len();
        self.sinks.resize(base + count * 2, SinkEst::default());
        let (rise, fall) = self.sinks[base..].split_at_mut(count);
        let mut out = BufOut {
            sink: [rise, fall],
            area_at: &mut self.area,
        };
        let Some(e) = model.net(q, &mut out) else {
            self.sinks.truncate(base);
            return false;
        };
        let (first, sinks) = (
            u32::try_from(base).unwrap_or(NO_ROW),
            u32::try_from(count).unwrap_or(NO_ROW),
        );
        self.rows.push((n, BufRow::of(&e, first, sinks, spec)));
        true
    }

    /// Keeps the row `old` has for net `n` when it was made from the spec `spec`; returns
    /// whether it did. No tree and no evaluation: the net did not change.
    pub fn keep(&mut self, n: u32, spec: Fingerprint, old: &BufTable) -> bool {
        let Some((row, sinks)) = old.row(n as usize) else {
            return false;
        };
        if row.spec != spec {
            return false;
        }
        let first = u32::try_from(self.sinks.len()).unwrap_or(NO_ROW);
        self.sinks.extend_from_slice(sinks);
        self.rows.push((n, BufRow { first, ..*row }));
        true
    }

    /// The rows of `pieces` in order, each with its sinks.
    pub fn all(pieces: &[BufPiece]) -> impl Iterator<Item = (u32, &BufRow, &[SinkEst])> {
        pieces.iter().flat_map(|p| {
            p.rows.iter().map(move |(n, r)| {
                let at = r.first as usize;
                (*n, r, &p.sinks[at..at + r.span()])
            })
        })
    }
}

/// Where a trial stood before it changed the table: what [`BufTable::rollback`] goes back to.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct BufMark {
    rows: usize,
    sinks: usize,
    garbage: usize,
}

/// The flat table of the nets the model times. See the module comment.
#[derive(Clone, Debug, Default)]
pub struct BufTable {
    slot: Vec<u32>,
    rows: Vec<BufRow>,
    sinks: Vec<SinkEst>,
    /// Sink array entries of replaced rows, not yet compacted.
    garbage: usize,
}

impl BufTable {
    /// A table of `nets` nets with no row.
    #[must_use]
    pub fn on(nets: usize) -> BufTable {
        BufTable {
            slot: craft_kernel::map_range(nets, |_| NO_ROW),
            ..BufTable::default()
        }
    }

    /// Net `n` when the model times it.
    #[inline]
    #[must_use]
    pub fn get(&self, n: usize) -> Option<BufRef<'_>> {
        self.row(n).map(|(row, sinks)| BufRef { row, sinks })
    }

    /// The row and the sinks of net `n`.
    #[inline]
    fn row(&self, n: usize) -> Option<(&BufRow, &[SinkEst])> {
        let &s = self.slot.get(n)?;
        if s == NO_ROW {
            return None;
        }
        let row = &self.rows[s as usize];
        let at = row.first as usize;
        Some((row, &self.sinks[at..at + row.span()]))
    }

    /// The slot of net `n`, for a journal.
    #[must_use]
    pub fn slot_of(&self, n: usize) -> u32 {
        self.slot.get(n).copied().unwrap_or(NO_ROW)
    }

    /// The nets with a row, ascending.
    #[must_use]
    pub fn nets(&self) -> Vec<u32> {
        craft_kernel::compact(self.slot.len(), |n| self.slot[n] != NO_ROW)
    }

    /// Replaces the whole table for `nets` nets with `pieces`, whose rows are in net order. One
    /// parallel pass: offsets by a prefix sum over the pieces, then each piece copies its own
    /// range, so the table does not depend on the thread count.
    pub fn install(&mut self, nets: usize, pieces: &[BufPiece]) {
        let mut row_at = Vec::with_capacity(pieces.len() + 1);
        let mut sink_at = Vec::with_capacity(pieces.len() + 1);
        let (mut r, mut s) = (0_usize, 0_usize);
        for p in pieces {
            row_at.push(r);
            sink_at.push(s);
            r += p.rows.len();
            s += p.sinks.len();
        }
        row_at.push(r);
        sink_at.push(s);
        let mut rows = craft_kernel::map_range(r, |_| BufRow::of_nothing());
        craft_kernel::for_ranges_mut(&mut rows, &row_at, |k, out| {
            let base = u32::try_from(sink_at[k]).unwrap_or(NO_ROW);
            for (o, (_, row)) in out.iter_mut().zip(&pieces[k].rows) {
                *o = BufRow {
                    first: row.first + base,
                    ..*row
                };
            }
        });
        let mut sinks = craft_kernel::map_range(s, |_| SinkEst::default());
        craft_kernel::for_ranges_mut(&mut sinks, &sink_at, |k, out| {
            out.copy_from_slice(&pieces[k].sinks);
        });
        let net_of: Vec<u32> = {
            let mut v = craft_kernel::map_range(r, |_| NO_ROW);
            craft_kernel::for_ranges_mut(&mut v, &row_at, |k, out| {
                for (o, (n, _)) in out.iter_mut().zip(&pieces[k].rows) {
                    *o = *n;
                }
            });
            v
        };
        self.slot = craft_kernel::scatter(nets, NO_ROW, r, |i| {
            Some((net_of[i], u32::try_from(i).unwrap_or(NO_ROW)))
        });
        self.rows = rows;
        self.sinks = sinks;
        self.garbage = 0;
    }

    /// Replaces the nets of `list` (ascending, all below the table's nets): those in `pieces`
    /// get their new row, the others lose theirs. Appends in net order; its work is the edit's.
    /// With `may_compact` a compaction runs when the garbage asks for one; a trial passes
    /// `false`, since [`BufTable::rollback`] truncates.
    pub fn patch(&mut self, list: &[u32], pieces: &[BufPiece], may_compact: bool) {
        let mut new = BufPiece::all(pieces).peekable();
        for &n in list {
            let old = self.slot[n as usize];
            if old != NO_ROW {
                self.garbage += self.rows[old as usize].span();
            }
            self.slot[n as usize] = NO_ROW;
            if let Some(&(m, row, sinks)) = new.peek()
                && m == n
            {
                let first = u32::try_from(self.sinks.len()).unwrap_or(NO_ROW);
                self.sinks.extend_from_slice(sinks);
                self.slot[n as usize] = u32::try_from(self.rows.len()).unwrap_or(NO_ROW);
                self.rows.push(BufRow { first, ..*row });
                let _ = new.next();
            }
        }
        if may_compact && self.garbage * 2 > self.sinks.len() && self.garbage >= self.slot.len() / 8
        {
            self.compact();
        }
    }

    /// Drops the garbage: rows in net order, one parallel pass (offsets by a prefix sum, then
    /// each net copies its own range), so the result does not depend on the thread count.
    pub fn compact(&mut self) {
        let live = self.nets();
        let Some(offsets) = craft_kernel::row_offsets(live.len(), |i| {
            let r = &self.rows[self.slot[live[i] as usize] as usize];
            u32::try_from(r.span()).unwrap_or(NO_ROW)
        }) else {
            // Not reachable: the sink array is indexed by `u32`, and the offsets are of its
            // live part. The garbage stays until the next rebuild.
            return;
        };
        let sinks = craft_kernel::fill_rows(&offsets, SinkEst::default(), |i, out| {
            let r = &self.rows[self.slot[live[i] as usize] as usize];
            let at = r.first as usize;
            out.copy_from_slice(&self.sinks[at..at + r.span()]);
        });
        let rows = craft_kernel::map_range(live.len(), |i| BufRow {
            first: offsets[i],
            ..self.rows[self.slot[live[i] as usize] as usize]
        });
        self.slot = craft_kernel::scatter(self.slot.len(), NO_ROW, live.len(), |i| {
            Some((live[i], u32::try_from(i).unwrap_or(NO_ROW)))
        });
        self.rows = rows;
        self.sinks = sinks;
        self.garbage = 0;
    }

    /// The state to go back to after a trial.
    #[must_use]
    pub fn mark(&self) -> BufMark {
        BufMark {
            rows: self.rows.len(),
            sinks: self.sinks.len(),
            garbage: self.garbage,
        }
    }

    /// Back to `m`, with the slots a trial saved put back first by the caller.
    pub fn rollback(&mut self, m: BufMark) {
        self.rows.truncate(m.rows);
        self.sinks.truncate(m.sinks);
        self.garbage = m.garbage;
    }

    /// Puts back the slot of net `n`.
    pub fn set_slot(&mut self, n: usize, slot: u32) {
        self.slot[n] = slot;
    }

    /// The table for flat nets numbered again: net `i` takes the place of old net `from[i]`
    /// (`graph::NONE` for a new net). A row no net takes is garbage.
    pub fn renumber(&mut self, from: &[u32]) {
        if self.slot.is_empty() {
            return;
        }
        let slot: Vec<u32> = from
            .iter()
            .map(|&i| self.slot.get(i as usize).copied().unwrap_or(NO_ROW))
            .collect();
        self.slot = slot;
        self.recount();
    }

    /// The nets from `from` on take the places from `to` on, and the places between have no
    /// row. A row of a net that is dropped is garbage. The work is the nets that move.
    pub fn shift_tail(&mut self, from: usize, to: usize) {
        if self.slot.is_empty() {
            return;
        }
        let tail = self.slot.split_off(from.min(self.slot.len()));
        for s in self.slot.iter().skip(to) {
            if *s != NO_ROW {
                self.garbage += self.rows[*s as usize].span();
            }
        }
        self.slot.resize(to, NO_ROW);
        self.slot.extend(tail);
    }

    /// The table for `nets` flat nets: new nets have no row, a row of a dropped net is garbage.
    pub fn resize(&mut self, nets: usize) {
        // Off the end only, so a topology edit does no work in the number of nets.
        for s in self.slot.iter().skip(nets) {
            if *s != NO_ROW {
                self.garbage += self.rows[*s as usize].span();
            }
        }
        self.slot.resize(nets, NO_ROW);
    }

    /// Net `n` has no row any more.
    pub fn clear_net(&mut self, n: usize) {
        let old = self.slot_of(n);
        if old != NO_ROW {
            self.garbage += self.rows[old as usize].span();
            self.slot[n] = NO_ROW;
        }
    }

    fn recount(&mut self) {
        let live: usize = self
            .slot
            .iter()
            .filter(|&&s| s != NO_ROW)
            .map(|&s| self.rows[s as usize].span())
            .sum();
        self.garbage = self.sinks.len() - live;
    }

    /// Whether the new row `row` with `sinks` is what net `n` has, bit for bit.
    #[must_use]
    pub fn same(&self, n: usize, row: &BufRow, sinks: &[SinkEst]) -> bool {
        self.row(n).is_some_and(|here| same_net(here, (row, sinks)))
    }

    /// The first difference of net `n` here and net `m` of `other`, row by row, so the garbage
    /// and the compaction state do not count.
    #[must_use]
    pub fn difference(&self, n: usize, other: &BufTable, m: usize) -> Option<String> {
        match (self.row(n), other.row(m)) {
            (None, None) => None,
            (Some(here), Some(there)) => {
                (!same_net(here, there)).then(|| format!("{here:?} and {there:?}"))
            }
            (here, there) => Some(format!(
                "{} and {}",
                if here.is_some() { "a row" } else { "no row" },
                if there.is_some() { "a row" } else { "no row" }
            )),
        }
    }

    /// The number of sink array entries of replaced rows, for tests.
    #[cfg(test)]
    pub(crate) fn garbage(&self) -> usize {
        self.garbage
    }

    /// The length of the sink array, for tests.
    #[cfg(test)]
    pub(crate) fn sink_len(&self) -> usize {
        self.sinks.len()
    }
}

impl BufRow {
    fn of_nothing() -> BufRow {
        BufRow {
            load_ff: [0.0; 2],
            first: 0,
            sinks: 0,
            buffers: 0,
            area_um2: 0.0,
            spec: [0; 2],
        }
    }
}

/// Whether two nets read the same, bit for bit.
fn same_net(a: (&BufRow, &[SinkEst]), b: (&BufRow, &[SinkEst])) -> bool {
    same_row(a.0, b.0)
        && a.1.len() == b.1.len()
        && a.1.iter().zip(b.1).all(|(x, y)| same_sink(x, y))
}

/// Everything of a row but its place in the sink array and its spec.
fn same_row(a: &BufRow, b: &BufRow) -> bool {
    a.load_ff.map(f32::to_bits) == b.load_ff.map(f32::to_bits)
        && a.sinks == b.sinks
        && a.buffers == b.buffers
        && a.area_um2.to_bits() == b.area_um2.to_bits()
}

fn same_sink(a: &SinkEst, b: &SinkEst) -> bool {
    a.delay0_ps.to_bits() == b.delay0_ps.to_bits()
        && a.per_slew.to_bits() == b.per_slew.to_bits()
        && a.slew_ps.to_bits() == b.slew_ps.to_bits()
        && a.per_um.to_bits() == b.per_um.to_bits()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn row(n: u32, sinks: &[f32]) -> BufPiece {
        let s: Vec<SinkEst> = sinks
            .iter()
            .map(|&d| SinkEst {
                delay0_ps: d,
                ..SinkEst::default()
            })
            .collect();
        BufPiece {
            rows: vec![(
                n,
                BufRow {
                    load_ff: [1.0, 2.0],
                    first: 0,
                    sinks: u32::try_from(sinks.len() / 2).unwrap(),
                    buffers: 1,
                    area_um2: 3.0,
                    spec: [u64::from(n), 0],
                },
            )],
            sinks: s,
            area: Vec::new(),
        }
    }

    #[test]
    fn a_piece_keeps_a_row_of_the_same_spec_only() {
        let mut t = BufTable::on(3);
        t.install(3, &[row(1, &[5.0, 6.0])]);
        let mut p = BufPiece::default();
        assert!(!p.keep(0, [0, 0], &t));
        assert!(!p.keep(1, [9, 0], &t));
        assert!(p.keep(1, [1, 0], &t));
        assert_eq!(p.sinks[1].delay0_ps, 6.0);
    }

    #[test]
    fn install_gives_the_rows_of_the_pieces_in_net_order() {
        let mut t = BufTable::on(4);
        t.install(4, &[row(1, &[1.0, 2.0]), row(3, &[3.0, 4.0, 5.0, 6.0])]);
        assert_eq!(t.nets(), vec![1, 3]);
        assert!(t.get(0).is_none());
        let n3 = t.get(3).unwrap();
        assert_eq!(n3.sink_count(), 2);
        assert_eq!(n3.sink(1, Rf::Fall).delay0_ps, 6.0);
        assert_eq!(n3.load_ff(Rf::Fall), 2.0);
    }

    /// A patch and a compaction leave the same table for the readers as a fresh install, and a
    /// compaction drops the garbage.
    #[test]
    fn patch_and_compact_read_as_a_fresh_table() {
        let mut t = BufTable::on(4);
        t.install(4, &[row(1, &[1.0, 2.0]), row(3, &[3.0, 4.0])]);
        t.patch(&[1, 2], &[row(2, &[7.0, 8.0])], false);
        assert_eq!(t.nets(), vec![2, 3]);
        assert_eq!(t.garbage(), 2);
        let mut fresh = BufTable::on(4);
        fresh.install(4, &[row(2, &[7.0, 8.0]), row(3, &[3.0, 4.0])]);
        for n in 0..4 {
            assert_eq!(t.difference(n, &fresh, n), None, "net {n}");
        }
        t.compact();
        assert_eq!((t.garbage(), t.sink_len()), (0, 4));
        for n in 0..4 {
            assert_eq!(t.difference(n, &fresh, n), None, "net {n}");
        }
    }

    /// A rollback puts a trial back: the rows it appended are gone and the slots read as before.
    #[test]
    fn a_rollback_leaves_the_table_as_it_was() {
        let mut t = BufTable::on(3);
        t.install(3, &[row(1, &[1.0, 2.0])]);
        let (m, s) = (t.mark(), t.slot_of(1));
        t.patch(&[1], &[row(1, &[9.0, 9.0])], false);
        assert_eq!(t.get(1).unwrap().sink(0, Rf::Rise).delay0_ps, 9.0);
        t.set_slot(1, s);
        t.rollback(m);
        assert_eq!(t.sink_len(), 2);
        assert_eq!(t.get(1).unwrap().sink(0, Rf::Rise).delay0_ps, 1.0);
    }

    #[test]
    fn renumber_and_resize_keep_the_rows_of_the_nets_that_stay() {
        let mut t = BufTable::on(3);
        t.install(3, &[row(0, &[1.0, 2.0]), row(2, &[3.0, 4.0])]);
        t.renumber(&[2, u32::MAX, 1]);
        assert_eq!(t.get(0).unwrap().sink(0, Rf::Rise).delay0_ps, 3.0);
        assert!(t.get(1).is_none() && t.get(2).is_none());
        assert_eq!(t.garbage(), 2);
        t.resize(5);
        assert_eq!(t.nets(), vec![0]);
    }

    /// Mutation: a table with the model off answers no net, with no memory per net.
    #[test]
    fn an_empty_table_has_no_row() {
        let t = BufTable::default();
        assert!(t.get(0).is_none());
        assert_eq!(t.slot_of(7), NO_ROW);
        assert_eq!(t.nets(), Vec::<u32>::new());
    }
}
