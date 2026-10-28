//! Cut points: the places where a module's combinational logic meets a boundary.
//!
//! Two circuits are compared at their cut points. A point names a port bit, a pin of a
//! sequential element, a pin of a cell, a pin of an instance or a pin of a tri-state port
//! node.

use crate::ids::{BInstId, BStrId, CellId, SeqId, TriId};

/// A pin of a sequential element.
#[derive(Copy, Clone, Eq, PartialEq, Ord, PartialOrd, Hash, Debug)]
pub enum SeqPin {
    /// The output.
    Q,
    /// The data input.
    D,
    /// The clock.
    Clk,
    /// The enable of a flop.
    En,
    /// The asynchronous set or reset.
    Async,
    /// The synchronous set or reset.
    Sync,
    /// The gate enable of a latch or clock gate.
    Gate,
    /// The test enable of a clock gate.
    Test,
}

impl SeqPin {
    /// The role in a pairing key: `Q`, `D`, `Clk`, `En`, `Async`, `Sync`, `Gate` or `Test`.
    #[must_use]
    pub const fn role(self) -> &'static str {
        match self {
            SeqPin::Q => "Q",
            SeqPin::D => "D",
            SeqPin::Clk => "Clk",
            SeqPin::En => "En",
            SeqPin::Async => "Async",
            SeqPin::Sync => "Sync",
            SeqPin::Gate => "Gate",
            SeqPin::Test => "Test",
        }
    }
}

/// A pin of a tri-state port node.
#[derive(Copy, Clone, Eq, PartialEq, Ord, PartialOrd, Hash, Debug)]
pub enum TriPin {
    /// The enable.
    En,
    /// The data.
    Data,
}

/// A cut point of one module.
#[derive(Copy, Clone, Eq, PartialEq, Ord, PartialOrd, Hash, Debug)]
pub enum CutPoint {
    /// A port bit, by name.
    Port {
        /// The port name.
        name: BStrId,
        /// The bit index.
        bit: u32,
    },
    /// A pin of a sequential element.
    Seq {
        /// The element.
        seq: SeqId,
        /// The pin.
        pin: SeqPin,
    },
    /// A pin of a cell node. For a fixed cell this is the pin index in the master.
    Cell {
        /// The cell.
        cell: CellId,
        /// The pin.
        pin: u16,
    },
    /// A pin of an instance, by position.
    Inst {
        /// The instance.
        inst: BInstId,
        /// The pin.
        pin: u32,
    },
    /// A pin of a tri-state port node.
    Tri {
        /// The node.
        tri: TriId,
        /// The pin.
        pin: TriPin,
    },
}
