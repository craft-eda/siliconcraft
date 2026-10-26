//! Design tables. Each table is a set of equally long columns.
//!
//! IDs are row indexes. Rows are never removed: a deleted row keeps its place and has
//! `alive == false`. Each table offers `push` for a full row, `push_tombstone` for a
//! padding row and `kill` to mark a row dead.

use sc_core::geom::{Dbu, Orient, Point, Rect};
use sc_core::id::{
    BusId, InstId, IoPinId, LayerId, LibCellId, ModuleId, NameId, NetId, PinId, PortId, RowId,
    TrackId,
};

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

/// The direction of a module port.
#[derive(Copy, Clone, Eq, PartialEq, Hash, Debug)]
pub enum PortDir {
    /// Driven from outside the module.
    Input,
    /// Driven by the module.
    Output,
    /// Driven from both sides.
    Inout,
}

/// What a declared bus range belongs to.
#[derive(Copy, Clone, Eq, PartialEq, Hash, Debug)]
pub enum BusKind {
    /// A vector port.
    Port,
    /// A vector net.
    Net,
}

/// The in-memory value of "no bit index" in a bit column. It is not a valid bit.
pub(crate) const NO_BIT: i32 = i32::MIN;

/// The in-memory value of "no net" in a column of net IDs.
pub(crate) const NO_NET: u32 = u32::MAX;

/// The in-memory value of "no layer" in a column of layer IDs.
pub(crate) const NO_LAYER: u32 = u32::MAX;

/// True when `r.lo` is not above or right of `r.hi`. Rectangles in the database are
/// normalised.
pub(crate) fn is_normalised(r: &Rect) -> bool {
    r.lo.x <= r.hi.x && r.lo.y <= r.hi.y
}

/// The direction along which a track pattern runs.
#[derive(Copy, Clone, Eq, PartialEq, Hash, Debug)]
pub enum TrackDir {
    /// Tracks are vertical lines at X positions.
    X,
    /// Tracks are horizontal lines at Y positions.
    Y,
}

fn bit_opt(raw: i32) -> Option<i32> {
    (raw != NO_BIT).then_some(raw)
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
    /// X of the lower-left corner of the instance's bounding box after orientation, as DEF
    /// `PLACED` gives it.
    pub x: Column<Dbu>,
    /// Y of the lower-left corner of the instance's bounding box after orientation, as DEF
    /// `PLACED` gives it.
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
    /// The bit index of a bus bit, or `i32::MIN` for a scalar. See [`NetTable::bit_of`].
    pub bit: Column<i32>,
    /// `Some(v)` for a net tied to logic value `v`.
    pub constant: Column<Option<bool>>,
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

    /// Appends a live scalar net that is not tied to a value.
    pub(crate) fn push(&mut self, name: NameId, parent: ModuleId) -> NetId {
        self.push_bit(name, None, parent)
    }

    /// Appends a live net with an optional bit index, not tied to a value.
    pub(crate) fn push_bit(&mut self, name: NameId, bit: Option<i32>, parent: ModuleId) -> NetId {
        let id = NetId::new(self.name.push(name));
        self.parent.push(parent);
        self.alive.push(true);
        self.bit.push(bit.unwrap_or(NO_BIT));
        self.constant.push(None);
        id
    }

    /// The bit index of the net, or `None` for a scalar.
    #[must_use]
    pub fn bit_of(&self, id: NetId) -> Option<i32> {
        bit_opt(*self.bit.get(id.raw()))
    }

    /// The logic value the net is tied to, if any.
    #[must_use]
    pub fn constant_of(&self, id: NetId) -> Option<bool> {
        *self.constant.get(id.raw())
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
    /// The bit of a vector port of a module master, or `i32::MIN` for none. Library cell
    /// pins have none. See [`PinTable::bit_of`].
    pub bit: Column<i32>,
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
        self.push_bit(inst, port, None, net)
    }

    /// Appends a live pin on bit `bit` of a vector port.
    pub(crate) fn push_bit(
        &mut self,
        inst: InstId,
        port: NameId,
        bit: Option<i32>,
        net: Option<NetId>,
    ) -> PinId {
        let id = PinId::new(self.inst.push(inst));
        self.port.push(port);
        self.net.push(net);
        self.alive.push(true);
        self.prev_in_inst.push(NO_PIN);
        self.bit.push(bit.unwrap_or(NO_BIT));
        id
    }

    /// The bit of the vector port the pin is on, or `None`.
    #[must_use]
    pub fn bit_of(&self, id: PinId) -> Option<i32> {
        bit_opt(*self.bit.get(id.raw()))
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
    /// Row name.
    pub name: Column<NameId>,
    /// Site name.
    pub site: Column<NameId>,
    /// Origin of the first site.
    pub origin: Column<Point>,
    /// Orientation.
    pub orient: Column<Orient>,
    /// Number of sites.
    pub count: Column<u32>,
    /// Distance between sites. A vertical row has `step.x == 0`.
    pub step: Column<Point>,
    /// False for deleted rows.
    pub alive: Column<bool>,
}

impl RowTable {
    /// The number of rows, including dead ones.
    #[must_use]
    pub fn len(&self) -> u32 {
        self.site.len()
    }

    /// True when there are no rows.
    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.site.is_empty()
    }

    /// Appends a live row.
    pub(crate) fn push(
        &mut self,
        name: NameId,
        site: NameId,
        origin: Point,
        orient: Orient,
        count: u32,
        step: Point,
    ) -> RowId {
        let id = RowId::new(self.site.push(site));
        self.name.push(name);
        self.origin.push(origin);
        self.orient.push(orient);
        self.count.push(count);
        self.step.push(step);
        self.alive.push(true);
        id
    }

    /// Appends a dead padding row.
    pub(crate) fn push_tombstone(&mut self) -> RowId {
        let id = self.push(
            PAD_NAME,
            PAD_NAME,
            Point::default(),
            Orient::N,
            0,
            Point::default(),
        );
        self.kill(id);
        id
    }

    /// Marks a row dead.
    pub(crate) fn kill(&mut self, id: RowId) {
        self.alive.set(id.raw(), false);
    }

    /// True when the row is live.
    #[must_use]
    pub fn is_alive(&self, id: RowId) -> bool {
        *self.alive.get(id.raw())
    }
}

/// Track patterns: `count` parallel routing tracks on a layer, `step` apart from `start`.
#[derive(Clone, Debug, Default)]
pub struct TrackTable {
    /// The layer the tracks are on.
    pub layer: Column<LayerId>,
    /// The direction of the pattern.
    pub dir: Column<TrackDir>,
    /// The position of the first track along the other axis.
    pub start: Column<Dbu>,
    /// The number of tracks.
    pub count: Column<u32>,
    /// The distance between tracks.
    pub step: Column<Dbu>,
    /// False for deleted rows.
    pub alive: Column<bool>,
}

impl TrackTable {
    /// The number of rows, including dead ones.
    #[must_use]
    pub fn len(&self) -> u32 {
        self.layer.len()
    }

    /// True when there are no rows.
    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.layer.is_empty()
    }

    /// Appends a live track pattern.
    pub(crate) fn push(
        &mut self,
        layer: LayerId,
        dir: TrackDir,
        start: Dbu,
        count: u32,
        step: Dbu,
    ) -> TrackId {
        let id = TrackId::new(self.layer.push(layer));
        self.dir.push(dir);
        self.start.push(start);
        self.count.push(count);
        self.step.push(step);
        self.alive.push(true);
        id
    }

    /// Appends a dead padding row.
    pub(crate) fn push_tombstone(&mut self) -> TrackId {
        let id = self.push(LayerId::new(0), TrackDir::X, 0, 0, 0);
        self.kill(id);
        id
    }

    /// Marks a track pattern dead.
    pub(crate) fn kill(&mut self, id: TrackId) {
        self.alive.set(id.raw(), false);
    }

    /// True when the track pattern is live.
    #[must_use]
    pub fn is_alive(&self, id: TrackId) -> bool {
        *self.alive.get(id.raw())
    }
}

/// I/O pins: the physical pin of a top-module port. A port can have several.
#[derive(Clone, Debug, Default)]
pub struct IoPinTable {
    /// The top-module port the pin belongs to.
    pub port: Column<PortId>,
    /// The layer of the pin shape, or `u32::MAX` for none. See [`IoPinTable::layer_of`].
    pub layer: Column<u32>,
    /// The pin shape, relative to `at`.
    pub shape: Column<Rect>,
    /// The location of the pin.
    pub at: Column<Point>,
    /// The orientation.
    pub orient: Column<Orient>,
    /// Placement status.
    pub status: Column<PlaceStatus>,
    /// False for deleted rows.
    pub alive: Column<bool>,
}

impl IoPinTable {
    /// The number of rows, including dead ones.
    #[must_use]
    pub fn len(&self) -> u32 {
        self.port.len()
    }

    /// True when there are no rows.
    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.port.is_empty()
    }

    /// Appends a live, unplaced I/O pin with no layer and an empty shape.
    pub(crate) fn push(&mut self, port: PortId) -> IoPinId {
        let id = IoPinId::new(self.port.push(port));
        self.layer.push(NO_LAYER);
        self.shape.push(Rect {
            lo: Point::default(),
            hi: Point::default(),
        });
        self.at.push(Point::default());
        self.orient.push(Orient::N);
        self.status.push(PlaceStatus::Unplaced);
        self.alive.push(true);
        id
    }

    /// Appends a dead padding row.
    pub(crate) fn push_tombstone(&mut self) -> IoPinId {
        let id = self.push(PortId::new(0));
        self.kill(id);
        id
    }

    /// Marks an I/O pin dead.
    pub(crate) fn kill(&mut self, id: IoPinId) {
        self.alive.set(id.raw(), false);
    }

    /// True when the I/O pin is live.
    #[must_use]
    pub fn is_alive(&self, id: IoPinId) -> bool {
        *self.alive.get(id.raw())
    }

    /// The layer of the pin shape, if it has one.
    #[must_use]
    pub fn layer_of(&self, id: IoPinId) -> Option<LayerId> {
        let raw = *self.layer.get(id.raw());
        (raw != NO_LAYER).then(|| LayerId::new(raw))
    }
}

/// Module ports. Port order within a module is ascending [`PortId`]; it is the positional
/// connection order.
#[derive(Clone, Debug, Default)]
pub struct PortTable {
    /// Module that owns the port.
    pub module: Column<ModuleId>,
    /// Port name.
    pub name: Column<NameId>,
    /// The bit of a vector port, or `i32::MIN` for a scalar. See [`PortTable::bit_of`].
    pub bit: Column<i32>,
    /// Direction.
    pub dir: Column<PortDir>,
    /// Net inside the module the port is connected to, or `u32::MAX` for none. See
    /// [`PortTable::net_of`].
    pub net: Column<u32>,
    /// False for deleted rows.
    pub alive: Column<bool>,
}

impl PortTable {
    /// The number of rows, including dead ones.
    #[must_use]
    pub fn len(&self) -> u32 {
        self.module.len()
    }

    /// True when there are no rows.
    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.module.is_empty()
    }

    /// Appends a live port.
    pub(crate) fn push(
        &mut self,
        module: ModuleId,
        name: NameId,
        bit: Option<i32>,
        dir: PortDir,
        net: Option<NetId>,
    ) -> PortId {
        let id = PortId::new(self.module.push(module));
        self.name.push(name);
        self.bit.push(bit.unwrap_or(NO_BIT));
        self.dir.push(dir);
        self.net.push(net.map_or(NO_NET, NetId::raw));
        self.alive.push(true);
        id
    }

    /// Appends a dead padding row.
    pub(crate) fn push_tombstone(&mut self) -> PortId {
        let id = self.push(ModuleId::new(0), PAD_NAME, None, PortDir::Input, None);
        self.kill(id);
        id
    }

    /// Marks a port dead.
    pub(crate) fn kill(&mut self, id: PortId) {
        self.alive.set(id.raw(), false);
    }

    /// True when the port is live.
    #[must_use]
    pub fn is_alive(&self, id: PortId) -> bool {
        *self.alive.get(id.raw())
    }

    /// The bit of the port, or `None` for a scalar.
    #[must_use]
    pub fn bit_of(&self, id: PortId) -> Option<i32> {
        bit_opt(*self.bit.get(id.raw()))
    }

    /// The net the port is connected to, if any.
    #[must_use]
    pub fn net_of(&self, id: PortId) -> Option<NetId> {
        let raw = *self.net.get(id.raw());
        (raw != NO_NET).then(|| NetId::new(raw))
    }
}

/// Declared ranges of vector ports and nets, so a writer repeats `[3:0]` versus `[0:3]`.
#[derive(Clone, Debug, Default)]
pub struct BusTable {
    /// Module that declares the vector.
    pub module: Column<ModuleId>,
    /// Vector name.
    pub name: Column<NameId>,
    /// The index written first.
    pub msb: Column<i32>,
    /// The index written last.
    pub lsb: Column<i32>,
    /// Whether the vector is a port or a net.
    pub kind: Column<BusKind>,
    /// False for deleted rows.
    pub alive: Column<bool>,
}

impl BusTable {
    /// The number of rows, including dead ones.
    #[must_use]
    pub fn len(&self) -> u32 {
        self.module.len()
    }

    /// True when there are no rows.
    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.module.is_empty()
    }

    /// Appends a live bus.
    pub(crate) fn push(
        &mut self,
        module: ModuleId,
        name: NameId,
        msb: i32,
        lsb: i32,
        kind: BusKind,
    ) -> BusId {
        let id = BusId::new(self.module.push(module));
        self.name.push(name);
        self.msb.push(msb);
        self.lsb.push(lsb);
        self.kind.push(kind);
        self.alive.push(true);
        id
    }

    /// Appends a dead padding row.
    pub(crate) fn push_tombstone(&mut self) -> BusId {
        let id = self.push(ModuleId::new(0), PAD_NAME, 0, 0, BusKind::Port);
        self.kill(id);
        id
    }

    /// Marks a bus dead.
    pub(crate) fn kill(&mut self, id: BusId) {
        self.alive.set(id.raw(), false);
    }

    /// True when the bus is live.
    #[must_use]
    pub fn is_alive(&self, id: BusId) -> bool {
        *self.alive.get(id.raw())
    }
}
