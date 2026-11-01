//! The journal: operations of committed transactions, grouped for undo and redo.

use std::sync::Arc;

use sc_core::geom::{Dbu, Orient, Point, Rect};
use sc_core::id::{
    BlockageId, BusId, DpRegionId, Epoch, GroupId, InstId, IoPinId, LayerId, ModuleId, NetId,
    PinId, PortId, RegionId, RowId, SegId, TrackId,
};

use crate::column::Column;
use crate::design::Design;
use crate::ext::Extension;
use crate::libset::LibSet;
use crate::tables::{BlockageKind, BusKind, MasterRef, PlaceStatus, PortDir, RegionKind, TrackDir};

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
        /// The live I/O pins of the port, which the call deleted too.
        io_pins: Vec<IoPinId>,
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
    /// `set_die`.
    SetDie {
        /// The die area now.
        die: Option<Rect>,
        /// The die area before.
        prev: Option<Rect>,
    },
    /// `add_row`.
    AddRow {
        /// The row name text.
        name: String,
        /// The site name text.
        site: String,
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
        modules: Vec<ModuleId>,
        /// The live instances the call deleted, in ascending order.
        insts: Vec<InstId>,
        /// The live nets the call deleted, in ascending order.
        nets: Vec<NetId>,
    },
    /// `delete_blockage`.
    DeleteBlockage {
        /// The blockage.
        blockage: BlockageId,
    },
    /// `add_region`.
    AddRegion {
        /// The name text.
        name: String,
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
        /// The name text.
        name: String,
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
        /// The name text.
        name: String,
        /// The new region.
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
    /// `add_seg`.
    AddSeg {
        /// The values of the segment.
        seg: crate::route_tables::Seg,
        /// The new segment.
        id: SegId,
    },
    /// `add_via`.
    AddVia {
        /// The values of the via.
        via: crate::route_tables::Via,
        /// The new via.
        id: sc_core::id::ViaId,
    },
    /// `delete_via`.
    DeleteVia {
        /// The via.
        via: sc_core::id::ViaId,
        /// The net it belonged to.
        net: NetId,
    },
    /// `add_via_def`.
    AddViaDef {
        /// The new via definition.
        id: sc_core::id::ViaDefId,
    },
    /// `delete_via_def`.
    DeleteViaDef {
        /// The via definition.
        def: sc_core::id::ViaDefId,
    },
    /// `add_gcell_grid`.
    AddGcellGrid {
        /// The new pattern.
        id: sc_core::id::GcellGridId,
    },
    /// `delete_gcell_grid`.
    DeleteGcellGrid {
        /// The pattern.
        grid: sc_core::id::GcellGridId,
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
    /// `set_libs`.
    SetLibs {
        /// The library set now loaded.
        libs: Arc<LibSet>,
    },
    /// `set_extension`, and the retagging that `dissolve_dp_region` and `merge_dp_regions`
    /// do on each extension that has the region.
    SetExtension {
        /// The extension name.
        name: &'static str,
        /// The value now.
        value: Arc<dyn Extension>,
        /// The value before, or `None` when the design had none.
        prev: Option<Arc<dyn Extension>>,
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
    /// Changed datapath regions: added, dissolved or merged ones.
    pub dp_regions: Vec<DpRegionId>,
    /// The names of the extensions that were set, retagged or removed, sorted.
    pub extensions: Vec<&'static str>,
    /// True when a bulk operation changed placement of any number of instances.
    pub all_placement: bool,
    /// True when the die area, a row, a track pattern, an I/O pin, a blockage or a region
    /// changed.
    pub floorplan: bool,
    /// True when constraint commands were added.
    pub constraints: bool,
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
                | Op::SetTop { .. }
                | Op::SetLibs { .. }
                | Op::AddGroup { .. } => {}
                Op::SetNetConstant { net, .. }
                | Op::DeleteSeg { net, .. }
                | Op::DeleteVia { net, .. } => d.nets.push(*net),
                Op::AddSeg { seg, .. } => d.nets.push(seg.net),
                Op::AddVia { via, .. } => d.nets.push(via.net),
                Op::ConnectPort { net, prev, .. } => d.nets.extend(net.iter().chain(prev.iter())),
                Op::DeletePort { net, io_pins, .. } => {
                    d.nets.extend(net);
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
                Op::AddConstraints { .. } => d.constraints = true,
                Op::DeleteGroup { members, .. } => d.insts.extend(members),
                Op::AddDpRegion { id, .. } => d.dp_regions.push(*id),
                Op::DissolveDpRegion { dp_region, insts } => {
                    d.dp_regions.push(*dp_region);
                    d.insts.extend(insts);
                }
                Op::MergeDpRegions { into, from, insts } => {
                    d.dp_regions.extend([*into, *from]);
                    d.insts.extend(insts);
                }
                Op::DeleteModules { insts, nets, .. } => {
                    d.insts.extend(insts);
                    d.nets.extend(nets);
                }
                Op::AddInst { id, .. } => d.insts.push(*id),
                Op::AddNet { id, .. } => d.nets.push(*id),
                Op::AddPin { inst, .. }
                | Op::Place { inst, .. }
                | Op::SetInstGroup { inst, .. }
                | Op::SetMaster { inst, .. }
                | Op::SetInstDpRegion { inst, .. } => d.insts.push(*inst),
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
                Op::SetExtension { name, .. } | Op::RemoveExtension { name, .. } => {
                    d.extensions.push(*name);
                }
                Op::ReplacePlaceColumns { .. } => d.all_placement = true,
            }
        }
        d.insts.sort_unstable();
        d.insts.dedup();
        d.nets.sort_unstable();
        d.nets.dedup();
        d.dp_regions.sort_unstable();
        d.dp_regions.dedup();
        d.extensions.sort_unstable();
        d.extensions.dedup();
        d
    }
}
