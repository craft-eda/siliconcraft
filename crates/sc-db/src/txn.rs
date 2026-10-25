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
        for p in 0..self.design.pins.len() {
            if *self.design.pins.alive.get(p) && *self.design.pins.inst.get(p) == inst {
                if let Some(n) = *self.design.pins.net.get(p) {
                    nets.push(n);
                }
                self.design.pins.kill(PinId::new(p));
            }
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
