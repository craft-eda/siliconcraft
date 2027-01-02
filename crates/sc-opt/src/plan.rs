//! Plain data for an edit: what to add and what to move. The builders of C2 fill it; `apply`
//! reads it; `verify` never does.

use craft_core::geom::Point;
use craft_core::id::{InstId, LibCellId, ModuleId, NetId, PinId, PortId};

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

/// An output port of the top module that is bound to another net. The port keeps its name,
/// direction and place; only the net it reads changes.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct PortMove {
    /// The port.
    pub port: PortId,
    /// Its new net.
    pub to: NetRef,
}

/// A punched port: a new scalar port on `module` bound to the new net `net`, and a new pin of
/// the one instance `inst` of the module on the new net `outer` of the parent module. An output
/// port takes the signal up from a net a new buffer drives; an input port ([`Punch::input`])
/// brings it down from `outer` to the loads on `net`. Applying it adds the port, binds it, adds
/// the pin and connects it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Punch {
    /// The module that gets the port.
    pub module: ModuleId,
    /// The one instance of `module`.
    pub inst: InstId,
    /// The index of the net in [`BufferPlan::nets`] that the port is bound to (in `module`).
    pub net: u32,
    /// The index of the net in [`BufferPlan::nets`] that the instance pin joins (in the parent
    /// module of `inst`).
    pub outer: u32,
    /// Whether the port is an input (the signal goes down into `module`), else an output.
    pub input: bool,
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
    /// The new ports, in creation order. `apply` makes them after the nets and before the
    /// buffers; the port and the nets of a punch carry the name of the net `net`.
    pub punches: Vec<Punch>,
    /// The output ports of the top module that move to a new net, in the order of the calls.
    pub port_moves: Vec<PortMove>,
}

impl BufferPlan {
    /// The port `port` of the root net `root` moves to the new net `k` of a buffer: the buffer takes
    /// the root net instead, so `port` stays on the net of its name, and what stayed on the root net
    /// (the driver pin `driver`, the pins `stay_pins`, the ports `stay_ports` and the inputs of the
    /// first buffers) goes to the new net. Without such a move the plan is left as it is.
    pub fn swap_root_net(
        &mut self,
        root: NetId,
        port: PortId,
        driver: PinId,
        stay_pins: &[PinId],
        stay_ports: &[PortId],
    ) {
        let Some(at) = self.port_moves.iter().position(|m| m.port == port) else {
            return;
        };
        let NetRef::New(k) = self.port_moves.remove(at).to else {
            return;
        };
        let (old, new) = (NetRef::Existing(root), NetRef::New(k));
        let flip = |r: NetRef| {
            if r == new {
                old
            } else if r == old {
                new
            } else {
                r
            }
        };
        for b in &mut self.buffers {
            b.input = flip(b.input);
            b.output = flip(b.output);
        }
        // What was behind the buffer is on the root net now: no move.
        self.moves.retain_mut(|m| {
            m.to = flip(m.to);
            m.to != old
        });
        self.port_moves.retain_mut(|m| {
            m.to = flip(m.to);
            m.to != old
        });
        self.moves.push(PinMove {
            pin: driver,
            to: new,
        });
        for &pin in stay_pins {
            self.moves.push(PinMove { pin, to: new });
        }
        for &q in stay_ports {
            if q != port {
                self.port_moves.push(PortMove { port: q, to: new });
            }
        }
    }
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
