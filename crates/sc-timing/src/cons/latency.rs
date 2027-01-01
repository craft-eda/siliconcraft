//! The lookup of network latencies by pin: the `set_clock_latency` rows of the constraints and
//! the latency annotations of the design (`crate::annot`), both resolved to vertices.
//!
//! A reader asks for the latency of one clock edge at one pin. Without an index that is a scan
//! of every latency row of the constraints, so a design with one row for each clock gate costs
//! pins times gates. The index keeps the rows of a pin together (a binary search by vertex) and
//! the rows on a clock in a short list of their own, so a lookup costs the rows of that pin and
//! clock.
//!
//! Precedence at a pin (`crate::checks::network_latency`): the annotation for the clock, edge and
//! kind, then the last matching row of the constraints on the pin, then the last matching row on
//! the clock, then 0. The propagated value of a clock that is propagated at the pin comes before
//! all of them and is not read here.
//!
//! Memory: 8 bytes for each latency row on a pin, 4 for each on a clock, and 24 for each
//! annotation.

use super::{Latency, Resolved, Target};
use crate::types::{ClockId, El, Rf, VertexId};

/// One latency annotation, resolved: the value at `vertex` for `clock`, the edge at the pin
/// and the analysis kind, in ps.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct AnnotRow {
    /// The pin.
    pub vertex: VertexId,
    /// The clock.
    pub clock: ClockId,
    /// The edge at the pin.
    pub rf: Rf,
    /// Early or late.
    pub el: El,
    /// The network latency in ps.
    pub value: f64,
}

impl AnnotRow {
    fn key(&self) -> (u32, u32, u8, u8) {
        (self.vertex.0, self.clock.0, self.rf as u8, self.el as u8)
    }
}

/// The index of the network latencies of a [`Resolved`], by pin.
///
/// The lists derived from `Resolved::latency` ([`LatencyIndex::reindex`]) are made again at the
/// end of the resolution and after a renumbering; `annot` is set by the timer from the design
/// (`Timer` resolves the entries of the extension to vertices).
#[derive(Clone, Debug, Default, PartialEq)]
pub struct LatencyIndex {
    /// `(vertex, row)` of every network latency row on a pin, ascending.
    by_pin: Vec<(u32, u32)>,
    /// The rows of `Resolved::latency` on a clock (network latencies), in command order.
    by_clock: Vec<u32>,
    /// The number of rows of `Resolved::latency` the lists above were made from.
    rows: usize,
    /// The annotations, ascending by pin, clock, edge and kind, without a repeated key.
    annot: Vec<AnnotRow>,
}

impl LatencyIndex {
    /// The lists of the network rows of `latency`; the annotations stay as they are.
    pub fn reindex(&mut self, latency: &[Latency]) {
        self.by_pin.clear();
        self.by_clock.clear();
        self.rows = latency.len();
        for (i, l) in latency.iter().enumerate() {
            if l.source {
                continue;
            }
            let i = u32::try_from(i).unwrap_or(u32::MAX);
            match l.target {
                Target::Pin(v) => self.by_pin.push((v.0, i)),
                Target::Clock(_) => self.by_clock.push(i),
            }
        }
        self.by_pin.sort_unstable();
    }

    /// The annotations of the timer: sorted by key here. A key that repeats keeps the last row.
    pub fn set_annotations(&mut self, mut rows: Vec<AnnotRow>) {
        rows.sort_by_key(AnnotRow::key);
        // `dedup_by` drops the later of two equal keys; the last one must win.
        rows.reverse();
        rows.dedup_by(|a, b| a.key() == b.key());
        rows.reverse();
        self.annot = rows;
    }

    /// The annotations, ascending by key.
    #[must_use]
    pub fn annotations(&self) -> &[AnnotRow] {
        &self.annot
    }

    /// The annotations with their vertices numbered again by `new_of`, sorted again.
    pub fn renumber_annotations(&mut self, new_of: impl Fn(VertexId) -> VertexId) {
        let rows: Vec<AnnotRow> = self
            .annot
            .iter()
            .map(|r| AnnotRow {
                vertex: new_of(r.vertex),
                ..*r
            })
            .collect();
        self.set_annotations(rows);
    }

    /// The annotation of `clock`, edge `rf` and kind `el` at `pin`.
    #[must_use]
    pub fn annotation(&self, pin: VertexId, clock: ClockId, rf: Rf, el: El) -> Option<f64> {
        if self.annot.is_empty() {
            return None;
        }
        let key = (pin.0, clock.0, rf as u8, el as u8);
        self.annot
            .binary_search_by(|r| r.key().cmp(&key))
            .ok()
            .map(|i| self.annot[i].value)
    }

    /// The value of the last row of `latency` on the pin `pin` that applies to `clock`, edge
    /// and kind.
    #[must_use]
    fn pin_row(
        &self,
        latency: &[Latency],
        pin: VertexId,
        clock: ClockId,
        rf: Rf,
        el: El,
    ) -> Option<f64> {
        let from = self.by_pin.partition_point(|&(v, _)| v < pin.0);
        let to = self.by_pin.partition_point(|&(v, _)| v <= pin.0);
        self.by_pin[from..to]
            .iter()
            .rev()
            .map(|&(_, i)| &latency[i as usize])
            .find(|l| l.rf == rf && l.el == el && l.clock.is_none_or(|k| k == clock))
            .map(|l| l.value)
    }

    /// The value of the last row of `latency` on `clock` itself that applies to the edge and
    /// kind.
    #[must_use]
    fn clock_row(&self, latency: &[Latency], clock: ClockId, rf: Rf, el: El) -> Option<f64> {
        self.by_clock
            .iter()
            .rev()
            .map(|&i| &latency[i as usize])
            .find(|l| {
                l.rf == rf
                    && l.el == el
                    && l.clock.is_none_or(|k| k == clock)
                    && l.target == Target::Clock(clock)
            })
            .map(|l| l.value)
    }
}

/// The network latency of `clock` in ps for edge `rf` at `pin` and kind `el`, by the
/// precedence of the module comment; without a pin only the rows on the clock count.
pub(crate) fn lookup(res: &Resolved, pin: Option<VertexId>, clock: ClockId, rf: Rf, el: El) -> f64 {
    pin.and_then(|p| res.lat_index.annotation(p, clock, rf, el))
        .unwrap_or_else(|| res.constraint_latency(pin, clock, rf, el))
}

impl Resolved {
    /// The network latency given to the pin `pin` itself for `clock`, edge `rf` and kind `el`:
    /// the annotation of the design, then the last matching row of the constraints on the pin;
    /// `None` without either (a latency on the clock does not count).
    #[must_use]
    pub fn own_latency(&self, pin: VertexId, clock: ClockId, rf: Rf, el: El) -> Option<f64> {
        let ix = &self.lat_index;
        ix.annotation(pin, clock, rf, el)
            .or_else(|| ix.pin_row(&self.latency, pin, clock, rf, el))
    }

    /// The network latency of `clock` in ps for edge `rf` at `pin` and kind `el` as the
    /// constraints give it, with the annotations of the design left out: the last matching
    /// row on the pin, then the last matching row on the clock, then 0.
    #[must_use]
    pub fn constraint_latency(&self, pin: Option<VertexId>, clock: ClockId, rf: Rf, el: El) -> f64 {
        let ix = &self.lat_index;
        debug_assert_eq!(
            ix.rows,
            self.latency.len(),
            "the latency index is out of date: call `LatencyIndex::reindex` after a change of `latency`"
        );
        pin.and_then(|p| ix.pin_row(&self.latency, p, clock, rf, el))
            .or_else(|| ix.clock_row(&self.latency, clock, rf, el))
            .unwrap_or(0.0)
    }

    /// Makes the lookup lists of `latency` again; call it after any change of `latency`.
    pub fn reindex_latency(&mut self) {
        let Resolved {
            latency, lat_index, ..
        } = self;
        lat_index.reindex(latency);
    }
}
