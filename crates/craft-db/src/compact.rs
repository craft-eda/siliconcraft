//! Compaction: drop tombstones and renumber the live rows.

use std::sync::Arc;

use craft_api::diag::ObjRef;
use craft_core::id::{
    BlockageId, BusId, DpRegionId, GcellGridId, GroupId, InstId, IoPinId, ModuleId, NetId, PinId,
    PortId, RegionId, RowId, SegId, TrackId, ViaDefId, ViaId,
};

use crate::db::{Db, HighWater};
use crate::design::Design;
use crate::error::DbError;
use crate::route_tables::ViaRef;
use crate::tables::MasterRef;

/// Where each row went. Indexed by old ID; `None` means the row was dropped.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Remap {
    /// New ID of each old module.
    pub modules: Vec<Option<ModuleId>>,
    /// New ID of each old instance.
    pub insts: Vec<Option<InstId>>,
    /// New ID of each old net.
    pub nets: Vec<Option<NetId>>,
    /// New ID of each old pin.
    pub pins: Vec<Option<PinId>>,
    /// New ID of each old port.
    pub ports: Vec<Option<PortId>>,
    /// New ID of each old bus.
    pub buses: Vec<Option<BusId>>,
    /// New ID of each old placement row.
    pub rows: Vec<Option<RowId>>,
    /// New ID of each old track pattern.
    pub tracks: Vec<Option<TrackId>>,
    /// New ID of each old I/O pin.
    pub io_pins: Vec<Option<IoPinId>>,
    /// New ID of each old blockage.
    pub blockages: Vec<Option<BlockageId>>,
    /// New ID of each old region.
    pub regions: Vec<Option<RegionId>>,
    /// New ID of each old group.
    pub groups: Vec<Option<GroupId>>,
    /// New ID of each old route segment.
    pub segs: Vec<Option<SegId>>,
    /// New ID of each old via.
    pub vias: Vec<Option<ViaId>>,
    /// New ID of each old via definition.
    pub via_defs: Vec<Option<ViaDefId>>,
    /// New ID of each old gcell grid pattern.
    pub gcell_grid: Vec<Option<GcellGridId>>,
}

/// Maps each live row to its rank among live rows.
fn ranks(len: u32, alive: impl Fn(u32) -> bool) -> Vec<Option<u32>> {
    let mut next = 0;
    (0..len)
        .map(|i| {
            alive(i).then(|| {
                next += 1;
                next - 1
            })
        })
        .collect()
}

fn live<T>(
    map: &[Option<u32>],
    old: u32,
    make: impl Fn(u32) -> T,
    obj: ObjRef,
) -> Result<T, DbError> {
    map.get(old as usize)
        .copied()
        .flatten()
        .map(make)
        .ok_or(DbError::Dead(obj))
}

impl Db {
    /// Drops dead rows and renumbers live rows in ascending old-ID order.
    ///
    /// Every cross reference is rewritten. `generation` grows by one, so tags taken
    /// before are stale. The high-water marks restart at the new row counts and the undo
    /// and redo history is cleared: compaction cannot be undone. Names are kept. The new
    /// design is published at a new epoch.
    ///
    /// The datapath region table is kept as it is, dead rows included, and so is its
    /// high-water mark: a region ID is never issued twice. Each instance keeps its
    /// datapath region.
    ///
    /// # Errors
    /// [`DbError::Dead`] when a live row refers to a dead one. The database is unchanged.
    pub fn compact(&mut self) -> Result<Remap, DbError> {
        let old = self.snapshot().design;
        let (new, remap) = compacted(&old)?;
        self.hwm = HighWater {
            modules: new.modules.len(),
            insts: new.insts.len(),
            nets: new.nets.len(),
            pins: new.pins.len(),
            ports: new.ports.len(),
            buses: new.buses.len(),
            rows: new.rows.len(),
            tracks: new.tracks.len(),
            iopins: new.io_pins.len(),
            blockages: new.blockages.len(),
            regions: new.regions.len(),
            region_rects: new.region_rects.len(),
            groups: new.groups.len(),
            segs: new.segs.len(),
            // The datapath region table is kept whole, so the mark stays.
            dp_regions: self.hwm.dp_regions,
            vias: new.vias.len(),
            via_defs: new.via_defs.len(),
            gcell_grid: new.gcell_grid.len(),
        };
        self.install_compacted(new);
        Ok(remap)
    }
}

/// Copies the live rows, track patterns and I/O pins of `old` to `new`. `ranks` holds the
/// ranks of rows, tracks and I/O pins and `om` those of ports.
fn compact_floorplan(
    old: &Design,
    new: &mut Design,
    ranks: [&[Option<u32>]; 3],
    om: &[Option<u32>],
) -> Result<(), DbError> {
    let [rm, tm, xm] = ranks;
    for i in (0..old.rows.len()).filter(|&i| rm[i as usize].is_some()) {
        let t = &old.rows;
        new.rows.push(
            *t.name.get(i),
            *t.site.get(i),
            *t.origin.get(i),
            *t.orient.get(i),
            *t.count.get(i),
            *t.step.get(i),
        );
    }
    for i in (0..old.tracks.len()).filter(|&i| tm[i as usize].is_some()) {
        let t = &old.tracks;
        new.tracks.push(
            *t.layer.get(i),
            *t.dir.get(i),
            *t.start.get(i),
            *t.count.get(i),
            *t.step.get(i),
            *t.mask.get(i),
        );
    }
    for i in (0..old.io_pins.len()).filter(|&i| xm[i as usize].is_some()) {
        let t = &old.io_pins;
        let port = *t.port.get(i);
        let id = new
            .io_pins
            .push(live(om, port.raw(), PortId::new, ObjRef::Port(port))?);
        let at = id.raw();
        new.io_pins.layer.set(at, *t.layer.get(i));
        new.io_pins.shape.set(at, *t.shape.get(i));
        new.io_pins.at.set(at, *t.at.get(i));
        new.io_pins.orient.set(at, *t.orient.get(i));
        new.io_pins.status.set(at, *t.status.get(i));
    }
    Ok(())
}

/// Copies the live blockages, regions, region rectangles, groups and route segments of
/// `old` to `new`. `gm` holds the ranks of groups and `nm` those of nets. The group of each
/// instance is set while the instances are copied. Returns the ranks of blockages, regions
/// and segments.
fn compact_physical(
    old: &Design,
    new: &mut Design,
    gm: &[Option<u32>],
    nm: &[Option<u32>],
) -> Result<[Vec<Option<u32>>; 3], DbError> {
    let km = ranks(old.blockages.len(), |i| *old.blockages.alive.get(i));
    let em = ranks(old.regions.len(), |i| *old.regions.alive.get(i));
    let qm = ranks(old.region_rects.len(), |i| *old.region_rects.alive.get(i));
    let sm = ranks(old.segs.len(), |i| *old.segs.alive.get(i));
    for i in (0..old.blockages.len()).filter(|&i| km[i as usize].is_some()) {
        let t = &old.blockages;
        new.blockages.push(
            *t.kind.get(i),
            *t.rect.get(i),
            *t.max_density.get(i),
            t.layer_of(BlockageId::new(i)),
        );
    }
    for i in (0..old.regions.len()).filter(|&i| em[i as usize].is_some()) {
        new.regions
            .push(*old.regions.name.get(i), *old.regions.kind.get(i));
    }
    for i in (0..old.region_rects.len()).filter(|&i| qm[i as usize].is_some()) {
        let t = &old.region_rects;
        let region = *t.region.get(i);
        let region = live(&em, region.raw(), RegionId::new, ObjRef::Region(region))?;
        new.region_rects.push(region, *t.rect.get(i));
    }
    for i in (0..old.groups.len()).filter(|&i| gm[i as usize].is_some()) {
        let t = &old.groups;
        let region = match t.region_of(GroupId::new(i)) {
            Some(r) => Some(live(&em, r.raw(), RegionId::new, ObjRef::Region(r))?),
            None => None,
        };
        new.groups.push(*t.name.get(i), region);
    }
    for i in (0..old.segs.len()).filter(|&i| sm[i as usize].is_some()) {
        let mut s = old.segs.row(SegId::new(i));
        s.net = live(nm, s.net.raw(), NetId::new, ObjRef::Net(s.net))?;
        new.segs.push(&s);
    }
    Ok([km, em, sm])
}

/// Copies the live via definitions, vias and gcell grid patterns of `old` to `new`. `nm`
/// holds the ranks of nets. Returns the ranks of vias, via definitions and grid patterns.
fn compact_route(
    old: &Design,
    new: &mut Design,
    nm: &[Option<u32>],
) -> Result<[Vec<Option<u32>>; 3], DbError> {
    let vm = ranks(old.vias.len(), |i| *old.vias.alive.get(i));
    let dm = ranks(old.via_defs.len(), |i| *old.via_defs.alive.get(i));
    let cm = ranks(old.gcell_grid.len(), |i| *old.gcell_grid.alive.get(i));
    for i in (0..old.via_defs.len()).filter(|&i| dm[i as usize].is_some()) {
        new.via_defs.push(&old.via_defs.row(ViaDefId::new(i)));
    }
    for i in (0..old.vias.len()).filter(|&i| vm[i as usize].is_some()) {
        let mut v = old.vias.row(ViaId::new(i));
        v.net = live(nm, v.net.raw(), NetId::new, ObjRef::Net(v.net))?;
        if let ViaRef::Design(d) = v.via {
            v.via = ViaRef::Design(live(&dm, d.raw(), ViaDefId::new, ObjRef::ViaDef(d))?);
        }
        new.vias.push(&v);
    }
    for i in (0..old.gcell_grid.len()).filter(|&i| cm[i as usize].is_some()) {
        let t = &old.gcell_grid;
        new.gcell_grid.push(
            *t.axis.get(i),
            *t.start.get(i),
            *t.count.get(i),
            *t.step.get(i),
        );
    }
    Ok([vm, dm, cm])
}

#[allow(clippy::too_many_lines, reason = "one loop per table")]
fn compacted(old: &Design) -> Result<(Design, Remap), DbError> {
    let mm = ranks(old.modules.len(), |i| *old.modules.alive.get(i));
    let im = ranks(old.insts.len(), |i| *old.insts.alive.get(i));
    let nm = ranks(old.nets.len(), |i| *old.nets.alive.get(i));
    let pm = ranks(old.pins.len(), |i| *old.pins.alive.get(i));
    let om = ranks(old.ports.len(), |i| *old.ports.alive.get(i));
    let bm = ranks(old.buses.len(), |i| *old.buses.alive.get(i));
    let rm = ranks(old.rows.len(), |i| *old.rows.alive.get(i));
    let tm = ranks(old.tracks.len(), |i| *old.tracks.alive.get(i));
    let xm = ranks(old.io_pins.len(), |i| *old.io_pins.alive.get(i));
    let gm = ranks(old.groups.len(), |i| *old.groups.alive.get(i));
    let module = |old_id: ModuleId| live(&mm, old_id.raw(), ModuleId::new, ObjRef::Module(old_id));

    let mut new = Design {
        generation: old.generation + 1,
        names: old.names.clone(),
        dp_regions: old.dp_regions.clone(),
        die: old.die,
        libs: old.libs.clone(),
        corners: old.corners.clone(),
        constraints: Arc::clone(&old.constraints),
        scenarios: old.scenarios.clone(),
        // Extensions are copied as they are, like the datapath region table; a value that
        // names rows is renumbered with `Extension::remap` at the end.
        extensions: old.extensions.clone(),
        ..Design::default()
    };
    for i in (0..old.modules.len()).filter(|&i| mm[i as usize].is_some()) {
        new.modules.push(*old.modules.name.get(i));
    }
    // The scopes keep their numbers: the rows of the hierarchy record and the columns of the
    // objects name them. A scope of a module that is gone keeps its row, with no owner.
    for i in 0..old.scopes.len() {
        let t = &old.scopes;
        let owner = mm
            .get(t.owner.get(i).index())
            .copied()
            .flatten()
            .map_or(crate::tables::NO_OWNER, ModuleId::new);
        new.scopes.push(
            *t.parent.get(i),
            *t.name.get(i),
            *t.path.get(i),
            owner,
            (
                *t.module.get(i),
                *t.def.get(i),
                *t.state.get(i),
                *t.before_cells.get(i),
                *t.seq.get(i),
            ),
        );
    }
    for i in (0..old.insts.len()).filter(|&i| im[i as usize].is_some()) {
        let t = &old.insts;
        let master = match *t.master.get(i) {
            MasterRef::Module(m) => MasterRef::Module(module(m)?),
            lib @ MasterRef::LibCell(_) => lib,
        };
        let id = new.insts.push(
            *t.scope.get(i),
            *t.name.get(i),
            module(*t.parent.get(i))?,
            master,
        );
        new.insts.place(
            id,
            craft_core::geom::Point {
                x: *t.x.get(i),
                y: *t.y.get(i),
            },
            *t.orient.get(i),
            *t.status.get(i),
        );
        new.insts
            .dp_region
            .set(id.raw(), t.dp_region_of(InstId::new(i)));
        new.insts.origin.set(id.raw(), t.origin_of(InstId::new(i)));
        new.insts.keep.set(id.raw(), t.keep_of(InstId::new(i)));
        if let Some(g) = t.group_of(InstId::new(i)) {
            let g = live(&gm, g.raw(), GroupId::new, ObjRef::Group(g))?;
            new.insts.group.set(id.raw(), g.raw());
        }
    }
    for i in (0..old.nets.len()).filter(|&i| nm[i as usize].is_some()) {
        let t = &old.nets;
        let id = new.nets.push_bit(
            *t.scope.get(i),
            *t.name.get(i),
            t.bit_of(NetId::new(i)),
            module(*t.parent.get(i))?,
        );
        new.nets.constant.set(id.raw(), *t.constant.get(i));
    }
    for i in (0..old.pins.len()).filter(|&i| pm[i as usize].is_some()) {
        let t = &old.pins;
        let inst = *t.inst.get(i);
        let net = match *t.net.get(i) {
            Some(n) => Some(live(&nm, n.raw(), NetId::new, ObjRef::Net(n))?),
            None => None,
        };
        new.pins.push_bit(
            live(&im, inst.raw(), InstId::new, ObjRef::Inst(inst))?,
            *t.port.get(i),
            t.bit_of(PinId::new(i)),
            net,
        );
    }
    for i in (0..old.ports.len()).filter(|&i| om[i as usize].is_some()) {
        let t = &old.ports;
        let net = match t.net_of(PortId::new(i)) {
            Some(n) => Some(live(&nm, n.raw(), NetId::new, ObjRef::Net(n))?),
            None => None,
        };
        new.ports.push(
            module(*t.module.get(i))?,
            *t.name.get(i),
            t.bit_of(PortId::new(i)),
            *t.dir.get(i),
            net,
        );
    }
    for i in (0..old.buses.len()).filter(|&i| bm[i as usize].is_some()) {
        let t = &old.buses;
        new.buses.push(
            module(*t.module.get(i))?,
            *t.name.get(i),
            *t.msb.get(i),
            *t.lsb.get(i),
            *t.kind.get(i),
        );
    }
    compact_floorplan(old, &mut new, [&rm, &tm, &xm], &om)?;
    let [km, em, sm] = compact_physical(old, &mut new, &gm, &nm)?;
    let [vm, dm, cm] = compact_route(old, &mut new, &nm)?;
    for i in 0..new.dp_regions.len() {
        let Some(ports) = new.dp_regions.ports.get(i).clone() else {
            continue;
        };
        let mapped: Option<Vec<_>> = ports
            .iter()
            .map(|(r, n, inv)| match n {
                Some(n) => nm[n.index()].map(|m| (*r, Some(NetId::new(m)), *inv)),
                None => Some((*r, None, *inv)),
            })
            .collect();
        let Some(mapped) = mapped else {
            return Err(DbError::HierInvariant(format!(
                "the datapath region {} names a boundary net that is deleted",
                DpRegionId::new(i)
            )));
        };
        new.dp_regions
            .ports
            .set(i, Some(std::sync::Arc::from(mapped)));
    }
    new.top = old.top.map(module).transpose()?;
    new.parasitics = crate::parasitics::remap(&old.parasitics, &nm, &pm);
    new.rebuild_pin_links();
    let remap = Remap {
        modules: mm.iter().map(|r| r.map(ModuleId::new)).collect(),
        insts: im.iter().map(|r| r.map(InstId::new)).collect(),
        nets: nm.iter().map(|r| r.map(NetId::new)).collect(),
        pins: pm.iter().map(|r| r.map(PinId::new)).collect(),
        ports: om.iter().map(|r| r.map(PortId::new)).collect(),
        buses: bm.iter().map(|r| r.map(BusId::new)).collect(),
        rows: rm.iter().map(|r| r.map(RowId::new)).collect(),
        tracks: tm.iter().map(|r| r.map(TrackId::new)).collect(),
        io_pins: xm.iter().map(|r| r.map(IoPinId::new)).collect(),
        blockages: km.iter().map(|r| r.map(BlockageId::new)).collect(),
        regions: em.iter().map(|r| r.map(RegionId::new)).collect(),
        groups: gm.iter().map(|r| r.map(GroupId::new)).collect(),
        segs: sm.iter().map(|r| r.map(SegId::new)).collect(),
        vias: vm.iter().map(|r| r.map(ViaId::new)).collect(),
        via_defs: dm.iter().map(|r| r.map(ViaDefId::new)).collect(),
        gcell_grid: cm.iter().map(|r| r.map(GcellGridId::new)).collect(),
    };
    let renumbered: Vec<_> = new
        .extensions
        .values()
        .filter_map(|e| e.remap(&remap))
        .collect();
    for e in renumbered {
        new.extensions.insert(e.def().name, e);
    }
    Ok((new, remap))
}

#[cfg(test)]
mod tests {
    use craft_api::diag::ObjRef;
    use craft_core::id::{BusId, InstId, ModuleId, NetId, PinId, PortId};
    use craft_core::names::NameLookup;

    use crate::db::Db;
    use crate::error::DbError;
    use crate::tables::MasterRef;

    /// Three instances `a`, `b`, `c`, a net, and one pin per instance on that net.
    fn three(db: &mut Db) -> [InstId; 3] {
        let mut t = db.begin();
        let top = t.add_module("top");
        let n = t.add_net(crate::ROOT_SCOPE, "n", top).unwrap();
        let mut ids = [InstId::new(0); 3];
        for (k, name) in ["a", "b", "c"].into_iter().enumerate() {
            let i = t
                .add_inst(crate::ROOT_SCOPE, name, top, MasterRef::Module(top))
                .unwrap();
            let p = t.add_pin(i, "z").unwrap();
            t.connect(p, Some(n)).unwrap();
            ids[k] = i;
        }
        let _ = t.commit("setup");
        ids
    }

    #[test]
    fn stale_after_compact() {
        let mut db = Db::new();
        let [a, b, _] = three(&mut db);
        let tag = db.snapshot().tag(a);
        let mut t = db.begin();
        t.delete_inst(b).unwrap();
        let _ = t.commit("delete");
        db.compact().unwrap();
        let snap = db.snapshot();
        assert_eq!(
            snap.resolve_inst(tag),
            Err(DbError::StaleId {
                expected: 1,
                got: 0
            })
        );
        assert_eq!(snap.design.generation, 1);
    }

    #[test]
    fn remap_is_ordered() {
        let mut db = Db::new();
        let [_, b, _] = three(&mut db);
        let before = db.snapshot();
        let mut t = db.begin();
        t.delete_inst(b).unwrap();
        let _ = t.commit("delete");
        let mid = db.snapshot();
        let rows_before = mid.design.net_pins();
        let remap = db.compact().unwrap();
        assert_eq!(
            remap.insts,
            vec![Some(InstId::new(0)), None, Some(InstId::new(1))]
        );
        assert_eq!(remap.nets, vec![Some(NetId::new(0))]);
        assert_eq!(
            remap.pins,
            vec![Some(PinId::new(0)), None, Some(PinId::new(1))]
        );
        let d = db.snapshot().design;
        // CSR rows are equal under the remap.
        let after = d.net_pins();
        let mapped: Vec<_> = rows_before
            .row(0)
            .iter()
            .map(|p| remap.pins[p.index()].unwrap())
            .collect();
        assert_eq!(after.row(0), mapped.as_slice());
        assert_eq!(d.insts.len(), 2);
        assert_eq!(d.pins.len(), 2);
        assert_eq!(*d.pins.inst.get(1), InstId::new(1));
        assert_eq!(d.name(*d.insts.name.get(1)), "c");
        assert_eq!(before.design.generation, 0);
    }

    /// The scopes keep their numbers through a compaction: the columns of the objects and the rows
    /// of the hierarchy record name them. The owner follows the renumbered module, and the scope
    /// of a module that is gone stays as a row with no owner.
    #[test]
    fn compact_keeps_the_scope_numbers_and_follows_the_owner() {
        use craft_core::id::ScopeId;
        let mut db = Db::new();
        let mut t = db.begin();
        let gone = t.add_module("gone");
        let kept = t.add_module("kept");
        let s1 = t
            .add_scope(ScopeId::ROOT, gone, "a", &crate::ScopeInfo::default())
            .unwrap();
        let s2 = t
            .add_scope(ScopeId::ROOT, kept, "b", &crate::ScopeInfo::default())
            .unwrap();
        let s3 = t
            .add_scope(s2, kept, "c", &crate::ScopeInfo::default())
            .unwrap();
        let cell = t.add_inst(s3, "g", kept, MasterRef::Module(kept)).unwrap();
        t.set_top(Some(kept)).unwrap();
        t.delete_modules(&[gone]).unwrap();
        let _ = t.commit("scopes");
        db.compact().unwrap();
        let d = db.snapshot().design;
        assert_eq!(d.scopes.len(), 3);
        assert_eq!(d.scopes.owner_of(s1), Some(crate::tables::NO_OWNER));
        assert_eq!(d.scopes.owner_of(s2), Some(ModuleId::new(0)));
        assert_eq!(d.scopes.parent_of(s3), Some(s2));
        assert_eq!(*d.insts.scope.get(cell.raw()), s3);
        assert_eq!(d.name(d.scopes.path_of(s3).unwrap()), "b/c");
    }

    #[test]
    fn compact_keeps_constraints() {
        use crate::constraints::{Cmd, Constraint, SrcSpan};
        let mut db = Db::new();
        let [_, b, _] = three(&mut db);
        let mut t = db.begin();
        let cmd = Cmd::CurrentDesign { name: "top".into() };
        let at = SrcSpan { start: 0, end: 4 };
        t.add_constraints("a.sdc", "default", vec![Constraint { file: 0, at, cmd }])
            .unwrap();
        t.delete_inst(b).unwrap();
        let _ = t.commit("sdc");
        let before = db.snapshot().design.constraints.clone();
        db.compact().unwrap();
        assert_eq!(db.snapshot().design.constraints, before);
        assert_eq!(before.cmds.len(), 1);
    }

    #[test]
    fn compact_resets_history_and_ids() {
        let mut db = Db::new();
        let [_, b, _] = three(&mut db);
        let mut t = db.begin();
        t.delete_inst(b).unwrap();
        let _ = t.commit("delete");
        let old = db.snapshot().epoch;
        db.compact().unwrap();
        assert!(db.history().is_empty());
        assert!(matches!(db.undo(), Err(DbError::NothingToUndo)));
        assert!(db.snapshot().epoch > old);
        let mut t = db.begin();
        let top = craft_core::id::ModuleId::new(0);
        let i = t
            .add_inst(crate::ROOT_SCOPE, "d", top, MasterRef::Module(top))
            .unwrap();
        assert_eq!(i, InstId::new(2));
    }

    #[test]
    fn compact_remaps_ports() {
        use crate::tables::{BusKind, PortDir};
        let mut db = Db::new();
        {
            // A dropped transaction leaves a dead module and a dead net behind.
            let mut t = db.begin();
            let m = t.add_module("junk");
            t.add_net(crate::ROOT_SCOPE, "j", m).unwrap();
        }
        let mut t = db.begin();
        let top = t.add_module("top");
        let _ = t.add_net(crate::ROOT_SCOPE, "a", top).unwrap();
        let n1 = t.add_net(crate::ROOT_SCOPE, "b", top).unwrap();
        let pa = t.add_port(top, "a", None, PortDir::Input).unwrap();
        let pb = t.add_port(top, "b", Some(0), PortDir::Output).unwrap();
        t.connect_port(pb, Some(n1)).unwrap();
        t.delete_port(pa).unwrap();
        let bus = t.add_bus(top, "b", 0, 0, BusKind::Port).unwrap();
        t.add_const_net(top, false).unwrap();
        t.set_top(Some(top)).unwrap();
        let _ = t.commit("logic");
        assert_eq!(
            (top, n1, pb),
            (ModuleId::new(1), NetId::new(2), PortId::new(1))
        );
        let remap = db.compact().unwrap();
        let d = db.snapshot().design;
        let new_top = remap.modules[top.index()].unwrap();
        let new_net = remap.nets[n1.index()].unwrap();
        assert_eq!(new_top, ModuleId::new(0));
        assert_eq!(remap.ports, vec![None, Some(PortId::new(0))]);
        assert_eq!(remap.buses, vec![Some(BusId::new(0))]);
        assert_eq!(bus, BusId::new(0));
        assert_eq!(d.ports.len(), 1);
        assert_eq!(*d.ports.module.get(0), new_top);
        assert_eq!(d.ports.net_of(PortId::new(0)), Some(new_net));
        assert_eq!(d.ports.bit_of(PortId::new(0)), Some(0));
        assert_eq!(*d.buses.module.get(0), new_top);
        assert_eq!(d.top, Some(new_top));
        // The constant net moved and kept its value.
        let zero = d
            .nets
            .constant
            .iter()
            .position(|c| *c == Some(false))
            .unwrap();
        let zero = u32::try_from(zero).unwrap();
        assert_eq!(d.name(*d.nets.name.get(zero)), "<const0>");
        let hwm = db.high_water();
        assert_eq!((hwm.ports, hwm.buses), (1, 1));
    }

    #[test]
    fn compact_remaps_floorplan() {
        use crate::tables::{PortDir, TrackDir};
        use craft_core::geom::{Orient, Point, Rect};
        use craft_core::id::{IoPinId, LayerId, RowId, TrackId};
        let pt = |x, y| Point { x, y };
        let mut db = Db::new();
        {
            // A dropped transaction leaves a dead module behind, so the module IDs shift.
            let mut t = db.begin();
            t.add_module("junk");
        }
        let mut t = db.begin();
        let top = t.add_module("top");
        let pa = t.add_port(top, "a", None, PortDir::Input).unwrap();
        let pb = t.add_port(top, "b", None, PortDir::Output).unwrap();
        t.set_top(Some(top)).unwrap();
        let die = Rect::new(pt(0, 0), pt(10, 10));
        t.set_die(Some(die)).unwrap();
        let r0 = t.add_row("r0", "core", pt(0, 0), Orient::N, 1, pt(1, 0));
        let r1 = t.add_row("r1", "core", pt(0, 1), Orient::FS, 2, pt(1, 0));
        t.delete_row(r0).unwrap();
        let k0 = t.add_track(LayerId::new(1), TrackDir::X, 0, 1, 1).unwrap();
        let mask = Some(crate::tracks::TrackMask {
            first: std::num::NonZeroU8::MIN,
            same: true,
        });
        let pattern = crate::tracks::TrackPattern {
            start: 3,
            count: 4,
            step: 5,
            mask,
        };
        let k1 = t
            .add_track_pattern(LayerId::new(2), TrackDir::Y, &pattern)
            .unwrap();
        t.delete_track(k0).unwrap();
        let x0 = t.add_io_pin(pa).unwrap();
        let x1 = t.add_io_pin(pb).unwrap();
        t.set_io_pin_shape(x1, Some(LayerId::new(3)), die).unwrap();
        t.place_io_pin(x1, pt(2, 3), Orient::E, crate::tables::PlaceStatus::Fixed)
            .unwrap();
        t.delete_port(pa).unwrap();
        let _ = t.commit("floorplan");
        assert_eq!(
            (x0, x1, pb),
            (IoPinId::new(0), IoPinId::new(1), PortId::new(1))
        );
        let remap = db.compact().unwrap();
        assert_eq!(remap.rows, vec![None, Some(RowId::new(0))]);
        assert_eq!(remap.tracks, vec![None, Some(TrackId::new(0))]);
        assert_eq!(remap.io_pins, vec![None, Some(IoPinId::new(0))]);
        assert_eq!((r1.raw(), k1.raw()), (1, 1));
        let d = db.snapshot().design;
        assert_eq!(d.die, Some(die));
        assert_eq!(d.rows.len(), 1);
        assert_eq!(d.name(*d.rows.name.get(0)), "r1");
        assert_eq!(*d.rows.orient.get(0), Orient::FS);
        assert_eq!(d.name(*d.rows.site.get(0)), "core");
        assert_eq!(*d.rows.origin.get(0), pt(0, 1));
        assert_eq!(*d.rows.count.get(0), 2);
        assert_eq!(*d.rows.step.get(0), pt(1, 0));
        assert_eq!(d.tracks.len(), 1);
        assert_eq!(*d.tracks.start.get(0), 3);
        assert_eq!(*d.tracks.layer.get(0), LayerId::new(2));
        assert_eq!(*d.tracks.dir.get(0), TrackDir::Y);
        assert_eq!(*d.tracks.count.get(0), 4);
        assert_eq!(*d.tracks.step.get(0), 5);
        assert_eq!(*d.tracks.mask.get(0), mask);
        assert_eq!(d.io_pins.len(), 1);
        let new_port = remap.ports[pb.index()].unwrap();
        assert_eq!(*d.io_pins.port.get(0), new_port);
        let pin = IoPinId::new(0);
        assert_eq!(d.io_pins.layer_of(pin), Some(LayerId::new(3)));
        assert_eq!(*d.io_pins.shape.get(0), die);
        assert_eq!(*d.io_pins.at.get(0), pt(2, 3));
        assert_eq!(*d.io_pins.orient.get(0), Orient::E);
        assert_eq!(*d.io_pins.status.get(0), crate::tables::PlaceStatus::Fixed);
        assert_eq!(d.io_pins_of(new_port), vec![pin]);
        let hwm = db.high_water();
        assert_eq!((hwm.rows, hwm.tracks, hwm.iopins), (1, 1, 1));
    }

    #[test]
    #[allow(clippy::too_many_lines, reason = "one assertion per column")]
    fn compact_remaps_physical_tables() {
        use crate::tables::{BlockageKind, RegionKind};
        use craft_core::geom::{Point, Rect};
        use craft_core::id::{BlockageId, GroupId, LayerId, RegionId, SegId};
        let pt = |x, y| Point { x, y };
        let mut db = Db::new();
        {
            // A dropped transaction leaves a dead module and a dead net behind, so the
            // module and net IDs shift.
            let mut t = db.begin();
            let m = t.add_module("junk");
            t.add_net(crate::ROOT_SCOPE, "j", m).unwrap();
        }
        let mut t = db.begin();
        let top = t.add_module("top");
        let n0 = t.add_net(crate::ROOT_SCOPE, "n0", top).unwrap();
        let n1 = t.add_net(crate::ROOT_SCOPE, "n1", top).unwrap();
        let ua = t
            .add_inst(crate::ROOT_SCOPE, "ua", top, MasterRef::Module(top))
            .unwrap();
        let ub = t
            .add_inst(crate::ROOT_SCOPE, "ub", top, MasterRef::Module(top))
            .unwrap();
        let uc = t
            .add_inst(crate::ROOT_SCOPE, "uc", top, MasterRef::Module(top))
            .unwrap();
        let box_a = Rect::new(pt(0, 0), pt(4, 5));
        let box_b = Rect::new(pt(10, 10), pt(30, 20));
        let b0 = t
            .add_blockage(BlockageKind::Placement, box_a, 0.0, None)
            .unwrap();
        let b1 = t
            .add_blockage(BlockageKind::PlacementPartial, box_b, 37.5, None)
            .unwrap();
        let b2 = t
            .add_blockage(BlockageKind::Routing, box_a, 0.0, Some(LayerId::new(3)))
            .unwrap();
        t.delete_blockage(b0).unwrap();
        // Region 0 and group 0 go away; region 1 with two rects and group 1 stay.
        let r0 = t.add_region("gone", RegionKind::Guide);
        t.add_region_rect(r0, box_a).unwrap();
        let g0 = t.add_group("g_gone", Some(r0)).unwrap();
        let r1 = t.add_region("fence", RegionKind::Fence);
        t.add_region_rect(r1, box_a).unwrap();
        t.add_region_rect(r1, box_b).unwrap();
        let g1 = t.add_group("g_keep", Some(r1)).unwrap();
        let g2 = t.add_group("g_plain", None).unwrap();
        // `ua` is deleted below while it still names group `g1`, which stays.
        t.set_inst_group(ua, Some(g1)).unwrap();
        t.set_inst_group(ub, Some(g2)).unwrap();
        t.set_inst_group(uc, Some(g0)).unwrap();
        t.delete_group(g0).unwrap();
        t.delete_region(r0).unwrap();
        let s0 = t
            .add_seg(crate::Seg::wire(n0, LayerId::new(1), pt(0, 0), pt(0, 8), 2))
            .unwrap();
        let s1 = t
            .add_seg(crate::Seg::wire(n1, LayerId::new(2), pt(3, 4), pt(9, 4), 5))
            .unwrap();
        t.delete_seg(s0).unwrap();
        t.delete_inst(ua).unwrap();
        let _ = t.commit("physical");
        assert_eq!((b1.raw(), b2.raw(), r1.raw(), g1.raw()), (1, 2, 1, 1));
        assert_eq!((s1.raw(), ub.raw(), n1.raw()), (1, 1, 2));
        let remap = db.compact().unwrap();
        assert_eq!(
            remap.blockages,
            vec![None, Some(BlockageId::new(0)), Some(BlockageId::new(1))]
        );
        assert_eq!(remap.regions, vec![None, Some(RegionId::new(0))]);
        assert_eq!(
            remap.groups,
            vec![None, Some(GroupId::new(0)), Some(GroupId::new(1))]
        );
        assert_eq!(remap.segs, vec![None, Some(SegId::new(0))]);
        let d = db.snapshot().design;
        // Blockages.
        assert_eq!(d.blockages.len(), 2);
        assert_eq!(*d.blockages.kind.get(0), BlockageKind::PlacementPartial);
        assert_eq!(*d.blockages.rect.get(0), box_b);
        assert_eq!(*d.blockages.max_density.get(0), 37.5);
        assert_eq!(d.blockages.layer_of(BlockageId::new(0)), None);
        assert_eq!(*d.blockages.kind.get(1), BlockageKind::Routing);
        assert_eq!(*d.blockages.rect.get(1), box_a);
        assert_eq!(*d.blockages.max_density.get(1), 0.0);
        assert_eq!(
            d.blockages.layer_of(BlockageId::new(1)),
            Some(LayerId::new(3))
        );
        assert!(d.blockages.alive.iter().all(|a| *a));
        // Regions and their rects.
        assert_eq!(d.regions.len(), 1);
        assert_eq!(d.name(*d.regions.name.get(0)), "fence");
        assert_eq!(*d.regions.kind.get(0), RegionKind::Fence);
        assert_eq!(d.region_rects.len(), 2);
        assert_eq!(*d.region_rects.region.get(0), RegionId::new(0));
        assert_eq!(*d.region_rects.region.get(1), RegionId::new(0));
        assert_eq!(*d.region_rects.rect.get(0), box_a);
        assert_eq!(*d.region_rects.rect.get(1), box_b);
        // Groups: the region reference is remapped, a plain group keeps none.
        assert_eq!(d.groups.len(), 2);
        assert_eq!(d.name(*d.groups.name.get(0)), "g_keep");
        assert_eq!(d.groups.region_of(GroupId::new(0)), Some(RegionId::new(0)));
        assert_eq!(d.name(*d.groups.name.get(1)), "g_plain");
        assert_eq!(d.groups.region_of(GroupId::new(1)), None);
        // Instances: ua is gone; ub and uc moved down by one. uc was taken out of the
        // deleted group.
        assert_eq!(d.insts.len(), 2);
        assert_eq!(d.insts.group_of(InstId::new(0)), Some(GroupId::new(1)));
        assert_eq!(d.insts.group_of(InstId::new(1)), None);
        assert!(d.groups.alive.iter().all(|a| *a));
        assert!(d.region_rects.alive.iter().all(|a| *a));
        // Segments: the net reference is remapped.
        assert_eq!(d.segs.len(), 1);
        let new_net = remap.nets[n1.index()].unwrap();
        assert_eq!(*d.segs.net.get(0), new_net);
        assert_eq!(*d.segs.layer.get(0), LayerId::new(2));
        assert_eq!(*d.segs.a.get(0), pt(3, 4));
        assert_eq!(*d.segs.b.get(0), pt(9, 4));
        assert_eq!(*d.segs.width.get(0), 5);
        assert!(d.segs.alive.iter().all(|a| *a));
        let hwm = db.high_water();
        assert_eq!(
            (
                hwm.blockages,
                hwm.regions,
                hwm.region_rects,
                hwm.groups,
                hwm.segs
            ),
            (2, 1, 2, 2, 1)
        );
    }

    #[test]
    fn modules_are_remapped_and_resolved() {
        let mut db = Db::new();
        let mut t = db.begin();
        let a = t.add_module("a");
        let _ = t.commit("a");
        db.undo().unwrap();
        let mut t = db.begin();
        let b = t.add_module("b");
        let _ = t.commit("b");
        assert_eq!(a, ModuleId::new(0));
        assert_eq!(b, ModuleId::new(1));
        let tag_a = db.snapshot().tag(a);
        let tag_b = db.snapshot().tag(b);
        let remap = db.compact().unwrap();
        assert_eq!(remap.modules, vec![None, Some(ModuleId::new(0))]);
        let snap = db.snapshot();
        assert_eq!(
            snap.resolve_module(tag_b),
            Err(DbError::StaleId {
                expected: 1,
                got: 0
            })
        );
        assert!(snap.resolve_module(tag_a).is_err());
        let new_b = remap.modules[b.index()].unwrap();
        assert_eq!(snap.resolve_module(snap.tag(new_b)), Ok(new_b));
        assert_eq!(snap.design.name(*snap.design.modules.name.get(0)), "b");
        assert_eq!(
            snap.resolve_module(snap.tag(ModuleId::new(5))),
            Err(DbError::OutOfRange(ObjRef::Module(ModuleId::new(5))))
        );
    }

    #[test]
    fn compaction_remaps_the_boundary_nets_of_a_region() {
        use crate::dp_region::{ArithKind, ArithRecord, Role};
        let mut db = Db::new();
        let mut t = db.begin();
        let top = t.add_module("top");
        let dead = t.add_net(crate::ROOT_SCOPE, "dead", top).unwrap();
        let live = t.add_net(crate::ROOT_SCOPE, "live", top).unwrap();
        let rec = ArithRecord {
            kind: ArithKind::Sum,
            width: 1,
            parent: None,
            arch: 0,
        };
        let r = t.add_dp_region_with("a", rec);
        let s = t.add_dp_region_with("b", rec);
        t.set_dp_addends(r, crate::dp_region::sample_fused().to_vec())
            .unwrap();
        t.set_dp_ports(
            r,
            vec![
                (Role::A(0), Some(live), false),
                (Role::FuseB(0, 1), Some(live), true),
            ],
        )
        .unwrap();
        t.set_dp_ports(
            s,
            vec![
                (Role::A(0), Some(dead), true),
                (Role::B(0), Some(live), false),
            ],
        )
        .unwrap();
        t.set_dp_ports(s, Vec::new()).unwrap();
        t.delete_nets(&[dead]).unwrap();
        let _ = t.commit("ports");
        let remap = db.compact().unwrap();
        let d = db.snapshot().design;
        let live2 = remap.nets[live.index()].unwrap();
        assert_eq!(
            d.dp_regions.ports(r),
            &[
                (Role::A(0), Some(live2), false),
                (Role::FuseB(0, 1), Some(live2), true)
            ][..]
        );
        assert_eq!(
            d.dp_regions.addends(r),
            &crate::dp_region::sample_fused()[..]
        );
        assert_eq!(d.dp_regions.ports(s).len(), 0);
        assert_eq!(d.dp_regions.record(s), Some(&rec));
    }

    /// A compaction keeps the parent link of a final adder to its sum region, the addends on the
    /// sum region, and the roles of both on the nets that live.
    #[test]
    fn compaction_keeps_the_parent_link_of_a_sum_region() {
        use crate::dp_region::{ArithKind, ArithRecord, Role};
        let mut db = Db::new();
        let mut t = db.begin();
        let top = t.add_module("top");
        let dead = t.add_net(crate::ROOT_SCOPE, "dead", top).unwrap();
        let live = t.add_net(crate::ROOT_SCOPE, "live", top).unwrap();
        let s = t.add_dp_region_with(
            "top.sum0",
            ArithRecord {
                kind: ArithKind::Sum,
                width: 4,
                parent: None,
                arch: 0,
            },
        );
        t.set_dp_addends(s, crate::dp_region::sample_fused().to_vec())
            .unwrap();
        let a = t.add_dp_region_with(
            "top.add0",
            ArithRecord {
                kind: ArithKind::Add,
                width: 4,
                parent: Some(s),
                arch: 2,
            },
        );
        t.set_dp_ports(s, vec![(Role::Sum(0), Some(live), false)])
            .unwrap();
        t.set_dp_ports(a, vec![(Role::Sum(0), Some(live), false)])
            .unwrap();
        t.delete_nets(&[dead]).unwrap();
        let _ = t.commit("regions");
        let remap = db.compact().unwrap();
        let d = db.snapshot().design;
        let live2 = remap.nets[live.index()].unwrap();
        assert_eq!(d.dp_regions.record(a).unwrap().parent, Some(s));
        assert_eq!(d.dp_regions.record(s).unwrap().kind, ArithKind::Sum);
        assert_eq!(d.dp_regions.record(a).unwrap().arch, 2);
        for r in [s, a] {
            assert_eq!(
                d.dp_regions.ports(r),
                &[(Role::Sum(0), Some(live2), false)][..]
            );
        }
        assert_eq!(
            d.dp_regions.addends(s),
            &crate::dp_region::sample_fused()[..]
        );
        assert_eq!(d.dp_regions.addends(a).len(), 0);
    }

    #[test]
    fn compaction_keeps_dp_region_tags() {
        use craft_core::id::DpRegionId;
        let mut db = Db::new();
        let [first, second, third] = three(&mut db);
        let mut t = db.begin();
        let ra = t.add_dp_region("r");
        let rb = t.add_dp_region("s");
        let dead = t.add_dp_region("dead");
        t.dissolve_dp_region(dead).unwrap();
        t.set_inst_dp_region(first, Some(ra)).unwrap();
        t.set_inst_dp_region(second, Some(rb)).unwrap();
        t.set_inst_dp_region(third, Some(rb)).unwrap();
        t.delete_inst(second).unwrap();
        let _ = t.commit("tag");
        let before = db.snapshot().design;
        let remap = db.compact().unwrap();
        let after = db.snapshot().design;
        let (n1, n3) = (
            remap.insts[first.index()].unwrap(),
            remap.insts[third.index()].unwrap(),
        );
        assert_eq!(after.insts.len(), 2);
        assert_eq!(after.insts.dp_region_of(n1), Some(ra));
        assert_eq!(after.insts.dp_region_of(n3), Some(rb));
        assert_eq!(after.dp_regions.len(), before.dp_regions.len());
        for i in 0..3 {
            let id = DpRegionId::new(i);
            assert_eq!(
                after.dp_regions.is_alive(id),
                before.dp_regions.is_alive(id)
            );
        }
        assert_eq!(after.name(*after.dp_regions.name.get(0)), "r");
        assert_eq!(db.high_water().dp_regions, 3);
        let mut t = db.begin();
        assert_eq!(t.add_dp_region("next"), DpRegionId::new(3));
    }

    #[test]
    fn compaction_keeps_origins() {
        use crate::InstOrigin;
        let mut db = Db::new();
        let [first, second, third] = three(&mut db);
        let mut t = db.begin();
        t.set_inst_origin(third, InstOrigin::Repair).unwrap();
        t.delete_inst(second).unwrap();
        let _ = t.commit("mark");
        let remap = db.compact().unwrap();
        let after = db.snapshot().design;
        let n1 = remap.insts[first.index()].unwrap();
        let n3 = remap.insts[third.index()].unwrap();
        assert_eq!(after.insts.origin_of(n1), InstOrigin::Netlist);
        assert_eq!(after.insts.origin_of(n3), InstOrigin::Repair);
    }
}
