//! The edit of the engine: a closed set of plans an existing writer takes.

use craft_core::geom::Point;
use craft_core::id::{InstId, LibCellId, ModuleId, NetId, PinId};

use crate::plan::{BufferPlan, ResizePlan};
use crate::swap::SwapPlan;

/// One edit of the netlist. Each variant is a plan an existing writer takes; [`super::apply()`] is
/// the only code that makes them.
#[derive(Clone, Debug)]
pub enum Edit {
    /// The driver takes another cell of its footprint.
    Resize(ResizePlan),
    /// Two input pins of the same function trade their nets.
    Swap(SwapPlan),
    /// New buffers behind which sinks move.
    Insert(BufferPlan),
    /// A buffer is taken out; its loads go to its input net.
    Unbuffer(Unbuffer),
    /// A copy of a gate drives some of its loads.
    Clone(CloneEdit),
}

/// The removal of one buffer.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Unbuffer {
    /// The buffer.
    pub inst: InstId,
    /// The net on its input pin, which the loads join.
    pub input: NetId,
    /// The net on its output pin.
    pub output: NetId,
}

/// The clone of a combinational gate.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct CloneEdit {
    /// The gate.
    pub inst: InstId,
    /// Its module, where the copy and its net are made.
    pub module: ModuleId,
    /// The net the gate drives.
    pub net: NetId,
    /// The cell of the copy.
    pub cell: LibCellId,
    /// Where the copy is put.
    pub at: Point,
    /// The load pins that move to the copy.
    pub moved: Vec<PinId>,
    /// The instances of those pins.
    pub load_insts: Vec<InstId>,
}
