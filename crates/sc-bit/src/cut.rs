//! Cut points: the places where a module's combinational logic meets a boundary.
//!
//! Two circuits are compared at their cut points. A point names a port bit, a pin of a
//! sequential element, a pin of a cell, a pin of an instance or a pin of a tri-state port
//! node.

use crate::ids::{BInstId, BPortId, BStrId, CellId, NodeId, SeqId, TriId};
use crate::ir::BitIr;
use crate::kind::{BitPortDir, NodeKind};

/// A port bit as stored.
#[derive(Copy, Clone, Eq, PartialEq, Debug)]
pub struct PortInfo {
    /// The port name.
    pub name: BStrId,
    /// The bit index.
    pub bit: u32,
    /// The direction.
    pub dir: BitPortDir,
    /// The raw driver: the literal of an input node or an output driver, or the tri-state
    /// port node ID for a tri-state port.
    pub driver: u32,
    /// Whether the port is one bit that the RTL declares with a range (`logic [0:0] q`); the
    /// netlist writes it as a vector, `q[0]`, and not as the scalar `q`.
    pub vector: bool,
}

impl BitIr {
    /// A port bit with typed fields.
    ///
    /// # Panics
    /// Panics when `p` is not a port of this value.
    #[must_use]
    pub fn port_info(&self, p: BPortId) -> PortInfo {
        let i = p.raw();
        PortInfo {
            name: BStrId::new(*self.ports.name.get(i)),
            bit: *self.ports.bit.get(i),
            dir: *self.ports.dir.get(i),
            driver: *self.ports.driver.get(i),
            vector: *self.ports.vector.get(i) != 0,
        }
    }
}

/// Whether node `n` is a source of the combinational logic of its module: node 0, a module
/// input, the output of a sequential element, a cell output (a fixed cell included) or an
/// instance output. The `and` and `xor` nodes are logic between cut points.
///
/// # Panics
/// Panics when `n` is not a node of `ir`.
#[must_use]
pub fn is_cut_point(ir: &BitIr, n: NodeId) -> bool {
    !matches!(ir.node_kind(n), NodeKind::And | NodeKind::Xor)
}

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
