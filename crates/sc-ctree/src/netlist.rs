//! What the record reads of a design: the cells on a clock net, what each load pin is, and
//! where pins and ports are. Every read checks the row range first, so a record whose IDs do
//! not fit the design (a crafted checkpoint) gives "not there", never a panic.

use craft_core::geom::{Point, centre2, oriented2};
use craft_core::id::{InstId, NetId, PinId, PortId};
use craft_core::names::NameLookup;
use craft_db::library::{ClockPass, Master, PinDirection, Repeater};
use craft_db::{Design, LibSet, MasterRef};

use crate::record::{Obj, Role};

const NO_PIN: u32 = u32::MAX;

/// The live pins of `inst`, in descending ID order, by the instance's own pin list: the
/// cost is the pins ever added to it, not the pin table.
pub(crate) fn inst_pins(d: &Design, inst: InstId) -> impl Iterator<Item = PinId> + '_ {
    let mut p = if inst.raw() < d.insts.len() {
        *d.insts.last_pin.get(inst.raw())
    } else {
        NO_PIN
    };
    std::iter::from_fn(move || {
        while p != NO_PIN && p < d.pins.len() {
            let here = p;
            p = *d.pins.prev_in_inst.get(here);
            if *d.pins.alive.get(here) {
                return Some(PinId::new(here));
            }
        }
        None
    })
}

/// Whether `pin` is a live pin of a live instance.
pub(crate) fn pin_live(d: &Design, pin: PinId) -> bool {
    pin.raw() < d.pins.len()
        && *d.pins.alive.get(pin.raw())
        && d.insts.is_alive(*d.pins.inst.get(pin.raw()))
}

/// The net of `pin`, if it is live and on one.
pub(crate) fn pin_net(d: &Design, pin: PinId) -> Option<NetId> {
    if !pin_live(d, pin) {
        return None;
    }
    (*d.pins.net.get(pin.raw())).filter(|n| n.raw() < d.nets.len() && d.nets.is_alive(*n))
}

/// The instance of `pin`.
pub(crate) fn pin_inst(d: &Design, pin: PinId) -> Option<InstId> {
    (pin.raw() < d.pins.len()).then(|| *d.pins.inst.get(pin.raw()))
}

/// The flat name of a pin (`inst/pin`) or the name of a port.
#[must_use]
pub fn obj_name(d: &Design, obj: Obj) -> String {
    match obj {
        Obj::Pin(p) if p.raw() < d.pins.len() => {
            let inst = *d.pins.inst.get(p.raw());
            craft_core::hier_name::object(&d.inst_name(inst), d.name(*d.pins.port.get(p.raw())))
        }
        Obj::Port(p) if p.raw() < d.ports.len() => d.port_names(p.raw()).0,
        Obj::Pin(p) => format!("{p}"),
        Obj::Port(p) => format!("{p}"),
        Obj::Point => "steiner point".to_owned(),
    }
}

/// The name of the instance of a pin: the name of the cell the pin is on, whole (an escaped
/// name with a `/` in it is not cut); none for a port or a point.
#[must_use]
pub fn instance_name(d: &Design, obj: Obj) -> Option<String> {
    match obj {
        Obj::Pin(p) if p.raw() < d.pins.len() => {
            let inst = *d.pins.inst.get(p.raw());
            Some(d.inst_name(inst).into_owned())
        }
        _ => None,
    }
}

/// The pins and ports of the top module that `names` name: `instance/pin` for a pin of a
/// cell, the name of a port bit (`clk`, `d[0]`) for a port. One pass over the ports of the top
/// module, and one over the instances when a name is not a port. Names that name nothing are
/// left out.
#[must_use]
pub fn resolve_names(d: &Design, names: &[String]) -> std::collections::BTreeMap<String, Obj> {
    use std::collections::{BTreeMap, BTreeSet};
    let want: BTreeSet<&str> = names.iter().map(String::as_str).collect();
    let mut found: BTreeMap<String, Obj> = BTreeMap::new();
    if let Some(top) = d.top {
        for p in d.module_ports(top) {
            let (n, _) = d.port_names(p);
            if want.contains(n.as_str()) {
                found.entry(n).or_insert(Obj::Port(PortId::new(p)));
            }
        }
    }
    let cells: BTreeSet<&str> = want
        .iter()
        .filter(|w| !found.contains_key(**w))
        .filter_map(|w| craft_core::hier_name::split_pin(w).map(|(c, _)| c))
        .collect();
    if !cells.is_empty() {
        for i in 0..d.insts.len() {
            if !*d.insts.alive.get(i) || d.top != Some(*d.insts.parent.get(i)) {
                continue;
            }
            let name = d.inst_name(i);
            if !cells.contains(&*name) {
                continue;
            }
            for p in inst_pins(d, InstId::new(i)) {
                let full =
                    craft_core::hier_name::object_parts(&name, d.name(*d.pins.port.get(p.raw())))
                        .concat();
                if want.contains(full.as_str()) {
                    found.entry(full).or_insert(Obj::Pin(p));
                }
            }
        }
    }
    found
}

/// The name of a net.
#[must_use]
pub fn net_name(d: &Design, n: NetId) -> String {
    if n.raw() >= d.nets.len() {
        return format!("{n}");
    }
    let base = d.net_name(n);
    match d.nets.bit_of(n) {
        Some(b) => craft_core::names::bus_bit_name(&base, b),
        None => base.into_owned(),
    }
}

/// What a load pin is to a clock tree.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Load {
    /// A repeater; its output pin, if the instance has one.
    Repeater(Repeater, Option<PinId>),
    /// A clock gate: it ends the tree; its output pin roots a tree below, if it has one.
    Gate(Option<PinId>),
    /// A plain gate, a combinational cell with one output that is no repeater, and its output
    /// pin. It is a gate of the tree only where it leads to a clock pin (`lead.rs`).
    Plain(Option<PinId>),
    /// A pin that ends the tree.
    Sink,
}

/// The master of the instance of `pin` and the pin's index in it.
pub(crate) fn master_pin<'a>(
    d: &Design,
    libs: &'a LibSet,
    pin: PinId,
) -> Option<(&'a Master, usize, InstId)> {
    let inst = pin_inst(d, pin)?;
    if inst.raw() >= d.insts.len() {
        return None;
    }
    let MasterRef::LibCell(c) = *d.insts.master.get(inst.raw()) else {
        return None;
    };
    if c.raw() >= libs.cell_count() {
        return None;
    }
    let m = libs.master(c);
    let name = d.name(*d.pins.port.get(pin.raw()));
    let ix = m
        .pins
        .binary_search_by(|mp| mp.name.as_str().cmp(name))
        .ok()?;
    Some((m, ix, inst))
}

/// The pin of `inst` for master pin `ix` of `m`.
pub(crate) fn pin_of(d: &Design, inst: InstId, m: &Master, ix: usize) -> Option<PinId> {
    let want = m.pins.get(ix)?.name.as_str();
    inst_pins(d, inst).find(|&p| d.name(*d.pins.port.get(p.raw())) == want)
}

/// What load pin `pin` is.
pub(crate) fn load(d: &Design, libs: &LibSet, pin: PinId) -> Load {
    let Some((m, ix, inst)) = master_pin(d, libs, pin) else {
        return Load::Sink;
    };
    // Not `PinRole`: a clock net's load is a pin that clock passes through, so only an input
    // can be one; an output or inout pin on the net is a sink, whatever it drives.
    if m.pins[ix].direction != PinDirection::Input {
        return Load::Sink;
    }
    let from = u16::try_from(ix).unwrap_or(u16::MAX);
    let (mut logic, mut with_fn) = (None, 0);
    for (o, p) in m.pins.iter().enumerate() {
        if p.direction != PinDirection::Output {
            continue;
        }
        match m.clock_pass(from, u16::try_from(o).unwrap_or(u16::MAX)) {
            Some(ClockPass::Passes) => {
                return Load::Repeater(Repeater::Buffer, pin_of(d, inst, m, o));
            }
            Some(ClockPass::Inverts) => {
                return Load::Repeater(Repeater::Inverter, pin_of(d, inst, m, o));
            }
            Some(ClockPass::GateInput) => return Load::Gate(pin_of(d, inst, m, o)),
            None if p.function.is_some() => (with_fn, logic) = (with_fn + 1, Some(o)),
            None => {}
        }
    }
    // A combinational cell with one output: the clock passes it where it leads to a clock pin.
    match logic {
        Some(o) if with_fn == 1 && m.seq.is_none() => Load::Plain(pin_of(d, inst, m, o)),
        _ => Load::Sink,
    }
}

/// The design and library with the indexes a trace needs: the ports of the top module by net
/// and their places, and the root objects (a trace stops at the source of another clock).
pub(crate) struct View<'a> {
    pub d: &'a Design,
    libs: &'a LibSet,
    /// (net, port) of the live ports of the top module, sorted.
    ports_by_net: Vec<(u32, u32)>,
    /// (port, first live I/O pin) of each port with one, sorted.
    port_io: Vec<(u32, u32)>,
    /// Sorted keys of the roots of every tree.
    roots: Vec<u64>,
}

impl<'a> View<'a> {
    /// A view of `d`, or `None` without a library set. One pass over the ports of the top
    /// module and over the I/O pins (both of the order of the design's I/O, far fewer than
    /// its cells); `roots` are object keys, any order.
    pub fn new(d: &'a Design, mut roots: Vec<u64>) -> Option<View<'a>> {
        let libs = d.libs.as_deref()?;
        let mut ports_by_net = Vec::new();
        if let Some(top) = d.top {
            for p in d.module_ports(top) {
                if let Some(n) = d.ports.net_of(PortId::new(p)) {
                    ports_by_net.push((n.raw(), p));
                }
            }
        }
        ports_by_net.sort_unstable();
        let mut port_io: Vec<(u32, u32)> = (0..d.io_pins.len())
            .filter(|&i| *d.io_pins.alive.get(i))
            .map(|i| (d.io_pins.port.get(i).raw(), i))
            .collect();
        port_io.sort_unstable();
        port_io.dedup_by_key(|e| e.0);
        roots.sort_unstable();
        roots.dedup();
        Some(View {
            d,
            libs,
            ports_by_net,
            port_io,
            roots,
        })
    }

    /// Whether `obj` is the root of a tree.
    pub fn is_root(&self, obj: Obj) -> bool {
        obj.key()
            .is_some_and(|k| self.roots.binary_search(&k).is_ok())
    }

    /// The ports of the top module on `net`, ascending.
    pub fn ports_on(&self, net: NetId) -> impl Iterator<Item = PortId> + '_ {
        let k = net.raw();
        let lo = self.ports_by_net.partition_point(|e| e.0 < k);
        self.ports_by_net[lo..]
            .iter()
            .take_while(move |e| e.0 == k)
            .map(|e| PortId::new(e.1))
    }

    /// [`master_pin`] in the design of the view.
    pub fn master_pin(&self, pin: PinId) -> Option<(&'a Master, usize, InstId)> {
        master_pin(self.d, self.libs, pin)
    }

    /// [`pin_of`] in the design of the view.
    pub fn pin_of(&self, inst: InstId, m: &Master, ix: usize) -> Option<PinId> {
        pin_of(self.d, inst, m, ix)
    }

    /// [`load`] in the design of the view.
    pub fn load(&self, pin: PinId) -> Load {
        load(self.d, self.libs, pin)
    }

    /// The role of a node for load pin `pin` and its output pin, if it drives on. A plain gate is
    /// a gate here; the caller makes a sink of one that leads to no clock pin (`lead.rs`).
    pub fn role_of(&self, pin: PinId) -> (Role, Option<PinId>) {
        match self.load(pin) {
            Load::Repeater(k, out) => {
                if out.is_some_and(|o| self.is_root(Obj::Pin(o))) {
                    (Role::Gate, out)
                } else if k == Repeater::Buffer {
                    (Role::Buffer, out)
                } else {
                    (Role::Inverter, out)
                }
            }
            Load::Gate(out) | Load::Plain(out) => (Role::Gate, out),
            Load::Sink => (Role::Sink, None),
        }
    }

    /// Where `obj` is: the pin of a placed cell at its master pin, an unplaced or unknown
    /// pin at its instance origin, a port at the centre of its first live I/O pin, else (0, 0).
    pub fn at(&self, obj: Obj) -> Point {
        let d = self.d;
        match obj {
            Obj::Pin(p) => {
                let Some((m, ix, inst)) = self.master_pin(p) else {
                    return Point { x: 0, y: 0 };
                };
                let at = Point {
                    x: *d.insts.x.get(inst.raw()),
                    y: *d.insts.y.get(inst.raw()),
                };
                m.pin_point(ix, at, *d.insts.orient.get(inst.raw()))
                    .unwrap_or(at)
            }
            Obj::Port(p) => {
                let io = &d.io_pins;
                let key = p.raw();
                let lo = self.port_io.partition_point(|e| e.0 < key);
                self.port_io
                    .get(lo)
                    .filter(|e| e.0 == key)
                    .and_then(|&(_, i)| {
                        let c2 = centre2(std::iter::once(*io.shape.get(i)))?;
                        let off = oriented2(c2, [0, 0], *io.orient.get(i));
                        let at = *io.at.get(i);
                        let half =
                            |a: i32, o: i64| i32::try_from(i64::from(a) + o.div_euclid(2)).ok();
                        Some(Point {
                            x: half(at.x, off[0])?,
                            y: half(at.y, off[1])?,
                        })
                    })
                    .unwrap_or(Point { x: 0, y: 0 })
            }
            Obj::Point => Point { x: 0, y: 0 },
        }
    }
}

#[cfg(test)]
#[allow(clippy::unwrap_used, reason = "test code")]
mod tests {
    use craft_db::{Db, MasterRef, PortDir};

    use super::{Obj, resolve_names};

    #[test]
    fn resolve_names_round_trips_flat_generate_pin() {
        let mut db = Db::new();
        let mut t = db.begin();
        let top = t.add_module("top");
        let leaf = t.add_module("DFF");
        t.set_top(Some(top)).unwrap();
        let clk = t.add_net(craft_db::ROOT_SCOPE, "clk", top).unwrap();
        let p_clk = t.add_port(top, "clk", None, PortDir::Input).unwrap();
        t.connect_port(p_clk, Some(clk)).unwrap();
        let cell = t
            .add_inst(
                craft_db::ROOT_SCOPE,
                "g[0].u/x",
                top,
                MasterRef::Module(leaf),
            )
            .unwrap();
        let ck = t.add_pin(cell, "CK").unwrap();
        t.connect(ck, Some(clk)).unwrap();
        let _ = t.commit("init");

        let snap = db.snapshot();
        let want = vec!["clk".to_owned(), "g[0].u/x/CK".to_owned()];
        let found = resolve_names(&snap.design, &want);
        assert_eq!(found.get("clk"), Some(&Obj::Port(p_clk)));
        assert_eq!(found.get("g[0].u/x/CK"), Some(&Obj::Pin(ck)));
    }
}
