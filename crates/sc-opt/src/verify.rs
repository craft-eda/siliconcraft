//! The independent self-check of an edit.
//!
//! The inputs are the transaction after the edit (its operation log and its design) and the
//! index of the snapshot before it ([`Hier`]). No plan is read, so a bug in a builder cannot
//! hide itself. The checks:
//!
//! - (a) The log has operations of nine kinds only: `AddInst`, `AddNet`, `AddPin`, `Connect`,
//!   `SetMaster`, `Place`, `SetInstOrigin` of a new instance, and for a punched port `AddPort`
//!   and `ConnectPort`. Any other kind, and a bulk transaction (whose log is unknown),
//!   fails. The changed pins, new instances and new nets come from the log; the design is not
//!   scanned.
//! - (b) Every new instance is a buffer by function with its input and output pin connected,
//!   and the parent module of every net a pin of it connects to is the instance's module. The
//!   same module rule holds for every pin that a `Connect` operation touched.
//! - (c) The invariant is stated by the old driver. For every pre-existing pin that moved and
//!   for every pre-existing net whose driver changed, the walk from its net now towards the
//!   driver passes through new buffers only, every net on the walk has exactly one driver, and
//!   the walk ends at a driver that the old net had. A moved driver pin must be the only driver
//!   of its new net, and a new net. The walk is bounded by the number of new buffers plus one.
//! - (d) Every new buffer reaches at least one terminal that is not a dangling buffer.
//! - (f) A punched port (`AddPort` with its `ConnectPort` and the `AddPin` on the one instance
//!   of the module) is a scalar port of a module that is not the top and has one instance; it
//!   is bound once, to a new net of the module. An output port is bound to a net that a new
//!   buffer drives, and the pin of the instance is the only driver of a new net of the parent
//!   module. An input port is the only driver of its new net, and the pin of the instance is
//!   a load of a new net of the parent module, which something else drives. A pin that moves
//!   to the new net of the parent (or of an input port) must have had, once the module output
//!   pins on the way are followed down through their ports, the driver that the walk from the
//!   new port reaches (check (c)); the walk crosses an input port to the net of its pin. No old
//!   port is bound again, and no old instance gets any other pin.
//! - (g) A swap is two pre-existing pins of one leaf instance that trade their nets (each now
//!   on the net the other had), the instance keeps its cell, both nets are in the module of the
//!   instance and the Liberty function of the cell is symmetric in the two pins
//!   ([`crate::swap::commutative`]). The drivers of the two nets are not touched by it, so the
//!   walks of (c) leave the pair out; any other pin that moved is checked as before.
//! - (h) A moved port is an output port of the top module that was bound to a net and is now
//!   bound to a new net (it is a sink, so the walk from its new net follows check (c)); it keeps
//!   its name and direction, and no other port is bound again.
//! - (e) A resize keeps the pin names and directions, the function of every pin, the
//!   three-state condition of every pin and the sequential behaviour of the cell.
//!
//! The cost is the log and the walks, plus the pin list of every pre-existing net that the
//! edit touched (each is read once).

use std::collections::{BTreeMap, BTreeSet, HashMap};

use craft_api::diag::Diagnostic;
use craft_core::id::{InstId, ModuleId, NameId, NetId, PinId, PortId};
use craft_db::library::Master;
use craft_db::{Design, MasterRef, Op, PinRole, PortDir, Txn};

use crate::codes::SELF_CHECK;
use crate::edit::buffer_pins;
use crate::segment::Hier;

/// What a passed check saw.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Verified {
    /// New buffers.
    pub buffers: usize,
    /// Pre-existing pins that moved to another net.
    pub moved: usize,
    /// Instances that changed their cell.
    pub resized: usize,
    /// Pairs of input pins of one cell that traded their nets.
    pub swapped: usize,
}

/// A failure of check `check` (a letter), with the reason.
#[allow(
    clippy::needless_pass_by_value,
    reason = "callers hand over a built message"
)]
fn fail(check: &str, why: String) -> Diagnostic {
    Diagnostic::new(
        SELF_CHECK,
        format!("self-check ({check}) of the buffer edit failed: {why}"),
    )
    .with_payload(serde_json::json!({ "check": check }))
}

/// A driver of a net.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Drv {
    Pin(PinId),
    Port(PortId),
}

/// A port added: module, name, bit and direction.
type NewPort = (ModuleId, NameId, Option<i32>, PortDir);

/// The edit as the log tells it.
#[derive(Default)]
struct Log {
    new_insts: BTreeMap<InstId, ModuleId>,
    new_nets: BTreeMap<NetId, ModuleId>,
    new_pins: BTreeSet<PinId>,
    /// Every pin a `Connect` touched.
    touched: BTreeSet<PinId>,
    /// For a pre-existing pin that was connected again: the net it had before the edit.
    old_net: BTreeMap<PinId, Option<NetId>>,
    /// For a pre-existing instance whose master changed: the master it had before.
    old_master: BTreeMap<InstId, MasterRef>,
    /// The ports added: module, name, bit and direction.
    new_ports: BTreeMap<PortId, NewPort>,
    /// The net each new port was bound to.
    port_net: BTreeMap<PortId, NetId>,
    /// The pre-existing ports bound again: the net each had before the edit and the net it has
    /// now.
    moved_ports: BTreeMap<PortId, (Option<NetId>, Option<NetId>)>,
    /// The pins added to existing instances: instance, port name and bit.
    ext_pins: BTreeMap<PinId, (InstId, NameId, Option<i32>)>,
    /// The new port that each of those pins stands for, once checked.
    punch_pins: BTreeMap<PinId, PortId>,
    /// The nets whose stored parasitics the database dropped, in order.
    dropped: Vec<NetId>,
    /// The nets a `Connect` joined or left.
    joined: BTreeSet<NetId>,
    /// The instances whose cell or place changed: the database drops the networks of the nets
    /// on their pins.
    moved_insts: BTreeSet<InstId>,
}

/// The variant name of an operation, for a message.
fn op_name(op: &Op) -> String {
    let text = format!("{op:?}");
    text.split([' ', '(', '{']).next().unwrap_or("").to_owned()
}

fn read_log(ops: &[Op]) -> Result<Log, Diagnostic> {
    let mut log = Log::default();
    for op in ops {
        match op {
            Op::AddInst { id, parent, .. } => {
                log.new_insts.insert(*id, *parent);
            }
            Op::AddNet { id, parent, .. } => {
                log.new_nets.insert(*id, *parent);
            }
            Op::AddPin {
                id,
                inst,
                port,
                bit,
            } => {
                if !log.new_insts.contains_key(inst) {
                    // Allowed for the pin of a punched port; checked with the design.
                    log.ext_pins.insert(*id, (*inst, *port, *bit));
                }
                log.new_pins.insert(*id);
            }
            Op::AddPort {
                module,
                name,
                bit,
                dir,
                id,
            } => {
                log.new_ports.insert(*id, (*module, *name, *bit, *dir));
            }
            Op::ConnectPort { port, net, prev } => {
                log.joined.extend(net.iter().chain(prev.iter()));
                if !log.new_ports.contains_key(port) {
                    log.moved_ports
                        .entry(*port)
                        .and_modify(|m| m.1 = *net)
                        .or_insert((*prev, *net));
                    continue;
                }
                if prev.is_some() {
                    return Err(fail("a", format!("the new port {port} was bound again")));
                }
                let Some(net) = net else {
                    return Err(fail("a", format!("the new port {port} was unbound")));
                };
                if log.port_net.insert(*port, *net).is_some() {
                    return Err(fail("a", format!("the new port {port} was bound twice")));
                }
            }
            Op::DropParasitics { net } => log.dropped.push(*net),
            Op::Connect { pin, prev, net, .. } => {
                log.joined.extend(net.iter().chain(prev.iter()));
                log.touched.insert(*pin);
                if !log.new_pins.contains(pin) {
                    log.old_net.entry(*pin).or_insert(*prev);
                }
            }
            Op::SetMaster { inst, prev, .. } => {
                log.moved_insts.insert(*inst);
                if !log.new_insts.contains_key(inst) {
                    log.old_master.entry(*inst).or_insert(*prev);
                }
            }
            Op::Place { inst, .. } => {
                log.moved_insts.insert(*inst);
            }
            Op::SetInstOrigin { inst, .. } => {
                if !log.new_insts.contains_key(inst) {
                    return Err(fail(
                        "a",
                        format!("the origin of the existing instance {inst} was changed"),
                    ));
                }
            }
            Op::SetInstKeep { inst, .. } => {
                if !log.new_insts.contains_key(inst) {
                    return Err(fail(
                        "a",
                        format!("the keep flag of the existing instance {inst} was changed"),
                    ));
                }
            }
            other => {
                return Err(fail(
                    "a",
                    format!(
                        "operation `{}` is not allowed in a buffer edit (allowed: AddInst, \
                         AddNet, AddPin, Connect, SetMaster, Place, AddPort, ConnectPort, \
                         SetInstOrigin of a new instance, DropParasitics of a net the edit \
                         touches)",
                        op_name(other)
                    ),
                ));
            }
        }
    }
    Ok(log)
}

/// The database drops the stored parasitics of a net when the net changes: a pin joins or leaves
/// it, or an instance on it changes its cell or place. A drop on any other net is no part of a
/// buffer edit.
fn check_drops(log: &Log, after: &Design) -> Result<(), Diagnostic> {
    if log.dropped.is_empty() {
        return Ok(());
    }
    let mut allowed: BTreeSet<NetId> = log.joined.clone();
    allowed.extend(log.new_nets.keys().copied());
    for &inst in &log.moved_insts {
        for pin in after.pins_of(inst) {
            allowed.extend(*after.pins.net.get(pin.raw()));
        }
    }
    match log.dropped.iter().find(|n| !allowed.contains(n)) {
        None => Ok(()),
        Some(net) => Err(fail(
            "a",
            format!(
                "operation `DropParasitics` on net {net}, which the edit does not touch, is not \
                 allowed in a buffer edit"
            ),
        )),
    }
}

/// The pairs of input pins that traded their nets (check g): removed from the log, so that the
/// walks of the other checks see the pins that moved to a new buffer only.
fn take_swaps(
    log: &mut Log,
    after: &Design,
    libs: &craft_db::LibSet,
    txn: &Txn<'_>,
) -> Result<usize, Diagnostic> {
    type Moved = (PinId, Option<NetId>, Option<NetId>);
    let mut by_inst: BTreeMap<InstId, Vec<Moved>> = BTreeMap::new();
    for (&pin, &old) in &log.old_net {
        let now = *after.pins.net.get(pin.raw());
        if now != old && !log.new_pins.contains(&pin) {
            by_inst
                .entry(*after.pins.inst.get(pin.raw()))
                .or_default()
                .push((pin, old, now));
        }
    }
    let mut taken: Vec<PinId> = Vec::new();
    for (inst, pins) in &by_inst {
        let label = || after.inst_name(inst).into_owned();
        for (i, &(a, old_a, new_a)) in pins.iter().enumerate() {
            if taken.contains(&a) {
                continue;
            }
            let partner = pins.iter().skip(i + 1).find(|&&(b, old_b, new_b)| {
                !taken.contains(&b)
                    && old_a.is_some()
                    && new_a.is_some()
                    && old_a == new_b
                    && old_b == new_a
            });
            let Some(&(b, ..)) = partner else {
                continue;
            };
            let MasterRef::LibCell(cell) = *after.insts.master.get(inst.raw()) else {
                continue;
            };
            if log.old_master.contains_key(inst) || log.new_insts.contains_key(inst) {
                return Err(fail(
                    "g",
                    format!(
                        "the cell of `{}` changed in the edit that swaps its pins",
                        label()
                    ),
                ));
            }
            let master = libs.master(cell);
            let index = |p: PinId| {
                let name = txn.name(*after.pins.port.get(p.raw()));
                master
                    .pins
                    .iter()
                    .position(|mp| mp.name == name)
                    .and_then(|k| u16::try_from(k).ok())
            };
            let (Some(ia), Some(ib)) = (index(a), index(b)) else {
                return Err(fail(
                    "g",
                    format!("a swapped pin of `{}` is no pin of its cell", label()),
                ));
            };
            if !crate::swap::commutative(libs, cell, ia, ib) {
                return Err(fail(
                    "g",
                    format!(
                        "pins `{}` and `{}` of `{}` ({}) trade their nets but the function of \
                         the cell is not symmetric in them",
                        txn.name(*after.pins.port.get(a.raw())),
                        txn.name(*after.pins.port.get(b.raw())),
                        label(),
                        master.name
                    ),
                ));
            }
            let module = *after.insts.parent.get(inst.raw());
            for n in [new_a, old_a].into_iter().flatten() {
                if *after.nets.parent.get(n.raw()) != module {
                    return Err(fail(
                        "g",
                        format!("a swap of the pins of `{}` crosses a module", label()),
                    ));
                }
            }
            taken.push(a);
            taken.push(b);
        }
    }
    for p in &taken {
        log.touched.remove(p);
        log.old_net.remove(p);
    }
    Ok(taken.len() / 2)
}

/// The checker for one edit.
struct Check<'t, 'a, 'x> {
    hier: &'t Hier<'a>,
    txn: &'t Txn<'x>,
    after: &'t Design,
    log: Log,
    /// The touched pins by their final net.
    by_net: BTreeMap<NetId, Vec<PinId>>,
    /// The punched ports by the new net each binds.
    ports_by_new_net: HashMap<NetId, Vec<PortId>>,
    /// Reverse lookup from a punched port to its added instance pin.
    pin_of_port: HashMap<PortId, PinId>,
    drivers: HashMap<NetId, Vec<Drv>>,
    ends: HashMap<NetId, Drv>,
    /// The number of drivers of a net in the snapshot, by net.
    before_drivers: HashMap<NetId, usize>,
}

impl<'a> Check<'_, 'a, '_> {
    fn pin_label(&self, pin: PinId) -> String {
        let a = self.after;
        let inst = *a.pins.inst.get(pin.raw());
        craft_core::hier_name::object_parts(
            &a.inst_name(inst),
            self.txn.name(*a.pins.port.get(pin.raw())),
        )
        .concat()
    }

    fn net_label(&self, net: NetId) -> String {
        let a = self.after;
        craft_core::hier_name::object_parts(
            self.txn
                .name(*a.modules.name.get(a.nets.parent.get(net.raw()).raw())),
            &a.net_name(net),
        )
        .concat()
    }

    fn net_of(&self, pin: PinId) -> Option<NetId> {
        *self.after.pins.net.get(pin.raw())
    }

    fn master_of(&self, inst: InstId) -> Option<&'a Master> {
        match *self.after.insts.master.get(inst.raw()) {
            MasterRef::LibCell(c) => Some(self.hier.libs.master(c)),
            MasterRef::Module(_) => None,
        }
    }

    /// The input and output pin of the new buffer `inst`.
    fn buffer_io(&self, inst: InstId) -> Option<(PinId, PinId)> {
        let (input, output) = buffer_pins(self.master_of(inst)?)?;
        let (mut pi, mut po) = (None, None);
        for p in self.after.pins_of(inst) {
            let name = self.txn.name(*self.after.pins.port.get(p.raw()));
            if name == input {
                pi = Some(p);
            } else if name == output {
                po = Some(p);
            }
        }
        Some((pi?, po?))
    }

    /// Whether `pin` drives its net: `Some(true)` for an output, `Some(false)` for an input,
    /// `None` when it is neither.
    fn drives(&self, pin: PinId) -> Option<bool> {
        if let Some(q) = self.log.punch_pins.get(&pin) {
            return Some(
                PinRole::of_instance_port(*self.after.ports.dir.get(q.raw())) == PinRole::Driver,
            );
        }
        self.hier.pin_drives(self.after, pin)
    }

    /// The live pins and ports on `net` after the edit.
    fn members(&self, net: NetId) -> (Vec<PinId>, Vec<PortId>) {
        let mut pins = Vec::new();
        let mut ports: Vec<PortId> = Vec::new();
        if self.log.new_nets.contains_key(&net) {
            pins.extend(self.by_net.get(&net).into_iter().flatten().copied());
            ports.extend(
                self.ports_by_new_net
                    .get(&net)
                    .into_iter()
                    .flatten()
                    .copied(),
            );
        } else {
            ports.extend(
                self.hier
                    .ports_of(net)
                    .iter()
                    .copied()
                    .filter(|q| self.log.moved_ports.get(q).is_none_or(|m| m.1 == Some(net))),
            );
            for &p in self.hier.pins_of(net) {
                if self.net_of(p) == Some(net) {
                    pins.push(p);
                }
            }
            for &p in self.by_net.get(&net).into_iter().flatten() {
                let was_here =
                    !self.log.new_pins.contains(&p) && self.log.old_net.get(&p) == Some(&Some(net));
                if !was_here {
                    pins.push(p);
                }
            }
        }
        (pins, ports)
    }

    /// The drivers of `net` after the edit, in a stable order.
    fn drivers_of(&mut self, net: NetId) -> Result<Vec<Drv>, Diagnostic> {
        if let Some(d) = self.drivers.get(&net) {
            return Ok(d.clone());
        }
        let (pins, ports) = self.members(net);
        let mut out = Vec::new();
        for p in pins {
            match self.drives(p) {
                Some(true) => out.push(Drv::Pin(p)),
                Some(false) => {}
                None => {
                    return Err(fail(
                        "c",
                        format!(
                            "pin {} on net {} has no known direction or is bidirectional",
                            self.pin_label(p),
                            self.net_label(net)
                        ),
                    ));
                }
            }
        }
        for q in ports {
            match PinRole::of_top_port(*self.after.ports.dir.get(q.raw())) {
                PinRole::Driver => out.push(Drv::Port(q)),
                PinRole::Sink => {}
                PinRole::DriverIfAlone | PinRole::Unknown => {
                    return Err(fail(
                        "c",
                        format!("net {} has a bidirectional port", self.net_label(net)),
                    ));
                }
            }
        }
        out.sort_by_key(|d| match d {
            Drv::Pin(p) => (0, p.raw()),
            Drv::Port(q) => (1, q.raw()),
        });
        self.drivers.insert(net, out.clone());
        Ok(out)
    }

    /// The net a driver was on before the edit.
    fn net_before(&self, d: Drv) -> Option<NetId> {
        match d {
            Drv::Pin(p) => match self.log.old_net.get(&p) {
                Some(old) => *old,
                None => *self.hier.design.pins.net.get(p.raw()),
            },
            Drv::Port(q) => self.hier.design.ports.net_of(q),
        }
    }

    /// The driver at the end of the walk from `start`: new buffers are passed, anything else
    /// ends it. Every net on the walk has exactly one driver.
    fn end_driver(&mut self, start: NetId) -> Result<Drv, Diagnostic> {
        if let Some(d) = self.ends.get(&start) {
            return Ok(*d);
        }
        let bound = self.log.new_insts.len() + self.log.new_ports.len() + 1;
        let mut cur = start;
        let mut visited = Vec::new();
        for _ in 0..=bound {
            if let Some(&cached) = self.ends.get(&cur) {
                for n in visited {
                    self.ends.insert(n, cached);
                }
                return Ok(cached);
            }
            visited.push(cur);
            let ds = self.drivers_of(cur)?;
            let [d] = ds.as_slice() else {
                return Err(fail(
                    "c",
                    format!(
                        "net {} has {} drivers on the way from net {}",
                        self.net_label(cur),
                        ds.len(),
                        self.net_label(start)
                    ),
                ));
            };
            match *d {
                // The pin of a punched port: the walk goes on at the net of the port.
                Drv::Pin(p) if self.log.punch_pins.contains_key(&p) => {
                    let q = self.log.punch_pins[&p];
                    let Some(&next) = self.log.port_net.get(&q) else {
                        return Err(fail(
                            "f",
                            format!("the punched port of pin {} is not bound", self.pin_label(p)),
                        ));
                    };
                    cur = next;
                }
                // A punched input port: the walk goes on at the net its pin is on.
                Drv::Port(q) if self.log.new_ports.contains_key(&q) => {
                    let Some(&p) = self.pin_of_port.get(&q) else {
                        return Err(fail("f", "a punched input port has no pin".to_owned()));
                    };
                    let Some(next) = self.net_of(p) else {
                        return Err(fail(
                            "f",
                            format!("the pin {} of a punched port has no net", self.pin_label(p)),
                        ));
                    };
                    cur = next;
                }
                Drv::Pin(p) if self.log.new_pins.contains(&p) => {
                    let inst = *self.after.pins.inst.get(p.raw());
                    let Some((pi, _)) = self.buffer_io(inst) else {
                        return Err(fail(
                            "c",
                            format!("driver {} is not a buffer output", self.pin_label(p)),
                        ));
                    };
                    let Some(next) = self.net_of(pi) else {
                        return Err(fail(
                            "c",
                            format!("input of buffer {} is not connected", self.pin_label(pi)),
                        ));
                    };
                    cur = next;
                }
                end => {
                    for n in visited {
                        self.ends.insert(n, end);
                    }
                    return Ok(end);
                }
            }
        }
        Err(fail(
            "c",
            format!(
                "the walk from net {} passes more than {bound} buffers: a loop of buffers",
                self.net_label(start)
            ),
        ))
    }

    /// The drivers of `net` in the snapshot.
    fn snap_drivers(&self, net: NetId) -> Vec<Drv> {
        let d = self.hier.design;
        let mut out: Vec<Drv> = self
            .hier
            .pins_of(net)
            .iter()
            .filter(|&&p| self.hier.pin_drives(d, p) != Some(false))
            .map(|&p| Drv::Pin(p))
            .collect();
        out.extend(
            self.hier
                .ports_of(net)
                .iter()
                .filter(|q| *d.ports.dir.get(q.raw()) != PortDir::Output)
                .map(|&q| Drv::Port(q)),
        );
        out
    }

    /// The cell pin or top input port that drives, from `d`: a pin of a module instance is
    /// followed into the module, through its port, to what drives the net of the port, and an
    /// input port of a module up through its instance to what drives the net of the pin.
    /// Pre-existing drivers only.
    fn flat(&self, d: Drv) -> Result<Drv, Diagnostic> {
        let snap = self.hier.design;
        let mut cur = d;
        for _ in 0..=snap.modules.len() {
            if let Drv::Port(q) = cur {
                let Some(pin) = self.hier.pin_of_port(snap, q) else {
                    return Ok(cur);
                };
                let Some(n) = *snap.pins.net.get(pin.raw()) else {
                    return Err(fail(
                        "c",
                        format!(
                            "the pin {} of an input port has no net",
                            self.pin_label(pin)
                        ),
                    ));
                };
                let ds = self.snap_drivers(n);
                let [one] = ds.as_slice() else {
                    return Err(fail(
                        "c",
                        format!(
                            "net {} above an input port has {} drivers, not one",
                            self.net_label(n),
                            ds.len()
                        ),
                    ));
                };
                cur = *one;
                continue;
            }
            let Drv::Pin(p) = cur else {
                return Ok(cur);
            };
            let Some(q) = self.hier.port_of_pin(snap, p) else {
                return Ok(cur);
            };
            let Some(n) = snap.ports.net_of(q) else {
                return Err(fail(
                    "c",
                    format!(
                        "the port of pin {} is not bound inside its module",
                        self.pin_label(p)
                    ),
                ));
            };
            let ds = self.snap_drivers(n);
            let [one] = ds.as_slice() else {
                return Err(fail(
                    "c",
                    format!(
                        "net {} inside the module of pin {} has {} drivers, not one",
                        self.net_label(n),
                        self.pin_label(p),
                        ds.len()
                    ),
                ));
            };
            cur = *one;
        }
        Err(fail(
            "c",
            "the walk down the hierarchy does not end".to_owned(),
        ))
    }

    /// The number of drivers that `net` had in the snapshot.
    fn snapshot_drivers(&mut self, net: NetId) -> usize {
        if let Some(&n) = self.before_drivers.get(&net) {
            return n;
        }
        let d = self.hier.design;
        let pins = self
            .hier
            .pins_of(net)
            .iter()
            .filter(|&&p| self.hier.pin_drives(d, p) != Some(false))
            .count();
        let ports = self
            .hier
            .ports_of(net)
            .iter()
            .filter(|q| *d.ports.dir.get(q.raw()) != PortDir::Output)
            .count();
        self.before_drivers.insert(net, pins + ports);
        pins + ports
    }

    /// `start` must be driven only by the driver that `old` had.
    fn expect_old_driver(
        &mut self,
        start: NetId,
        old: NetId,
        what: &str,
    ) -> Result<(), Diagnostic> {
        let end = self.end_driver(start)?;
        if self.net_before(end) == Some(old) {
            let n = self.snapshot_drivers(old);
            if n != 1 {
                return Err(fail(
                    "c",
                    format!(
                        "{what}: the old net {} had {n} drivers, not one",
                        self.net_label(old)
                    ),
                ));
            }
            return Ok(());
        }
        // With a punched port the walk may have left the module: both drivers are followed
        // down through the module output pins to the cell or port that drives.
        if !self.log.new_ports.is_empty() {
            let old_ds = self.snap_drivers(old);
            if let [one] = old_ds.as_slice()
                && self.flat(*one)? == self.flat(end)?
            {
                return Ok(());
            }
        }
        let who = match end {
            Drv::Pin(p) => format!("pin {}", self.pin_label(p)),
            Drv::Port(q) => format!(
                "port {}",
                self.txn.name(*self.after.ports.name.get(q.raw()))
            ),
        };
        Err(fail(
            "c",
            format!(
                "{what}: net {} is now driven by {who}, which was not on its old net {}",
                self.net_label(start),
                self.net_label(old)
            ),
        ))
    }
}

impl Check<'_, '_, '_> {
    /// The pins added to existing instances belong to new ports, and every new port is a
    /// punched port of the right shape (check (f)).
    #[allow(clippy::too_many_lines, reason = "one pass over the new ports")]
    fn check_punches(&mut self) -> Result<(), Diagnostic> {
        let after = self.after;
        let mut port_by_key: HashMap<(ModuleId, NameId, Option<i32>), PortId> =
            HashMap::with_capacity(self.log.new_ports.len());
        for (&q, &(m, n, b, _)) in &self.log.new_ports {
            port_by_key.entry((m, n, b)).or_insert(q);
        }
        let ext: Vec<(PinId, InstId, NameId, Option<i32>)> = self
            .log
            .ext_pins
            .iter()
            .map(|(&p, &(i, n, b))| (p, i, n, b))
            .collect();
        for (pin, inst, name, bit) in ext {
            let label = after.inst_name(inst).into_owned();
            let MasterRef::Module(sub) = *after.insts.master.get(inst.raw()) else {
                return Err(fail(
                    "a",
                    format!("a pin was added to the existing instance `{label}`, a library cell"),
                ));
            };
            let Some(&q) = port_by_key.get(&(sub, name, bit)) else {
                return Err(fail(
                    "a",
                    format!(
                        "a pin was added to the existing instance `{label}` that no new port \
                         of its module stands for"
                    ),
                ));
            };
            if self.pin_of_port.contains_key(&q) {
                return Err(fail(
                    "f",
                    format!("the new port {q} got a second pin on instance `{label}`"),
                ));
            }
            self.log.punch_pins.insert(pin, q);
            self.pin_of_port.insert(q, pin);
        }
        let ports: Vec<(PortId, NewPort)> =
            self.log.new_ports.iter().map(|(&q, &v)| (q, v)).collect();
        // How many ports, nets and instances of each module have the name of a new port: one
        // pass over the tables, not one per port.
        let want: BTreeSet<(ModuleId, NameId)> =
            ports.iter().map(|(_, (m, n, _, _))| (*m, *n)).collect();
        let mut uses: BTreeMap<(ModuleId, NameId), [u32; 3]> = BTreeMap::new();
        for p in 0..after.ports.len() {
            if after.ports.is_alive(PortId::new(p)) {
                let key = (*after.ports.module.get(p), *after.ports.name.get(p));
                if want.contains(&key) {
                    uses.entry(key).or_default()[0] += 1;
                }
            }
        }
        for n in 0..after.nets.len() {
            if after.nets.is_alive(NetId::new(n)) {
                let key = (*after.nets.parent.get(n), after.net_local_id(n));
                if want.contains(&key) {
                    uses.entry(key).or_default()[1] += 1;
                }
            }
        }
        for i in 0..after.insts.len() {
            if after.insts.is_alive(InstId::new(i)) {
                let key = (*after.insts.parent.get(i), after.inst_local_id(i));
                if want.contains(&key) {
                    uses.entry(key).or_default()[2] += 1;
                }
            }
        }
        for (q, (module, name, bit, dir)) in ports {
            let pname = self.txn.name(name).to_owned();
            let mname = self
                .txn
                .name(*after.modules.name.get(module.raw()))
                .to_owned();
            let what = format!("punched port `{pname}` of module `{mname}`");
            if dir == PortDir::Inout || bit.is_some() {
                return Err(fail("f", format!("{what} is not a scalar input or output")));
            }
            let Some(inst) = self.hier.parent_inst(module) else {
                return Err(fail(
                    "f",
                    format!("{what}: the module is the top or has no instance"),
                ));
            };
            let Some(&m) = self.log.port_net.get(&q) else {
                return Err(fail("f", format!("{what} is not bound")));
            };
            if !self.log.new_nets.contains_key(&m) || *after.nets.parent.get(m.raw()) != module {
                return Err(fail(
                    "f",
                    format!("{what} is not bound to a new net of its module"),
                ));
            }
            let Some(&pin) = self.pin_of_port.get(&q) else {
                return Err(fail("f", format!("{what} has no pin on its instance")));
            };
            if *after.pins.inst.get(pin.raw()) != inst {
                return Err(fail(
                    "f",
                    format!("{what}: the pin is not on the one instance of the module"),
                ));
            }
            // The name is free: no other port of the module (of any bit), no other net, no
            // instance, and no other pin of the instance has it.
            let taken = |kind: &str| {
                fail(
                    "f",
                    format!("{what}: the name is already used by another {kind}"),
                )
            };
            let [n_ports, n_nets, n_insts] = uses.get(&(module, name)).copied().unwrap_or([0; 3]);
            if n_ports > 1 {
                return Err(taken("port of the module"));
            }
            if n_nets > 1 {
                return Err(taken("net of the module"));
            }
            if n_insts > 0 {
                return Err(taken("instance of the module"));
            }
            if after
                .pins_of(inst)
                .into_iter()
                .any(|p| p != pin && *after.pins.port.get(p.raw()) == name)
            {
                return Err(taken("pin of the instance"));
            }
            let outer_module = *after.insts.parent.get(inst.raw());
            let Some(b) = self.net_of(pin) else {
                return Err(fail("f", format!("{what}: its pin has no net")));
            };
            if !self.log.new_nets.contains_key(&b)
                || *after.nets.parent.get(b.raw()) != outer_module
            {
                return Err(fail(
                    "f",
                    format!("{what}: its pin is not on a new net of the parent module"),
                ));
            }
            let ds = self.drivers_of(m)?;
            if dir == PortDir::Input {
                // The port drives its net; its pin reads a net of the parent that another
                // driver drives.
                if ds != [Drv::Port(q)] {
                    return Err(fail(
                        "f",
                        format!(
                            "{what}: the port is not the only driver of net {}",
                            self.net_label(m)
                        ),
                    ));
                }
                if self.drivers_of(b)?.contains(&Drv::Pin(pin)) {
                    return Err(fail(
                        "f",
                        format!("{what}: its pin drives net {}", self.net_label(b)),
                    ));
                }
                self.end_driver(m)?;
                continue;
            }
            if self.drivers_of(b)? != [Drv::Pin(pin)] {
                return Err(fail(
                    "f",
                    format!(
                        "{what}: its pin is not the only driver of net {}",
                        self.net_label(b)
                    ),
                ));
            }
            let from_buffer = matches!(
                ds.as_slice(),
                [Drv::Pin(p)] if self.log.new_pins.contains(p) && !self.log.punch_pins.contains_key(p)
            );
            if !from_buffer {
                return Err(fail(
                    "f",
                    format!(
                        "{what}: net {} is not driven by one new buffer",
                        self.net_label(m)
                    ),
                ));
            }
            // The walk from the port ends at a driver that existed; every net on it has one.
            self.end_driver(m)?;
        }
        Ok(())
    }
}

/// Checks the edit in `txn` against the snapshot indexed by `hier`. `hier` must index the design
/// that `txn` started from; only a smaller index than the transaction's design is detected.
///
/// # Errors
/// `OPT0004` for the first failed check, naming the check, the net or pin and the reason.
#[allow(
    clippy::too_many_lines,
    reason = "one function per check would split one pass"
)]
pub fn verify(hier: &Hier<'_>, txn: &Txn<'_>) -> Result<Verified, Diagnostic> {
    let Some(ops) = txn.ops() else {
        return Err(fail(
            "a",
            "the transaction is a bulk transaction: its operations are not listed".to_owned(),
        ));
    };
    let mut log = read_log(ops)?;
    let after = txn.design();
    check_drops(&log, after)?;
    let swapped = take_swaps(&mut log, after, hier.libs, txn)?;
    // An index that is larger than the design is certainly of another snapshot.
    if hier.design.generation != after.generation
        || hier.design.pins.len() > after.pins.len()
        || hier.design.nets.len() > after.nets.len()
        || hier.design.insts.len() > after.insts.len()
    {
        return Err(fail(
            "a",
            "the index is larger than the design of the transaction: another snapshot".to_owned(),
        ));
    }
    let mut by_net: BTreeMap<NetId, Vec<PinId>> = BTreeMap::new();
    for &p in &log.touched {
        if let Some(n) = *after.pins.net.get(p.raw()) {
            by_net.entry(n).or_default().push(p);
        }
    }
    let mut ports_by_new_net: HashMap<NetId, Vec<PortId>> = HashMap::new();
    for (&q, &n) in &log.port_net {
        ports_by_new_net.entry(n).or_default().push(q);
    }
    for (&q, &(_, now)) in &log.moved_ports {
        if let Some(n) = now {
            ports_by_new_net.entry(n).or_default().push(q);
        }
    }
    let mut c = Check {
        hier,
        txn,
        after,
        log,
        by_net,
        ports_by_new_net,
        pin_of_port: HashMap::new(),
        drivers: HashMap::new(),
        ends: HashMap::new(),
        before_drivers: HashMap::new(),
    };

    // (a, f) The pins added to existing instances, and the punched ports.
    c.check_punches()?;

    // (b) New instances and the module rule.
    let new_insts: Vec<(InstId, ModuleId)> =
        c.log.new_insts.iter().map(|(&i, &m)| (i, m)).collect();
    for &(inst, _) in &new_insts {
        let label = after.inst_name(inst).into_owned();
        let Some(master) = c.master_of(inst) else {
            return Err(fail(
                "b",
                format!("new instance `{label}` is not a library cell"),
            ));
        };
        if buffer_pins(master).is_none() {
            return Err(fail(
                "b",
                format!(
                    "new instance `{label}` is `{}`, which is not a plain buffer",
                    master.name
                ),
            ));
        }
        let Some((pi, po)) = c.buffer_io(inst) else {
            return Err(fail(
                "b",
                format!("new buffer `{label}` lacks its input or output pin"),
            ));
        };
        if after.pins_of(inst).len() != 2 {
            return Err(fail(
                "b",
                format!("new buffer `{label}` has pins besides input and output"),
            ));
        }
        let (Some(ni), Some(no)) = (c.net_of(pi), c.net_of(po)) else {
            return Err(fail(
                "b",
                format!("new buffer `{label}` has an unconnected pin"),
            ));
        };
        if ni == no {
            return Err(fail(
                "b",
                format!(
                    "new buffer `{label}` drives its own input net {}",
                    c.net_label(ni)
                ),
            ));
        }
    }
    for &p in &c.log.touched {
        let inst = *after.pins.inst.get(p.raw());
        let Some(net) = c.net_of(p) else {
            return Err(fail(
                "b",
                format!("pin {} is left without a net", c.pin_label(p)),
            ));
        };
        let (pm, nm) = (
            *after.insts.parent.get(inst.raw()),
            *after.nets.parent.get(net.raw()),
        );
        if pm != nm {
            return Err(fail(
                "b",
                format!(
                    "pin {} is in module `{}` but net {} is in module `{}`",
                    c.pin_label(p),
                    c.txn.name(*after.modules.name.get(pm.raw())),
                    c.net_label(net),
                    c.txn.name(*after.modules.name.get(nm.raw()))
                ),
            ));
        }
    }

    // (c) The old driver. Subjects: moved pre-existing pins, and nets whose driver changed.
    let mut changed_nets: BTreeSet<NetId> = BTreeSet::new();
    let mut moved = 0usize;
    let olds: Vec<(PinId, Option<NetId>)> = c.log.old_net.iter().map(|(&p, &o)| (p, o)).collect();
    for (pin, old) in olds {
        let new = c.net_of(pin);
        if new == old {
            continue;
        }
        moved += 1;
        let (Some(new), Some(old)) = (new, old) else {
            return Err(fail(
                "c",
                format!(
                    "pin {} was connected or disconnected, not moved",
                    c.pin_label(pin)
                ),
            ));
        };
        match c.drives(pin) {
            Some(false) => {
                let what = format!("pin {} moved", c.pin_label(pin));
                c.expect_old_driver(new, old, &what)?;
            }
            Some(true) => {
                if !c.log.new_nets.contains_key(&new) {
                    return Err(fail(
                        "c",
                        format!(
                            "driver pin {} moved to the existing net {}",
                            c.pin_label(pin),
                            c.net_label(new)
                        ),
                    ));
                }
                let ds = c.drivers_of(new)?;
                if ds != [Drv::Pin(pin)] {
                    return Err(fail(
                        "c",
                        format!(
                            "driver pin {} is not the only driver of its new net {}",
                            c.pin_label(pin),
                            c.net_label(new)
                        ),
                    ));
                }
                if !c.log.new_nets.contains_key(&old) {
                    changed_nets.insert(old);
                }
            }
            None => {
                return Err(fail(
                    "c",
                    format!(
                        "pin {} moved and has no known direction or is bidirectional",
                        c.pin_label(pin)
                    ),
                ));
            }
        }
    }
    // (h) The ports that were bound again.
    let moved_ports: Vec<_> = c.log.moved_ports.iter().map(|(&q, &m)| (q, m)).collect();
    for (q, (old, new)) in moved_ports {
        if old == new {
            continue;
        }
        let name = c.txn.name(*after.ports.name.get(q.raw())).to_owned();
        if *after.ports.dir.get(q.raw()) != PortDir::Output
            || after.top != Some(*after.ports.module.get(q.raw()))
        {
            return Err(fail(
                "h",
                format!("port `{name}` was bound again but is no output port of the top module"),
            ));
        }
        let (Some(new), Some(old)) = (new, old) else {
            return Err(fail(
                "h",
                format!("port `{name}` was bound or unbound, not moved"),
            ));
        };
        if !c.log.new_nets.contains_key(&new) {
            return Err(fail(
                "h",
                format!(
                    "port `{name}` moved to the existing net {}, not to a new net",
                    c.net_label(new)
                ),
            ));
        }
        moved += 1;
        let what = format!("port `{name}` moved");
        c.expect_old_driver(new, old, &what)?;
    }
    for &(inst, _) in &new_insts {
        if let Some((_, po)) = c.buffer_io(inst)
            && let Some(no) = c.net_of(po)
            && !c.log.new_nets.contains_key(&no)
        {
            changed_nets.insert(no);
        }
    }
    for &net in &changed_nets {
        c.expect_old_driver(net, net, "a driver was replaced")?;
    }
    // Every new net has exactly one driver, also when no moved pin reaches it.
    let new_nets: Vec<NetId> = c.log.new_nets.keys().copied().collect();
    for net in new_nets {
        let n = c.drivers_of(net)?.len();
        if n != 1 {
            return Err(fail(
                "c",
                format!("new net {} has {n} drivers", c.net_label(net)),
            ));
        }
    }

    // (d) No dangling buffer: a buffer is live when its output net has a terminal that is
    // not the input of a dead buffer.
    let mut live: BTreeSet<InstId> = BTreeSet::new();
    let ios: Vec<(InstId, PinId, PinId)> = new_insts
        .iter()
        .filter_map(|&(i, _)| c.buffer_io(i).map(|(pi, po)| (i, pi, po)))
        .collect();
    let input_of: HashMap<PinId, InstId> = ios.iter().map(|&(i, pi, _)| (pi, i)).collect();
    let mut waiters: HashMap<InstId, Vec<InstId>> = HashMap::new();
    let mut queue: Vec<InstId> = Vec::new();
    for &(inst, _, po) in &ios {
        let Some(no) = c.net_of(po) else { continue };
        let (pins, ports) = c.members(no);
        let mut reaches = false;
        let mut deps = Vec::new();
        for q in &ports {
            if *after.ports.dir.get(q.raw()) != PortDir::Output {
                continue;
            }
            // A punched port is read when its net in the parent module is.
            match c.pin_of_port.get(q) {
                Some(&pp) => {
                    if let Some(b) = c.net_of(pp) {
                        for p in c.members(b).0 {
                            if c.drives(p) == Some(false) {
                                match input_of.get(&p) {
                                    Some(&next) => deps.push(next),
                                    None => reaches = true,
                                }
                            }
                        }
                    }
                }
                None => reaches = true,
            }
        }
        for p in pins {
            if c.drives(p) == Some(false) {
                match input_of.get(&p) {
                    Some(&next) => deps.push(next),
                    None => reaches = true,
                }
            }
        }
        if reaches {
            if live.insert(inst) {
                queue.push(inst);
            }
        } else {
            for next in deps {
                waiters.entry(next).or_default().push(inst);
            }
        }
    }
    while let Some(next) = queue.pop() {
        if let Some(parents) = waiters.remove(&next) {
            for parent in parents {
                if live.insert(parent) {
                    queue.push(parent);
                }
            }
        }
    }
    if let Some(&(inst, _, _)) = ios.iter().find(|(i, _, _)| !live.contains(i)) {
        return Err(fail(
            "d",
            format!(
                "new buffer `{}` drives no terminal that is read",
                after.inst_name(inst)
            ),
        ));
    }

    // (e) Resizes.
    let mut resized = 0usize;
    let olds: Vec<(InstId, MasterRef)> = c.log.old_master.iter().map(|(&i, &m)| (i, m)).collect();
    for (inst, old) in olds {
        let now = *after.insts.master.get(inst.raw());
        if now == old {
            continue;
        }
        resized += 1;
        let label = after.inst_name(inst).into_owned();
        let (MasterRef::LibCell(a), MasterRef::LibCell(b)) = (old, now) else {
            return Err(fail("e", format!("resize of `{label}` involves a module")));
        };
        same_cell(&label, hier.libs.master(a), hier.libs.master(b))?;
    }

    Ok(Verified {
        buffers: new_insts.len(),
        moved,
        resized,
        swapped,
    })
}

/// `sc_buffer::sizes::compatible` with the reason when it fails.
pub(crate) fn same_cell(label: &str, old: &Master, new: &Master) -> Result<(), Diagnostic> {
    let err = |why: String| {
        fail(
            "e",
            format!(
                "resize of `{label}` from `{}` to `{}`: {why}",
                old.name, new.name
            ),
        )
    };
    if old.class != new.class || old.estimated || new.estimated {
        return Err(err(
            "a resize stays within the plain cells of one class (no estimated macro)".to_owned(),
        ));
    }
    if old.pins.len() != new.pins.len() {
        return Err(err(format!(
            "the pin counts differ ({} and {})",
            old.pins.len(),
            new.pins.len()
        )));
    }
    for (a, b) in old.pins.iter().zip(&new.pins) {
        if a.name != b.name || a.direction != b.direction {
            return Err(err(format!(
                "the pin maps differ at `{}` and `{}`",
                a.name, b.name
            )));
        }
        if a.function != b.function {
            return Err(err(format!("the function of pin `{}` differs", a.name)));
        }
        if a.three_state != b.three_state {
            return Err(err(format!(
                "the three-state condition of pin `{}` differs",
                a.name
            )));
        }
    }
    if old.seq != new.seq {
        return Err(err("the sequential behaviour differs".to_owned()));
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_drop_of_the_parasitics_of_a_net_the_edit_does_not_touch_is_refused() {
        let design = Design::default();
        let mut log = Log::default();
        log.joined.insert(NetId::new(1));
        log.new_nets.insert(NetId::new(2), ModuleId::new(0));
        log.dropped = vec![NetId::new(1), NetId::new(2)];
        check_drops(&log, &design).unwrap();
        log.dropped.push(NetId::new(3));
        let e = check_drops(&log, &design).unwrap_err();
        assert!(
            e.message.contains("DropParasitics") && e.message.contains("does not touch"),
            "{}",
            e.message
        );
    }
}
