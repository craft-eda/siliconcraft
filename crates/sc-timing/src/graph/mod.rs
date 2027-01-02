//! The levelised timing graph.
//!
//! The graph is the pin graph of a [`TimingSource`](crate::source::TimingSource): a vertex per
//! pin, an arc per cell arc, per net connection and per timing check. Vertices are numbered by
//! level, then by source pin ID, so a pass over a level reads and writes a contiguous range and
//! the numbering does not depend on the thread count. The fan-in and fan-out of a vertex are
//! its arcs in arc ID order.
//!
//! - `build`: [`Graph::build`] makes the arcs and the tables from a
//!   [`GraphInput`](crate::source::GraphInput).
//! - `level`: levels by Kahn's counting algorithm (A. B. Kahn, "Topological sorting of large
//!   networks", CACM 5(11):558-562, 1962, doi 10.1145/368996.369025).
//! - `loops`: combinational loops by strongly connected components (R. Tarjan, "Depth-First
//!   Search and Linear Graph Algorithms", SIAM J. Comput. 1(2):146-160, 1972,
//!   doi 10.1137/0201010).
//! - `layout`: the arrays of values per scenario.
//!
//! See the design page `timing-graph`.

use std::collections::BTreeSet;

use craft_db::Csr;

use crate::delay::ArcModel;
use crate::source::SrcPin;
use crate::types::{ArcId, NetIdx};

pub mod bidir;
pub mod build;
pub mod index_build;
pub mod layout;
pub mod level;
pub mod loops;
pub(crate) mod renumber;
#[cfg(test)]
mod tests;

pub use layout::Values;

/// No vertex, no net.
pub const NONE: u32 = u32::MAX;

/// The source pin of a spare slot: no pin.
pub const NO_PIN: SrcPin = SrcPin(u32::MAX);

/// Rows of items: a compressed table as built, with rows that an edit replaced kept apart.
/// A row past the table is empty.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Rows<T> {
    base: Csr<T>,
    /// For each row, the index of its replacement in `extra`, or [`NONE`]; empty while no
    /// row was replaced.
    over: Vec<u32>,
    extra: Vec<Vec<T>>,
}

impl<T> Default for Rows<T> {
    fn default() -> Self {
        Rows {
            base: Csr::default(),
            over: Vec::new(),
            extra: Vec::new(),
        }
    }
}

impl<T: Copy> Rows<T> {
    /// The rows of a compressed table.
    #[must_use]
    pub fn new(base: Csr<T>) -> Self {
        Rows {
            base,
            over: Vec::new(),
            extra: Vec::new(),
        }
    }

    /// The items of row `i`.
    #[must_use]
    pub fn row(&self, i: usize) -> &[T] {
        match self.over.get(i) {
            Some(&k) if k != NONE => &self.extra[k as usize],
            _ if i < self.base.rows() => self.base.row(i),
            _ => &[],
        }
    }

    /// The number of rows: those of the table, or more when an edit set a row past them.
    #[must_use]
    pub fn rows(&self) -> usize {
        self.base.rows().max(self.over.len())
    }

    /// The rows in a new order: row `j` is row `from[j]` of `self`, or empty for [`NONE`].
    /// One pass over the items.
    #[must_use]
    pub fn permuted(&self, from: &[u32]) -> Self {
        let mut base = Csr {
            offsets: Vec::with_capacity(from.len() + 1),
            items: Vec::new(),
        };
        base.offsets.push(0);
        for &i in from {
            if i != NONE {
                base.items.extend_from_slice(self.row(i as usize));
            }
            base.offsets
                .push(u32::try_from(base.items.len()).unwrap_or(NONE));
        }
        Rows::new(base)
    }

    /// Moves the rows from `from` on to start at `to`: the rows in between are empty, or dropped
    /// when `to` is lower. The work is the rows that move (and their items), not the table.
    pub fn shift_tail(&mut self, from: usize, to: usize) {
        if self.base.rows() > from {
            let o = &mut self.base.offsets;
            if to >= from {
                let at = o[from];
                o.splice(from..from, std::iter::repeat_n(at, to - from));
            } else {
                let (lo, hi) = (o[to], o[from]);
                self.base.items.drain(lo as usize..hi as usize);
                o.drain(to..from);
                for x in &mut o[to..] {
                    *x -= hi - lo;
                }
            }
        }
        if to >= from {
            if self.over.len() > from {
                self.over
                    .splice(from..from, std::iter::repeat_n(NONE, to - from));
            }
        } else if self.over.len() > to {
            // The replacements of the rows that go, and of the rows below `from` that a
            // shorter table does not reach, go with them.
            self.over.drain(to..from.min(self.over.len()));
        }
    }

    /// Replaces row `i`.
    pub fn set(&mut self, i: usize, items: Vec<T>) {
        if self.over.len() <= i {
            self.over.resize(i + 1, NONE);
        }
        match self.over[i] {
            NONE => {
                self.over[i] = u32::try_from(self.extra.len()).unwrap_or(NONE);
                self.extra.push(items);
            }
            k => self.extra[k as usize] = items,
        }
    }
}

/// What an arc is.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ArcKind {
    /// A cell arc. The payload indexes [`Graph::models`].
    Cell(u32),
    /// A connection from the driver of a net to one of its sinks.
    Net(NetIdx),
    /// A timing check from a clock pin to a data pin. The payload indexes [`Graph::models`].
    Check(u32),
}

/// The arcs, as parallel columns indexed by [`ArcId`].
#[derive(Clone, Debug, Default, PartialEq)]
pub struct ArcTable {
    /// The vertex the arc starts at.
    pub from: Vec<u32>,
    /// The vertex the arc ends at.
    pub to: Vec<u32>,
    /// What the arc is.
    pub kind: Vec<ArcKind>,
    /// Whether the arc is disabled: it is not timed. Loop breaking, constant nets and
    /// constant propagation disable arcs.
    pub disabled: Vec<bool>,
    /// Whether the arc is left out of the levels because it starts a path: the clock-to-output
    /// arc of a register and the data-to-output arc of a latch. The arc is timed.
    pub cut: Vec<bool>,
}

impl ArcTable {
    /// The number of arcs.
    #[must_use]
    pub fn len(&self) -> usize {
        self.from.len()
    }

    /// True when there are no arcs.
    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.from.is_empty()
    }
}

/// The nets, indexed by [`NetIdx`] (the position in
/// [`GraphInput::nets`](crate::source::GraphInput::nets)).
#[derive(Clone, Debug, Default, PartialEq)]
pub struct NetTable {
    /// The source key of the name of each net.
    pub name_id: Vec<u32>,
    /// The driver vertex of each net, or [`NONE`].
    pub driver: Vec<u32>,
    /// The sink vertices of each net, in the order of [`Graph::key`]: ascending vertex order
    /// in a graph as built.
    pub sinks: Rows<u32>,
    /// Whether each net is a constant: tied to 0 or 1, or driven by the output of a tie cell.
    /// Its net arcs are disabled, so it has no arrival.
    pub tie: Vec<bool>,
    /// The value of each constant net (`tie`); `false` for a net that is not one.
    pub val: Vec<bool>,
}

/// The timing graph. See the module comment.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Graph {
    /// The first vertex of each level range, then the end of the last range: the range of
    /// level `l` is `level_start[l]..level_start[l + 1]`, its vertices first and its spare
    /// slots after them. Vertices past the last range are in the overflow lists.
    pub level_start: Vec<u32>,
    /// The level of each vertex, or [`NONE`] for a spare slot.
    pub vlevel: Vec<u32>,
    /// For each level, its vertices outside its range, ascending.
    pub overflow: Vec<BTreeSet<u32>>,
    /// For each level range, its spare slots that no vertex holds, ascending.
    pub free: Vec<BTreeSet<u32>>,
    /// Whether loop breaking disabled an arc.
    pub loops: bool,
    /// Whether a topology edit patched the graph: then the vertex order is no longer the
    /// order of [`Graph::key`].
    pub edited: bool,
    /// The arcs that end at each vertex, in source order.
    pub fanin: Rows<ArcId>,
    /// The arcs that start at each vertex, in source order.
    pub fanout: Rows<ArcId>,
    /// The arcs.
    pub arcs: ArcTable,
    /// The models of the cell and check arcs, indexed by the payload of [`ArcKind`].
    pub models: Vec<ArcModel>,
    /// The source pin of each vertex, [`NO_PIN`] for a spare slot.
    pub vertex_src: Vec<SrcPin>,
    /// The vertex of each source pin ID, or [`NONE`].
    pub src_vertex: Vec<u32>,
    /// The vertices that stand for a split bidirectional pin, ascending by vertex (see
    /// `bidir`). Each has the source pin of the pin it splits, which stays the vertex of the pin.
    pub shadows: Vec<bidir::ShadowVertex>,
    /// The vertices of `shadows` by the pin they split, ascending: `(source pin, vertex)`.
    pub shadow_pins: Vec<(u32, u32)>,
    /// The nets that a split added, by the net they split: `(net, added net)`, ascending in
    /// both columns. A net that is the first of a pair is a pad net; the added nets follow
    /// every net of the source and are made in the order of the nets they split.
    pub pad_nets: Vec<(u32, u32)>,
    /// The nets.
    pub nets: NetTable,
    /// The vertices that case analysis gave a value on a sink pin (not a driver), ascending:
    /// their net arc is disabled and they carry no arrival. Empty unless
    /// `constants::propagate` ran with such a seed.
    pub sink_const: Vec<u32>,
    /// Whether `constants::propagate` disabled an arc or made a net constant.
    pub derived: bool,
    /// The vertices that hold a constant, ascending: the pins of constant nets, the pins
    /// with a case value (also one on no net) and the outputs whose function the constants
    /// hold, on a net or not. A topology edit that touches none of them, and no net with one
    /// of them, changes no constant (`incr::edit`). As many as the cone of the constants.
    pub const_pins: Vec<u32>,
    /// The arcs `constants::propagate` disabled, ascending. They still count for the levels,
    /// since a build levelises before the pass, and a topology edit levels as a build does.
    /// As many as the arcs of the cone of the constants.
    pub prop_off: Vec<u32>,
}

impl Graph {
    /// The number of vertices, spare slots included.
    #[must_use]
    pub fn vertices(&self) -> usize {
        self.vertex_src.len()
    }

    /// The sinks of the net that vertex `v` drives, through its enabled net arcs. The sinks of a
    /// driver read the slews at the inputs of its cell arcs (the driving-point waveform of the
    /// waveform model, `prop::fwd::drive_shape`), so they are marked with the output of the cell
    /// when one of those slews changes.
    pub fn net_sinks_of(&self, v: usize) -> impl Iterator<Item = u32> + '_ {
        self.fanout.row(v).iter().filter_map(move |a| {
            let ai = a.0 as usize;
            (matches!(self.arcs.kind[ai], ArcKind::Net(_)) && !self.arcs.disabled[ai])
                .then(|| self.arcs.to[ai])
        })
    }

    /// Whether vertex `v` holds a pin: not a spare slot.
    #[must_use]
    pub fn is_live(&self, v: u32) -> bool {
        self.vlevel.get(v as usize).is_some_and(|&l| l != NONE)
    }

    /// The order of vertices that does not depend on the layout: the level, then the source
    /// pin, then the role: the vertex of a pin before the vertices that stand for the pin it
    /// splits (see `bidir`). In a graph as built it is the vertex order.
    #[must_use]
    pub fn key(&self, v: u32) -> (u32, SrcPin, bool) {
        (
            self.vlevel[v as usize],
            self.vertex_src[v as usize],
            self.is_shadow(v),
        )
    }

    /// Whether vertex `v` stands for a pin that the graph split, not for the pin itself.
    #[must_use]
    pub fn is_shadow(&self, v: u32) -> bool {
        !self.shadows.is_empty() && self.shadows.binary_search_by_key(&v, |s| s.vertex).is_ok()
    }

    /// The vertices of level `level` in the order a pass runs them: those of its range in
    /// vertex order, then its overflow list.
    #[must_use]
    pub fn level_verts(&self, level: usize) -> Vec<u32> {
        let l = u32::try_from(level).unwrap_or(NONE);
        let mut out: Vec<u32> = self
            .level_range(level)
            .filter(|&v| self.vlevel[v as usize] == l)
            .collect();
        if let Some(o) = self.overflow.get(level) {
            out.extend(o.iter().copied());
        }
        out
    }

    /// The live vertices in the order of [`Graph::key`]: the vertex order of a fresh build of
    /// the same design. A graph as built is in that order already.
    #[must_use]
    pub fn canonical(&self) -> Vec<u32> {
        let mut out: Vec<u32> = Vec::with_capacity(self.vertices());
        for l in 0..self.levels() {
            let mut verts = self.level_verts(l);
            if self.edited {
                verts.sort_unstable_by_key(|&v| self.key(v));
            }
            out.extend(verts);
        }
        out
    }

    /// The number of vertices in overflow lists.
    #[must_use]
    pub fn overflow_len(&self) -> usize {
        self.overflow.iter().map(BTreeSet::len).sum()
    }

    /// The number of live vertices.
    #[must_use]
    pub fn live(&self) -> usize {
        self.vlevel.iter().filter(|&&l| l != NONE).count()
    }

    /// The level whose range holds vertex `v`, if one does.
    #[must_use]
    pub fn range_level(&self, v: u32) -> Option<usize> {
        if self.level_start.last().is_none_or(|&end| v >= end) {
            return None;
        }
        Some(
            self.level_start
                .partition_point(|&s| s <= v)
                .saturating_sub(1),
        )
    }

    /// The number of levels.
    #[must_use]
    pub fn levels(&self) -> usize {
        self.level_start.len().saturating_sub(1)
    }

    /// The vertices of `level`.
    ///
    /// # Panics
    /// Panics when `level` is not a level of the graph.
    #[must_use]
    pub fn level_range(&self, level: usize) -> std::ops::Range<u32> {
        self.level_start[level]..self.level_start[level + 1]
    }

    /// The vertices that were added for the pin `real`: its driver side, or the end of a port.
    pub fn shadows_of(&self, real: SrcPin) -> impl Iterator<Item = u32> + '_ {
        let from = self.shadow_pins.partition_point(|&(p, _)| p < real.0);
        self.shadow_pins[from..]
            .iter()
            .take_while(move |&&(p, _)| p == real.0)
            .map(|&(_, v)| v)
    }

    /// The nets that a split added for `net`.
    pub fn split_nets_of(&self, net: u32) -> impl Iterator<Item = u32> + '_ {
        let from = self.pad_nets.partition_point(|&(n, _)| n < net);
        self.pad_nets[from..]
            .iter()
            .take_while(move |&&(n, _)| n == net)
            .map(|&(_, v)| v)
    }

    /// Whether net `net` is one that a split added.
    #[must_use]
    pub fn is_added_net(&self, net: u32) -> bool {
        self.pad_nets
            .binary_search_by_key(&net, |&(_, added)| added)
            .is_ok()
    }

    /// Whether vertex `v` is the end of a split port: where the paths that drive the port end.
    #[must_use]
    pub fn is_end(&self, v: u32) -> bool {
        self.shadows
            .binary_search_by_key(&v, |s| s.vertex)
            .is_ok_and(|i| self.shadows[i].end)
    }

    /// The vertex of this graph that stands for vertex `w` of `other`, a graph of the same
    /// design: the vertex of its source pin, or for a vertex that a split added the one that
    /// this graph added for the same pin and role.
    #[must_use]
    pub fn counterpart(&self, other: &Graph, w: u32) -> Option<u32> {
        match other.shadows.binary_search_by_key(&w, |s| s.vertex) {
            Ok(i) => {
                let s = other.shadows[i];
                self.shadows_of(s.real).find(|&x| self.is_end(x) == s.end)
            }
            Err(_) => self.vertex(other.vertex_src[w as usize]),
        }
    }

    /// The vertex where the paths that drive the port `pin` end, when the graph split a
    /// bidirectional port: the port itself starts the paths that it feeds.
    #[must_use]
    pub fn end_vertex(&self, pin: SrcPin) -> Option<u32> {
        self.shadows_of(pin).find(|&v| self.is_end(v))
    }

    /// The vertex of a source pin, if the graph has one.
    #[must_use]
    pub fn vertex(&self, pin: SrcPin) -> Option<u32> {
        self.src_vertex
            .get(pin.0 as usize)
            .copied()
            .filter(|&v| v != NONE)
    }
}
