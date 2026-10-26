//! The journal: operations of committed transactions, grouped for undo and redo.

use sc_core::geom::{Dbu, Orient, Point};
use sc_core::id::{BusId, Epoch, InstId, ModuleId, NetId, PinId, PortId};

use crate::column::Column;
use crate::design::Design;
use crate::tables::{BusKind, MasterRef, PlaceStatus, PortDir};

/// One successful [`Txn`](crate::Txn) call with its arguments and results.
#[derive(Clone, Debug)]
pub enum Op {
    /// `add_module`.
    AddModule {
        /// The name text.
        name: String,
        /// The new module.
        id: ModuleId,
    },
    /// `add_inst`.
    AddInst {
        /// The name text.
        name: String,
        /// The parent module.
        parent: ModuleId,
        /// The master.
        master: MasterRef,
        /// The new instance.
        id: InstId,
    },
    /// `add_net` and `add_net_bit`. `add_const_net` logs it, then `SetNetConstant`, when it
    /// makes the net.
    AddNet {
        /// The name text.
        name: String,
        /// The bit index, or `None` for a scalar.
        bit: Option<i32>,
        /// The parent module.
        parent: ModuleId,
        /// The new net.
        id: NetId,
    },
    /// `add_pin` and `add_pin_bit`.
    AddPin {
        /// The instance.
        inst: InstId,
        /// The port name text.
        port: String,
        /// The bit of the vector port, or `None`.
        bit: Option<i32>,
        /// The new pin.
        id: PinId,
    },
    /// `connect`.
    Connect {
        /// The pin.
        pin: PinId,
        /// The instance that owns the pin.
        inst: InstId,
        /// The net the pin joined, or `None` when it was disconnected.
        net: Option<NetId>,
        /// The net the pin had before.
        prev: Option<NetId>,
    },
    /// `place`.
    Place {
        /// The instance.
        inst: InstId,
        /// The position.
        at: Point,
        /// The orientation.
        orient: Orient,
        /// The status.
        status: PlaceStatus,
    },
    /// `delete_inst`.
    DeleteInst {
        /// The instance.
        inst: InstId,
        /// The nets its pins were connected to, sorted and deduplicated.
        nets: Vec<NetId>,
    },
    /// `set_net_constant`.
    SetNetConstant {
        /// The net.
        net: NetId,
        /// The value it is tied to now.
        value: Option<bool>,
        /// The value it was tied to before.
        prev: Option<bool>,
    },
    /// `add_port`.
    AddPort {
        /// The module.
        module: ModuleId,
        /// The name text.
        name: String,
        /// The bit of a vector port, or `None`.
        bit: Option<i32>,
        /// The direction.
        dir: PortDir,
        /// The new port.
        id: PortId,
    },
    /// `connect_port`.
    ConnectPort {
        /// The port.
        port: PortId,
        /// The net the port joined, or `None` when it was disconnected.
        net: Option<NetId>,
        /// The net the port had before.
        prev: Option<NetId>,
    },
    /// `delete_port`.
    DeletePort {
        /// The port.
        port: PortId,
        /// The net the port was connected to.
        net: Option<NetId>,
    },
    /// `add_bus`.
    AddBus {
        /// The module.
        module: ModuleId,
        /// The name text.
        name: String,
        /// The index written first.
        msb: i32,
        /// The index written last.
        lsb: i32,
        /// Whether the vector is a port or a net.
        kind: BusKind,
        /// The new bus.
        id: BusId,
    },
    /// `delete_bus`.
    DeleteBus {
        /// The bus.
        bus: BusId,
    },
    /// `set_top`.
    SetTop {
        /// The top module now.
        top: Option<ModuleId>,
        /// The top module before.
        prev: Option<ModuleId>,
    },
    /// `replace_place_columns`.
    ReplacePlaceColumns {
        /// New x column.
        x: Column<Dbu>,
        /// New y column.
        y: Column<Dbu>,
        /// New orientation column.
        orient: Column<Orient>,
        /// New status column.
        status: Column<PlaceStatus>,
    },
}

/// The records changed by a group, sorted and deduplicated.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Dirty {
    /// Changed instances.
    pub insts: Vec<InstId>,
    /// Changed nets.
    pub nets: Vec<NetId>,
    /// True when a bulk operation changed placement of any number of instances.
    pub all_placement: bool,
}

/// The operations of one committed transaction. Undo and redo apply it as a unit.
#[derive(Clone, Debug)]
pub struct Group {
    /// The label given at commit.
    pub label: String,
    /// The successful calls, in order.
    pub ops: Vec<Op>,
    /// The design before the group.
    pub before: Design,
    /// The design after the group.
    pub after: Design,
    /// The epoch the commit published.
    pub epoch: Epoch,
}

impl Group {
    /// The records this group changed.
    #[must_use]
    pub fn dirty(&self) -> Dirty {
        let mut d = Dirty::default();
        for op in &self.ops {
            match op {
                Op::AddModule { .. }
                | Op::AddPort { .. }
                | Op::AddBus { .. }
                | Op::DeleteBus { .. }
                | Op::SetTop { .. } => {}
                Op::SetNetConstant { net, .. } => d.nets.push(*net),
                Op::ConnectPort { net, prev, .. } => d.nets.extend(net.iter().chain(prev.iter())),
                Op::DeletePort { net, .. } => d.nets.extend(net),
                Op::AddInst { id, .. } => d.insts.push(*id),
                Op::AddNet { id, .. } => d.nets.push(*id),
                Op::AddPin { inst, .. } | Op::Place { inst, .. } => d.insts.push(*inst),
                Op::Connect {
                    inst, net, prev, ..
                } => {
                    d.insts.push(*inst);
                    d.nets.extend(net.iter().chain(prev.iter()));
                }
                Op::DeleteInst { inst, nets } => {
                    d.insts.push(*inst);
                    d.nets.extend(nets);
                }
                Op::ReplacePlaceColumns { .. } => d.all_placement = true,
            }
        }
        d.insts.sort_unstable();
        d.insts.dedup();
        d.nets.sort_unstable();
        d.nets.dedup();
        d
    }
}
