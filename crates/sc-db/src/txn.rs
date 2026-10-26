//! Transactions: the writer's pending set of changes.

use sc_api::diag::ObjRef;
use sc_core::geom::{Dbu, Orient, Point};
use sc_core::id::{InstId, ModuleId, NetId, PinId};

use crate::column::Column;
use crate::db::{Change, Db};
use crate::design::Design;
use crate::error::DbError;
use crate::journal::Op;
use crate::tables::{MasterRef, PlaceStatus};

/// A pending set of changes. It works on a copy of the design, so readers never see it.
///
/// A call that fails has no effect and is not logged. Dropping a `Txn` without
/// [`Txn::commit`] discards its table changes. Names it interned and IDs it handed out
/// stay used.
#[derive(Debug)]
pub struct Txn<'a> {
    db: &'a mut Db,
    design: Design,
    ops: Vec<Op>,
}

fn check(len: u32, alive: impl FnOnce() -> bool, raw: u32, obj: ObjRef) -> Result<(), DbError> {
    if raw >= len {
        Err(DbError::OutOfRange(obj))
    } else if alive() {
        Ok(())
    } else {
        Err(DbError::Dead(obj))
    }
}

impl<'a> Txn<'a> {
    pub(crate) fn new(db: &'a mut Db, design: Design) -> Self {
        Self {
            db,
            design,
            ops: Vec::new(),
        }
    }

    /// The working design. Its `names` column is refreshed at commit, so look names up
    /// with [`Db::name`] while the transaction is open.
    #[must_use]
    pub fn design(&self) -> &Design {
        &self.design
    }

    fn check_module(&self, id: ModuleId) -> Result<(), DbError> {
        let t = &self.design.modules;
        check(t.len(), || t.is_alive(id), id.raw(), ObjRef::Module(id))
    }

    fn check_inst(&self, id: InstId) -> Result<(), DbError> {
        let t = &self.design.insts;
        check(t.len(), || t.is_alive(id), id.raw(), ObjRef::Inst(id))
    }

    fn check_net(&self, id: NetId) -> Result<(), DbError> {
        let t = &self.design.nets;
        check(t.len(), || t.is_alive(id), id.raw(), ObjRef::Net(id))
    }

    fn check_pin(&self, id: PinId) -> Result<(), DbError> {
        let t = &self.design.pins;
        check(t.len(), || t.is_alive(id), id.raw(), ObjRef::Pin(id))
    }

    /// Adds a module.
    pub fn add_module(&mut self, name: &str) -> ModuleId {
        let n = self.db.intern(name);
        while self.design.modules.len() < self.db.hwm.modules {
            self.design.modules.push_tombstone();
        }
        let id = self.design.modules.push(n);
        self.db.hwm.modules = id.raw() + 1;
        self.ops.push(Op::AddModule {
            name: name.to_owned(),
            id,
        });
        id
    }

    /// Adds an instance. It starts unplaced.
    ///
    /// # Errors
    /// [`DbError::Dead`] or [`DbError::OutOfRange`] when `parent`, or `master` that is a
    /// module, is not a live module.
    pub fn add_inst(
        &mut self,
        name: &str,
        parent: ModuleId,
        master: MasterRef,
    ) -> Result<InstId, DbError> {
        self.check_module(parent)?;
        if let MasterRef::Module(m) = master {
            self.check_module(m)?;
        }
        let n = self.db.intern(name);
        while self.design.insts.len() < self.db.hwm.insts {
            self.design.insts.push_tombstone();
        }
        let id = self.design.insts.push(n, parent, master);
        self.db.hwm.insts = id.raw() + 1;
        self.ops.push(Op::AddInst {
            name: name.to_owned(),
            parent,
            master,
            id,
        });
        Ok(id)
    }

    /// Adds a net.
    ///
    /// # Errors
    /// [`DbError::Dead`] or [`DbError::OutOfRange`] when `parent` is not a live module.
    pub fn add_net(&mut self, name: &str, parent: ModuleId) -> Result<NetId, DbError> {
        self.check_module(parent)?;
        let n = self.db.intern(name);
        while self.design.nets.len() < self.db.hwm.nets {
            self.design.nets.push_tombstone();
        }
        let id = self.design.nets.push(n, parent);
        self.db.hwm.nets = id.raw() + 1;
        self.ops.push(Op::AddNet {
            name: name.to_owned(),
            parent,
            id,
        });
        Ok(id)
    }

    /// Adds a pin without a net to an instance.
    ///
    /// # Errors
    /// [`DbError::Dead`] or [`DbError::OutOfRange`] when `inst` is not a live instance.
    pub fn add_pin(&mut self, inst: InstId, port: &str) -> Result<PinId, DbError> {
        self.check_inst(inst)?;
        let n = self.db.intern(port);
        while self.design.pins.len() < self.db.hwm.pins {
            self.design.pins.push_tombstone();
        }
        let id = self.design.pins.push(inst, n, None);
        let head = *self.design.insts.last_pin.get(inst.raw());
        self.design.pins.prev_in_inst.set(id.raw(), head);
        self.design.insts.last_pin.set(inst.raw(), id.raw());
        self.db.hwm.pins = id.raw() + 1;
        self.ops.push(Op::AddPin {
            inst,
            port: port.to_owned(),
            id,
        });
        Ok(id)
    }

    /// Connects a pin to a net, or disconnects it with `None`.
    ///
    /// # Errors
    /// [`DbError::Dead`] or [`DbError::OutOfRange`] when `pin`, or `net` if given, is not live.
    pub fn connect(&mut self, pin: PinId, net: Option<NetId>) -> Result<(), DbError> {
        self.check_pin(pin)?;
        if let Some(n) = net {
            self.check_net(n)?;
        }
        let prev = *self.design.pins.net.get(pin.raw());
        let inst = *self.design.pins.inst.get(pin.raw());
        self.design.pins.net.set(pin.raw(), net);
        self.ops.push(Op::Connect {
            pin,
            inst,
            net,
            prev,
        });
        Ok(())
    }

    /// Places an instance.
    ///
    /// # Errors
    /// [`DbError::Dead`] or [`DbError::OutOfRange`] when `inst` is not a live instance.
    pub fn place(
        &mut self,
        inst: InstId,
        at: Point,
        orient: Orient,
        status: PlaceStatus,
    ) -> Result<(), DbError> {
        self.check_inst(inst)?;
        self.design.insts.place(inst, at, orient, status);
        self.ops.push(Op::Place {
            inst,
            at,
            orient,
            status,
        });
        Ok(())
    }

    /// Deletes an instance and its pins.
    ///
    /// # Errors
    /// [`DbError::Dead`] or [`DbError::OutOfRange`] when `inst` is not a live instance.
    pub fn delete_inst(&mut self, inst: InstId) -> Result<(), DbError> {
        self.check_inst(inst)?;
        let mut nets = Vec::new();
        for pin in self.design.pins_of(inst) {
            if let Some(n) = *self.design.pins.net.get(pin.raw()) {
                nets.push(n);
            }
            self.design.pins.kill(pin);
        }
        nets.sort_unstable();
        nets.dedup();
        self.design.insts.kill(inst);
        self.ops.push(Op::DeleteInst { inst, nets });
        Ok(())
    }

    /// Replaces the placement columns of all instances at once.
    ///
    /// Values in rows of dead instances are ignored: they are neither checked nor
    /// compared, and readers must not use them.
    ///
    /// # Errors
    /// [`DbError::LengthMismatch`] when a column does not have one row per instance.
    pub fn replace_place_columns(
        &mut self,
        x: Column<Dbu>,
        y: Column<Dbu>,
        orient: Column<Orient>,
        status: Column<PlaceStatus>,
    ) -> Result<(), DbError> {
        let expected = self.design.insts.len();
        for got in [x.len(), y.len(), orient.len(), status.len()] {
            if got != expected {
                return Err(DbError::LengthMismatch { expected, got });
            }
        }
        self.design.insts.x = x.clone();
        self.design.insts.y = y.clone();
        self.design.insts.orient = orient.clone();
        self.design.insts.status = status.clone();
        self.ops.push(Op::ReplacePlaceColumns {
            x,
            y,
            orient,
            status,
        });
        Ok(())
    }

    /// Publishes the changes as one journal group at a new epoch.
    #[must_use]
    pub fn commit(self, label: &str) -> Change {
        self.db.commit_group(label, self.ops, self.design)
    }
}

#[cfg(test)]
mod tests {
    use proptest::prelude::*;
    use sc_core::id::{InstId, ModuleId, PinId};

    use crate::db::Db;
    use crate::design::Design;
    use crate::journal::Op;
    use crate::tables::MasterRef;
    use crate::test_ops::{Op as TestOp, arb_ops, run};

    const M: fn(ModuleId) -> MasterRef = MasterRef::Module;

    /// The full-scan definition of the live pins of `inst`.
    fn scan(d: &Design, inst: InstId) -> Vec<PinId> {
        (0..d.pins.len())
            .filter(|&p| *d.pins.alive.get(p) && *d.pins.inst.get(p) == inst)
            .map(PinId::new)
            .collect()
    }

    /// Pins 0 and 1 are added in one transaction, pins 2 and 3 in a later one. Pins 0, 2
    /// and 3 belong to `u0`, pin 1 to `u1`.
    fn build(db: &mut Db) -> (InstId, InstId, [PinId; 4]) {
        let mut t = db.begin();
        let top = t.add_module("top");
        let u0 = t.add_inst("u0", top, M(top)).unwrap();
        let u1 = t.add_inst("u1", top, M(top)).unwrap();
        let p0 = t.add_pin(u0, "a").unwrap();
        let p1 = t.add_pin(u1, "a").unwrap();
        let _ = t.commit("one");
        let mut t = db.begin();
        let p2 = t.add_pin(u0, "b").unwrap();
        let p3 = t.add_pin(u0, "c").unwrap();
        let _ = t.commit("two");
        (u0, u1, [p0, p1, p2, p3])
    }

    #[test]
    fn pins_of_lists_live_pins_in_id_order() {
        let mut db = Db::new();
        let (u0, u1, [p0, p1, p2, p3]) = build(&mut db);
        let mut d = db.snapshot().design;
        assert_eq!(d.pins_of(u0), [p0, p2, p3]);
        assert_eq!(d.pins_of(u1), [p1]);
        d.pins.kill(p2);
        assert_eq!(d.pins_of(u0), [p0, p3]);
    }

    #[test]
    fn delete_inst_kills_only_its_pins() {
        let mut db = Db::new();
        let (u0, u1, [p0, p1, p2, p3]) = build(&mut db);
        let mut t = db.begin();
        let net = t.add_net("n", ModuleId::new(0)).unwrap();
        t.connect(p2, Some(net)).unwrap();
        t.connect(p3, Some(net)).unwrap();
        t.connect(p0, None).unwrap();
        t.delete_inst(u0).unwrap();
        assert!(matches!(
            t.ops.last(),
            Some(Op::DeleteInst { nets, .. }) if nets == &[net]
        ));
        let _ = t.commit("del");
        let d = db.snapshot().design;
        assert_eq!(d.pins_of(u0), Vec::<PinId>::new());
        assert_eq!(d.pins_of(u1), [p1]);
        assert!(!d.pins.is_alive(p0) && !d.pins.is_alive(p2) && !d.pins.is_alive(p3));
        assert!(d.pins.is_alive(p1));
    }

    #[test]
    fn pin_links_survive_compact() {
        let mut db = Db::new();
        let (u0, u1, _) = build(&mut db);
        let mut t = db.begin();
        let u2 = t
            .add_inst("u2", ModuleId::new(0), M(ModuleId::new(0)))
            .unwrap();
        t.add_pin(u2, "z").unwrap();
        t.delete_inst(u0).unwrap();
        let _ = t.commit("x");
        let remap = db.compact().unwrap();
        let d = db.snapshot().design;
        for old in [u1, u2] {
            let new = remap.insts[old.index()].unwrap();
            assert_eq!(d.pins_of(new), scan(&d, new));
            assert_eq!(d.pins_of(new).len(), 1);
        }
        // A pin added after compaction joins the list.
        let new = remap.insts[u1.index()].unwrap();
        let mut t = db.begin();
        let p = t.add_pin(new, "q").unwrap();
        let _ = t.commit("y");
        let d = db.snapshot().design;
        assert_eq!(d.pins_of(new).last(), Some(&p));
        assert_eq!(d.pins_of(new), scan(&d, new));
    }

    proptest! {
        #[test]
        fn pins_of_matches_scan(tail in arb_ops(40)) {
            // A fixed start gives instances several pins in several commits.
            let mut ops = vec![
                TestOp::Module(0),
                TestOp::Inst(0),
                TestOp::Inst(1),
                TestOp::Commit,
                TestOp::Pin(0),
                TestOp::Pin(1),
                TestOp::Commit,
                TestOp::Pin(0),
                TestOp::Pin(0),
                TestOp::Pin(1),
                TestOp::Commit,
            ];
            ops.extend(tail);
            for k in 1..=ops.len() {
                let mut db = Db::new();
                run(&mut db, &ops[..k]);
                let d = db.snapshot().design;
                for i in 0..d.insts.len() {
                    let id = InstId::new(i);
                    if d.insts.is_alive(id) {
                        prop_assert_eq!(d.pins_of(id), scan(&d, id));
                    }
                }
            }
        }
    }
}
