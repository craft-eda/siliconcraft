//! Compaction: drop tombstones and renumber the live rows.

use sc_api::diag::ObjRef;
use sc_core::id::{InstId, ModuleId, NetId, PinId};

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
        };
        self.install_compacted(new);
        Ok(remap)
    }
}

fn compacted(old: &Design) -> Result<(Design, Remap), DbError> {
    let mm = ranks(old.modules.len(), |i| *old.modules.alive.get(i));
    let im = ranks(old.insts.len(), |i| *old.insts.alive.get(i));
    let nm = ranks(old.nets.len(), |i| *old.nets.alive.get(i));
    let pm = ranks(old.pins.len(), |i| *old.pins.alive.get(i));
    let module = |old_id: ModuleId| live(&mm, old_id.raw(), ModuleId::new, ObjRef::Module(old_id));

    let mut new = Design {
        generation: old.generation + 1,
        names: old.names.clone(),
        rows: old.rows.clone(),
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
        new.nets
            .push(*old.nets.name.get(i), module(*old.nets.parent.get(i))?);
    }
    for i in (0..old.pins.len()).filter(|&i| pm[i as usize].is_some()) {
        let t = &old.pins;
        let inst = *t.inst.get(i);
        let net = match *t.net.get(i) {
            Some(n) => Some(live(&nm, n.raw(), NetId::new, ObjRef::Net(n))?),
            None => None,
        };
        new.pins.push(
            live(&im, inst.raw(), InstId::new, ObjRef::Inst(inst))?,
            *t.port.get(i),
            net,
        );
    }
    new.rebuild_pin_links();
    let remap = Remap {
        modules: mm.iter().map(|r| r.map(ModuleId::new)).collect(),
        insts: im.iter().map(|r| r.map(InstId::new)).collect(),
        nets: nm.iter().map(|r| r.map(NetId::new)).collect(),
        pins: pm.iter().map(|r| r.map(PinId::new)).collect(),
    };
    Ok((new, remap))
}

#[cfg(test)]
mod tests {
    use sc_api::diag::ObjRef;
    use sc_core::id::{InstId, ModuleId, NetId, PinId};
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
