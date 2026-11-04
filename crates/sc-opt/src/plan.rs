//! Plain data for an edit: what to add and what to move. The builders of C2 fill it; `apply`
//! reads it; `verify` never does.

use sc_core::geom::Point;
use sc_core::id::{InstId, LibCellId, ModuleId, NetId, PinId};

/// A net of a plan: one that exists, or the `k`th new net of the plan (a dense local index into
/// [`BufferPlan::nets`]).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum NetRef {
    /// A net of the design.
    Existing(NetId),
    /// The net `k` of [`BufferPlan::nets`].
    New(u32),
}

/// A new buffer. Its input and output nets are in `module`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct NewBuffer {
    /// The module of the buffer.
    pub module: ModuleId,
    /// The library cell, a buffer by function.
    pub cell: LibCellId,
    /// The position in the overlay, returned by `apply`; the edit does not place the cell.
    pub at: Point,
    /// The net the input pin reads.
    pub input: NetRef,
    /// The net the output pin drives.
    pub output: NetRef,
}

/// A pin that moves to another net.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct PinMove {
    /// The pin.
    pub pin: PinId,
    /// Its new net.
    pub to: NetRef,
}

/// The edit of one flat net. Buffers and nets are in creation order; `apply` creates them in
/// that order, so names and IDs follow the plan.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct BufferPlan {
    /// The design net the plan was made for (the net of the driver's segment). `apply` takes
    /// plans in ascending order of it; a plan without one is not ordered.
    pub net: Option<NetId>,
    /// The modules of the new nets, in creation order. Each gets a scalar net `sc_hfn<k>`.
    pub nets: Vec<ModuleId>,
    /// The new buffers, in creation order. Each gets an instance `g<k>`.
    pub buffers: Vec<NewBuffer>,
    /// The pins that move, in the order of the calls.
    pub moves: Vec<PinMove>,
}

/// A resize: the instance changes to another cell of the same function.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ResizePlan {
    /// The instance.
    pub inst: InstId,
    /// The cell it has; `apply` refuses the plan when the instance has another.
    pub from: LibCellId,
    /// The cell it gets.
    pub to: LibCellId,
}
