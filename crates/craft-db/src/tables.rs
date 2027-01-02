//! Design tables. Each table is a set of equally long columns.
//!
//! IDs are row indexes. Rows are never removed: a deleted row keeps its place and has
//! `alive == false`. Each table offers `push` for a full row, `push_tombstone` for a
//! padding row and `kill` to mark a row dead.

use std::sync::Arc;

use crate::tracks::TrackMask;
use craft_core::geom::{Dbu, Orient, Point, Rect};
use craft_core::id::{
    BlockageId, BusId, DpRegionId, GroupId, InstId, IoPinId, LayerId, LibCellId, ModuleId, NameId,
    NetId, PinId, PortId, RegionId, RowId, ScopeId, SegId, TrackId,
};
use craft_core::mask::Mask;
use craft_core::scope::ScopeState;

use crate::column::Column;
use crate::route_tables::{RouteKind, RouteShape, RouteStatus, Seg, SegForm};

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

/// Where an instance comes from. Stored as a code in the checkpoint (`Netlist` 0, `Repair` 1, `Hold` 2);
/// a new variant gets the next code and codes are never renumbered.
#[derive(Copy, Clone, Eq, PartialEq, Hash, Debug, Default)]
pub enum InstOrigin {
    /// Part of the netlist as read or synthesised.
    #[default]
    Netlist,
    /// Inserted by a design-rule repair step (the stage `buffer`, the phase `design_rules` of `optimize`), which may take
    /// it out again.
    Repair,
    /// Inserted by the hold repair (the phase `hold` of `optimize`). The design-rule
    /// steps never take it out; the hold repair may.
    Hold,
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

/// The in-memory value of "no group" in a column of group IDs.
pub(crate) const NO_GROUP: u32 = u32::MAX;

/// The in-memory value of "no region" in a column of region IDs.
pub(crate) const NO_REGION: u32 = u32::MAX;

/// What a blockage keeps out of its rectangle.
#[derive(Copy, Clone, Eq, PartialEq, Hash, Debug)]
pub enum BlockageKind {
    /// No instance may be placed in the rectangle.
    Placement,
    /// A placer should avoid the rectangle, but may use it.
    PlacementSoft,
    /// Instances may cover at most `max_density` percent of the rectangle.
    PlacementPartial,
    /// No routing on one layer in the rectangle.
    Routing,
}

/// What a region is for.
#[derive(Copy, Clone, Eq, PartialEq, Hash, Debug)]
pub enum RegionKind {
    /// Its groups must be inside, and other instances outside.
    Fence,
    /// Its groups should be inside, and other instances may be too.
    Guide,
    /// A named set of rectangles with no placement rule.
    Plain,
    /// Its groups must be inside, and other instances may be too.
    Inclusive,
}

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

/// The info of a scope that is told nothing: no module, kept, no place among the cells.
#[cfg(test)]
pub(crate) const NO_INFO: (NameId, NameId, ScopeState, u32, u32) =
    (PAD_NAME, PAD_NAME, ScopeState::Kept, 0, 0);

/// The owner of a scope whose module is gone (compaction drops the module rows): no module.
pub(crate) const NO_OWNER: ModuleId = ModuleId::new(u32::MAX);

/// The value used for fields of padding rows.
pub(crate) const PAD_NAME: NameId = NameId::new(0);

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
    pub(crate) name: Column<NameId>,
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
    /// The group the instance belongs to, or `u32::MAX` for none. See
    /// [`InstTable::group_of`].
    pub group: Column<u32>,
    /// The datapath region the instance was made from, or `None`. Set once; only a
    /// dissolve or a merge of the region changes it. See [`InstTable::dp_region_of`].
    pub dp_region: Column<Option<DpRegionId>>,
    /// Where the instance comes from. See [`InstTable::origin_of`].
    pub origin: Column<InstOrigin>,
    /// Whether the instance is kept: the RTL declared the register it was made from with
    /// `(* keep *)`. A kept instance is one of the don't-touch marks (see
    /// `craft_db::dont_touch::DontTouch`): no pass changes it or removes it, and the logic it
    /// needs stays.
    pub keep: Column<bool>,
    /// The scope the instance lies in, [`ScopeId::ROOT`] for none: the level of its module.
    pub scope: Column<ScopeId>,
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

    /// Appends live, unplaced instances at the origin with north orientation, each a name and a
    /// master, as [`InstTable::push`] appends them one by one; the ID of the first.
    pub(crate) fn extend(
        &mut self,
        scope: ScopeId,
        parent: ModuleId,
        rows: &[(NameId, MasterRef)],
    ) -> InstId {
        let n = rows.len();
        let first = InstId::new(self.name.extend(rows.iter().map(|r| r.0)));
        self.scope.extend(std::iter::repeat_n(scope, n));
        self.parent.extend(std::iter::repeat_n(parent, n));
        self.master.extend(rows.iter().map(|r| r.1));
        self.alive.extend(std::iter::repeat_n(true, n));
        self.x.extend(std::iter::repeat_n(0, n));
        self.y.extend(std::iter::repeat_n(0, n));
        self.orient.extend(std::iter::repeat_n(Orient::N, n));
        self.status
            .extend(std::iter::repeat_n(PlaceStatus::Unplaced, n));
        self.last_pin.extend(std::iter::repeat_n(NO_PIN, n));
        self.group.extend(std::iter::repeat_n(NO_GROUP, n));
        self.dp_region.extend(std::iter::repeat_n(None, n));
        self.origin
            .extend(std::iter::repeat_n(InstOrigin::Netlist, n));
        self.keep.extend(std::iter::repeat_n(false, n));
        first
    }

    /// Appends a live, unplaced instance at the origin with north orientation.
    pub(crate) fn push(
        &mut self,
        scope: ScopeId,
        name: NameId,
        parent: ModuleId,
        master: MasterRef,
    ) -> InstId {
        let id = InstId::new(self.name.push(name));
        self.scope.push(scope);
        self.parent.push(parent);
        self.master.push(master);
        self.alive.push(true);
        self.x.push(0);
        self.y.push(0);
        self.orient.push(Orient::N);
        self.status.push(PlaceStatus::Unplaced);
        self.last_pin.push(NO_PIN);
        self.group.push(NO_GROUP);
        self.dp_region.push(None);
        self.origin.push(InstOrigin::Netlist);
        self.keep.push(false);
        id
    }

    /// Whether the instance is kept (`(* keep *)` in the RTL).
    #[must_use]
    pub fn keep_of(&self, id: InstId) -> bool {
        *self.keep.get(id.raw())
    }

    /// Where the instance comes from.
    #[must_use]
    pub fn origin_of(&self, id: InstId) -> InstOrigin {
        *self.origin.get(id.raw())
    }

    /// The datapath region of the instance, if it has one.
    #[must_use]
    pub fn dp_region_of(&self, id: InstId) -> Option<DpRegionId> {
        *self.dp_region.get(id.raw())
    }

    /// The group of the instance, if it has one.
    #[must_use]
    pub fn group_of(&self, id: InstId) -> Option<GroupId> {
        Self::group_from(*self.group.get(id.raw()))
    }

    /// The group a stored `group` value names, if any.
    pub(crate) fn group_from(raw: u32) -> Option<GroupId> {
        (raw != NO_GROUP).then(|| GroupId::new(raw))
    }

    /// Appends a dead padding row.
    pub(crate) fn push_tombstone(&mut self) -> InstId {
        let id = self.push(
            ScopeId::ROOT,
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

    /// Sets (0, 0) with `N` in every row that is unplaced, live or not. Used by the bulk
    /// replace of the placement columns.
    pub(crate) fn canonicalize_unplaced(&mut self) {
        for i in 0..self.status.len() {
            if *self.status.get(i) != PlaceStatus::Unplaced {
                continue;
            }
            if *self.x.get(i) != 0 {
                self.x.set(i, 0);
            }
            if *self.y.get(i) != 0 {
                self.y.set(i, 0);
            }
            if *self.orient.get(i) != Orient::N {
                self.orient.set(i, Orient::N);
            }
        }
    }

    /// True when the instance is live.
    #[must_use]
    pub fn is_alive(&self, id: InstId) -> bool {
        *self.alive.get(id.raw())
    }

    /// Sets location, orientation and status.
    ///
    /// An unplaced instance stores (0, 0) with `N`, whatever `at` and `orient` say: the values
    /// have no meaning and no format can write them (see [`canonical_place`]).
    pub(crate) fn place(&mut self, id: InstId, at: Point, orient: Orient, status: PlaceStatus) {
        let (at, orient) = canonical_place(at, orient, status);
        self.x.set(id.raw(), at.x);
        self.y.set(id.raw(), at.y);
        self.orient.set(id.raw(), orient);
        self.status.set(id.raw(), status);
    }
}

/// The location and orientation that are stored for an object with `status`: those given, or
/// (0, 0) with `N` when the object is unplaced. An unplaced object has one stored position, so
/// `content_eq` and the checkpoint bytes do not depend on values that have no meaning.
#[must_use]
pub(crate) fn canonical_place(at: Point, orient: Orient, status: PlaceStatus) -> (Point, Orient) {
    if status == PlaceStatus::Unplaced {
        (Point::default(), Orient::N)
    } else {
        (at, orient)
    }
}

/// The step that is stored for a row of `count` sites: the one given, or (0, 0) for a row of
/// one site. A single site has no direction and no spacing, and the site width is the
/// library's to give, so a writer reads it from the site.
#[must_use]
pub(crate) fn canonical_step(count: u32, step: Point) -> Point {
    if count == 1 { Point::default() } else { step }
}

/// The scopes of the logical tree that netlist objects lie in. A scope is an instance of the
/// tree that `design.flatten` took out of the netlist or that the inline of the map kept: a
/// cell or net with a scope is named `path/local`, its flat name, and its row stores the local
/// name only.
///
/// The table is a forest: one tree for each module that has scopes inside it, all hung from
/// [`ScopeId::ROOT`], which is not a row (the level of a module itself, with an empty path). A
/// scope of module M has a parent that is the root or another scope of M. Scope `k` is stored
/// in row `k - 1`. Rows are only added and never die; a scope of a module that was deleted is
/// left in place like a dead row, and compaction carries it.
#[derive(Clone, Debug, Default)]
pub struct ScopeTable {
    /// The parent scope, [`ScopeId::ROOT`] for a scope at the top of the tree of its module.
    pub parent: Column<ScopeId>,
    /// The name of the scope: the instance name in the parent scope (one path segment, or
    /// several for a name with a `/`).
    pub name: Column<NameId>,
    /// The flat path of the scope inside its module: the path of the parent and the name
    /// joined through `craft_core::hier_name`.
    pub path: Column<NameId>,
    /// The module whose tree the scope is in.
    pub owner: Column<ModuleId>,
    /// The name of the module the scope is an instance of (empty when not told).
    pub module: Column<NameId>,
    /// The name of the definition that module is a copy of (the module itself when it is no
    /// copy).
    pub def: Column<NameId>,
    /// What the record of the hierarchy holds of the border of the scope.
    pub state: Column<ScopeState>,
    /// How many cells of the parent precede the scope in the instance order of the parent: the
    /// order of the netlist when the hierarchy is written back.
    pub before_cells: Column<u32>,
    /// The place of the scope among the scopes of its parent that have the same `before_cells`.
    pub seq: Column<u32>,
}

/// What a new scope is besides its place in the tree: for `ScopeTable::push` and
/// `Txn::add_scope`.
#[derive(Clone, Copy, Debug)]
pub struct ScopeInfo<'a> {
    /// The module the scope is an instance of (the empty text when not told).
    pub module: &'a str,
    /// The definition that module is a copy of.
    pub def: &'a str,
    /// What the record holds of its border.
    pub state: ScopeState,
    /// The cells of the parent that precede it.
    pub before_cells: u32,
    /// The place among the scopes of the parent with the same `before_cells`.
    pub seq: u32,
}

impl Default for ScopeInfo<'_> {
    fn default() -> Self {
        ScopeInfo {
            module: "",
            def: "",
            state: ScopeState::Kept,
            before_cells: 0,
            seq: 0,
        }
    }
}

impl ScopeTable {
    /// The number of rows, not counting the root.
    #[must_use]
    pub fn len(&self) -> u32 {
        self.name.len()
    }

    /// True when there is no scope.
    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.name.is_empty()
    }

    /// True when `id` is the root or a row of the table.
    #[must_use]
    pub fn contains(&self, id: ScopeId) -> bool {
        id.raw() <= self.len()
    }

    /// Appends a scope.
    pub(crate) fn push(
        &mut self,
        parent: ScopeId,
        name: NameId,
        path: NameId,
        owner: ModuleId,
        info: (NameId, NameId, ScopeState, u32, u32),
    ) -> ScopeId {
        self.parent.push(parent);
        self.path.push(path);
        self.owner.push(owner);
        self.module.push(info.0);
        self.def.push(info.1);
        self.state.push(info.2);
        self.before_cells.push(info.3);
        self.seq.push(info.4);
        ScopeId::new(self.name.push(name) + 1)
    }

    /// The name of the module the scope is an instance of, `None` for the root.
    #[must_use]
    pub fn module_of(&self, id: ScopeId) -> Option<NameId> {
        (!id.is_root()).then(|| *self.module.get(id.raw() - 1))
    }

    /// The name of the definition of the module of the scope, `None` for the root.
    #[must_use]
    pub fn def_of(&self, id: ScopeId) -> Option<NameId> {
        (!id.is_root()).then(|| *self.def.get(id.raw() - 1))
    }

    /// What the record holds of the border of a scope: the root is kept.
    #[must_use]
    pub fn state_of(&self, id: ScopeId) -> ScopeState {
        if id.is_root() {
            ScopeState::Kept
        } else {
            *self.state.get(id.raw() - 1)
        }
    }

    /// The cells of the parent that precede the scope, 0 for the root.
    #[must_use]
    pub fn before_cells_of(&self, id: ScopeId) -> u32 {
        if id.is_root() {
            0
        } else {
            *self.before_cells.get(id.raw() - 1)
        }
    }

    /// The place of the scope among the scopes of its parent with the same `before_cells`.
    #[must_use]
    pub fn seq_of(&self, id: ScopeId) -> u32 {
        if id.is_root() {
            0
        } else {
            *self.seq.get(id.raw() - 1)
        }
    }

    /// True when `owner` has a scope with the flat path `path`.
    #[must_use]
    pub fn has_path(&self, owner: ModuleId, path: NameId) -> bool {
        (0..self.len()).any(|i| *self.path.get(i) == path && *self.owner.get(i) == owner)
    }

    /// The parent of a scope, `None` for the root.
    #[must_use]
    pub fn parent_of(&self, id: ScopeId) -> Option<ScopeId> {
        (!id.is_root()).then(|| *self.parent.get(id.raw() - 1))
    }

    /// The name of a scope (a path segment), `None` for the root.
    #[must_use]
    pub fn name_of(&self, id: ScopeId) -> Option<NameId> {
        (!id.is_root()).then(|| *self.name.get(id.raw() - 1))
    }

    /// The name of the flat path of a scope, `None` for the root (the empty path).
    #[must_use]
    pub fn path_of(&self, id: ScopeId) -> Option<NameId> {
        (!id.is_root()).then(|| *self.path.get(id.raw() - 1))
    }

    /// The module whose tree a scope is in, `None` for the root.
    #[must_use]
    pub fn owner_of(&self, id: ScopeId) -> Option<ModuleId> {
        (!id.is_root()).then(|| *self.owner.get(id.raw() - 1))
    }
}

/// Nets.
#[derive(Clone, Debug, Default)]
pub struct NetTable {
    /// Net name.
    pub(crate) name: Column<NameId>,
    /// Module that contains the net.
    pub parent: Column<ModuleId>,
    /// False for deleted rows.
    pub alive: Column<bool>,
    /// The bit index of a bus bit, or `i32::MIN` for a scalar. See [`NetTable::bit_of`].
    pub bit: Column<i32>,
    /// `Some(v)` for a net tied to logic value `v`.
    pub constant: Column<Option<bool>>,
    /// The scope the net lies in, [`ScopeId::ROOT`] for none: the level of its module.
    pub scope: Column<ScopeId>,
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
    pub(crate) fn push(&mut self, scope: ScopeId, name: NameId, parent: ModuleId) -> NetId {
        self.push_bit(scope, name, None, parent)
    }

    /// Appends live nets, each a name and an optional bit index, not tied to a value, as
    /// [`NetTable::push_bit`] appends them one by one; the ID of the first.
    pub(crate) fn extend(
        &mut self,
        scope: ScopeId,
        parent: ModuleId,
        rows: &[(NameId, Option<i32>)],
    ) -> NetId {
        let n = rows.len();
        let first = NetId::new(self.name.extend(rows.iter().map(|r| r.0)));
        self.scope.extend(std::iter::repeat_n(scope, n));
        self.parent.extend(std::iter::repeat_n(parent, n));
        self.alive.extend(std::iter::repeat_n(true, n));
        self.bit.extend(rows.iter().map(|r| r.1.unwrap_or(NO_BIT)));
        self.constant.extend(std::iter::repeat_n(None, n));
        first
    }

    /// Appends a live net with an optional bit index, not tied to a value.
    pub(crate) fn push_bit(
        &mut self,
        scope: ScopeId,
        name: NameId,
        bit: Option<i32>,
        parent: ModuleId,
    ) -> NetId {
        let id = NetId::new(self.name.push(name));
        self.scope.push(scope);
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
        let id = self.push(ScopeId::ROOT, PAD_NAME, ModuleId::new(0));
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

    /// Appends live pins of `inst` on the ports `ports`, each with its net of `nets`: the
    /// first linked after `head`, the pin of the instance before them, each other after the
    /// one before it. The rows are those of [`PinTable::push`] and the links `Txn::add_pin`
    /// sets.
    pub(crate) fn extend_inst(
        &mut self,
        inst: InstId,
        ports: &[NameId],
        nets: &[Option<NetId>],
        head: u32,
    ) {
        let first = self.len();
        let n = ports.len();
        self.inst.extend(std::iter::repeat_n(inst, n));
        self.port.extend(ports.iter().copied());
        self.net.extend(nets.iter().copied());
        self.alive.extend(std::iter::repeat_n(true, n));
        self.prev_in_inst
            .extend(std::iter::once(head).chain(first..).take(n));
        self.bit.extend(std::iter::repeat_n(NO_BIT, n));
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
        self.step.push(canonical_step(count, step));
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
    /// The mask data of each pattern, if any.
    pub mask: Column<Option<TrackMask>>,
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
        mask: Option<TrackMask>,
    ) -> TrackId {
        let id = TrackId::new(self.layer.push(layer));
        self.dir.push(dir);
        self.start.push(start);
        self.count.push(count);
        self.step.push(step);
        self.mask.push(mask);
        self.alive.push(true);
        id
    }

    /// Appends a dead padding row.
    pub(crate) fn push_tombstone(&mut self) -> TrackId {
        let id = self.push(LayerId::new(0), TrackDir::X, 0, 0, 0, None);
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

/// Placement and routing blockages.
#[derive(Clone, Debug, Default)]
pub struct BlockageTable {
    /// What the blockage keeps out.
    pub kind: Column<BlockageKind>,
    /// The blocked rectangle.
    pub rect: Column<Rect>,
    /// For [`BlockageKind::PlacementPartial`]: the most that instances may cover, in
    /// percent. 0.0 for the other kinds.
    pub max_density: Column<f64>,
    /// The layer of a routing blockage, or `u32::MAX` for none. See
    /// [`BlockageTable::layer_of`].
    pub layer: Column<u32>,
    /// False for deleted rows.
    pub alive: Column<bool>,
}

impl BlockageTable {
    /// The number of rows, including dead ones.
    #[must_use]
    pub fn len(&self) -> u32 {
        self.kind.len()
    }

    /// True when there are no rows.
    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.kind.is_empty()
    }

    /// Appends a live blockage.
    pub(crate) fn push(
        &mut self,
        kind: BlockageKind,
        rect: Rect,
        max_density: f64,
        layer: Option<LayerId>,
    ) -> BlockageId {
        let id = BlockageId::new(self.kind.push(kind));
        self.rect.push(rect);
        self.max_density.push(max_density);
        self.layer.push(layer.map_or(NO_LAYER, LayerId::raw));
        self.alive.push(true);
        id
    }

    /// Appends a dead padding row.
    pub(crate) fn push_tombstone(&mut self) -> BlockageId {
        let id = self.push(
            BlockageKind::Placement,
            Rect {
                lo: Point::default(),
                hi: Point::default(),
            },
            0.0,
            None,
        );
        self.kill(id);
        id
    }

    /// Marks a blockage dead.
    pub(crate) fn kill(&mut self, id: BlockageId) {
        self.alive.set(id.raw(), false);
    }

    /// True when the blockage is live.
    #[must_use]
    pub fn is_alive(&self, id: BlockageId) -> bool {
        *self.alive.get(id.raw())
    }

    /// The layer of the blockage, if it has one.
    #[must_use]
    pub fn layer_of(&self, id: BlockageId) -> Option<LayerId> {
        let raw = *self.layer.get(id.raw());
        (raw != NO_LAYER).then(|| LayerId::new(raw))
    }
}

/// Regions: named sets of rectangles. The rectangles are in [`RegionRectTable`].
#[derive(Clone, Debug, Default)]
pub struct RegionTable {
    /// Region name.
    pub name: Column<NameId>,
    /// What the region is for.
    pub kind: Column<RegionKind>,
    /// False for deleted rows.
    pub alive: Column<bool>,
}

impl RegionTable {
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

    /// Appends a live region.
    pub(crate) fn push(&mut self, name: NameId, kind: RegionKind) -> RegionId {
        let id = RegionId::new(self.name.push(name));
        self.kind.push(kind);
        self.alive.push(true);
        id
    }

    /// Appends a dead padding row.
    pub(crate) fn push_tombstone(&mut self) -> RegionId {
        let id = self.push(PAD_NAME, RegionKind::Plain);
        self.kill(id);
        id
    }

    /// Marks a region dead.
    pub(crate) fn kill(&mut self, id: RegionId) {
        self.alive.set(id.raw(), false);
    }

    /// True when the region is live.
    #[must_use]
    pub fn is_alive(&self, id: RegionId) -> bool {
        *self.alive.get(id.raw())
    }
}

/// The rectangles of regions. A region has any number of them.
#[derive(Clone, Debug, Default)]
pub struct RegionRectTable {
    /// The region the rectangle belongs to.
    pub region: Column<RegionId>,
    /// The rectangle.
    pub rect: Column<Rect>,
    /// False for deleted rows.
    pub alive: Column<bool>,
}

impl RegionRectTable {
    /// The number of rows, including dead ones.
    #[must_use]
    pub fn len(&self) -> u32 {
        self.region.len()
    }

    /// True when there are no rows.
    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.region.is_empty()
    }

    /// Appends a live rectangle. Returns its row.
    pub(crate) fn push(&mut self, region: RegionId, rect: Rect) -> u32 {
        let row = self.region.push(region);
        self.rect.push(rect);
        self.alive.push(true);
        row
    }

    /// Appends a dead padding row.
    pub(crate) fn push_tombstone(&mut self) -> u32 {
        let row = self.push(
            RegionId::new(0),
            Rect {
                lo: Point::default(),
                hi: Point::default(),
            },
        );
        self.alive.set(row, false);
        row
    }
}

/// Groups of instances. An instance is in at most one group (`InstTable.group`).
#[derive(Clone, Debug, Default)]
pub struct GroupTable {
    /// Group name.
    pub name: Column<NameId>,
    /// The region the group is bound to, or `u32::MAX` for none. See
    /// [`GroupTable::region_of`].
    pub region: Column<u32>,
    /// False for deleted rows.
    pub alive: Column<bool>,
}

impl GroupTable {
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

    /// Appends a live group.
    pub(crate) fn push(&mut self, name: NameId, region: Option<RegionId>) -> GroupId {
        let id = GroupId::new(self.name.push(name));
        self.region.push(region.map_or(NO_REGION, RegionId::raw));
        self.alive.push(true);
        id
    }

    /// Appends a dead padding row.
    pub(crate) fn push_tombstone(&mut self) -> GroupId {
        let id = self.push(PAD_NAME, None);
        self.kill(id);
        id
    }

    /// Marks a group dead.
    pub(crate) fn kill(&mut self, id: GroupId) {
        self.alive.set(id.raw(), false);
    }

    /// True when the group is live.
    #[must_use]
    pub fn is_alive(&self, id: GroupId) -> bool {
        *self.alive.get(id.raw())
    }

    /// The region the group is bound to, if any.
    #[must_use]
    pub fn region_of(&self, id: GroupId) -> Option<RegionId> {
        let raw = *self.region.get(id.raw());
        (raw != NO_REGION).then(|| RegionId::new(raw))
    }
}

/// Datapath regions: groups of Word IR ops kept identifiable through the later levels.
/// An instance carries the region it was made from in `InstTable.dp_region`. This is not
/// the placement [`RegionTable`].
#[derive(Clone, Debug, Default)]
pub struct DpRegionTable {
    /// Region name.
    pub name: Column<NameId>,
    /// False for dissolved or merged rows.
    pub alive: Column<bool>,
    /// The arithmetic record of the region, if it is an adder or a carry chain.
    pub record: Column<Option<crate::dp_region::ArithRecord>>,
    /// The boundary nets of the region by role, sorted by role, set by the stage `map`. Empty
    /// until then.
    pub ports: Column<Option<DpPorts>>,
    /// The addends of the counter tree that the region (its final adder) closes, set by
    /// The stage `lower`; empty for a region that closes no tree.
    pub addends: Column<Option<crate::dp_region::Addends>>,
}

/// The boundary nets of a datapath region by role.
pub type DpPorts = Arc<[crate::dp_region::PortNet]>;

impl DpRegionTable {
    /// True when a column differs from `since`, an older clone: some chunk is not the same
    /// allocation (`Column::changed_chunks`). False means the two hold the same rows.
    #[must_use]
    pub fn changed_since(&self, since: &DpRegionTable) -> bool {
        !self.name.changed_chunks(&since.name).is_empty()
            || !self.alive.changed_chunks(&since.alive).is_empty()
            || !self.record.changed_chunks(&since.record).is_empty()
            || !self.ports.changed_chunks(&since.ports).is_empty()
            || !self.addends.changed_chunks(&since.addends).is_empty()
    }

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

    /// Appends a live region.
    pub(crate) fn push(&mut self, name: NameId) -> DpRegionId {
        let id = DpRegionId::new(self.name.push(name));
        self.alive.push(true);
        self.record.push(None);
        self.ports.push(None);
        self.addends.push(None);
        id
    }

    /// Appends a dead padding row.
    pub(crate) fn push_tombstone(&mut self) -> DpRegionId {
        let id = self.push(PAD_NAME);
        self.kill(id);
        id
    }

    /// Marks a region dead.
    pub(crate) fn kill(&mut self, id: DpRegionId) {
        self.alive.set(id.raw(), false);
        self.record.set(id.raw(), None);
        self.ports.set(id.raw(), None);
        self.addends.set(id.raw(), None);
    }

    /// True when the region is live.
    #[must_use]
    pub fn is_alive(&self, id: DpRegionId) -> bool {
        *self.alive.get(id.raw())
    }

    /// A copy with live regions with no record up to `len` rows, for a check of rows that name
    /// regions a transaction has not added yet.
    #[must_use]
    pub fn extended_to(&self, len: u32) -> DpRegionTable {
        let mut t = self.clone();
        while t.len() < len {
            t.push(PAD_NAME);
        }
        t
    }

    /// The arithmetic record of a live region.
    #[must_use]
    pub fn record(&self, id: DpRegionId) -> Option<&crate::dp_region::ArithRecord> {
        if id.raw() < self.len() && self.is_alive(id) {
            self.record.get(id.raw()).as_ref()
        } else {
            None
        }
    }

    /// The addends of the counter tree of a live region; empty when it closes none.
    #[must_use]
    pub fn addends(&self, id: DpRegionId) -> &[crate::dp_region::Addend] {
        if id.raw() < self.len() && self.is_alive(id) {
            self.addends.get(id.raw()).as_deref().unwrap_or(&[])
        } else {
            &[]
        }
    }

    /// The boundary nets of a live region by role; empty when none are set.
    #[must_use]
    pub fn ports(&self, id: DpRegionId) -> &[crate::dp_region::PortNet] {
        if id.raw() < self.len() && self.is_alive(id) {
            self.ports.get(id.raw()).as_deref().unwrap_or(&[])
        } else {
            &[]
        }
    }
}

/// Route segments: a straight wire piece of one net on one layer, from `a` to `b`, or a
/// rectangle or virtual connection of the routing (see [`SegForm`]).
#[derive(Clone, Debug, Default)]
pub struct SegTable {
    /// The net the segment belongs to.
    pub net: Column<NetId>,
    /// The layer.
    pub layer: Column<LayerId>,
    /// One end, or the lower left corner of a rectangle.
    pub a: Column<Point>,
    /// The other end. A path is horizontal or vertical: `a` and `b` share an X or a Y. The
    /// upper right corner of a rectangle.
    pub b: Column<Point>,
    /// The wire width, at least 1 for a path, 0 for a rectangle or virtual connection.
    pub width: Column<Dbu>,
    /// The extension past `a`; `None` for the DEF default.
    pub ext_a: Column<Option<Dbu>>,
    /// The extension past `b`; `None` for the DEF default.
    pub ext_b: Column<Option<Dbu>>,
    /// Regular or special wiring.
    pub kind: Column<RouteKind>,
    /// The route status.
    pub status: Column<RouteStatus>,
    /// The special wiring shape.
    pub shape: Column<RouteShape>,
    /// Path, rectangle or virtual connection.
    pub form: Column<SegForm>,
    /// The mask of the shape; `None` for no mask.
    pub mask: Column<Mask>,
    /// False for deleted rows.
    pub alive: Column<bool>,
}

impl SegTable {
    /// The number of rows, including dead ones.
    #[must_use]
    pub fn len(&self) -> u32 {
        self.net.len()
    }

    /// True when there are no rows.
    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.net.is_empty()
    }

    /// Appends a live segment.
    pub(crate) fn push(&mut self, s: &Seg) -> SegId {
        let id = SegId::new(self.net.push(s.net));
        self.layer.push(s.layer);
        self.a.push(s.a);
        self.b.push(s.b);
        self.width.push(s.width);
        self.ext_a.push(s.ext_a);
        self.ext_b.push(s.ext_b);
        self.kind.push(s.kind);
        self.status.push(s.status);
        self.shape.push(s.shape);
        self.form.push(s.form);
        self.mask.push(s.mask);
        self.alive.push(true);
        id
    }

    /// Appends live segments, as [`SegTable::push`] does one at a time.
    pub(crate) fn extend(&mut self, segs: &[Seg]) {
        self.net.extend(segs.iter().map(|s| s.net));
        self.layer.extend(segs.iter().map(|s| s.layer));
        self.a.extend(segs.iter().map(|s| s.a));
        self.b.extend(segs.iter().map(|s| s.b));
        self.width.extend(segs.iter().map(|s| s.width));
        self.ext_a.extend(segs.iter().map(|s| s.ext_a));
        self.ext_b.extend(segs.iter().map(|s| s.ext_b));
        self.kind.extend(segs.iter().map(|s| s.kind));
        self.status.extend(segs.iter().map(|s| s.status));
        self.shape.extend(segs.iter().map(|s| s.shape));
        self.form.extend(segs.iter().map(|s| s.form));
        self.mask.extend(segs.iter().map(|s| s.mask));
        self.alive.extend(std::iter::repeat_n(true, segs.len()));
    }

    /// Appends a dead padding row.
    pub(crate) fn push_tombstone(&mut self) -> SegId {
        let id = self.push(&Seg::wire(
            NetId::new(0),
            LayerId::new(0),
            Point::default(),
            Point::default(),
            1,
        ));
        self.kill(id);
        id
    }

    /// Calls `f` with each live row, chunks in parallel; the error is the first in ID order. Chunks that are not in memory are read for
    /// the call only (see [`Column::cold_chunk`]).
    ///
    /// # Errors
    /// The first error of `f`.
    pub fn try_each_live<E: Send>(
        &self,
        f: impl Fn(u32, Seg) -> Result<(), E> + Sync + Send,
    ) -> Result<(), E> {
        crate::checkpoint::sections::each_chunk(self.alive.chunk_count(), |k| {
            let alive = self.alive.cold_chunk(k);
            let (net, layer, a, b) = (
                self.net.cold_chunk(k),
                self.layer.cold_chunk(k),
                self.a.cold_chunk(k),
                self.b.cold_chunk(k),
            );
            let (width, ext_a, ext_b, kind) = (
                self.width.cold_chunk(k),
                self.ext_a.cold_chunk(k),
                self.ext_b.cold_chunk(k),
                self.kind.cold_chunk(k),
            );
            let (status, shape, form, mask) = (
                self.status.cold_chunk(k),
                self.shape.cold_chunk(k),
                self.form.cold_chunk(k),
                self.mask.cold_chunk(k),
            );
            for j in (0..alive.len()).filter(|&j| alive[j]) {
                let seg = Seg {
                    net: net[j],
                    layer: layer[j],
                    a: a[j],
                    b: b[j],
                    width: width[j],
                    ext_a: ext_a[j],
                    ext_b: ext_b[j],
                    kind: kind[j],
                    status: status[j],
                    shape: shape[j],
                    form: form[j],
                    mask: mask[j],
                };
                f(Column::<bool>::row_of(k, j), seg)?;
            }
            Ok(())
        })
    }

    /// The values of a row.
    #[must_use]
    pub fn row(&self, id: SegId) -> Seg {
        let i = id.raw();
        Seg {
            net: *self.net.get(i),
            layer: *self.layer.get(i),
            a: *self.a.get(i),
            b: *self.b.get(i),
            width: *self.width.get(i),
            ext_a: *self.ext_a.get(i),
            ext_b: *self.ext_b.get(i),
            kind: *self.kind.get(i),
            status: *self.status.get(i),
            shape: *self.shape.get(i),
            form: *self.form.get(i),
            mask: *self.mask.get(i),
        }
    }

    /// Marks a segment dead.
    pub(crate) fn kill(&mut self, id: SegId) {
        self.alive.set(id.raw(), false);
    }

    /// True when the segment is live.
    #[must_use]
    pub fn is_alive(&self, id: SegId) -> bool {
        *self.alive.get(id.raw())
    }
}
