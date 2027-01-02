//! The buffer at an input port: the edit that puts one buffer between a top-level input port and
//! the pins its net drives in the top module.
//!
//! The port stays bound to its net and keeps what cannot move: the other ports of the top module
//! on the net (output ports bound to it) and the child pins that close a cycle. Every other pin
//! of the root segment (the leaf sinks and the child pins that lead into a module) moves to the
//! new net that the buffer drives, so the port drives the buffer input and the fixed boundaries
//! only, and what lies inside the child modules goes with their pins. The cell and the place
//! are the caller's (`sc-app` sizes it with the timer).

use craft_core::geom::Point;
use craft_core::id::LibCellId;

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
        port_moves: Vec::new(),
    })
}

#[cfg(test)]
mod tests {
    use craft_core::id::{ModuleId, NetId, PinId, PortId};

    use super::*;
    use crate::segment::{Link, PinEdge, PortEdge, Segment};

    /// The root segment of net 7 in module 3, with the given leaf sinks and child pins, and a
    /// segment inside a child whose sink is pin 99.
    fn segments(entry: Entry, sinks: &[u32], pins: &[(u32, Link)]) -> Segments {
        let root = Segment {
            module: ModuleId::new(3),
            net: NetId::new(7),
            parent: None,
            depth: 0,
            entry,
            ports: vec![PortEdge {
                port: PortId::new(1),
                link: Link::Open,
            }],
            sinks: sinks.iter().map(|&p| PinId::new(p)).collect(),
            pins: pins
                .iter()
                .map(|&(p, link)| PinEdge {
                    pin: PinId::new(p),
                    link,
                })
                .collect(),
        };
        let child = Segment {
            module: ModuleId::new(4),
            net: NetId::new(8),
            parent: Some(0),
            depth: 1,
            entry: Entry::Port(PortId::new(2)),
            ports: Vec::new(),
            sinks: vec![PinId::new(99)],
            pins: Vec::new(),
        };
        Segments {
            segs: vec![root, child],
            post: vec![1, 0],
        }
    }

    fn plan(segs: &Segments) -> Option<BufferPlan> {
        port_buffer(segs, LibCellId::new(5), Point { x: 10, y: 20 })
    }

    #[test]
    fn the_leaf_sinks_and_the_child_pins_move_and_a_cycle_pin_stays() {
        let segs = segments(
            Entry::TopPort(PortId::new(0)),
            &[11, 12],
            &[(21, Link::Child(1)), (22, Link::Cycle), (23, Link::Open)],
        );
        let to = NetRef::New(0);
        let got = plan(&segs).unwrap();
        // Pin 22 closes a cycle and stays. Pin 99 is inside the child and goes with pin 21.
        let moved = |p| PinMove {
            pin: PinId::new(p),
            to,
        };
        assert_eq!(got.moves, [11, 12, 21, 23].map(moved));
        // One buffer from the net of the port to the new net, in the module of the port.
        assert_eq!(got.nets, [ModuleId::new(3)]);
        assert_eq!(
            got.buffers,
            [NewBuffer {
                module: ModuleId::new(3),
                cell: LibCellId::new(5),
                at: Point { x: 10, y: 20 },
                input: NetRef::Existing(NetId::new(7)),
                output: to,
            }]
        );
        // The output port on the net stays: nothing is punched and no net is named.
        assert_eq!((got.net, got.punches.len()), (None, 0));
    }

    #[test]
    fn a_net_of_a_cell_and_a_net_with_nothing_to_move_have_no_plan() {
        let port = Entry::TopPort(PortId::new(0));
        assert_eq!(
            plan(&segments(Entry::Driver(PinId::new(1)), &[11], &[])),
            None
        );
        assert_eq!(plan(&segments(port, &[], &[(22, Link::Cycle)])), None);
        assert!(plan(&segments(port, &[11], &[])).is_some());
    }
}
