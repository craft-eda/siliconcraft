//! The buffer at an input port: the edit that puts one buffer between a top-level input port and
//! the pins its net drives in the top module.
//!
//! The port stays bound to its net and keeps what cannot move: the other ports of the top module
//! on the net (output ports bound to it) and the child pins that close a cycle. Every other pin
//! of the root segment (the leaf sinks and the child pins that lead into a module) moves to the
//! new net that the buffer drives, so the port drives the buffer input and the fixed boundaries
//! only, and what lies inside the child modules goes with their pins. The cell and the place
//! are the caller's (`sc-app` sizes it with the timer).

use sc_core::geom::Point;
use sc_core::id::LibCellId;

use crate::plan::{BufferPlan, NetRef, NewBuffer, PinMove};
use crate::segment::{Entry, Segments};

/// The plan of one buffer `cell` placed at `at` (its origin) behind the input port that drives
/// `segs`. `None` when a cell output pin drives the net, or when no pin of the root segment can
/// move. `BufferPlan::net` is left to the caller.
#[must_use]
pub fn port_buffer(segs: &Segments, cell: LibCellId, at: Point) -> Option<BufferPlan> {
    let root = segs.segs.first()?;
    let Entry::TopPort(_) = root.entry else {
        return None;
    };
    let to = NetRef::New(0);
    let moves: Vec<PinMove> = root
        .sinks
        .iter()
        .copied()
        .chain(root.pins.iter().filter(|p| p.movable()).map(|p| p.pin))
        .map(|pin| PinMove { pin, to })
        .collect();
    if moves.is_empty() {
        return None;
    }
    Some(BufferPlan {
        net: None,
        nets: vec![root.module],
        buffers: vec![NewBuffer {
            module: root.module,
            cell,
            at,
            input: NetRef::Existing(root.net),
            output: to,
        }],
        moves,
        punches: Vec::new(),
    })
}
