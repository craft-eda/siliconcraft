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

use sc_db::Csr;

use crate::delay::ArcModel;
use crate::source::SrcPin;
use crate::types::{ArcId, NetIdx};

pub mod build;
pub mod index_build;
pub mod layout;
pub mod level;
pub mod loops;
#[cfg(test)]
mod tests;

pub use layout::Values;

/// No vertex, no net.
pub const NONE: u32 = u32::MAX;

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
    /// Whether the arc is disabled: it is not timed. Loop breaking disables arcs; case analysis
    /// will too (#127).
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
    /// The sink vertices of each net, in ascending vertex order.
    pub sinks: Csr<u32>,
    /// Whether each net is a constant: tied to 0 or 1, or driven by the output of a tie cell.
    /// Its net arcs are disabled, so it has no arrival.
    pub tie: Vec<bool>,
}

/// The timing graph. See the module comment.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Graph {
    /// The first vertex of each level, then the number of vertices: level `l` holds the vertices
    /// `level_start[l]..level_start[l + 1]`.
    pub level_start: Vec<u32>,
    /// The arcs that end at each vertex, in arc ID order.
    pub fanin: Csr<ArcId>,
    /// The arcs that start at each vertex, in arc ID order.
    pub fanout: Csr<ArcId>,
    /// The arcs.
    pub arcs: ArcTable,
    /// The models of the cell and check arcs, indexed by the payload of [`ArcKind`].
    pub models: Vec<ArcModel>,
    /// The source pin of each vertex.
    pub vertex_src: Vec<SrcPin>,
    /// The vertex of each source pin ID, or [`NONE`].
    pub src_vertex: Vec<u32>,
    /// The nets.
    pub nets: NetTable,
}

impl Graph {
    /// The number of vertices.
    #[must_use]
    pub fn vertices(&self) -> usize {
        self.vertex_src.len()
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

    /// The vertex of a source pin, if the graph has one.
    #[must_use]
    pub fn vertex(&self, pin: SrcPin) -> Option<u32> {
        self.src_vertex
            .get(pin.0 as usize)
            .copied()
            .filter(|&v| v != NONE)
    }
}
