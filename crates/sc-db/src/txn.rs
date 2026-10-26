//! Transactions: the writer's pending set of changes.

use std::collections::HashMap;

use sc_api::diag::ObjRef;
use sc_core::geom::{Dbu, Orient, Point, Rect};
use sc_core::id::{
    BusId, InstId, IoPinId, LayerId, ModuleId, NetId, PinId, PortId, RowId, TrackId,
};

use crate::column::Column;
use crate::db::{Change, Db};
use crate::design::Design;
use crate::error::DbError;
use crate::journal::Op;
use crate::tables::{
    BusKind, MasterRef, NO_BIT, NO_LAYER, PlaceStatus, PortDir, TrackDir, is_normalised,
};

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
    /// The constant nets of the design, keyed by module and value. Filled by one pass over
    /// the nets on the first `add_const_net` call, then kept up to date by that method.
    const_nets: HashMap<(ModuleId, bool), NetId>,
    /// True once `const_nets` holds the nets that existed before the first call.
    const_indexed: bool,
    /// How many times the net table was scanned for constant nets.
    #[cfg(test)]
    const_scans: u32,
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

/// Rejects `i32::MIN`, which the columns use for "no bit".
fn check_bit(bit: Option<i32>) -> Result<(), DbError> {
    if bit == Some(NO_BIT) {
        Err(DbError::BitRange)
    } else {
        Ok(())
    }
}

impl<'a> Txn<'a> {
    pub(crate) fn new(db: &'a mut Db, design: Design) -> Self {
        Self {
            db,
            design,
            ops: Vec::new(),
            const_nets: HashMap::new(),
            const_indexed: false,
            #[cfg(test)]
            const_scans: 0,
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

    fn check_port(&self, id: PortId) -> Result<(), DbError> {
        let t = &self.design.ports;
        check(t.len(), || t.is_alive(id), id.raw(), ObjRef::Port(id))
    }

    fn check_row(&self, id: RowId) -> Result<(), DbError> {
        let t = &self.design.rows;
        check(t.len(), || t.is_alive(id), id.raw(), ObjRef::Row(id))
    }

    fn check_track(&self, id: TrackId) -> Result<(), DbError> {
        let t = &self.design.tracks;
        check(t.len(), || t.is_alive(id), id.raw(), ObjRef::Track(id))
    }

    fn check_io_pin(&self, id: IoPinId) -> Result<(), DbError> {
        let t = &self.design.io_pins;
        check(t.len(), || t.is_alive(id), id.raw(), ObjRef::IoPin(id))
    }

    fn check_bus(&self, id: BusId) -> Result<(), DbError> {
        let t = &self.design.buses;
        check(t.len(), || t.is_alive(id), id.raw(), ObjRef::Bus(id))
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

    /// Adds a scalar net.
    ///
    /// # Errors
    /// [`DbError::Dead`] or [`DbError::OutOfRange`] when `parent` is not a live module.
    pub fn add_net(&mut self, name: &str, parent: ModuleId) -> Result<NetId, DbError> {
        self.add_net_bit(name, None, parent)
    }

    /// Adds a net that is bit `bit` of a bus, or a scalar net when `bit` is `None`.
    ///
    /// # Errors
    /// [`DbError::Dead`] or [`DbError::OutOfRange`] when `parent` is not a live module.
    /// [`DbError::BitRange`] when `bit` is `i32::MIN`.
    pub fn add_net_bit(
        &mut self,
        name: &str,
        bit: Option<i32>,
        parent: ModuleId,
    ) -> Result<NetId, DbError> {
        self.check_module(parent)?;
        check_bit(bit)?;
        let n = self.db.intern(name);
        while self.design.nets.len() < self.db.hwm.nets {
            self.design.nets.push_tombstone();
        }
        let id = self.design.nets.push_bit(n, bit, parent);
        self.db.hwm.nets = id.raw() + 1;
        if self.const_indexed && (name == "<const0>" || name == "<const1>") {
            self.const_nets
                .entry((parent, name == "<const1>"))
                .or_insert(id);
        }
        self.ops.push(Op::AddNet {
            name: name.to_owned(),
            bit,
            parent,
            id,
        });
        Ok(id)
    }

    /// Returns the net of `parent` named `<const0>` or `<const1>` for `value`, making it
    /// when the module has none.
    ///
    /// A second call for the same module and value returns the same net. A net found with
    /// another constant mark, such as one cleared by [`Txn::set_net_constant`], is tied to
    /// `value` again and not replaced. The first call scans the net table once.
    ///
    /// # Errors
    /// [`DbError::Dead`] or [`DbError::OutOfRange`] when `parent` is not a live module.
    pub fn add_const_net(&mut self, parent: ModuleId, value: bool) -> Result<NetId, DbError> {
        self.check_module(parent)?;
        if !self.const_indexed {
            self.index_const_nets();
        }
        if let Some(&net) = self.const_nets.get(&(parent, value))
            && self.design.nets.is_alive(net)
        {
            if self.design.nets.constant_of(net) != Some(value) {
                self.set_net_constant(net, Some(value))?;
            }
            return Ok(net);
        }
        let net = self.add_net(if value { "<const1>" } else { "<const0>" }, parent)?;
        self.set_net_constant(net, Some(value))?;
        self.const_nets.insert((parent, value), net);
        Ok(net)
    }

    /// Fills `const_nets` from every live net named `<const0>` or `<const1>`. The lowest
    /// net wins when a module has several.
    fn index_const_nets(&mut self) {
        let zero = self.db.intern("<const0>");
        let one = self.db.intern("<const1>");
        let nets = &self.design.nets;
        for i in (0..nets.len()).filter(|&i| *nets.alive.get(i)) {
            let name = *nets.name.get(i);
            if name == zero || name == one {
                self.const_nets
                    .entry((*nets.parent.get(i), name == one))
                    .or_insert(NetId::new(i));
            }
        }
        self.const_indexed = true;
        #[cfg(test)]
        {
            self.const_scans += 1;
        }
    }

    /// Marks a net as tied to a logic value, or clears the mark with `None`.
    ///
    /// This is what a Verilog `assign n = 1'b0;` does to the named net.
    ///
    /// # Errors
    /// [`DbError::Dead`] or [`DbError::OutOfRange`] when `net` is not live.
    pub fn set_net_constant(&mut self, net: NetId, value: Option<bool>) -> Result<(), DbError> {
        self.check_net(net)?;
        let prev = self.design.nets.constant_of(net);
        self.design.nets.constant.set(net.raw(), value);
        self.ops.push(Op::SetNetConstant { net, value, prev });
        Ok(())
    }

    /// Adds a pin without a net to an instance.
    ///
    /// # Errors
    /// [`DbError::Dead`] or [`DbError::OutOfRange`] when `inst` is not a live instance.
    pub fn add_pin(&mut self, inst: InstId, port: &str) -> Result<PinId, DbError> {
        self.add_pin_bit(inst, port, None)
    }

    /// Adds a pin without a net to an instance. `bit` is the bit of a vector port of a
    /// module master, `None` for a scalar port. Pins of a library cell are never bit pins:
    /// a library bus pin keeps its flattened name, such as `A[0]`, with `bit` `None`.
    ///
    /// # Errors
    /// [`DbError::Dead`] or [`DbError::OutOfRange`] when `inst` is not a live instance.
    /// [`DbError::BitRange`] when `bit` is `i32::MIN`.
    pub fn add_pin_bit(
        &mut self,
        inst: InstId,
        port: &str,
        bit: Option<i32>,
    ) -> Result<PinId, DbError> {
        self.check_inst(inst)?;
        check_bit(bit)?;
        let n = self.db.intern(port);
        while self.design.pins.len() < self.db.hwm.pins {
            self.design.pins.push_tombstone();
        }
        let id = self.design.pins.push_bit(inst, n, bit, None);
        let head = *self.design.insts.last_pin.get(inst.raw());
        self.design.pins.prev_in_inst.set(id.raw(), head);
        self.design.insts.last_pin.set(inst.raw(), id.raw());
        self.db.hwm.pins = id.raw() + 1;
        self.ops.push(Op::AddPin {
            inst,
            port: port.to_owned(),
            bit,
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

    /// Adds a port to a module. Ports of a module keep the order they are added in.
    ///
    /// # Errors
    /// [`DbError::Dead`] or [`DbError::OutOfRange`] when `module` is not a live module.
    /// [`DbError::BitRange`] when `bit` is `i32::MIN`.
    pub fn add_port(
        &mut self,
        module: ModuleId,
        name: &str,
        bit: Option<i32>,
        dir: PortDir,
    ) -> Result<PortId, DbError> {
        self.check_module(module)?;
        check_bit(bit)?;
        let n = self.db.intern(name);
        while self.design.ports.len() < self.db.hwm.ports {
            self.design.ports.push_tombstone();
        }
        let id = self.design.ports.push(module, n, bit, dir, None);
        self.db.hwm.ports = id.raw() + 1;
        self.ops.push(Op::AddPort {
            module,
            name: name.to_owned(),
            bit,
            dir,
            id,
        });
        Ok(id)
    }

    /// Connects a port to a net inside its module, or disconnects it with `None`.
    ///
    /// # Errors
    /// [`DbError::Dead`] or [`DbError::OutOfRange`] when `port`, or `net` if given, is not
    /// live. [`DbError::WrongModule`] when `net` is in another module than the port.
    pub fn connect_port(&mut self, port: PortId, net: Option<NetId>) -> Result<(), DbError> {
        self.check_port(port)?;
        if let Some(n) = net {
            self.check_net(n)?;
            let module = *self.design.ports.module.get(port.raw());
            if *self.design.nets.parent.get(n.raw()) != module {
                return Err(DbError::WrongModule {
                    obj: ObjRef::Net(n),
                    module,
                });
            }
        }
        let prev = self.design.ports.net_of(port);
        self.design
            .ports
            .net
            .set(port.raw(), net.map_or(u32::MAX, NetId::raw));
        self.ops.push(Op::ConnectPort { port, net, prev });
        Ok(())
    }

    /// Deletes a port and its I/O pins.
    ///
    /// # Errors
    /// [`DbError::Dead`] or [`DbError::OutOfRange`] when `port` is not live.
    pub fn delete_port(&mut self, port: PortId) -> Result<(), DbError> {
        self.check_port(port)?;
        let net = self.design.ports.net_of(port);
        let io_pins = self.design.io_pins_of(port);
        for &pin in &io_pins {
            self.design.io_pins.kill(pin);
        }
        self.design.ports.kill(port);
        self.ops.push(Op::DeletePort { port, net, io_pins });
        Ok(())
    }

    /// Declares the range of a vector port or net of a module.
    ///
    /// # Errors
    /// [`DbError::Dead`] or [`DbError::OutOfRange`] when `module` is not a live module.
    /// [`DbError::BitRange`] when `msb` or `lsb` is `i32::MIN`.
    pub fn add_bus(
        &mut self,
        module: ModuleId,
        name: &str,
        msb: i32,
        lsb: i32,
        kind: BusKind,
    ) -> Result<BusId, DbError> {
        self.check_module(module)?;
        check_bit(Some(msb))?;
        check_bit(Some(lsb))?;
        let n = self.db.intern(name);
        while self.design.buses.len() < self.db.hwm.buses {
            self.design.buses.push_tombstone();
        }
        let id = self.design.buses.push(module, n, msb, lsb, kind);
        self.db.hwm.buses = id.raw() + 1;
        self.ops.push(Op::AddBus {
            module,
            name: name.to_owned(),
            msb,
            lsb,
            kind,
            id,
        });
        Ok(id)
    }

    /// Deletes a bus declaration.
    ///
    /// # Errors
    /// [`DbError::Dead`] or [`DbError::OutOfRange`] when `bus` is not live.
    pub fn delete_bus(&mut self, bus: BusId) -> Result<(), DbError> {
        self.check_bus(bus)?;
        self.design.buses.kill(bus);
        self.ops.push(Op::DeleteBus { bus });
        Ok(())
    }

    /// Sets the top module of the netlist, or clears it with `None`.
    ///
    /// # Errors
    /// [`DbError::Dead`] or [`DbError::OutOfRange`] when `top` is not a live module.
    /// [`DbError::TopHasIoPins`] when a live I/O pin sits on a port of another module.
    pub fn set_top(&mut self, top: Option<ModuleId>) -> Result<(), DbError> {
        if let Some(m) = top {
            self.check_module(m)?;
        }
        let pins = &self.design.io_pins;
        let ports = &self.design.ports;
        if let Some(pin) = (0..pins.len())
            .find(|&i| *pins.alive.get(i) && Some(*ports.module.get(pins.port.get(i).raw())) != top)
        {
            return Err(DbError::TopHasIoPins(IoPinId::new(pin)));
        }
        let prev = self.design.top;
        self.design.top = top;
        self.ops.push(Op::SetTop { top, prev });
        Ok(())
    }

    /// Sets the die area, or clears it with `None`.
    ///
    /// # Errors
    /// [`DbError::BadRect`] when the corners of `die` are not in order.
    pub fn set_die(&mut self, die: Option<Rect>) -> Result<(), DbError> {
        if let Some(r) = die.filter(|r| !is_normalised(r)) {
            return Err(DbError::BadRect(r));
        }
        let prev = self.design.die;
        self.design.die = die;
        self.ops.push(Op::SetDie { die, prev });
        Ok(())
    }

    /// Adds a placement row named `name` with `count` sites of `site`, the first at `origin`
    /// and each `step` after the one before. A vertical row has `step.x == 0`.
    pub fn add_row(
        &mut self,
        name: &str,
        site: &str,
        origin: Point,
        orient: Orient,
        count: u32,
        step: Point,
    ) -> RowId {
        let (n, s) = (self.db.intern(name), self.db.intern(site));
        while self.design.rows.len() < self.db.hwm.rows {
            self.design.rows.push_tombstone();
        }
        let id = self.design.rows.push(n, s, origin, orient, count, step);
        self.db.hwm.rows = id.raw() + 1;
        self.ops.push(Op::AddRow {
            name: name.to_owned(),
            site: site.to_owned(),
            origin,
            orient,
            count,
            step,
            id,
        });
        id
    }

    /// Deletes a placement row.
    ///
    /// # Errors
    /// [`DbError::Dead`] or [`DbError::OutOfRange`] when `row` is not live.
    pub fn delete_row(&mut self, row: RowId) -> Result<(), DbError> {
        self.check_row(row)?;
        self.design.rows.kill(row);
        self.ops.push(Op::DeleteRow { row });
        Ok(())
    }

    /// Adds `count` tracks on `layer`, the first at `start` and each `step` after the one
    /// before.
    ///
    /// # Errors
    /// Never fails: any layer is accepted.
    #[allow(
        clippy::unnecessary_wraps,
        reason = "the signature is shared with the other fallible add calls"
    )]
    pub fn add_track(
        &mut self,
        layer: LayerId,
        dir: TrackDir,
        start: Dbu,
        count: u32,
        step: Dbu,
    ) -> Result<TrackId, DbError> {
        while self.design.tracks.len() < self.db.hwm.tracks {
            self.design.tracks.push_tombstone();
        }
        let id = self.design.tracks.push(layer, dir, start, count, step);
        self.db.hwm.tracks = id.raw() + 1;
        self.ops.push(Op::AddTrack {
            layer,
            dir,
            start,
            count,
            step,
            id,
        });
        Ok(id)
    }

    /// Deletes a track pattern.
    ///
    /// # Errors
    /// [`DbError::Dead`] or [`DbError::OutOfRange`] when `track` is not live.
    pub fn delete_track(&mut self, track: TrackId) -> Result<(), DbError> {
        self.check_track(track)?;
        self.design.tracks.kill(track);
        self.ops.push(Op::DeleteTrack { track });
        Ok(())
    }

    /// Adds an I/O pin to a port of the top module. It starts unplaced, with no layer and
    /// an empty shape.
    ///
    /// # Errors
    /// [`DbError::Dead`] or [`DbError::OutOfRange`] when `port` is not live.
    /// [`DbError::IoPinNotOnTop`] when `port` is not a port of the top module.
    pub fn add_io_pin(&mut self, port: PortId) -> Result<IoPinId, DbError> {
        self.check_port(port)?;
        if Some(*self.design.ports.module.get(port.raw())) != self.design.top {
            return Err(DbError::IoPinNotOnTop(port));
        }
        while self.design.io_pins.len() < self.db.hwm.iopins {
            self.design.io_pins.push_tombstone();
        }
        let id = self.design.io_pins.push(port);
        self.db.hwm.iopins = id.raw() + 1;
        self.ops.push(Op::AddIoPin { port, id });
        Ok(id)
    }

    /// Sets the layer and the shape of an I/O pin. The shape is relative to the pin location.
    ///
    /// # Errors
    /// [`DbError::Dead`] or [`DbError::OutOfRange`] when `pin` is not live.
    /// [`DbError::BadRect`] when the corners of `shape` are not in order.
    pub fn set_io_pin_shape(
        &mut self,
        pin: IoPinId,
        layer: Option<LayerId>,
        shape: Rect,
    ) -> Result<(), DbError> {
        self.check_io_pin(pin)?;
        if !is_normalised(&shape) {
            return Err(DbError::BadRect(shape));
        }
        let t = &mut self.design.io_pins;
        t.layer.set(pin.raw(), layer.map_or(NO_LAYER, LayerId::raw));
        t.shape.set(pin.raw(), shape);
        self.ops.push(Op::SetIoPinShape { pin, layer, shape });
        Ok(())
    }

    /// Sets the location, orientation and status of an I/O pin.
    ///
    /// # Errors
    /// [`DbError::Dead`] or [`DbError::OutOfRange`] when `pin` is not live.
    pub fn place_io_pin(
        &mut self,
        pin: IoPinId,
        at: Point,
        orient: Orient,
        status: PlaceStatus,
    ) -> Result<(), DbError> {
        self.check_io_pin(pin)?;
        let t = &mut self.design.io_pins;
        t.at.set(pin.raw(), at);
        t.orient.set(pin.raw(), orient);
        t.status.set(pin.raw(), status);
        self.ops.push(Op::PlaceIoPin {
            pin,
            at,
            orient,
            status,
        });
        Ok(())
    }

    /// Deletes an I/O pin.
    ///
    /// # Errors
    /// [`DbError::Dead`] or [`DbError::OutOfRange`] when `pin` is not live.
    pub fn delete_io_pin(&mut self, pin: IoPinId) -> Result<(), DbError> {
        self.check_io_pin(pin)?;
        self.design.io_pins.kill(pin);
        self.ops.push(Op::DeleteIoPin { pin });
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
    use sc_api::diag::{Code, Diagnostic, ObjRef};
    use sc_core::id::{InstId, ModuleId, NetId, PinId, PortId};
    use sc_core::names::NameLookup;

    use crate::db::Db;
    use crate::design::Design;
    use crate::error::{DB0001, DB0002, DB0007, DB0008, DbError};
    use crate::journal::Op;
    use crate::tables::{BusKind, MasterRef, PortDir};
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

    /// A module `top` with two nets, in one committed transaction.
    fn logic(db: &mut Db) -> (ModuleId, NetId, NetId) {
        let mut t = db.begin();
        let top = t.add_module("top");
        let n0 = t.add_net("n0", top).unwrap();
        let n1 = t.add_net_bit("n", Some(1), top).unwrap();
        let _ = t.commit("logic");
        (top, n0, n1)
    }

    fn code<E: Into<Diagnostic>>(e: E) -> Code {
        e.into().code
    }

    #[test]
    fn add_const_net_is_shared() {
        let mut db = Db::new();
        let mut t = db.begin();
        let m = t.add_module("m");
        let other = t.add_module("other");
        let zero = t.add_const_net(m, false).unwrap();
        let one = t.add_const_net(m, true).unwrap();
        assert_eq!(t.add_const_net(m, false).unwrap(), zero);
        assert_ne!(zero, one);
        assert_ne!(t.add_const_net(other, false).unwrap(), zero);
        let _ = t.commit("c");
        let mut t = db.begin();
        assert_eq!(t.add_const_net(m, true).unwrap(), one);
        let _ = t.commit("again");
        let d = db.snapshot().design;
        assert_eq!(d.nets.constant_of(zero), Some(false));
        assert_eq!(d.nets.constant_of(one), Some(true));
        assert_eq!(d.name(*d.nets.name.get(zero.raw())), "<const0>");
        assert_eq!(d.name(*d.nets.name.get(one.raw())), "<const1>");
    }

    #[test]
    fn add_const_net_indexes_all_modules_in_one_scan() {
        let mut db = Db::new();
        let mut t = db.begin();
        let (a, b) = (t.add_module("a"), t.add_module("b"));
        let b_one = t.add_const_net(b, true).unwrap();
        let a_zero = t.add_const_net(a, false).unwrap();
        let _ = t.commit("consts");
        let mut t = db.begin();
        assert_eq!(t.add_const_net(a, false).unwrap(), a_zero);
        assert_eq!(t.add_const_net(b, true).unwrap(), b_one);
        let a_one = t.add_const_net(a, true).unwrap();
        assert_eq!(t.add_const_net(a, true).unwrap(), a_one);
        assert_ne!(a_one, b_one);
        assert_eq!(t.const_scans, 1);
    }

    #[test]
    fn add_net_named_const_joins_the_index() {
        let mut db = Db::new();
        let mut t = db.begin();
        let m = t.add_module("m");
        let other = t.add_const_net(m, true).unwrap();
        // The index exists now. A plain net with a constant name is found, not duplicated.
        let named = t.add_net("<const0>", m).unwrap();
        assert_eq!(t.add_const_net(m, false).unwrap(), named);
        assert_eq!(t.design().nets.constant_of(named), Some(false));
        assert_eq!(t.add_const_net(m, true).unwrap(), other);
        assert_eq!(t.const_scans, 1);
        assert_eq!(t.design().nets.len(), 2);
    }

    #[test]
    fn add_const_net_restores_a_cleared_mark() {
        let mut db = Db::new();
        let (top, _, _) = logic(&mut db);
        let mut t = db.begin();
        let zero = t.add_const_net(top, false).unwrap();
        let _ = t.commit("c");
        let nets = db.snapshot().design.nets.len();
        let mut t = db.begin();
        t.set_net_constant(zero, None).unwrap();
        assert_eq!(t.add_const_net(top, false).unwrap(), zero);
        // Tied to the other value, the same net is also reused and re-marked.
        t.set_net_constant(zero, Some(true)).unwrap();
        assert_eq!(t.add_const_net(top, false).unwrap(), zero);
        let _ = t.commit("again");
        let d = db.snapshot().design;
        assert_eq!(d.nets.len(), nets);
        assert_eq!(d.nets.constant_of(zero), Some(false));
    }

    #[test]
    fn set_net_constant_marks_and_clears() {
        let mut db = Db::new();
        let (_, n0, _) = logic(&mut db);
        let mut t = db.begin();
        t.set_net_constant(n0, Some(true)).unwrap();
        let _ = t.commit("tie");
        assert_eq!(db.snapshot().design.nets.constant_of(n0), Some(true));
        let mut t = db.begin();
        t.set_net_constant(n0, None).unwrap();
        assert!(matches!(
            t.ops.last(),
            Some(Op::SetNetConstant {
                prev: Some(true),
                value: None,
                ..
            })
        ));
        let _ = t.commit("untie");
        assert_eq!(db.snapshot().design.nets.constant_of(n0), None);
    }

    #[test]
    fn bit_min_rejected() {
        let mut db = Db::new();
        let (top, _, _) = logic(&mut db);
        let mut t = db.begin();
        let u = t.add_inst("u", top, M(top)).unwrap();
        let e = t.add_net_bit("n", Some(i32::MIN), top).unwrap_err();
        assert_eq!(e, DbError::BitRange);
        assert_eq!(code(e), DB0008);
        assert_eq!(
            t.add_pin_bit(u, "a", Some(i32::MIN)),
            Err(DbError::BitRange)
        );
        let e = t
            .add_port(top, "p", Some(i32::MIN), PortDir::Input)
            .unwrap_err();
        assert_eq!(e, DbError::BitRange);
        assert_eq!(code(e), DB0008);
        assert_eq!(
            code(t.add_pin_bit(u, "a", Some(i32::MIN)).unwrap_err()),
            DB0008
        );
        for (msb, lsb) in [(i32::MIN, 0), (0, i32::MIN)] {
            let e = t.add_bus(top, "b", msb, lsb, BusKind::Net).unwrap_err();
            assert_eq!(code(e), DB0008);
        }
        assert!(t.ops.iter().all(|o| !matches!(o, Op::AddBus { .. })));
        assert!(t.ops.iter().all(|o| !matches!(o, Op::AddPort { .. })));
        assert!(t.add_net_bit("n", Some(i32::MAX), top).is_ok());
        assert!(t.add_net_bit("n", Some(-3), top).is_ok());
    }

    #[test]
    fn bits_are_stored() {
        let mut db = Db::new();
        let (top, n0, n1) = logic(&mut db);
        let mut txn = db.begin();
        let unit = txn.add_inst("u", top, M(top)).unwrap();
        let pin_a = txn.add_pin_bit(unit, "a", Some(2)).unwrap();
        let pin_b = txn.add_pin(unit, "b").unwrap();
        let _ = txn.commit("pins");
        let d = db.snapshot().design;
        assert_eq!(d.nets.bit_of(n0), None);
        assert_eq!(d.nets.bit_of(n1), Some(1));
        assert_eq!(d.pins.bit_of(pin_a), Some(2));
        assert_eq!(d.pins.bit_of(pin_b), None);
    }

    #[test]
    fn port_to_dead_net_rejected() {
        let mut db = Db::new();
        let (top, n0, _) = logic(&mut db);
        let mut t = db.begin();
        let other = t.add_module("other");
        let foreign = t.add_net("f", other).unwrap();
        let p = t.add_port(top, "a", None, PortDir::Input).unwrap();
        t.design.nets.kill(n0);
        let e = t.connect_port(p, Some(n0)).unwrap_err();
        assert_eq!(e, DbError::Dead(ObjRef::Net(n0)));
        assert_eq!(code(e), DB0001);
        let e = t.connect_port(p, Some(foreign)).unwrap_err();
        assert!(matches!(e, DbError::WrongModule { .. }));
        assert_eq!(code(e), DB0007);
        let e = t.connect_port(p, Some(NetId::new(99))).unwrap_err();
        assert_eq!(code(e), DB0002);
        // Nothing was logged for the failed calls.
        assert!(t.ops.iter().all(|o| !matches!(o, Op::ConnectPort { .. })));
        assert_eq!(*t.design.ports.net.get(p.raw()), u32::MAX);
    }

    #[test]
    fn port_calls_check_their_arguments() {
        let mut db = Db::new();
        let (top, n0, _) = logic(&mut db);
        let mut t = db.begin();
        let p = t.add_port(top, "a", Some(0), PortDir::Inout).unwrap();
        t.connect_port(p, Some(n0)).unwrap();
        t.delete_port(p).unwrap();
        assert_eq!(t.delete_port(p), Err(DbError::Dead(ObjRef::Port(p))));
        assert_eq!(t.connect_port(p, None), Err(DbError::Dead(ObjRef::Port(p))));
        assert!(matches!(
            t.delete_port(PortId::new(9)),
            Err(DbError::OutOfRange(ObjRef::Port(_)))
        ));
        assert!(
            t.add_port(ModuleId::new(9), "x", None, PortDir::Input)
                .is_err()
        );
        let b = t.add_bus(top, "a", 3, 0, BusKind::Port).unwrap();
        t.delete_bus(b).unwrap();
        assert_eq!(t.delete_bus(b), Err(DbError::Dead(ObjRef::Bus(b))));
        assert!(
            t.add_bus(ModuleId::new(9), "a", 1, 0, BusKind::Net)
                .is_err()
        );
        assert!(t.set_top(Some(ModuleId::new(9))).is_err());
        t.set_top(Some(top)).unwrap();
        t.set_top(None).unwrap();
    }

    #[test]
    fn undo_restores_ports() {
        let mut db = Db::new();
        let (top, n0, _) = logic(&mut db);
        let before = db.snapshot().design;
        let mut t = db.begin();
        let p = t.add_port(top, "a", Some(1), PortDir::Output).unwrap();
        t.connect_port(p, Some(n0)).unwrap();
        t.add_bus(top, "a", 1, 0, BusKind::Port).unwrap();
        t.add_const_net(top, true).unwrap();
        t.set_top(Some(top)).unwrap();
        let _ = t.commit("ports");
        let after = db.snapshot().design;
        assert!(!before.content_eq(&after));
        assert_eq!(after.top, Some(top));
        db.undo().unwrap();
        let undone = db.snapshot().design;
        assert!(before.content_eq(&undone));
        assert_eq!(undone.top, None);
        assert!(undone.ports.is_empty() && undone.buses.is_empty());
        db.redo().unwrap();
        assert!(after.content_eq(&db.snapshot().design));
    }

    #[test]
    fn dirty_has_port_nets() {
        let mut db = Db::new();
        let (top, n0, n1) = logic(&mut db);
        let mut t = db.begin();
        let p = t.add_port(top, "a", None, PortDir::Input).unwrap();
        let _ = t.commit("add");
        let mut t = db.begin();
        t.connect_port(p, Some(n0)).unwrap();
        let ch = t.commit("connect");
        assert_eq!(ch.dirty.nets, vec![n0]);
        let mut t = db.begin();
        t.connect_port(p, Some(n1)).unwrap();
        let ch = t.commit("move");
        assert_eq!(ch.dirty.nets, vec![n0, n1]);
        let mut t = db.begin();
        t.delete_port(p).unwrap();
        let ch = t.commit("delete");
        assert_eq!(ch.dirty.nets, vec![n1]);
    }

    mod floorplan {
        use super::*;
        use crate::tables::{PlaceStatus, TrackDir};
        use sc_core::geom::{Orient, Point, Rect};
        use sc_core::id::{IoPinId, LayerId, RowId, TrackId};

        const DB0009: Code = Code::new("DB0009");

        fn pt(x: i32, y: i32) -> Point {
            Point { x, y }
        }

        /// Module `top` (the top module) with ports `a` and `y`, and module `sub` with port `s`.
        fn with_ports(db: &mut Db) -> (ModuleId, [PortId; 3]) {
            let mut t = db.begin();
            let top = t.add_module("top");
            let sub = t.add_module("sub");
            let a = t.add_port(top, "a", None, PortDir::Input).unwrap();
            let y = t.add_port(top, "y", None, PortDir::Output).unwrap();
            let s = t.add_port(sub, "s", None, PortDir::Input).unwrap();
            t.set_top(Some(top)).unwrap();
            let _ = t.commit("ports");
            (top, [a, y, s])
        }

        #[test]
        fn io_pin_needs_top_port() {
            let mut no_top = Db::new();
            let mut t = no_top.begin();
            let top = t.add_module("top");
            let p = t.add_port(top, "a", None, PortDir::Input).unwrap();
            // No top module yet.
            let e = t.add_io_pin(p).unwrap_err();
            assert_eq!(e.to_string(), "port#0 is not a port of the top module");
            assert_eq!(code(e), DB0009);
            drop(t);
            let mut db = Db::new();
            let (_, ports) = with_ports(&mut db);
            let mut t = db.begin();
            let e = t.add_io_pin(ports[2]).unwrap_err();
            assert_eq!(e.to_string(), "port#2 is not a port of the top module");
            assert_eq!(code(e), DB0009);
            assert_eq!(t.design().io_pins_of(ports[2]), Vec::<IoPinId>::new());
            let id = t.add_io_pin(ports[0]).unwrap();
            assert_eq!(t.design().io_pins_of(ports[0]), vec![id]);
            assert_eq!(
                t.add_io_pin(PortId::new(9)),
                Err(DbError::OutOfRange(ObjRef::Port(PortId::new(9))))
            );
            t.delete_port(ports[1]).unwrap();
            assert_eq!(
                t.add_io_pin(ports[1]),
                Err(DbError::Dead(ObjRef::Port(ports[1])))
            );
        }

        #[test]
        fn io_pin_calls_check_their_arguments() {
            let mut db = Db::new();
            let (_, [port, ..]) = with_ports(&mut db);
            let mut t = db.begin();
            let pin = t.add_io_pin(port).unwrap();
            let rect = Rect::new(pt(0, 0), pt(2, 2));
            t.set_io_pin_shape(pin, Some(LayerId::new(4)), rect)
                .unwrap();
            t.place_io_pin(pin, pt(7, 8), Orient::E, PlaceStatus::Placed)
                .unwrap();
            let d = t.design();
            assert_eq!(d.io_pins.layer_of(pin), Some(LayerId::new(4)));
            assert_eq!(*d.io_pins.shape.get(pin.raw()), rect);
            assert_eq!(*d.io_pins.at.get(pin.raw()), pt(7, 8));
            t.set_io_pin_shape(pin, None, rect).unwrap();
            assert_eq!(t.design().io_pins.layer_of(pin), None);
            t.delete_io_pin(pin).unwrap();
            let dead = DbError::Dead(ObjRef::IoPin(pin));
            assert_eq!(t.delete_io_pin(pin), Err(dead.clone()));
            assert_eq!(t.set_io_pin_shape(pin, None, rect), Err(dead.clone()));
            assert_eq!(
                t.place_io_pin(pin, pt(0, 0), Orient::N, PlaceStatus::Fixed),
                Err(dead)
            );
            assert_eq!(t.design().io_pins_of(port), Vec::<IoPinId>::new());
            let far = IoPinId::new(9);
            assert_eq!(
                t.delete_io_pin(far),
                Err(DbError::OutOfRange(ObjRef::IoPin(far)))
            );
        }

        #[test]
        fn inverted_rect_rejected() {
            let mut db = Db::new();
            let (_, [a, ..]) = with_ports(&mut db);
            let mut t = db.begin();
            let bad = Rect {
                lo: pt(5, 0),
                hi: pt(0, 5),
            };
            let e = t.set_die(Some(bad)).unwrap_err();
            assert_eq!(
                e.to_string(),
                "rectangle (5, 0) to (0, 5) is not normalised"
            );
            assert_eq!(code(e), Code::new("DB0011"));
            assert_eq!(t.design().die, None);
            let pin = t.add_io_pin(a).unwrap();
            let e = t.set_io_pin_shape(pin, None, bad).unwrap_err();
            assert_eq!(code(e), Code::new("DB0011"));
            // A flat rectangle is normalised.
            let flat = Rect {
                lo: pt(1, 1),
                hi: pt(1, 1),
            };
            t.set_die(Some(flat)).unwrap();
            t.set_io_pin_shape(pin, None, flat).unwrap();
        }

        #[test]
        fn delete_row_tombstones() {
            let mut db = Db::new();
            let mut t = db.begin();
            let r0 = t.add_row("r0", "core", pt(0, 0), Orient::N, 10, pt(100, 0));
            let r1 = t.add_row("r1", "core", pt(0, 100), Orient::FS, 10, pt(100, 0));
            let col = t.add_row("c0", "core", pt(5, 0), Orient::N, 4, pt(0, 100));
            let k = t
                .add_track(LayerId::new(1), TrackDir::X, 50, 20, 100)
                .unwrap();
            let _ = t.commit("rows");
            let mut t = db.begin();
            t.delete_row(r0).unwrap();
            t.delete_track(k).unwrap();
            assert_eq!(t.delete_row(r0), Err(DbError::Dead(ObjRef::Row(r0))));
            assert_eq!(t.delete_track(k), Err(DbError::Dead(ObjRef::Track(k))));
            let far = RowId::new(9);
            assert_eq!(
                t.delete_row(far),
                Err(DbError::OutOfRange(ObjRef::Row(far)))
            );
            let _ = t.commit("delete");
            let d = db.snapshot().design;
            assert_eq!((r0.raw(), r1.raw(), col.raw()), (0, 1, 2));
            assert_eq!(d.rows.len(), 3);
            assert!(!d.rows.is_alive(r0) && d.rows.is_alive(r1) && d.rows.is_alive(col));
            assert_eq!(d.rows.step.get(col.raw()).x, 0);
            assert_eq!(d.tracks.len(), 1);
            assert!(!d.tracks.is_alive(k));
            // The next row gets a new ID.
            let mut t = db.begin();
            assert_eq!(
                t.add_row("r2", "core", pt(0, 0), Orient::N, 1, pt(1, 0)),
                RowId::new(3)
            );
            assert_eq!(
                t.add_track(LayerId::new(1), TrackDir::Y, 0, 1, 1).unwrap(),
                TrackId::new(1)
            );
        }

        #[test]
        fn dirty_floorplan_flag() {
            let mut db = Db::new();
            let (_, [a, ..]) = with_ports(&mut db);
            let r = Rect::new(pt(0, 0), pt(1, 1));
            let flag = |db: &mut Db, f: &dyn Fn(&mut crate::txn::Txn<'_>)| {
                let mut t = db.begin();
                f(&mut t);
                t.commit("g").dirty.floorplan
            };
            assert!(!flag(&mut db, &|t| {
                t.add_module("m");
            }));
            assert!(flag(&mut db, &|t| t.set_die(Some(r)).unwrap()));
            assert!(flag(&mut db, &|t| {
                t.add_row("r", "core", pt(0, 0), Orient::N, 1, pt(1, 0));
            }));
            assert!(flag(&mut db, &|t| t.delete_row(RowId::new(0)).unwrap()));
            assert!(flag(&mut db, &|t| {
                t.add_track(LayerId::new(0), TrackDir::X, 0, 1, 1).unwrap();
            }));
            assert!(flag(&mut db, &|t| t.delete_track(TrackId::new(0)).unwrap()));
            assert!(flag(&mut db, &|t| {
                t.add_io_pin(a).unwrap();
            }));
            assert!(flag(&mut db, &|t| t
                .set_io_pin_shape(IoPinId::new(0), None, r)
                .unwrap()));
            assert!(flag(&mut db, &|t| t
                .place_io_pin(IoPinId::new(0), pt(1, 1), Orient::N, PlaceStatus::Placed)
                .unwrap()));
            assert!(flag(&mut db, &|t| t
                .delete_io_pin(IoPinId::new(0))
                .unwrap()));
            // A port without I/O pins is not a floorplan change.
            assert!(!flag(&mut db, &|t| t.delete_port(a).unwrap()));
            // A port with one is.
            let (mut db2, a2) = {
                let mut d = Db::new();
                let (_, [a2, ..]) = with_ports(&mut d);
                (d, a2)
            };
            assert!(flag(&mut db2, &|t| {
                t.add_io_pin(a2).unwrap();
            }));
            assert!(flag(&mut db2, &|t| t.delete_port(a2).unwrap()));
        }

        #[test]
        fn undo_restores_floorplan() {
            let mut db = Db::new();
            let (_, [a, ..]) = with_ports(&mut db);
            let before = db.snapshot().design;
            let mut t = db.begin();
            t.set_die(Some(Rect::new(pt(0, 0), pt(100, 100)))).unwrap();
            t.add_row("r", "core", pt(0, 0), Orient::N, 5, pt(10, 0));
            t.add_track(LayerId::new(2), TrackDir::Y, 3, 4, 5).unwrap();
            let p = t.add_io_pin(a).unwrap();
            t.place_io_pin(p, pt(0, 50), Orient::W, PlaceStatus::Fixed)
                .unwrap();
            let _ = t.commit("floorplan");
            let after = db.snapshot().design;
            assert!(!before.content_eq(&after));
            db.undo().unwrap();
            let undone = db.snapshot().design;
            assert!(before.content_eq(&undone));
            assert_eq!(undone.die, None);
            assert!(
                undone.rows.is_empty() && undone.tracks.is_empty() && undone.io_pins.is_empty()
            );
            db.redo().unwrap();
            assert!(after.content_eq(&db.snapshot().design));
        }

        #[test]
        fn delete_port_kills_io_pins() {
            let mut db = Db::new();
            let (_, [a, y, _]) = with_ports(&mut db);
            let mut t = db.begin();
            let pa = t.add_io_pin(a).unwrap();
            let pa2 = t.add_io_pin(a).unwrap();
            let py = t.add_io_pin(y).unwrap();
            let _ = t.commit("pins");
            let before = db.snapshot().design;
            let mut t = db.begin();
            t.delete_port(a).unwrap();
            assert!(matches!(
                t.ops.last(),
                Some(Op::DeletePort { io_pins, .. }) if *io_pins == vec![pa, pa2]
            ));
            let _ = t.commit("delete");
            let d = db.snapshot().design;
            assert!(!d.io_pins.is_alive(pa) && !d.io_pins.is_alive(pa2));
            assert!(d.io_pins.is_alive(py));
            assert_eq!(d.io_pins_of(a), Vec::<IoPinId>::new());
            assert_eq!(d.io_pins_of(y), vec![py]);
            db.undo().unwrap();
            let undone = db.snapshot().design;
            assert!(before.content_eq(&undone));
            assert_eq!(undone.io_pins_of(a), vec![pa, pa2]);
        }

        #[test]
        fn set_top_blocked_by_io_pins() {
            let mut db = Db::new();
            let (top, [a, ..]) = with_ports(&mut db);
            let sub = ModuleId::new(1);
            let mut t = db.begin();
            let p = t.add_io_pin(a).unwrap();
            let e = t.set_top(Some(sub)).unwrap_err();
            assert_eq!(e.to_string(), "iopin#0 sits on a port of another module");
            assert_eq!(code(e), DB0009);
            let e = t.set_top(None).unwrap_err();
            assert_eq!(code(e), DB0009);
            // The failed calls changed nothing.
            assert_eq!(t.design().top, Some(top));
            t.set_top(Some(top)).unwrap();
            t.delete_io_pin(p).unwrap();
            t.set_top(Some(sub)).unwrap();
            assert_eq!(t.design().top, Some(sub));
        }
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
