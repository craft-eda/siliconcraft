//! Compaction: drop tombstones and renumber the live rows.

use sc_api::diag::ObjRef;
use sc_core::id::{BusId, InstId, IoPinId, ModuleId, NetId, PinId, PortId, RowId, TrackId};

use crate::db::{Db, HighWater};
use crate::design::Design;
use crate::error::DbError;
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
    let module = |old_id: ModuleId| live(&mm, old_id.raw(), ModuleId::new, ObjRef::Module(old_id));

    let mut new = Design {
        generation: old.generation + 1,
        names: old.names.clone(),
        die: old.die,
        ..Design::default()
    };
    for i in (0..old.modules.len()).filter(|&i| mm[i as usize].is_some()) {
        new.modules.push(*old.modules.name.get(i));
    }
    for i in (0..old.insts.len()).filter(|&i| im[i as usize].is_some()) {
        let t = &old.insts;
        let master = match *t.master.get(i) {
            MasterRef::Module(m) => MasterRef::Module(module(m)?),
            lib @ MasterRef::LibCell(_) => lib,
        };
        let id = new
            .insts
            .push(*t.name.get(i), module(*t.parent.get(i))?, master);
        new.insts.place(
            id,
            sc_core::geom::Point {
                x: *t.x.get(i),
                y: *t.y.get(i),
            },
            *t.orient.get(i),
            *t.status.get(i),
        );
    }
    for i in (0..old.nets.len()).filter(|&i| nm[i as usize].is_some()) {
        let t = &old.nets;
        let id = new.nets.push_bit(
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
    new.top = old.top.map(module).transpose()?;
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
    };
    Ok((new, remap))
}

#[cfg(test)]
mod tests {
    use sc_api::diag::ObjRef;
    use sc_core::id::{BusId, InstId, ModuleId, NetId, PinId, PortId};
    use sc_core::names::NameLookup;

    use crate::db::Db;
    use crate::error::DbError;
    use crate::tables::MasterRef;

    /// Three instances `a`, `b`, `c`, a net, and one pin per instance on that net.
    fn three(db: &mut Db) -> [InstId; 3] {
        let mut t = db.begin();
        let top = t.add_module("top");
        let n = t.add_net("n", top).unwrap();
        let mut ids = [InstId::new(0); 3];
        for (k, name) in ["a", "b", "c"].into_iter().enumerate() {
            let i = t.add_inst(name, top, MasterRef::Module(top)).unwrap();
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
        let top = sc_core::id::ModuleId::new(0);
        let i = t.add_inst("d", top, MasterRef::Module(top)).unwrap();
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
            t.add_net("j", m).unwrap();
        }
        let mut t = db.begin();
        let top = t.add_module("top");
        let _ = t.add_net("a", top).unwrap();
        let n1 = t.add_net("b", top).unwrap();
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
        use sc_core::geom::{Orient, Point, Rect};
        use sc_core::id::{IoPinId, LayerId, RowId, TrackId};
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
        let k1 = t.add_track(LayerId::new(2), TrackDir::Y, 3, 4, 5).unwrap();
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
}
