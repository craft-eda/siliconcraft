//! The journal: operations of committed transactions, grouped for undo and redo.

use sc_core::geom::{Dbu, Orient, Point};
use sc_core::id::{InstId, ModuleId, NetId, PinId};

use crate::column::Column;
use crate::db::Epoch;
use crate::design::Design;
use crate::tables::{MasterRef, PlaceStatus};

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
    /// `add_net`.
    AddNet {
        /// The name text.
        name: String,
        /// The parent module.
        parent: ModuleId,
        /// The new net.
        id: NetId,
    },
    /// `add_pin`.
    AddPin {
        /// The instance.
        inst: InstId,
        /// The port name text.
        port: String,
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
                Op::AddModule { .. } => {}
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
