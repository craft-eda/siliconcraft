//! Module segments of a flat net.
//!
//! In a hierarchical netlist a net is a set of module-local nets joined at ports and instance
//! pins. A new net cannot leave its module without a new port, and a port is added only by port punching (see `run.rs`), never
//! rebound here, so a buffer tree is built per segment: one module-local net, joined to the
//! next segments at the ports of its module and at the pins of its child instances.
//!
//! The segments of a flat net form a tree rooted at the segment of the driver. Every other
//! segment is entered through one boundary: a port of its module (the signal comes down from
//! the parent instance), or a pin of a child instance (the signal comes up from a child's
//! output port). What a segment may change is fixed by the rule in the module documentation of
//! [`crate::edit`]: ports never move, so the boundary ports of a segment are fixed; leaf sinks
//! and the pins of child instances that the signal goes down into may move to new nets of the
//! same module, and so may the entry pin.

use std::collections::HashMap;

use sc_api::diag::Diagnostic;
use sc_core::id::{InstId, ModuleId, NetId, PinId, PortId};
use sc_core::names::NameLookup;
use sc_db::library::PinDirection;
use sc_db::{Csr, Design, LibSet, MasterRef, PortDir};

use crate::codes::NOT_UNIQUIFIED;

/// How a segment is entered, or what drives the flat net.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Entry {
    /// Root: an output pin of a leaf cell drives the net.
    Driver(PinId),
    /// Root: an input port of the top module drives the net.
    TopPort(PortId),
    /// A port of this segment's module, through which the signal comes down from the parent
    /// instance. The port is fixed.
    Port(PortId),
    /// A pin of a child instance, through which the signal comes up from the child's output
    /// port. The pin may move to a new net of this segment's module.
    Pin(PinId),
    /// Only while the tree is built: the start net, before the driver is known.
    Start,
}

/// Where a boundary of a segment leads.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Link {
    /// To the segment with this index, a child in the tree.
    Child(u32),
    /// To a segment that the tree already reached by another way. The boundary stays as it is.
    Cycle,
    /// Nowhere in the design: a top-level port, a parent pin without a net, a child port that
    /// is unconnected inside.
    Open,
}

/// A port of the segment's module that is bound to the segment's net. Fixed.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct PortEdge {
    /// The port.
    pub port: PortId,
    /// Where it leads, through the parent instance.
    pub link: Link,
}

/// A pin of a child instance (a module instance) on the segment's net.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct PinEdge {
    /// The pin.
    pub pin: PinId,
    /// Where it leads, into the child.
    pub link: Link,
}

impl PinEdge {
    /// Whether the pin may move to a new net: every pin but one that closes a cycle.
    #[must_use]
    pub fn movable(&self) -> bool {
        self.link != Link::Cycle
    }
}

/// One module-local net of a flat net.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Segment {
    /// The module of the net.
    pub module: ModuleId,
    /// The net.
    pub net: NetId,
    /// The index of the segment this one was entered from, `None` for the root.
    pub parent: Option<u32>,
    /// The number of segments between this one and the root.
    pub depth: u32,
    /// How the segment is entered; for the root, what drives the net.
    pub entry: Entry,
    /// The ports of the module on the net, in port ID order, without the entry port. Fixed.
    pub ports: Vec<PortEdge>,
    /// The input pins of leaf cells on the net, in pin ID order. Movable.
    pub sinks: Vec<PinId>,
    /// The pins of child instances on the net, without the entry pin, in pin ID order.
    pub pins: Vec<PinEdge>,
}

impl Segment {
    /// The number of fixed port boundaries: the ports that stay on the net.
    #[must_use]
    pub fn fixed_ports(&self) -> usize {
        self.ports.len()
    }

    /// The number of child pins that stay on the net because they close a cycle.
    #[must_use]
    pub fn fixed_pins(&self) -> usize {
        self.pins.iter().filter(|p| !p.movable()).count()
    }
}

/// The segments of one flat net.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Segments {
    /// The segments in discovery order; segment 0 is the root, the segment of the driver.
    pub segs: Vec<Segment>,
    /// The segment indices in post-order: every segment after its children, children in
    /// discovery order. The outer segments come first, the root is last.
    pub post: Vec<u32>,
}

impl Segments {
    /// What drives the flat net.
    #[must_use]
    pub fn driver(&self) -> Entry {
        self.segs[0].entry
    }

    /// The largest number of segments between a segment and the root.
    #[must_use]
    pub fn depth(&self) -> u32 {
        self.segs.iter().map(|s| s.depth).max().unwrap_or(0)
    }

    /// The load terminals of the flat net that a buffer tree serves: leaf sinks and the ports
    /// that leave the design at the top.
    #[must_use]
    pub fn sink_count(&self, d: &Design) -> usize {
        self.segs
            .iter()
            .map(|s| {
                s.sinks.len()
                    + s.ports
                        .iter()
                        .filter(|p| {
                            p.link == Link::Open
                                && *d.ports.dir.get(p.port.raw()) == PortDir::Output
                        })
                        .count()
            })
            .sum()
    }

    /// The largest number of fixed port boundaries on one segment.
    #[must_use]
    pub fn max_fixed_ports(&self) -> usize {
        self.segs
            .iter()
            .map(Segment::fixed_ports)
            .max()
            .unwrap_or(0)
    }
}

/// Why a flat net has no segments.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum SegError {
    /// The net is in a module that the top does not reach.
    Unreachable(NetId),
    /// Nothing drives the flat net.
    NoDriver(NetId),
    /// More than one driver; the drivers in segment order.
    MultiDriver(Vec<Entry>),
    /// A bidirectional port or pin is on the net.
    Inout(Entry),
    /// A pin of a leaf cell that its master does not have, or that is neither input nor output.
    UnknownPin(PinId),
}

/// The index of a hierarchy, built once for a snapshot: where each module is instantiated,
/// how the ports of a module meet the pins of its instance, and the pins and ports of every
/// net. It is the only structure sized by the design.
#[derive(Debug)]
pub struct Hier<'a> {
    /// The design.
    pub design: &'a Design,
    /// The library set.
    pub libs: &'a LibSet,
    /// Per module: its one instance, `None` for the top and for a module nobody instantiates.
    parent_inst: Vec<Option<InstId>>,
    /// The port of a module by its name and bit (`i32::MIN` for none).
    port_of: HashMap<(u32, u32, i32), PortId>,
    /// The pin of a module instance by the port name and bit.
    pin_of: HashMap<(u32, u32, i32), PinId>,
    /// The live pins of each net, in pin ID order.
    pub net_pins: Csr<PinId>,
    /// The live ports bound to each net, in port ID order.
    net_ports: Csr<PortId>,
}

fn bit_key(bit: Option<i32>) -> i32 {
    bit.unwrap_or(i32::MIN)
}

impl<'a> Hier<'a> {
    /// Indexes `design`.
    ///
    /// # Errors
    /// `OPT0003` when a module has more than one instance. It names the module with the lowest
    /// ID that has, and two of its instances.
    pub fn new(design: &'a Design, libs: &'a LibSet) -> Result<Hier<'a>, Diagnostic> {
        let d = design;
        let mut parent_inst: Vec<Option<InstId>> = vec![None; d.modules.len() as usize];
        let mut second: Vec<Option<InstId>> = vec![None; d.modules.len() as usize];
        for i in 0..d.insts.len() {
            let id = InstId::new(i);
            if !d.insts.is_alive(id) {
                continue;
            }
            let MasterRef::Module(sub) = *d.insts.master.get(i) else {
                continue;
            };
            let s = sub.index();
            if parent_inst[s].is_none() {
                parent_inst[s] = Some(id);
            } else if second[s].is_none() {
                second[s] = Some(id);
            }
        }
        if let Some(m) = second.iter().position(Option::is_some) {
            let label = |i: InstId| {
                let module = *d.insts.parent.get(i.raw());
                format!(
                    "`{}/{}`",
                    d.name(*d.modules.name.get(module.raw())),
                    d.name(*d.insts.name.get(i.raw()))
                )
            };
            let (Some(a), Some(b)) = (parent_inst[m], second[m]) else {
                unreachable!("a module with a second instance has a first");
            };
            return Err(Diagnostic::new(
                NOT_UNIQUIFIED,
                format!(
                    "module `{}` has more than one instance, such as {} and {}: the design is \
                     not uniquified",
                    d.name(*d.modules.name.get(u32::try_from(m).unwrap_or(0))),
                    label(a),
                    label(b)
                ),
            ));
        }
        let mut port_of = HashMap::new();
        for p in 0..d.ports.len() {
            let id = PortId::new(p);
            if d.ports.is_alive(id) {
                port_of.insert(
                    (
                        d.ports.module.get(p).raw(),
                        d.ports.name.get(p).raw(),
                        bit_key(d.ports.bit_of(id)),
                    ),
                    id,
                );
            }
        }
        let mut pin_of = HashMap::new();
        for p in 0..d.pins.len() {
            let id = PinId::new(p);
            let inst = *d.pins.inst.get(p);
            if d.pins.is_alive(id)
                && d.insts.is_alive(inst)
                && matches!(d.insts.master.get(inst.raw()), MasterRef::Module(_))
            {
                pin_of.insert(
                    (
                        inst.raw(),
                        d.pins.port.get(p).raw(),
                        bit_key(d.pins.bit_of(id)),
                    ),
                    id,
                );
            }
        }
        let net_ports = Csr::from_pairs(d.nets.len() as usize, || {
            (0..d.ports.len()).filter_map(|p| {
                let id = PortId::new(p);
                d.ports
                    .is_alive(id)
                    .then(|| d.ports.net_of(id))
                    .flatten()
                    .map(|n| (n.index(), id))
            })
        });
        Ok(Hier {
            design,
            libs,
            parent_inst,
            port_of,
            pin_of,
            net_pins: d.net_pins(),
            net_ports,
        })
    }

    /// The live ports bound to `net`, in port ID order.
    #[must_use]
    pub fn ports_of(&self, net: NetId) -> &[PortId] {
        self.net_ports.row(net.index())
    }

    /// The one instance of `module`, `None` for the top and for a module nobody instantiates.
    #[must_use]
    pub fn parent_inst(&self, module: ModuleId) -> Option<InstId> {
        self.parent_inst.get(module.index()).copied().flatten()
    }

    /// The port that the pin of a module instance stands for, in the snapshot of the index;
    /// `None` for a pin of a leaf cell and for a pin whose port is not in the snapshot.
    #[must_use]
    pub fn port_of_pin(&self, d: &Design, pin: PinId) -> Option<PortId> {
        let inst = *d.pins.inst.get(pin.raw());
        let MasterRef::Module(sub) = *d.insts.master.get(inst.raw()) else {
            return None;
        };
        let key = (
            sub.raw(),
            d.pins.port.get(pin.raw()).raw(),
            bit_key(d.pins.bit_of(pin)),
        );
        self.port_of.get(&key).copied()
    }

    /// The direction of a pin of a leaf cell of `d`, `None` when the master has no such pin.
    fn leaf_dir(&self, d: &Design, pin: PinId) -> Option<PinDirection> {
        let inst = *d.pins.inst.get(pin.raw());
        let MasterRef::LibCell(c) = *d.insts.master.get(inst.raw()) else {
            return None;
        };
        let name = d.name(*d.pins.port.get(pin.raw()));
        let m = self.libs.master(c);
        m.pins
            .binary_search_by(|p| p.name.as_str().cmp(name))
            .ok()
            .map(|i| m.pins[i].direction)
    }

    /// Whether `pin` drives its net, as seen from its own module: an output pin of a leaf cell,
    /// or a pin of a module instance whose port is an output port. `None` when the direction is
    /// not known or the pin is bidirectional. `d` is the snapshot of the index or a later design
    /// of the same database (new instances are leaf cells; module instances keep their ports).
    #[must_use]
    pub fn pin_drives(&self, d: &Design, pin: PinId) -> Option<bool> {
        let inst = *d.pins.inst.get(pin.raw());
        match *d.insts.master.get(inst.raw()) {
            MasterRef::LibCell(_) => match self.leaf_dir(d, pin)? {
                PinDirection::Output => Some(true),
                PinDirection::Input => Some(false),
                PinDirection::Inout | PinDirection::Internal => None,
            },
            MasterRef::Module(sub) => {
                let key = (
                    sub.raw(),
                    d.pins.port.get(pin.raw()).raw(),
                    bit_key(d.pins.bit_of(pin)),
                );
                let q = self.port_of.get(&key)?;
                match *d.ports.dir.get(q.raw()) {
                    PortDir::Output => Some(true),
                    PortDir::Input => Some(false),
                    PortDir::Inout => None,
                }
            }
        }
    }

    /// The segments of the flat net that contains the local net `net`.
    ///
    /// The cost is the pins and ports of the flat net.
    ///
    /// # Errors
    /// [`SegError`] when the net is unreachable, has no driver or several, or has a
    /// bidirectional terminal.
    pub fn segments(&self, net: NetId) -> Result<Segments, SegError> {
        let (segs, drivers) = self.walk(net, Entry::Start)?;
        let driver = match drivers.as_slice() {
            [] => return Err(SegError::NoDriver(net)),
            [one] => *one,
            _ => return Err(SegError::MultiDriver(drivers)),
        };
        let root_net = match driver {
            Entry::Driver(p) => {
                (*self.design.pins.net.get(p.raw())).ok_or(SegError::NoDriver(net))?
            }
            Entry::TopPort(p) => self.design.ports.net_of(p).ok_or(SegError::NoDriver(net))?,
            _ => return Err(SegError::NoDriver(net)),
        };
        let mut segs = if root_net == net {
            segs
        } else {
            self.walk(root_net, driver)?.0
        };
        segs[0].entry = driver;
        if let Entry::TopPort(p) = driver {
            segs[0].ports.retain(|e| e.port != p);
        }
        let post = post_order(&segs);
        Ok(Segments { segs, post })
    }

    /// Builds the segment tree from `start`, whose entry is `entry`. Returns the segments and
    /// the drivers found (without the entry itself when it is a driver).
    #[allow(clippy::too_many_lines, reason = "one scan of a segment")]
    fn walk(&self, start: NetId, entry: Entry) -> Result<(Vec<Segment>, Vec<Entry>), SegError> {
        let d = self.design;
        let mut segs: Vec<Segment> = vec![Segment {
            module: *d.nets.parent.get(start.raw()),
            net: start,
            parent: None,
            depth: 0,
            entry,
            ports: Vec::new(),
            sinks: Vec::new(),
            pins: Vec::new(),
        }];
        let mut seen: HashMap<u32, u32> = HashMap::new();
        seen.insert(start.raw(), 0);
        let mut drivers: Vec<Entry> = Vec::new();
        let mut at = 0usize;
        while at < segs.len() {
            let (module, net, entry, depth) = {
                let s = &segs[at];
                (s.module, s.net, s.entry, s.depth)
            };
            let me = u32::try_from(at).unwrap_or(u32::MAX);
            let mut ports = Vec::new();
            let mut sinks = Vec::new();
            let mut pins = Vec::new();
            let mut new_segs: Vec<Segment> = Vec::new();
            // Reaches the net `n` through a boundary: a new segment, or a cycle if the tree has
            // the net already.
            let mut reach = |e: Entry, n: NetId, m: ModuleId, seen: &mut HashMap<u32, u32>| {
                if seen.contains_key(&n.raw()) {
                    return Link::Cycle;
                }
                let idx = u32::try_from(segs.len() + new_segs.len()).unwrap_or(u32::MAX);
                seen.insert(n.raw(), idx);
                new_segs.push(Segment {
                    module: m,
                    net: n,
                    parent: Some(me),
                    depth: depth + 1,
                    entry: e,
                    ports: Vec::new(),
                    sinks: Vec::new(),
                    pins: Vec::new(),
                });
                Link::Child(idx)
            };
            for &p in self.net_ports.row(net.index()) {
                if entry == Entry::Port(p) {
                    continue;
                }
                let dir = *d.ports.dir.get(p.raw());
                if dir == PortDir::Inout {
                    return Err(SegError::Inout(Entry::Port(p)));
                }
                let mut link = Link::Open;
                match self.parent_inst[module.index()] {
                    None => {
                        if d.top != Some(module) {
                            return Err(SegError::Unreachable(start));
                        }
                        if dir == PortDir::Input && entry != Entry::TopPort(p) {
                            drivers.push(Entry::TopPort(p));
                        }
                    }
                    Some(inst) => {
                        let key = (
                            inst.raw(),
                            d.ports.name.get(p.raw()).raw(),
                            bit_key(d.ports.bit_of(p)),
                        );
                        if let Some(&pin) = self.pin_of.get(&key)
                            && let Some(m) = *d.pins.net.get(pin.raw())
                        {
                            link =
                                reach(Entry::Pin(pin), m, *d.nets.parent.get(m.raw()), &mut seen);
                        }
                    }
                }
                ports.push(PortEdge { port: p, link });
            }
            for &pin in self.net_pins.row(net.index()) {
                if entry == Entry::Pin(pin) {
                    continue;
                }
                let inst = *d.pins.inst.get(pin.raw());
                match *d.insts.master.get(inst.raw()) {
                    MasterRef::LibCell(_) => match self.leaf_dir(d, pin) {
                        Some(PinDirection::Output) => {
                            if entry != Entry::Driver(pin) {
                                drivers.push(Entry::Driver(pin));
                            }
                        }
                        Some(PinDirection::Input) => sinks.push(pin),
                        Some(PinDirection::Inout) => {
                            return Err(SegError::Inout(Entry::Driver(pin)));
                        }
                        _ => return Err(SegError::UnknownPin(pin)),
                    },
                    MasterRef::Module(sub) => {
                        let key = (
                            sub.raw(),
                            d.pins.port.get(pin.raw()).raw(),
                            bit_key(d.pins.bit_of(pin)),
                        );
                        let mut link = Link::Open;
                        if let Some(&q) = self.port_of.get(&key) {
                            if *d.ports.dir.get(q.raw()) == PortDir::Inout {
                                return Err(SegError::Inout(Entry::Pin(pin)));
                            }
                            if let Some(c) = d.ports.net_of(q) {
                                link = reach(Entry::Port(q), c, sub, &mut seen);
                            }
                        }
                        pins.push(PinEdge { pin, link });
                    }
                }
            }
            let s = &mut segs[at];
            s.ports = ports;
            s.sinks = sinks;
            s.pins = pins;
            segs.extend(new_segs);
            at += 1;
        }
        Ok((segs, drivers))
    }
}

/// The segments in post-order: children in discovery order, every segment after its children.
fn post_order(segs: &[Segment]) -> Vec<u32> {
    let mut children: Vec<Vec<u32>> = vec![Vec::new(); segs.len()];
    for (i, s) in segs.iter().enumerate() {
        if let Some(p) = s.parent {
            children[p as usize].push(u32::try_from(i).unwrap_or(u32::MAX));
        }
    }
    let mut out = Vec::with_capacity(segs.len());
    let mut stack: Vec<(u32, usize)> = vec![(0, 0)];
    while let Some((s, next)) = stack.pop() {
        if let Some(&c) = children[s as usize].get(next) {
            stack.push((s, next + 1));
            stack.push((c, 0));
        } else {
            out.push(s);
        }
    }
    out
}
