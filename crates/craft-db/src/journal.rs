//! The journal: operations of committed transactions, grouped for undo and redo.

use std::sync::Arc;

use craft_core::geom::{Dbu, Orient, Point, Rect};
use craft_core::id::{
    BlockageId, BusId, DpRegionId, Epoch, GroupId, InstId, IoPinId, LayerId, ModuleId, NameId,
    NetId, PinId, PortId, RegionId, RowId, ScopeId, SegId, TrackId,
};

use crate::column::Column;
use crate::design::Design;
use crate::ext::Extension;
use crate::libset::LibSet;
use crate::tables::{
    BlockageKind, BusKind, InstOrigin, MasterRef, PlaceStatus, PortDir, RegionKind, TrackDir,
};

/// One successful [`Txn`](crate::Txn) call with its arguments and results.
///
/// A transaction holds one per call, so a flatten or a netlist read holds one per pin and
/// connection: the rare large fields are boxed to keep an operation at 48 bytes.
#[derive(Clone, Debug)]
pub enum Op {
    /// `add_module`.
    AddModule {
        /// The name.
        name: NameId,
        /// The new module.
        id: ModuleId,
    },
    /// `add_scope`.
    AddScope {
        /// The parent scope, [`ScopeId::ROOT`] for a scope at the top of the tree of its module.
        parent: ScopeId,
        /// The name (the instance name: one path segment, or several for a name with a `/`).
        name: NameId,
        /// The module whose tree the scope is in.
        owner: ModuleId,
        /// The new scope.
        id: ScopeId,
    },
    /// `set_scope_place`.
    SetScopePlace {
        /// The scope.
        scope: ScopeId,
        /// The cells of the parent that precede it now.
        before_cells: u32,
        /// Its place among the scopes with the same `before_cells` now.
        seq: u32,
        /// The two numbers before.
        prev: (u32, u32),
    },
    /// `add_inst`.
    AddInst {
        /// The scope the instance lies in.
        scope: ScopeId,
        /// The (local) name.
        name: NameId,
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
        /// The scope the net lies in.
        scope: ScopeId,
        /// The (local) name.
        name: NameId,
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
        /// The port name.
        port: NameId,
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
    /// `set_master`.
    SetMaster {
        /// The instance.
        inst: InstId,
        /// The master now.
        master: MasterRef,
        /// The master before.
        prev: MasterRef,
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
        /// The name.
        name: NameId,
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
        /// The live I/O pins of the port, which the call deleted too.
        io_pins: Vec<IoPinId>,
    },
    /// `add_bus`.
    AddBus {
        /// The module.
        module: ModuleId,
        /// The name.
        name: NameId,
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
    /// `set_die`.
    SetDie {
        /// The die area now.
        die: Option<Rect>,
        /// The die area before.
        prev: Option<Rect>,
    },
    /// `add_row`.
    AddRow {
        /// The row name.
        name: NameId,
        /// The site name.
        site: NameId,
        /// The origin of the first site.
        origin: Point,
        /// The orientation.
        orient: Orient,
        /// The number of sites.
        count: u32,
        /// The distance between sites.
        step: Point,
        /// The new row.
        id: RowId,
    },
    /// `delete_row`.
    DeleteRow {
        /// The row.
        row: RowId,
    },
    /// `add_track`.
    AddTrack {
        /// The layer.
        layer: LayerId,
        /// The direction of the pattern.
        dir: TrackDir,
        /// The position of the first track.
        start: Dbu,
        /// The number of tracks.
        count: u32,
        /// The distance between tracks.
        step: Dbu,
        /// The mask data.
        mask: Option<crate::tracks::TrackMask>,
        /// The new track pattern.
        id: TrackId,
    },
    /// `delete_track`.
    DeleteTrack {
        /// The track pattern.
        track: TrackId,
    },
    /// `add_io_pin`.
    AddIoPin {
        /// The port.
        port: PortId,
        /// The new I/O pin.
        id: IoPinId,
    },
    /// `set_io_pin_shape`.
    SetIoPinShape {
        /// The I/O pin.
        pin: IoPinId,
        /// The layer of the shape, if any.
        layer: Option<LayerId>,
        /// The shape, relative to the location.
        shape: Rect,
    },
    /// `place_io_pin`.
    PlaceIoPin {
        /// The I/O pin.
        pin: IoPinId,
        /// The location.
        at: Point,
        /// The orientation.
        orient: Orient,
        /// The status.
        status: PlaceStatus,
    },
    /// `delete_io_pin`.
    DeleteIoPin {
        /// The I/O pin.
        pin: IoPinId,
    },
    /// `add_blockage`.
    AddBlockage {
        /// What the blockage keeps out.
        kind: BlockageKind,
        /// The blocked rectangle.
        rect: Rect,
        /// The density limit in percent, 0.0 unless the kind is partial.
        max_density: f64,
        /// The layer of a routing blockage.
        layer: Option<LayerId>,
        /// The new blockage.
        id: BlockageId,
    },
    /// `delete_modules`.
    DeleteModules {
        /// The modules, sorted.
        modules: Box<Vec<ModuleId>>,
        /// The live instances the call deleted, in ascending order.
        insts: Box<Vec<InstId>>,
        /// The live nets the call deleted, in ascending order.
        nets: Box<Vec<NetId>>,
        /// The live ports the call deleted, in ascending order.
        ports: Box<Vec<PortId>>,
    },
    /// `delete_blockage`.
    DeleteBlockage {
        /// The blockage.
        blockage: BlockageId,
    },
    /// `add_region`.
    AddRegion {
        /// The name.
        name: NameId,
        /// What the region is for.
        kind: RegionKind,
        /// The new region.
        id: RegionId,
    },
    /// `add_region_rect`.
    AddRegionRect {
        /// The region.
        region: RegionId,
        /// The rectangle.
        rect: Rect,
    },
    /// `delete_region`.
    DeleteRegion {
        /// The region.
        region: RegionId,
        /// The rows of the live rectangles of the region, which the call deleted too.
        rects: Vec<u32>,
    },
    /// `add_group`.
    AddGroup {
        /// The name.
        name: NameId,
        /// The region the group is bound to.
        region: Option<RegionId>,
        /// The new group.
        id: GroupId,
    },
    /// `set_inst_group`.
    SetInstGroup {
        /// The instance.
        inst: InstId,
        /// The group it is in now.
        group: Option<GroupId>,
        /// The group it was in before.
        prev: Option<GroupId>,
    },
    /// `delete_group`.
    DeleteGroup {
        /// The group.
        group: GroupId,
        /// The instances that were in the group, which the call took out of it.
        members: Vec<InstId>,
    },
    /// `add_dp_region`.
    AddDpRegion {
        /// The name.
        name: NameId,
        /// The new region.
        id: DpRegionId,
    },
    /// `add_dp_region_with`: the record of the region just added.
    SetDpRecord {
        /// The region.
        id: DpRegionId,
        /// Its record.
        record: Option<crate::dp_region::ArithRecord>,
    },
    /// `set_dp_ports` or `set_dp_addends`: the boundary nets or the addends of the region
    /// changed.
    SetDpPorts {
        /// The region.
        id: DpRegionId,
    },
    /// `set_inst_dp_region`.
    SetInstDpRegion {
        /// The instance.
        inst: InstId,
        /// The region it has now.
        dp_region: Option<DpRegionId>,
    },
    /// `dissolve_dp_region`.
    DissolveDpRegion {
        /// The region.
        dp_region: DpRegionId,
        /// The instances that had the region, which the call untagged.
        insts: Vec<InstId>,
    },
    /// `merge_dp_regions`.
    MergeDpRegions {
        /// The region that stays.
        into: DpRegionId,
        /// The region that is merged away.
        from: DpRegionId,
        /// The instances of `from`, which the call retagged to `into`.
        insts: Vec<InstId>,
    },
    /// `add_seg` and `add_via` calls in a row, counted: a routed design adds many million rows
    /// in one transaction.
    AddRoutes(Box<Routes>),
    /// `delete_via`.
    DeleteVia {
        /// The via.
        via: craft_core::id::ViaId,
        /// The net it belonged to.
        net: NetId,
    },
    /// `add_via_def`.
    AddViaDef {
        /// The new via definition.
        id: craft_core::id::ViaDefId,
    },
    /// `delete_via_def`.
    DeleteViaDef {
        /// The via definition.
        def: craft_core::id::ViaDefId,
    },
    /// `add_gcell_grid`.
    AddGcellGrid {
        /// The new pattern.
        id: craft_core::id::GcellGridId,
    },
    /// `delete_gcell_grid`.
    DeleteGcellGrid {
        /// The pattern.
        grid: craft_core::id::GcellGridId,
    },
    /// `delete_seg`.
    DeleteSeg {
        /// The segment.
        seg: SegId,
        /// The net it belonged to.
        net: NetId,
    },
    /// `add_constraints`.
    AddConstraints {
        /// The index of the new file.
        file: u32,
        /// The number of commands added.
        count: u32,
    },
    /// `set_constraints`: the whole constraint set was replaced by one file.
    SetConstraints {
        /// The number of commands now.
        count: u32,
    },
    /// `set_libs`.
    SetLibs {
        /// The library set now loaded.
        libs: Arc<LibSet>,
    },
    /// `set_scenarios`.
    SetScenarios {
        /// The scenarios now declared.
        scenarios: Arc<Vec<crate::scenarios::ScenarioDef>>,
    },
    /// `set_parasitics`.
    SetParasitics {
        /// The RC corner.
        rc_corner: Box<str>,
        /// The nets that got a network, ascending.
        nets: Box<[NetId]>,
    },
    /// An edit of the pins, segments or vias of a net dropped its stored networks, in every RC
    /// corner that had one. Undo restores them with the design before the group.
    DropParasitics {
        /// The net.
        net: NetId,
    },
    /// `add_corner`.
    AddCorner {
        /// The corner added, now the last one.
        corner: Arc<crate::corners::Corner>,
    },
    /// `set_extension`, and the retagging that `dissolve_dp_region` and `merge_dp_regions`
    /// do on each extension that has the region.
    SetExtension {
        /// The extension name.
        name: &'static str,
        /// The value now.
        value: Arc<dyn Extension>,
        /// The value before, or `None` when the design had none.
        prev: Option<Box<Arc<dyn Extension>>>,
    },
    /// `remove_extension`.
    RemoveExtension {
        /// The extension name.
        name: &'static str,
        /// The value that was removed.
        prev: Arc<dyn Extension>,
    },
    /// `replace_place_columns`.
    ReplacePlaceColumns {
        /// New x column.
        x: Box<Column<Dbu>>,
        /// New y column.
        y: Box<Column<Dbu>>,
        /// New orientation column.
        orient: Box<Column<Orient>>,
        /// New status column.
        status: Box<Column<PlaceStatus>>,
    },
    /// The netlist calls of a bulk transaction ([`Txn::bulk`](crate::Txn::bulk)): counted,
    /// not listed. It marks the whole netlist dirty.
    Bulk(Box<Bulk>),
    /// `delete_nets`.
    DeleteNets {
        /// The nets, ascending.
        nets: Vec<NetId>,
    },
    /// `set_inst_origin`.
    SetInstOrigin {
        /// The instance.
        inst: InstId,
        /// The origin it has now.
        origin: InstOrigin,
        /// The origin it had before.
        prev: InstOrigin,
    },
    /// `set_inst_keep`.
    SetInstKeep {
        /// The instance.
        inst: InstId,
        /// The flag it has now.
        keep: bool,
        /// The flag it had before.
        prev: bool,
    },
}

/// A run of `add_seg` and `add_via` calls ([`Op::AddRoutes`]).
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Routes {
    /// Segments added.
    pub segs: u64,
    /// Vias added.
    pub vias: u64,
    /// The nets of the rows in call order, each once for calls in a row on it.
    pub nets: Vec<NetId>,
}

impl Routes {
    /// Counts `n` rows of `net`, as `n` calls of [`Routes::add`] do.
    pub(crate) fn add_n(&mut self, net: NetId, seg: bool, n: usize) {
        if n == 0 {
            return;
        }
        let n = n as u64;
        if seg {
            self.segs += n;
        } else {
            self.vias += n;
        }
        if self.nets.last() != Some(&net) {
            self.nets.push(net);
        }
    }

    /// Counts a row of `net`.
    pub(crate) fn add(&mut self, net: NetId, seg: bool) {
        if seg {
            self.segs += 1;
        } else {
            self.vias += 1;
        }
        if self.nets.last() != Some(&net) {
            self.nets.push(net);
        }
    }
}

/// The netlist calls that a bulk transaction counted instead of logging one by one.
///
/// `add_module`, `add_inst`, `add_net` and `add_net_bit`, `add_pin` and `add_pin_bit`,
/// `connect`, `add_port`, `connect_port`, `add_bus`, `set_master`, `set_net_constant` and
/// `delete_inst`. The other calls of the transaction keep their own operations.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Bulk {
    /// Modules added.
    pub modules: u64,
    /// Instances added.
    pub insts: u64,
    /// Nets added.
    pub nets: u64,
    /// Pins added.
    pub pins: u64,
    /// `connect` and `connect_port` calls.
    pub connects: u64,
    /// Ports and buses added.
    pub ports: u64,
    /// Scopes added.
    pub scopes: u64,
    /// `set_master`, `set_net_constant` and `delete_inst` calls.
    pub edits: u64,
}

impl Bulk {
    /// One line for a history view, such as `1325736 instances, 10285796 pins`; counts of
    /// zero are left out.
    #[must_use]
    pub fn summary(&self) -> String {
        let parts = [
            (self.modules, "modules"),
            (self.insts, "instances"),
            (self.nets, "nets"),
            (self.pins, "pins"),
            (self.connects, "connections"),
            (self.ports, "ports and buses"),
            (self.scopes, "scopes"),
            (self.edits, "edits"),
        ];
        let words: Vec<String> = parts
            .iter()
            .filter(|(n, _)| *n > 0)
            .map(|(n, what)| format!("{n} {what}"))
            .collect();
        if words.is_empty() {
            "no netlist calls".to_owned()
        } else {
            words.join(", ")
        }
    }
}

const _: () = assert!(
    std::mem::size_of::<Op>() <= 48,
    "box the large fields of `Op`"
);

/// The records changed by a group, sorted and deduplicated.
#[allow(
    clippy::struct_excessive_bools,
    reason = "Independent invalidation categories"
)]
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Dirty {
    /// Conservative coverage of changed geometry, at most one rectangle per group.
    pub regions: Vec<Rect>,
    /// Hierarchy or connectivity changed.
    pub topology: bool,
    /// The loaded library set changed.
    pub library: bool,
    /// Named objects changed.
    pub names: bool,
    /// Changed instances.
    pub insts: Vec<InstId>,
    /// Changed nets.
    pub nets: Vec<NetId>,
    /// The nets whose ports changed: a port was connected to or taken off the net, a port on
    /// it was deleted, or the net was deleted with its module or by `delete_nets`. Every net
    /// of it is also in `nets`.
    pub port_nets: Vec<NetId>,
    /// The ports that were connected, disconnected or deleted, by themselves or with their
    /// module (`delete_modules` lists the ports of the modules it deletes).
    pub ports: Vec<PortId>,
    /// Changed datapath regions: added, dissolved or merged ones.
    pub dp_regions: Vec<DpRegionId>,
    /// The names of the extensions that were set, retagged or removed, sorted.
    pub extensions: Vec<&'static str>,
    /// The units of the extensions in `extensions` that changed, as `(extension name, unit)`,
    /// sorted and without repeats (`Extension::changed_units`, from the value before and the
    /// value after of each set). An extension of `extensions` with no entry here changed in a
    /// way it does not name (it has no units, it was added or removed, or it was set to the
    /// same allocation): a reader treats all of it as changed.
    pub ext_units: Vec<(&'static str, u32)>,
    /// The instances whose place may have changed: location, orientation or placement status
    /// (`Op::Place`, which also fixes and unfixes). Sorted, without repeats, every one also in
    /// `insts`. An instance that was removed in the same span is not listed.
    pub moved: Vec<InstId>,
    /// The instances whose footprint may have changed: the master was set (sizing, swaps). The
    /// same rules as `moved`; an instance may be in both.
    pub footprint: Vec<InstId>,
    /// The instances created (`Op::AddInst`) or restored (an undo of a delete): read the row
    /// again, it may be known already. Sorted, without repeats, every one also in
    /// `insts`, none in `removed`. An instance created and removed in the same span is in
    /// neither.
    pub added: Vec<InstId>,
    /// The instances deleted: `Op::DeleteInst` and the instances of `Op::DeleteModules`. The
    /// same rules as `added`; the row is valid in the design before the change. A rebuild
    /// signal (`all_placement`, `floorplan`, `netlist`, `changes_since` returning `None`) still
    /// stands for what these lists do not name; no old positions are kept.
    pub removed: Vec<InstId>,
    /// True when a bulk operation changed placement of any number of instances.
    pub all_placement: bool,
    /// True when the die area, a row, a track pattern, an I/O pin, a blockage or a region
    /// changed.
    pub floorplan: bool,
    /// True when constraint commands were added.
    pub constraints: bool,
    /// True when any instance, net, pin, port or module may have changed: a bulk
    /// transaction ([`Op::Bulk`]) leaves `insts` and `nets` without its own changes.
    pub netlist: bool,
}

/// The operations of one committed transaction. Undo and redo apply it as a unit.
#[derive(Clone, Debug)]
pub struct Group {
    /// The label given at commit.
    pub label: String,
    /// The successful calls, in order; in a bulk transaction the netlist calls are one
    /// [`Op::Bulk`] at the end.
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
    #[allow(
        clippy::too_many_lines,
        reason = "Each journal operation is classified here"
    )]
    pub fn dirty(&self) -> Dirty {
        let mut d = Dirty::default();
        let mut whole: Vec<&'static str> = Vec::new();
        for op in &self.ops {
            d.topology |= matches!(
                op,
                Op::AddModule { .. }
                    | Op::AddInst { .. }
                    | Op::AddNet { .. }
                    | Op::AddPin { .. }
                    | Op::Connect { .. }
                    | Op::DeleteInst { .. }
                    | Op::SetMaster { .. }
                    | Op::SetNetConstant { .. }
                    | Op::AddPort { .. }
                    | Op::ConnectPort { .. }
                    | Op::DeletePort { .. }
                    | Op::AddBus { .. }
                    | Op::DeleteBus { .. }
                    | Op::SetTop { .. }
                    | Op::AddGroup { .. }
                    | Op::SetInstGroup { .. }
                    | Op::DeleteGroup { .. }
                    | Op::AddDpRegion { .. }
                    | Op::SetDpRecord { .. }
                    | Op::SetDpPorts { .. }
                    | Op::SetInstDpRegion { .. }
                    | Op::DissolveDpRegion { .. }
                    | Op::MergeDpRegions { .. }
                    | Op::DeleteNets { .. }
                    | Op::Bulk(_)
            );
            d.netlist |= matches!(op, Op::Bulk(_));
            d.names |= matches!(
                op,
                Op::AddModule { .. }
                    | Op::AddInst { .. }
                    | Op::DeleteInst { .. }
                    | Op::AddNet { .. }
                    | Op::AddPin { .. }
                    | Op::AddPort { .. }
                    | Op::DeletePort { .. }
                    | Op::AddBus { .. }
                    | Op::AddScope { .. }
                    | Op::DeleteBus { .. }
                    | Op::AddRow { .. }
                    | Op::DeleteRow { .. }
                    | Op::AddRegion { .. }
                    | Op::DeleteRegion { .. }
                    | Op::AddGroup { .. }
                    | Op::DeleteGroup { .. }
                    | Op::AddDpRegion { .. }
                    | Op::DissolveDpRegion { .. }
                    | Op::MergeDpRegions { .. }
                    | Op::DeleteNets { .. }
                    | Op::Bulk(_)
            );
            d.library |= matches!(op, Op::SetLibs { .. } | Op::AddCorner { .. });
            match op {
                Op::AddModule { .. }
                | Op::AddScope { .. }
                | Op::SetScopePlace { .. }
                | Op::AddPort { .. }
                | Op::AddBus { .. }
                | Op::DeleteBus { .. }
                | Op::SetTop { .. }
                | Op::SetLibs { .. }
                | Op::AddCorner { .. }
                | Op::AddGroup { .. } => {}
                Op::SetNetConstant { net, .. }
                | Op::DropParasitics { net }
                | Op::DeleteSeg { net, .. }
                | Op::DeleteVia { net, .. } => d.nets.push(*net),
                Op::AddRoutes(r) => d.nets.extend(r.nets.iter().copied()),
                Op::SetParasitics { nets, .. } => d.nets.extend(nets.iter()),
                Op::ConnectPort {
                    port, net, prev, ..
                } => {
                    d.ports.push(*port);
                    d.nets.extend(net.iter().chain(prev.iter()));
                    d.port_nets.extend(net.iter().chain(prev.iter()));
                }
                Op::DeletePort {
                    port, net, io_pins, ..
                } => {
                    d.ports.push(*port);
                    d.nets.extend(net);
                    d.port_nets.extend(net);
                    d.floorplan |= !io_pins.is_empty();
                }
                Op::SetDie { .. }
                | Op::AddRow { .. }
                | Op::DeleteRow { .. }
                | Op::AddTrack { .. }
                | Op::DeleteTrack { .. }
                | Op::AddIoPin { .. }
                | Op::SetIoPinShape { .. }
                | Op::PlaceIoPin { .. }
                | Op::DeleteIoPin { .. }
                | Op::AddBlockage { .. }
                | Op::DeleteBlockage { .. }
                | Op::AddRegion { .. }
                | Op::AddRegionRect { .. }
                | Op::DeleteRegion { .. }
                | Op::AddViaDef { .. }
                | Op::DeleteViaDef { .. }
                | Op::AddGcellGrid { .. }
                | Op::DeleteGcellGrid { .. } => d.floorplan = true,
                // The timer reads the scenarios with the constraints.
                Op::AddConstraints { .. } | Op::SetConstraints { .. } | Op::SetScenarios { .. } => {
                    d.constraints = true;
                }
                Op::DeleteGroup { members, .. } => d.insts.extend(members),
                Op::AddDpRegion { id, .. } | Op::SetDpRecord { id, .. } | Op::SetDpPorts { id } => {
                    d.dp_regions.push(*id);
                }
                Op::DissolveDpRegion { dp_region, insts } => {
                    d.dp_regions.push(*dp_region);
                    d.insts.extend(insts);
                }
                Op::MergeDpRegions { into, from, insts } => {
                    d.dp_regions.extend([*into, *from]);
                    d.insts.extend(insts);
                }
                Op::DeleteModules {
                    insts, nets, ports, ..
                } => {
                    d.insts.extend(insts.iter());
                    d.removed.extend(insts.iter());
                    d.nets.extend(nets.iter());
                    d.port_nets.extend(nets.iter());
                    d.ports.extend(ports.iter());
                }
                Op::AddInst { id, .. } => {
                    d.insts.push(*id);
                    d.added.push(*id);
                }
                Op::AddNet { id, .. } => d.nets.push(*id),
                Op::Place { inst, .. } => {
                    d.insts.push(*inst);
                    d.moved.push(*inst);
                }
                Op::SetMaster { inst, .. } => {
                    d.insts.push(*inst);
                    d.footprint.push(*inst);
                }
                Op::AddPin { inst, .. }
                | Op::SetInstGroup { inst, .. }
                | Op::SetInstDpRegion { inst, .. }
                | Op::SetInstOrigin { inst, .. }
                | Op::SetInstKeep { inst, .. } => d.insts.push(*inst),
                Op::Connect {
                    inst, net, prev, ..
                } => {
                    d.insts.push(*inst);
                    d.nets.extend(net.iter().chain(prev.iter()));
                }
                Op::DeleteInst { inst, nets } => {
                    d.insts.push(*inst);
                    d.removed.push(*inst);
                    d.nets.extend(nets);
                }
                Op::DeleteNets { nets } => {
                    d.nets.extend(nets);
                    d.port_nets.extend(nets);
                }
                Op::SetExtension { name, value, prev } => {
                    d.extensions.push(*name);
                    let units = prev
                        .as_ref()
                        .and_then(|prev| value.changed_units(&***prev))
                        .filter(|u| !u.is_empty());
                    match units {
                        Some(units) => d.ext_units.extend(units.into_iter().map(|u| (*name, u))),
                        None => whole.push(*name),
                    }
                }
                Op::RemoveExtension { name, .. } => {
                    d.extensions.push(*name);
                    whole.push(*name);
                }
                Op::ReplacePlaceColumns { .. } | Op::Bulk(_) => d.all_placement = true,
            }
        }
        // Only operations that alter an instance's footprint need spatial coverage.
        for op in &self.ops {
            match op {
                Op::AddInst { id, .. } => self.add_instance_bounds(*id, &mut d),
                Op::DeleteInst { inst, .. }
                | Op::Place { inst, .. }
                | Op::SetMaster { inst, .. } => self.add_instance_bounds(*inst, &mut d),
                Op::ReplacePlaceColumns { .. } | Op::Bulk(_) => {
                    d.all_placement = true;
                    for i in 0..self.before.insts.len().max(self.after.insts.len()) {
                        self.add_instance_bounds(InstId::new(i), &mut d);
                    }
                }
                Op::SetDie { die, prev } => {
                    for r in die.iter().chain(prev.iter()) {
                        d.add_region(*r);
                    }
                }
                Op::AddBlockage { rect, .. } | Op::AddRegionRect { rect, .. } => {
                    d.add_region(*rect);
                }
                Op::DeleteBlockage { blockage } => {
                    let i = blockage.raw();
                    if i < self.before.blockages.len() && *self.before.blockages.alive.get(i) {
                        d.add_region(*self.before.blockages.rect.get(i));
                    }
                }
                Op::DeleteRegion { rects, .. } => {
                    for &i in rects {
                        if i < self.before.region_rects.len()
                            && *self.before.region_rects.alive.get(i)
                        {
                            d.add_region(*self.before.region_rects.rect.get(i));
                        }
                    }
                }
                Op::SetLibs { .. }
                | Op::AddRow { .. }
                | Op::DeleteRow { .. }
                | Op::AddTrack { .. }
                | Op::DeleteTrack { .. }
                | Op::AddIoPin { .. }
                | Op::SetIoPinShape { .. }
                | Op::PlaceIoPin { .. }
                | Op::DeleteIoPin { .. } => d.all_placement = true,
                Op::DeletePort { io_pins, .. } if !io_pins.is_empty() => d.all_placement = true,
                _ => {}
            }
        }
        d.insts.sort_unstable();
        d.insts.dedup();
        d.nets.sort_unstable();
        d.nets.dedup();
        d.port_nets.sort_unstable();
        d.port_nets.dedup();
        d.ports.sort_unstable();
        d.ports.dedup();
        d.dp_regions.sort_unstable();
        d.dp_regions.dedup();
        d.extensions.sort_unstable();
        d.extensions.dedup();
        // An op that names no unit makes the whole extension changed, whatever units the
        // other ops of the group named.
        d.ext_units.retain(|(n, _)| !whole.contains(n));
        d.ext_units.sort_unstable();
        d.ext_units.dedup();
        if d.netlist {
            // A bulk transaction lists no instance: the netlist flag stands for all of them.
            d.moved.clear();
            d.footprint.clear();
            d.added.clear();
            d.removed.clear();
        }
        d.normalise_insts();
        d
    }
}

/// The life of the instances over a span of epochs, in order: what the lists `added` and
/// `removed` of each epoch say about an instance depends on what came before.
#[derive(Default)]
pub(crate) struct Lifetimes {
    /// Not there at the start, there now.
    created: std::collections::BTreeSet<InstId>,
    /// There at the start, deleted now.
    deleted: std::collections::BTreeSet<InstId>,
    /// There at the start, deleted and then restored (an undo): read again, as added.
    restored: std::collections::BTreeSet<InstId>,
    /// Created and deleted inside the span: in no list.
    vanished: std::collections::BTreeSet<InstId>,
}

impl Lifetimes {
    /// Takes the next epoch of the span.
    pub(crate) fn apply(&mut self, x: &Dirty) {
        for i in &x.removed {
            if self.created.remove(i) {
                self.vanished.insert(*i);
            } else {
                self.restored.remove(i);
                self.deleted.insert(*i);
            }
        }
        for i in &x.added {
            if self.vanished.remove(i) {
                self.created.insert(*i);
            } else if self.deleted.remove(i) {
                self.restored.insert(*i);
            } else {
                self.created.insert(*i);
            }
        }
    }

    /// Sets `added`, `removed` and drops the lists of a vanished instance from `d`.
    pub(crate) fn finish(self, d: &mut Dirty) {
        d.added = self.created.into_iter().chain(self.restored).collect();
        d.removed = self.deleted.into_iter().collect();
        d.moved.retain(|i| !self.vanished.contains(i));
        d.footprint.retain(|i| !self.vanished.contains(i));
    }
}

impl Dirty {
    /// Sorts the lists of instances and makes them agree: an instance that is in `added` and
    /// in `removed` (created and deleted inside the span) is in neither, and a removed
    /// instance is not in `moved` or `footprint`. Every instance of the lists is in `insts`.
    pub(crate) fn normalise_insts(&mut self) {
        for l in [
            &mut self.insts,
            &mut self.moved,
            &mut self.footprint,
            &mut self.added,
            &mut self.removed,
        ] {
            l.sort_unstable();
            l.dedup();
        }
        let both: Vec<InstId> = self
            .added
            .iter()
            .filter(|i| self.removed.binary_search(i).is_ok())
            .copied()
            .collect();
        self.added.retain(|i| both.binary_search(i).is_err());
        self.removed.retain(|i| both.binary_search(i).is_err());
        let gone = |i: &InstId| both.binary_search(i).is_ok();
        let removed = std::mem::take(&mut self.removed);
        self.moved
            .retain(|i| removed.binary_search(i).is_err() && !gone(i));
        self.footprint
            .retain(|i| removed.binary_search(i).is_err() && !gone(i));
        self.removed = removed;
    }

    /// The change as seen by an undo: what the group added is removed and what it removed is
    /// added; the other lists name the same instances.
    pub(crate) fn reversed(mut self) -> Dirty {
        std::mem::swap(&mut self.added, &mut self.removed);
        // What the group moved or sized on an instance it created is gone with it.
        self.normalise_insts();
        self
    }

    pub(crate) fn add_region(&mut self, rect: Rect) {
        if let Some(first) = self.regions.first_mut() {
            *first = first.union(&rect);
        } else {
            self.regions.push(rect);
        }
    }
}

impl Group {
    #[allow(
        clippy::many_single_char_names,
        reason = "Coordinates and dimensions use conventional names"
    )]
    fn add_instance_bounds(&self, id: InstId, dirty: &mut Dirty) {
        for design in [&self.before, &self.after] {
            let i = id.raw();
            if i >= design.insts.len()
                || !*design.insts.alive.get(i)
                || *design.insts.status.get(i) == PlaceStatus::Unplaced
            {
                continue;
            }
            let MasterRef::LibCell(cell) = *design.insts.master.get(i) else {
                dirty.all_placement = true;
                continue;
            };
            let Some(libs) = &design.libs else {
                dirty.all_placement = true;
                continue;
            };
            if cell.raw() >= libs.cell_count() {
                dirty.all_placement = true;
                continue;
            }
            let size = libs.master(cell).size;
            let (w, h) = if craft_core::geom::sideways(*design.insts.orient.get(i)) {
                (size.y, size.x)
            } else {
                (size.x, size.y)
            };
            let x = *design.insts.x.get(i);
            let y = *design.insts.y.get(i);
            match (x.checked_add(w), y.checked_add(h)) {
                (Some(x2), Some(y2)) if w >= 0 && h >= 0 => {
                    dirty.add_region(Rect::new(Point { x, y }, Point { x: x2, y: y2 }));
                }
                _ => dirty.all_placement = true,
            }
        }
    }
}

#[cfg(test)]
pub(crate) mod invalidation_tests {
    use super::*;
    use crate::checkpoint::{CheckpointError, sections::RawSection};
    use crate::ext::{ExtReader, ExtensionDef};

    #[derive(Debug)]
    pub(crate) struct TestExtension;
    fn load(_: &ExtReader<'_>) -> Result<Arc<dyn Extension>, CheckpointError> {
        unreachable!()
    }
    pub(crate) static DEF: ExtensionDef = ExtensionDef {
        name: "test",
        about: "Test.",
        sections: &[],
        load,
    };
    impl Extension for TestExtension {
        fn def(&self) -> &'static ExtensionDef {
            &DEF
        }
        fn sections(&self) -> Result<Vec<RawSection<'_>>, CheckpointError> {
            Ok(vec![])
        }
        fn content_eq(&self, _: &dyn Extension) -> bool {
            true
        }
        fn retag(&self, _: DpRegionId, _: Option<DpRegionId>) -> Option<Arc<dyn Extension>> {
            None
        }
        fn dp_region_modules(&self, _: DpRegionId) -> Vec<u32> {
            vec![]
        }
        fn dp_region_tag_end(&self) -> u32 {
            0
        }
    }

    /// An extension that names units: the value itself and the value it replaces.
    #[derive(Debug)]
    pub(crate) struct Tracked(pub(crate) u32);
    impl Extension for Tracked {
        fn def(&self) -> &'static ExtensionDef {
            &DEF
        }
        fn sections(&self) -> Result<Vec<RawSection<'_>>, CheckpointError> {
            Ok(vec![])
        }
        fn content_eq(&self, o: &dyn Extension) -> bool {
            o.downcast_ref::<Tracked>().is_some_and(|o| o.0 == self.0)
        }
        fn retag(&self, _: DpRegionId, _: Option<DpRegionId>) -> Option<Arc<dyn Extension>> {
            None
        }
        fn dp_region_modules(&self, _: DpRegionId) -> Vec<u32> {
            vec![]
        }
        fn dp_region_tag_end(&self) -> u32 {
            0
        }
        fn changed_units(&self, since: &dyn Extension) -> Option<Vec<u32>> {
            let o = since.downcast_ref::<Tracked>()?;
            Some(if o.0 == self.0 {
                vec![]
            } else {
                vec![o.0, self.0]
            })
        }
    }

    #[test]
    fn a_set_of_a_tracking_extension_lists_its_units() {
        let base = Design::default();
        let set = |value: u32, prev: Option<u32>| Op::SetExtension {
            name: "test",
            value: Arc::new(Tracked(value)),
            prev: prev.map(|p| Box::new(Arc::new(Tracked(p)) as Arc<dyn Extension>)),
        };
        let dirty = |ops: Vec<Op>| {
            Group {
                label: "x".to_owned(),
                ops,
                before: base.clone(),
                after: base.clone(),
                epoch: Epoch(1),
            }
            .dirty()
        };
        // 3 replaces 7: both units; sorted and without repeats over two sets of one group.
        let d = dirty(vec![set(3, Some(7)), set(7, Some(3))]);
        assert_eq!(d.extensions, vec!["test"]);
        assert_eq!(d.ext_units, vec![("test", 3), ("test", 7)]);
        // A new value names no unit: the reader takes all of it as changed.
        let d = dirty(vec![set(3, None)]);
        assert_eq!(d.extensions, vec!["test"]);
        assert_eq!(d.ext_units, vec![]);
        // The same value again names none either.
        let d = dirty(vec![set(3, Some(3))]);
        assert_eq!(d.ext_units, vec![]);
        // One op that names no unit makes the whole extension changed: the units of the
        // other ops of the group are dropped.
        let removed = || Op::RemoveExtension {
            name: "test",
            prev: Arc::new(Tracked(3)),
        };
        let d = dirty(vec![set(3, Some(7)), removed(), set(9, None)]);
        assert_eq!(d.extensions, vec!["test"]);
        assert!(d.ext_units.is_empty(), "{:?}", d.ext_units);
    }

    #[test]
    #[allow(
        clippy::too_many_lines,
        reason = "One explicit case for each journal operation"
    )]
    fn every_operation_has_explicit_invalidation() {
        let m = ModuleId::new(1);
        let i = InstId::new(2);
        let n = NetId::new(3);
        let n2 = NetId::new(4);
        let p = PinId::new(4);
        let port = PortId::new(5);
        let bus = BusId::new(6);
        let row = RowId::new(7);
        let track = TrackId::new(8);
        let io = IoPinId::new(9);
        let block = BlockageId::new(10);
        let region = RegionId::new(11);
        let group = GroupId::new(12);
        let dp = DpRegionId::new(13);
        let dp2 = DpRegionId::new(14);
        let seg = SegId::new(15);
        let layer = LayerId::new(0);
        let point = Point { x: 1, y: 2 };
        let rect = Rect::new(point, Point { x: 3, y: 4 });
        let master = MasterRef::Module(m);
        let name = craft_core::id::NameId::new(0);
        let ext: Arc<dyn Extension> = Arc::new(TestExtension);
        let libs = Arc::new(LibSet {
            corner: "x".to_owned(),
            libs: vec![],
        });
        let base = Design::default();
        macro_rules! d { ($($field:ident: $value:expr),* $(,)?) => { Dirty { $($field: $value,)* ..Dirty::default() } }; }
        let cases = vec![
            (
                Op::AddModule { name, id: m },
                d!(topology: true, names: true),
            ),
            (
                Op::AddInst {
                    scope: ScopeId::ROOT,
                    name,
                    parent: m,
                    master,
                    id: i,
                },
                d!(topology: true, names: true, insts: vec![i], added: vec![i]),
            ),
            (
                Op::AddNet {
                    scope: ScopeId::ROOT,
                    name,
                    bit: None,
                    parent: m,
                    id: n,
                },
                d!(topology: true, names: true, nets: vec![n]),
            ),
            (
                Op::AddPin {
                    inst: i,
                    port: name,
                    bit: None,
                    id: p,
                },
                d!(topology: true, names: true, insts: vec![i]),
            ),
            (
                Op::Connect {
                    pin: p,
                    inst: i,
                    net: Some(n),
                    prev: None,
                },
                d!(topology: true, insts: vec![i], nets: vec![n]),
            ),
            (
                Op::Place {
                    inst: i,
                    at: point,
                    orient: Orient::N,
                    status: PlaceStatus::Placed,
                },
                d!(insts: vec![i], moved: vec![i]),
            ),
            (
                Op::SetMaster {
                    inst: i,
                    master,
                    prev: master,
                },
                d!(topology: true, insts: vec![i], footprint: vec![i]),
            ),
            (
                Op::DeleteInst {
                    inst: i,
                    nets: vec![n],
                },
                d!(topology: true, names: true, insts: vec![i], removed: vec![i], nets: vec![n]),
            ),
            (
                Op::SetNetConstant {
                    net: n,
                    value: Some(true),
                    prev: None,
                },
                d!(topology: true, nets: vec![n]),
            ),
            (
                Op::AddPort {
                    module: m,
                    name,
                    bit: None,
                    dir: PortDir::Input,
                    id: port,
                },
                d!(topology: true, names: true),
            ),
            (
                Op::ConnectPort {
                    port,
                    net: Some(n),
                    prev: None,
                },
                d!(topology: true, nets: vec![n], port_nets: vec![n], ports: vec![port]),
            ),
            (
                Op::DeletePort {
                    port,
                    net: Some(n),
                    io_pins: vec![io],
                },
                d!(topology: true, names: true, nets: vec![n], port_nets: vec![n], ports: vec![port], floorplan: true, all_placement: true),
            ),
            (
                Op::AddBus {
                    module: m,
                    name,
                    msb: 1,
                    lsb: 0,
                    kind: BusKind::Port,
                    id: bus,
                },
                d!(topology: true, names: true),
            ),
            (Op::DeleteBus { bus }, d!(topology: true, names: true)),
            (
                Op::SetScopePlace {
                    scope: ScopeId::new(1),
                    before_cells: 1,
                    seq: 0,
                    prev: (0, 0),
                },
                d!(),
            ),
            (
                Op::AddScope {
                    parent: ScopeId::ROOT,
                    name,
                    owner: m,
                    id: ScopeId::new(1),
                },
                d!(names: true),
            ),
            (
                Op::DeleteModules {
                    modules: Box::new(vec![m]),
                    insts: Box::new(vec![i]),
                    nets: Box::new(vec![n]),
                    ports: Box::new(vec![port]),
                },
                d!(insts: vec![i], removed: vec![i], nets: vec![n], port_nets: vec![n], ports: vec![port]),
            ),
            (
                Op::DeleteNets { nets: vec![n] },
                d!(topology: true, names: true, nets: vec![n], port_nets: vec![n]),
            ),
            (
                Op::SetTop {
                    top: Some(m),
                    prev: None,
                },
                d!(topology: true),
            ),
            (
                Op::SetDie {
                    die: Some(rect),
                    prev: None,
                },
                d!(floorplan: true, regions: vec![rect]),
            ),
            (
                Op::AddRow {
                    name,
                    site: name,
                    origin: point,
                    orient: Orient::N,
                    count: 1,
                    step: point,
                    id: row,
                },
                d!(floorplan: true, names: true, all_placement: true),
            ),
            (
                Op::DeleteRow { row },
                d!(floorplan: true, names: true, all_placement: true),
            ),
            (
                Op::AddTrack {
                    layer,
                    dir: TrackDir::X,
                    start: 0,
                    count: 1,
                    step: 1,
                    mask: None,
                    id: track,
                },
                d!(floorplan: true, all_placement: true),
            ),
            (
                Op::DeleteTrack { track },
                d!(floorplan: true, all_placement: true),
            ),
            (
                Op::AddIoPin { port, id: io },
                d!(floorplan: true, all_placement: true),
            ),
            (
                Op::SetIoPinShape {
                    pin: io,
                    layer: None,
                    shape: rect,
                },
                d!(floorplan: true, all_placement: true),
            ),
            (
                Op::PlaceIoPin {
                    pin: io,
                    at: point,
                    orient: Orient::N,
                    status: PlaceStatus::Placed,
                },
                d!(floorplan: true, all_placement: true),
            ),
            (
                Op::DeleteIoPin { pin: io },
                d!(floorplan: true, all_placement: true),
            ),
            (
                Op::AddBlockage {
                    kind: BlockageKind::Placement,
                    rect,
                    max_density: 0.0,
                    layer: None,
                    id: block,
                },
                d!(floorplan: true, regions: vec![rect]),
            ),
            (Op::DeleteBlockage { blockage: block }, d!(floorplan: true)),
            (
                Op::AddRegion {
                    name,
                    kind: RegionKind::Fence,
                    id: region,
                },
                d!(floorplan: true, names: true),
            ),
            (
                Op::AddRegionRect { region, rect },
                d!(floorplan: true, regions: vec![rect]),
            ),
            (
                Op::DeleteRegion {
                    region,
                    rects: vec![],
                },
                d!(floorplan: true, names: true),
            ),
            (
                Op::AddGroup {
                    name,
                    region: None,
                    id: group,
                },
                d!(topology: true, names: true),
            ),
            (
                Op::SetInstGroup {
                    inst: i,
                    group: Some(group),
                    prev: None,
                },
                d!(topology: true, insts: vec![i]),
            ),
            (
                Op::SetInstOrigin {
                    inst: i,
                    origin: InstOrigin::Repair,
                    prev: InstOrigin::Netlist,
                },
                d!(insts: vec![i]),
            ),
            (
                Op::DeleteGroup {
                    group,
                    members: vec![i],
                },
                d!(topology: true, names: true, insts: vec![i]),
            ),
            (
                Op::AddDpRegion { name, id: dp },
                d!(topology: true, names: true, dp_regions: vec![dp]),
            ),
            (
                Op::SetInstDpRegion {
                    inst: i,
                    dp_region: Some(dp),
                },
                d!(topology: true, insts: vec![i]),
            ),
            (
                Op::DissolveDpRegion {
                    dp_region: dp,
                    insts: vec![i],
                },
                d!(topology: true, names: true, insts: vec![i], dp_regions: vec![dp]),
            ),
            (
                Op::MergeDpRegions {
                    into: dp,
                    from: dp2,
                    insts: vec![i],
                },
                d!(topology: true, names: true, insts: vec![i], dp_regions: vec![dp, dp2]),
            ),
            (
                Op::AddRoutes(Box::new(Routes {
                    segs: 2,
                    vias: 1,
                    nets: vec![n, n2, n],
                })),
                d!(nets: vec![n, n2]),
            ),
            (Op::DeleteSeg { seg, net: n }, d!(nets: vec![n])),
            (
                Op::AddConstraints { file: 0, count: 1 },
                d!(constraints: true),
            ),
            (Op::SetConstraints { count: 2 }, d!(constraints: true)),
            (Op::SetLibs { libs }, d!(library: true, all_placement: true)),
            (
                Op::SetScenarios {
                    scenarios: Arc::new(Vec::new()),
                },
                d!(constraints: true),
            ),
            (
                Op::AddCorner {
                    corner: Arc::new(crate::corners::Corner {
                        name: "ss".to_owned(),
                        rc: "ss".to_owned(),
                        libs: Arc::new(LibSet {
                            corner: "ss".to_owned(),
                            libs: vec![],
                        }),
                        map: Arc::from([]),
                    }),
                },
                d!(library: true),
            ),
            (
                Op::SetExtension {
                    name: "test",
                    value: ext.clone(),
                    prev: None,
                },
                d!(extensions: vec!["test"]),
            ),
            (
                Op::RemoveExtension {
                    name: "test",
                    prev: ext,
                },
                d!(extensions: vec!["test"]),
            ),
            (
                Op::ReplacePlaceColumns {
                    x: Box::default(),
                    y: Box::default(),
                    orient: Box::default(),
                    status: Box::default(),
                },
                d!(all_placement: true),
            ),
            (
                Op::Bulk(Box::default()),
                d!(topology: true, names: true, all_placement: true, netlist: true),
            ),
        ];
        for (op, expected) in cases {
            let group = Group {
                label: "x".to_owned(),
                ops: vec![op],
                before: base.clone(),
                after: base.clone(),
                epoch: Epoch(1),
            };
            assert_eq!(group.dirty(), expected, "{:?}", group.ops[0]);
        }
    }
}
