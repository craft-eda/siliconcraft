//! The independent self-check of an edit.
//!
//! The inputs are the transaction after the edit (its operation log and its design) and the
//! index of the snapshot before it ([`Hier`]). No plan is read, so a bug in a builder cannot
//! hide itself. The checks:
//!
//! - (a) The log has operations of six kinds only: `AddInst`, `AddNet`, `AddPin`, `Connect`,
//!   `SetMaster` and `Place`. Any other kind, and a bulk transaction (whose log is unknown),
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
//! - (e) A resize keeps the pin names and directions, the function of every pin, the
//!   three-state condition of every pin and the sequential behaviour of the cell.
//!
//! The cost is the log and the walks, plus the pin list of every pre-existing net that the
//! edit touched (each is read once).

use std::collections::{BTreeMap, BTreeSet, HashMap};

use sc_api::diag::Diagnostic;
use sc_core::id::{InstId, ModuleId, NetId, PinId, PortId};
use sc_db::library::Master;
use sc_db::{Design, MasterRef, Op, PortDir, Txn};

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
            Op::AddPin { id, inst, .. } => {
                if !log.new_insts.contains_key(inst) {
                    return Err(fail(
                        "a",
                        format!("a pin was added to the existing instance {inst}"),
                    ));
                }
                log.new_pins.insert(*id);
            }
            Op::Connect { pin, prev, .. } => {
                log.touched.insert(*pin);
                if !log.new_pins.contains(pin) {
                    log.old_net.entry(*pin).or_insert(*prev);
                }
            }
            Op::SetMaster { inst, prev, .. } => {
                if !log.new_insts.contains_key(inst) {
                    log.old_master.entry(*inst).or_insert(*prev);
                }
            }
            Op::Place { .. } => {}
            other => {
                return Err(fail(
                    "a",
                    format!(
                        "operation `{}` is not allowed in a buffer edit (allowed: AddInst, \
                         AddNet, AddPin, Connect, SetMaster, Place)",
                        op_name(other)
                    ),
                ));
            }
        }
    }
    Ok(log)
}

/// The checker for one edit.
struct Check<'t, 'a, 'x> {
    hier: &'t Hier<'a>,
    txn: &'t Txn<'x>,
    after: &'t Design,
    log: Log,
    /// The touched pins by their final net.
    by_net: BTreeMap<NetId, Vec<PinId>>,
    drivers: HashMap<NetId, Vec<Drv>>,
    ends: HashMap<NetId, Drv>,
    /// The number of drivers of a net in the snapshot, by net.
    before_drivers: HashMap<NetId, usize>,
}

impl<'t, 'a> Check<'t, 'a, '_> {
    fn pin_label(&self, pin: PinId) -> String {
        let a = self.after;
        let inst = *a.pins.inst.get(pin.raw());
        format!(
            "{}/{}",
            self.txn.name(*a.insts.name.get(inst.raw())),
            self.txn.name(*a.pins.port.get(pin.raw()))
        )
    }

    fn net_label(&self, net: NetId) -> String {
        let a = self.after;
        format!(
            "{}/{}",
            self.txn
                .name(*a.modules.name.get(a.nets.parent.get(net.raw()).raw())),
            self.txn.name(*a.nets.name.get(net.raw()))
        )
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
        self.hier.pin_drives(self.after, pin)
    }

    /// The live pins and ports on `net` after the edit.
    fn members(&self, net: NetId) -> (Vec<PinId>, &'t [PortId]) {
        let mut pins = Vec::new();
        let mut ports: &[PortId] = &[];
        if self.log.new_nets.contains_key(&net) {
            pins.extend(self.by_net.get(&net).into_iter().flatten().copied());
        } else {
            ports = self.hier.ports_of(net);
            for &p in self.hier.net_pins.row(net.index()) {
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
        for &q in ports {
            match *self.after.ports.dir.get(q.raw()) {
                PortDir::Input => out.push(Drv::Port(q)),
                PortDir::Output => {}
                PortDir::Inout => {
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
        let bound = self.log.new_insts.len() + 1;
        let mut cur = start;
        for _ in 0..=bound {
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
                    self.ends.insert(start, end);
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

    /// The number of drivers that `net` had in the snapshot.
    fn snapshot_drivers(&mut self, net: NetId) -> usize {
        if let Some(&n) = self.before_drivers.get(&net) {
            return n;
        }
        let d = self.hier.design;
        let pins = self
            .hier
            .net_pins
            .row(net.index())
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
    let log = read_log(ops)?;
    let after = txn.design();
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
    let mut c = Check {
        hier,
        txn,
        after,
        log,
        by_net,
        drivers: HashMap::new(),
        ends: HashMap::new(),
        before_drivers: HashMap::new(),
    };

    // (b) New instances and the module rule.
    let new_insts: Vec<(InstId, ModuleId)> =
        c.log.new_insts.iter().map(|(&i, &m)| (i, m)).collect();
    for &(inst, _) in &new_insts {
        let label = c.txn.name(*after.insts.name.get(inst.raw())).to_owned();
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
    let input_of: BTreeMap<PinId, InstId> = ios.iter().map(|&(i, pi, _)| (pi, i)).collect();
    loop {
        let before = live.len();
        for &(inst, _, po) in &ios {
            if live.contains(&inst) {
                continue;
            }
            let Some(no) = c.net_of(po) else { continue };
            let (pins, ports) = c.members(no);
            let mut reaches = ports
                .iter()
                .any(|q| *after.ports.dir.get(q.raw()) == PortDir::Output);
            for p in pins {
                if c.drives(p) == Some(false) {
                    reaches |= match input_of.get(&p) {
                        Some(next) => live.contains(next),
                        None => true,
                    };
                }
            }
            if reaches {
                live.insert(inst);
            }
        }
        if live.len() == before {
            break;
        }
    }
    if let Some(&(inst, _, _)) = ios.iter().find(|(i, _, _)| !live.contains(i)) {
        return Err(fail(
            "d",
            format!(
                "new buffer `{}` drives no terminal that is read",
                c.txn.name(*after.insts.name.get(inst.raw()))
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
        let label = c.txn.name(*after.insts.name.get(inst.raw())).to_owned();
        let (MasterRef::LibCell(a), MasterRef::LibCell(b)) = (old, now) else {
            return Err(fail("e", format!("resize of `{label}` involves a module")));
        };
        same_cell(&label, hier.libs.master(a), hier.libs.master(b))?;
    }

    Ok(Verified {
        buffers: new_insts.len(),
        moved,
        resized,
    })
}

/// Whether `new` can stand for `old`: same pins, directions, functions and sequential behaviour.
fn same_cell(label: &str, old: &Master, new: &Master) -> Result<(), Diagnostic> {
    let err = |why: String| {
        fail(
            "e",
            format!(
                "resize of `{label}` from `{}` to `{}`: {why}",
                old.name, new.name
            ),
        )
    };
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
