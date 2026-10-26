//! Design tables. Each table is a set of equally long columns.
//!
//! IDs are row indexes. Rows are never removed: a deleted row keeps its place and has
//! `alive == false`. Each table offers `push` for a full row, `push_tombstone` for a
//! padding row and `kill` to mark a row dead.

use sc_core::geom::{Dbu, Orient, Point};
use sc_core::id::{InstId, LibCellId, ModuleId, NameId, NetId, PinId};

use crate::column::Column;

/// What an instance is an instance of.
#[derive(Copy, Clone, Eq, PartialEq, Hash, Debug)]
pub enum MasterRef {
    /// A library cell.
    LibCell(LibCellId),
    /// A module of the design.
    Module(ModuleId),
}

/// How firmly an instance is placed.
#[derive(Copy, Clone, Eq, PartialEq, Hash, Debug, Default)]
pub enum PlaceStatus {
    /// No location yet.
    #[default]
    Unplaced,
    /// Placed by a tool, may move.
    Placed,
    /// Placed and must not move.
    Fixed,
}

/// The value used for fields of padding rows.
const PAD_NAME: NameId = NameId::new(0);

/// The link value for "no pin" in the derived pin-list columns.
pub(crate) const NO_PIN: u32 = u32::MAX;

/// Modules.
#[derive(Clone, Debug, Default)]
pub struct ModuleTable {
    /// Module name.
    pub name: Column<NameId>,
    /// False for deleted rows.
    pub alive: Column<bool>,
}

impl ModuleTable {
    /// The number of rows, including dead ones.
    #[must_use]
    pub fn len(&self) -> u32 {
        self.name.len()
    }

    /// True when there are no rows.
    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.name.is_empty()
    }

    /// Appends a live module.
    pub(crate) fn push(&mut self, name: NameId) -> ModuleId {
        let id = ModuleId::new(self.name.push(name));
        self.alive.push(true);
        id
    }

    /// Appends a dead padding row.
    pub(crate) fn push_tombstone(&mut self) -> ModuleId {
        let id = self.push(PAD_NAME);
        self.kill(id);
        id
    }

    /// Marks a module dead.
    pub(crate) fn kill(&mut self, id: ModuleId) {
        self.alive.set(id.raw(), false);
    }

    /// True when the module is live.
    #[must_use]
    pub fn is_alive(&self, id: ModuleId) -> bool {
        *self.alive.get(id.raw())
    }
}

/// Instances.
#[derive(Clone, Debug, Default)]
pub struct InstTable {
    /// Instance name.
    pub name: Column<NameId>,
    /// Module that contains the instance.
    pub parent: Column<ModuleId>,
    /// What the instance is an instance of.
    pub master: Column<MasterRef>,
    /// False for deleted rows.
    pub alive: Column<bool>,
    /// X of the origin.
    pub x: Column<Dbu>,
    /// Y of the origin.
    pub y: Column<Dbu>,
    /// Orientation.
    pub orient: Column<Orient>,
    /// Placement status.
    pub status: Column<PlaceStatus>,
    /// Newest pin ever added to the instance, or `u32::MAX` for none. Derived: the head
    /// of the instance's pin list, see `PinTable::prev_in_inst`.
    pub last_pin: Column<u32>,
}

impl InstTable {
    /// The number of rows, including dead ones.
    #[must_use]
    pub fn len(&self) -> u32 {
        self.name.len()
    }

    /// True when there are no rows.
    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.name.is_empty()
    }

    /// Appends a live, unplaced instance at the origin with north orientation.
    pub(crate) fn push(&mut self, name: NameId, parent: ModuleId, master: MasterRef) -> InstId {
        let id = InstId::new(self.name.push(name));
        self.parent.push(parent);
        self.master.push(master);
        self.alive.push(true);
        self.x.push(0);
        self.y.push(0);
        self.orient.push(Orient::N);
        self.status.push(PlaceStatus::Unplaced);
        self.last_pin.push(NO_PIN);
        id
    }

    /// Appends a dead padding row.
    pub(crate) fn push_tombstone(&mut self) -> InstId {
        let id = self.push(
            PAD_NAME,
            ModuleId::new(0),
            MasterRef::Module(ModuleId::new(0)),
        );
        self.kill(id);
        id
    }

    /// Marks an instance dead.
    pub(crate) fn kill(&mut self, id: InstId) {
        self.alive.set(id.raw(), false);
    }

    /// True when the instance is live.
    #[must_use]
    pub fn is_alive(&self, id: InstId) -> bool {
        *self.alive.get(id.raw())
    }

    /// Sets location, orientation and status.
    pub(crate) fn place(&mut self, id: InstId, at: Point, orient: Orient, status: PlaceStatus) {
        self.x.set(id.raw(), at.x);
        self.y.set(id.raw(), at.y);
        self.orient.set(id.raw(), orient);
        self.status.set(id.raw(), status);
    }
}

/// Nets.
#[derive(Clone, Debug, Default)]
pub struct NetTable {
    /// Net name.
    pub name: Column<NameId>,
    /// Module that contains the net.
    pub parent: Column<ModuleId>,
    /// False for deleted rows.
    pub alive: Column<bool>,
}

impl NetTable {
    /// The number of rows, including dead ones.
    #[must_use]
    pub fn len(&self) -> u32 {
        self.name.len()
    }

    /// True when there are no rows.
    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.name.is_empty()
    }

    /// Appends a live net.
    pub(crate) fn push(&mut self, name: NameId, parent: ModuleId) -> NetId {
        let id = NetId::new(self.name.push(name));
        self.parent.push(parent);
        self.alive.push(true);
        id
    }

    /// Appends a dead padding row.
    pub(crate) fn push_tombstone(&mut self) -> NetId {
        let id = self.push(PAD_NAME, ModuleId::new(0));
        self.kill(id);
        id
    }

    /// Marks a net dead.
    pub(crate) fn kill(&mut self, id: NetId) {
        self.alive.set(id.raw(), false);
    }

    /// True when the net is live.
    #[must_use]
    pub fn is_alive(&self, id: NetId) -> bool {
        *self.alive.get(id.raw())
    }
}

/// Instance pins. Append-only adjacency store with one row per instance pin.
#[derive(Clone, Debug, Default)]
pub struct PinTable {
    /// Instance that owns the pin.
    pub inst: Column<InstId>,
    /// Port name on the master.
    pub port: Column<NameId>,
    /// Connected net, if any.
    pub net: Column<Option<NetId>>,
    /// False for deleted rows.
    pub alive: Column<bool>,
    /// The pin added to the same instance just before this one, or `u32::MAX` for none.
    /// Derived: dead pins are not linked after a rebuild.
    pub prev_in_inst: Column<u32>,
}

impl PinTable {
    /// The number of rows, including dead ones.
    #[must_use]
    pub fn len(&self) -> u32 {
        self.inst.len()
    }

    /// True when there are no rows.
    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.inst.is_empty()
    }

    /// Appends a live pin.
    pub(crate) fn push(&mut self, inst: InstId, port: NameId, net: Option<NetId>) -> PinId {
        let id = PinId::new(self.inst.push(inst));
        self.port.push(port);
        self.net.push(net);
        self.alive.push(true);
        self.prev_in_inst.push(NO_PIN);
        id
    }

    /// Appends a dead padding row.
    pub(crate) fn push_tombstone(&mut self) -> PinId {
        let id = self.push(InstId::new(0), PAD_NAME, None);
        self.kill(id);
        id
    }

    /// Marks a pin dead.
    pub(crate) fn kill(&mut self, id: PinId) {
        self.alive.set(id.raw(), false);
    }

    /// True when the pin is live.
    #[must_use]
    pub fn is_alive(&self, id: PinId) -> bool {
        *self.alive.get(id.raw())
    }
}

/// Placement rows.
#[derive(Clone, Debug, Default)]
pub struct RowTable {
    /// Site name.
    pub site: Column<NameId>,
    /// Origin of the first site.
    pub origin: Column<Point>,
    /// Orientation.
    pub orient: Column<Orient>,
    /// Number of sites.
    pub count: Column<u32>,
    /// Distance between sites.
    pub step: Column<Point>,
}

impl RowTable {
    /// The number of rows.
    #[must_use]
    pub fn len(&self) -> u32 {
        self.site.len()
    }

    /// True when there are no rows.
    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.site.is_empty()
    }

    /// Appends a row and returns its index.
    pub fn push(
        &mut self,
        site: NameId,
        origin: Point,
        orient: Orient,
        count: u32,
        step: Point,
    ) -> u32 {
        let i = self.site.push(site);
        self.origin.push(origin);
        self.orient.push(orient);
        self.count.push(count);
        self.step.push(step);
        i
    }
}
