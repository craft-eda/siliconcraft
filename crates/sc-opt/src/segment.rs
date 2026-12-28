//! Module segments of a flat net.
//!
//! In a hierarchical netlist a net is a set of module-local nets joined at ports and instance
//! pins. A new net cannot leave its module without a new port, and a port is added only by port
//! punching (see `run.rs`), never rebound here, so a buffer tree is built per segment: one
//! module-local net, joined to the next segments at the ports of its module and at the pins of
//! its child instances.
//!
//! The segments of a flat net form a tree rooted at the segment of the driver. Every other
//! segment is entered through one boundary: a port of its module (the signal comes down from
//! the parent instance), or a pin of a child instance (the signal comes up from a child's
//! output port). What a segment may change is fixed by the rule in the module documentation of
//! [`crate::edit`]: ports never move, so the boundary ports of a segment are fixed; leaf sinks
//! and the pins of child instances that the signal goes down into may move to new nets of the
//! same module, and so may the entry pin.

use std::collections::{BTreeMap, HashMap};

use sc_api::diag::Diagnostic;
use sc_core::id::{InstId, ModuleId, NetId, PinId, PortId};
use sc_core::names::NameLookup;
use sc_db::{Csr, Design, LibSet, MasterRef, Op, PinRole, PortDir};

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
    /// The input pins of leaf cells on the net (and of the block instances of a cut index), in
    /// pin ID order. Movable.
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
    #[doc(hidden)]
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

/// The work counters of a [`NetSegments`]: what the builds and the patches cost.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct HierWork {
    /// Full builds.
    pub builds: u64,
    /// Deltas applied.
    pub patches: u64,
    /// Pins and ports that deltas looked at.
    pub touched: u64,
    /// Rows (nets) that patches changed, counted once per patch.
    pub rows: u64,
}

/// One pin whose place in the index may have changed in a commit.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct PinChange {
    pin: PinId,
    old_net: Option<NetId>,
    new_net: Option<NetId>,
    /// The key of the pin of a module instance in `pin_of`, with whether it was in and is in.
    key: Option<((u32, u32, i32), bool, bool)>,
}

/// One port whose place in the index may have changed in a commit.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct PortChange {
    port: PortId,
    old_net: Option<NetId>,
    new_net: Option<NetId>,
    key: (u32, u32, i32),
    was_in: bool,
    is_in: bool,
}

/// What a commit changed in the index of a hierarchy, read once from the operation log and the
/// two designs, so that the index can be patched later without them.
///
/// The patch rule: a pin or port the commit added, connected, disconnected or deleted is moved
/// from the row of its old net to the row of its new net (rows stay in ID order), and its key in
/// the lookup tables is added or removed. Everything else in the index is unchanged. An
/// operation that changes the instances of modules (a module instance added, deleted or given
/// another master, a module added or deleted) or that is not logged (a bulk transaction) is not
/// patched: the delta asks for a new build.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct HierDelta {
    rebuild: bool,
    pins: Vec<PinChange>,
    ports: Vec<PortChange>,
}

impl HierDelta {
    /// The delta of a commit: `old` is the design before, `new` the design after (a
    /// transaction's working design), `ops` the transaction's log. The cost is the log and the
    /// pins of the instances it deletes.
    #[must_use]
    #[allow(clippy::too_many_lines, reason = "one match over every operation kind")]
    pub fn of(old: &Design, new: &Design, ops: Option<&[Op]>) -> HierDelta {
        let Some(ops) = ops else {
            return HierDelta::rebuild();
        };
        let mut pins: Vec<PinId> = Vec::new();
        let mut ports: Vec<PortId> = Vec::new();
        for op in ops {
            match op {
                Op::AddPin { id, .. } => pins.push(*id),
                Op::Connect { pin, .. } => pins.push(*pin),
                Op::DeleteInst { inst, .. } => {
                    if inst.index() < old.insts.len() as usize {
                        if matches!(old.insts.master.get(inst.raw()), MasterRef::Module(_)) {
                            return HierDelta::rebuild();
                        }
                        pins.extend(old.pins_of(*inst));
                    }
                }
                Op::AddInst { master, .. } => {
                    if matches!(master, MasterRef::Module(_)) {
                        return HierDelta::rebuild();
                    }
                }
                Op::SetMaster { master, prev, .. } => {
                    if matches!(master, MasterRef::Module(_))
                        || matches!(prev, MasterRef::Module(_))
                    {
                        return HierDelta::rebuild();
                    }
                }
                Op::AddModule { .. } | Op::DeleteModules { .. } | Op::Bulk(_) => {
                    return HierDelta::rebuild();
                }
                Op::AddPort { id, .. } => ports.push(*id),
                Op::ConnectPort { port, .. } | Op::DeletePort { port, .. } => ports.push(*port),
                // Not part of the index: nets without pins, placement, routing, constraints and
                // the other tables.
                Op::AddNet { .. }
                | Op::Place { .. }
                | Op::SetNetConstant { .. }
                | Op::AddBus { .. }
                | Op::AddScope { .. }
                | Op::SetScopePlace { .. }
                | Op::DeleteBus { .. }
                | Op::SetTop { .. }
                | Op::SetDie { .. }
                | Op::AddRow { .. }
                | Op::DeleteRow { .. }
                | Op::AddTrack { .. }
                | Op::DeleteTrack { .. }
                | Op::SetDpRecord { .. }
                | Op::SetDpPorts { .. }
                | Op::AddIoPin { .. }
                | Op::SetIoPinShape { .. }
                | Op::PlaceIoPin { .. }
                | Op::DeleteIoPin { .. }
                | Op::AddBlockage { .. }
                | Op::DeleteBlockage { .. }
                | Op::AddRegion { .. }
                | Op::AddRegionRect { .. }
                | Op::DeleteRegion { .. }
                | Op::AddGroup { .. }
                | Op::SetInstGroup { .. }
                | Op::DeleteGroup { .. }
                | Op::AddDpRegion { .. }
                | Op::SetInstDpRegion { .. }
                | Op::DissolveDpRegion { .. }
                | Op::MergeDpRegions { .. }
                | Op::AddSeg { .. }
                | Op::AddVia { .. }
                | Op::DeleteVia { .. }
                | Op::AddViaDef { .. }
                | Op::DeleteViaDef { .. }
                | Op::AddGcellGrid { .. }
                | Op::DeleteGcellGrid { .. }
                | Op::DeleteSeg { .. }
                | Op::AddConstraints { .. }
                | Op::SetConstraints { .. }
                | Op::SetLibs { .. }
                | Op::AddCorner { .. }
                | Op::SetScenarios { .. }
                | Op::SetParasitics { .. }
                | Op::DropParasitics { .. }
                | Op::SetExtension { .. }
                | Op::RemoveExtension { .. }
                | Op::ReplacePlaceColumns { .. }
                | Op::DeleteNets { .. }
                | Op::SetInstOrigin { .. }
                | Op::SetInstKeep { .. } => {}
            }
        }
        pins.sort_unstable();
        pins.dedup();
        ports.sort_unstable();
        ports.dedup();
        let pin_net = |d: &Design, p: PinId| {
            let live = p.index() < d.pins.len() as usize
                && *d.pins.alive.get(p.raw())
                && d.insts.is_alive(*d.pins.inst.get(p.raw()));
            (live, if live { *d.pins.net.get(p.raw()) } else { None })
        };
        let pins = pins
            .into_iter()
            .filter_map(|pin| {
                let (was, old_net) = pin_net(old, pin);
                let (is, new_net) = pin_net(new, pin);
                let inst = *new.pins.inst.get(pin.raw());
                let key = match *new.insts.master.get(inst.raw()) {
                    MasterRef::Module(_) => Some((
                        (
                            inst.raw(),
                            new.pins.port.get(pin.raw()).raw(),
                            bit_key(new.pins.bit_of(pin)),
                        ),
                        was,
                        is,
                    )),
                    MasterRef::LibCell(_) => None,
                };
                (old_net != new_net || key.is_some_and(|(_, w, i)| w != i)).then_some(PinChange {
                    pin,
                    old_net,
                    new_net,
                    key,
                })
            })
            .collect();
        let port_net = |d: &Design, p: PortId| {
            let live = p.index() < d.ports.len() as usize && d.ports.is_alive(p);
            (live, if live { d.ports.net_of(p) } else { None })
        };
        let ports = ports
            .into_iter()
            .filter_map(|port| {
                let (was_in, old_net) = port_net(old, port);
                let (is_in, new_net) = port_net(new, port);
                (old_net != new_net || was_in != is_in).then_some(PortChange {
                    port,
                    old_net,
                    new_net,
                    key: (
                        new.ports.module.get(port.raw()).raw(),
                        new.ports.name.get(port.raw()).raw(),
                        bit_key(new.ports.bit_of(port)),
                    ),
                    was_in,
                    is_in,
                })
            })
            .collect();
        HierDelta {
            rebuild: false,
            pins,
            ports,
        }
    }

    /// The delta that undoes this one: the index patched by both is the index before them. A
    /// delta that needs a new build has no inverse and stays one.
    #[must_use]
    pub fn inverse(&self) -> HierDelta {
        HierDelta {
            rebuild: self.rebuild,
            pins: self
                .pins
                .iter()
                .map(|c| PinChange {
                    pin: c.pin,
                    old_net: c.new_net,
                    new_net: c.old_net,
                    key: c.key.map(|(k, was, is)| (k, is, was)),
                })
                .collect(),
            ports: self
                .ports
                .iter()
                .map(|c| PortChange {
                    port: c.port,
                    old_net: c.new_net,
                    new_net: c.old_net,
                    key: c.key,
                    was_in: c.is_in,
                    is_in: c.was_in,
                })
                .collect(),
        }
    }

    fn rebuild() -> HierDelta {
        HierDelta {
            rebuild: true,
            ..HierDelta::default()
        }
    }

    /// Whether the commit needs a new build of the index.
    #[must_use]
    pub fn needs_rebuild(&self) -> bool {
        self.rebuild
    }
}

/// The owned part of a hierarchy index: where each module is instantiated, how the ports of a
/// module meet the pins of its instance, and the pins and ports of every net. It holds no
/// reference to a design, so one index lives through the commits of a command and is patched by
/// each ([`NetSegments::apply`]); [`Hier::from_index`] binds it to the design it describes.
///
/// The rows of the nets are the build's rows with the rows that patches changed laid over them,
/// so a patch costs the commit's edits and one pass over each row it changes, never the
/// design.
#[derive(Debug)]
pub struct NetSegments {
    /// Per module: its one instance, `None` for the top and for a module nobody instantiates.
    parent_inst: Vec<Option<InstId>>,
    /// The port of a module by its name and bit (`i32::MIN` for none).
    port_of: HashMap<(u32, u32, i32), PortId>,
    /// The pin of a module instance by the port name and bit.
    pin_of: HashMap<(u32, u32, i32), PinId>,
    /// The live pins of each net at the build, in pin ID order.
    base_pins: Csr<PinId>,
    /// The live ports bound to each net at the build, in port ID order.
    base_ports: Csr<PortId>,
    /// The rows that patches changed, whole.
    pin_rows: HashMap<u32, Vec<PinId>>,
    /// The rows of ports that patches changed, whole.
    port_rows: HashMap<u32, Vec<PortId>>,
    /// One flag per module: a block whose instances are leaves with fixed pins (`Hier::new_cut`);
    /// `None` for an index that walks into every module.
    cut: Option<Vec<bool>>,
    work: HierWork,
}

/// The pins (or ports) that leave and join one row in a patch.
struct RowEdit<T> {
    out: Vec<T>,
    inn: Vec<T>,
}

impl<T> Default for RowEdit<T> {
    fn default() -> Self {
        Self {
            out: Vec::new(),
            inn: Vec::new(),
        }
    }
}

/// Applies the edits to the rows in net order and returns the number of rows changed. A row
/// stays sorted; an item that is not in its old row or is already in its new row is ignored.
fn patch_rows<T: Ord + Copy>(
    rows: &mut HashMap<u32, Vec<T>>,
    base: &Csr<T>,
    edits: BTreeMap<u32, RowEdit<T>>,
) -> u64 {
    let n = edits.len() as u64;
    for (net, mut e) in edits {
        e.out.sort_unstable();
        e.inn.sort_unstable();
        e.inn.dedup();
        let row = rows.entry(net).or_insert_with(|| {
            if (net as usize) < base.rows() {
                base.row(net as usize).to_vec()
            } else {
                Vec::new()
            }
        });
        row.retain(|x| e.out.binary_search(x).is_err());
        let old = row.len();
        let new: Vec<T> = e
            .inn
            .iter()
            .copied()
            .filter(|x| row.binary_search(x).is_err())
            .collect();
        row.extend(new);
        if row.len() > old {
            row.sort_unstable();
        }
    }
    n
}

fn bit_key(bit: Option<i32>) -> i32 {
    bit.unwrap_or(i32::MIN)
}

impl NetSegments {
    /// Indexes `design`.
    ///
    /// # Errors
    /// `DB0225` when a module has more than one instance. It names the module with the lowest
    /// ID that has, and a later instance of it.
    pub fn build(design: &Design) -> Result<NetSegments, Diagnostic> {
        Self::build_with(design, None)
    }

    /// Indexes `design` with each instance of a block (`design.block`) a leaf: the block is not
    /// entered, so it may have several instances, and the pins of an instance are terminals
    /// (a pin of an output port drives, a pin of an input port loads).
    ///
    /// # Errors
    /// `DB0225` as [`NetSegments::build`], for a module that is no block.
    pub fn build_cut(design: &Design) -> Result<NetSegments, Diagnostic> {
        Self::build_with(design, sc_db::hier::block_flags(design))
    }

    fn build_with(design: &Design, cut: Option<Vec<bool>>) -> Result<NetSegments, Diagnostic> {
        let d = design;
        let is_cut = |m: ModuleId| cut.as_ref().is_some_and(|c| c[m.index()]);
        // One walk of the hierarchy from the top, with the blocks not entered: a module reached
        // twice outside a block is `DB0225`, as for the floorplan and the placement model.
        let prefix = sc_db::hier::module_prefixes_cut_or_diagnostic(d, cut.as_deref())?;
        let mut parent_inst: Vec<Option<InstId>> = vec![None; d.modules.len() as usize];
        for i in 0..d.insts.len() {
            let id = InstId::new(i);
            if !d.insts.is_alive(id) {
                continue;
            }
            let MasterRef::Module(sub) = *d.insts.master.get(i) else {
                continue;
            };
            // A block is no module of the tree: neither its instances nor what is inside it
            // are indexed as instances of a module.
            if is_cut(sub) || prefix[d.insts.parent.get(i).index()].is_none() {
                continue;
            }
            parent_inst[sub.index()].get_or_insert(id);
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
        let base_ports = Csr::from_pairs(d.nets.len() as usize, || {
            (0..d.ports.len()).filter_map(|p| {
                let id = PortId::new(p);
                d.ports
                    .is_alive(id)
                    .then(|| d.ports.net_of(id))
                    .flatten()
                    .map(|n| (n.index(), id))
            })
        });
        Ok(NetSegments {
            parent_inst,
            port_of,
            pin_of,
            base_pins: d.net_pins(),
            base_ports,
            pin_rows: HashMap::new(),
            port_rows: HashMap::new(),
            cut,
            work: HierWork {
                builds: 1,
                ..HierWork::default()
            },
        })
    }

    /// Whether `module` is a block that this index keeps as a leaf.
    #[must_use]
    pub fn is_cut(&self, module: ModuleId) -> bool {
        self.cut
            .as_ref()
            .is_some_and(|c| c.get(module.index()).copied().unwrap_or(false))
    }

    /// The live pins of `net`, in pin ID order.
    #[must_use]
    pub fn pins_row(&self, net: NetId) -> &[PinId] {
        match self.pin_rows.get(&net.raw()) {
            Some(r) => r,
            None if net.index() < self.base_pins.rows() => self.base_pins.row(net.index()),
            None => &[],
        }
    }

    /// The live ports bound to `net`, in port ID order.
    #[must_use]
    pub fn ports_row(&self, net: NetId) -> &[PortId] {
        match self.port_rows.get(&net.raw()) {
            Some(r) => r,
            None if net.index() < self.base_ports.rows() => self.base_ports.row(net.index()),
            None => &[],
        }
    }

    /// What the build and the patches of this index cost so far.
    #[must_use]
    pub fn work(&self) -> HierWork {
        self.work
    }

    /// Patches the index by the commit `delta` describes. Returns `false` and changes nothing
    /// when the delta needs a new build ([`HierDelta::needs_rebuild`]).
    pub fn apply(&mut self, delta: &HierDelta) -> bool {
        if delta.rebuild {
            return false;
        }
        self.work.patches += 1;
        self.work.touched += (delta.pins.len() + delta.ports.len()) as u64;
        // The edits of a row are gathered and applied in one pass over the row, so a commit
        // that moves k pins of a net of L pins costs O(L + k log k), never O(k L).
        let mut pin_edits: BTreeMap<u32, RowEdit<PinId>> = BTreeMap::new();
        let mut port_edits: BTreeMap<u32, RowEdit<PortId>> = BTreeMap::new();
        for c in &delta.pins {
            if c.old_net != c.new_net {
                if let Some(n) = c.old_net {
                    pin_edits.entry(n.raw()).or_default().out.push(c.pin);
                }
                if let Some(n) = c.new_net {
                    pin_edits.entry(n.raw()).or_default().inn.push(c.pin);
                }
            }
            if let Some((key, was, is)) = c.key {
                if was {
                    self.pin_of.remove(&key);
                }
                if is {
                    self.pin_of.insert(key, c.pin);
                }
            }
        }
        for c in &delta.ports {
            if c.old_net != c.new_net {
                if let Some(n) = c.old_net {
                    port_edits.entry(n.raw()).or_default().out.push(c.port);
                }
                if let Some(n) = c.new_net {
                    port_edits.entry(n.raw()).or_default().inn.push(c.port);
                }
            }
            if c.was_in {
                self.port_of.remove(&c.key);
            }
            if c.is_in {
                self.port_of.insert(c.key, c.port);
            }
        }
        self.work.rows += patch_rows(&mut self.pin_rows, &self.base_pins, pin_edits);
        self.work.rows += patch_rows(&mut self.port_rows, &self.base_ports, port_edits);
        true
    }

    /// Whether this index equals `fresh`, the index built from the design that has the nets
    /// `0..nets`: the module instances, the lookup tables and every row. For tests and
    /// self-checks; it costs the design.
    #[must_use]
    pub fn same_as(&self, fresh: &NetSegments, nets: u32) -> bool {
        self.parent_inst == fresh.parent_inst
            && self.port_of == fresh.port_of
            && self.pin_of == fresh.pin_of
            && (0..nets).all(|n| {
                let n = NetId::new(n);
                self.pins_row(n) == fresh.pins_row(n) && self.ports_row(n) == fresh.ports_row(n)
            })
    }
}

/// The index of a hierarchy, built once and then patched: a [`NetSegments`] bound to the design
/// and library set it describes.
#[derive(Debug)]
pub struct Hier<'a> {
    /// The design.
    pub design: &'a Design,
    /// The library set.
    pub libs: &'a LibSet,
    idx: NetSegments,
}

/// Whether a terminal of this role drives its net. A bidirectional or unknown terminal is
/// `None`: this crate never edits a net with one (the conservative answer of an inout).
fn drives_of(role: PinRole) -> Option<bool> {
    match role {
        PinRole::Driver => Some(true),
        PinRole::Sink => Some(false),
        PinRole::DriverIfAlone | PinRole::Unknown => None,
    }
}

impl<'a> Hier<'a> {
    /// Indexes `design`.
    ///
    /// # Errors
    /// `DB0225` when a module has more than one instance. It names the module with the lowest
    /// ID that has, and a later instance of it.
    pub fn new(design: &'a Design, libs: &'a LibSet) -> Result<Hier<'a>, Diagnostic> {
        Ok(Hier {
            design,
            libs,
            idx: NetSegments::build(design)?,
        })
    }

    /// Indexes `design` with each instance of a block (`design.block`) a leaf (see
    /// [`NetSegments::build_cut`]): `segments` never enters a block, the pins of its instances
    /// are fixed terminals (a pin of an output port is a driver root, a pin of an input port a
    /// sink that may move to a new net of the parent), and a block may have several instances.
    /// A design with no block gives the index of [`Hier::new`].
    ///
    /// # Errors
    /// `DB0225` for a module that is no block and has more than one instance.
    pub fn new_cut(design: &'a Design, libs: &'a LibSet) -> Result<Hier<'a>, Diagnostic> {
        Ok(Hier {
            design,
            libs,
            idx: NetSegments::build_cut(design)?,
        })
    }

    /// Whether `inst` is an instance of a block that this index keeps as a leaf (an index made
    /// by [`Hier::new_cut`]): its master is the module of a block.
    #[must_use]
    pub fn is_cut_inst(&self, inst: InstId) -> bool {
        matches!(
            *self.design.insts.master.get(inst.raw()),
            MasterRef::Module(m) if self.idx.is_cut(m)
        )
    }

    /// Binds `idx` to `design`, which it must describe (the caller patched it by every commit
    /// since its build).
    #[must_use]
    pub fn from_index(design: &'a Design, libs: &'a LibSet, idx: NetSegments) -> Hier<'a> {
        Hier { design, libs, idx }
    }

    /// The index without the design, to patch it and bind it again.
    #[must_use]
    pub fn into_index(self) -> NetSegments {
        self.idx
    }

    /// The index.
    #[must_use]
    pub fn index(&self) -> &NetSegments {
        &self.idx
    }

    /// The live pins of `net`, in pin ID order.
    #[must_use]
    pub fn pins_of(&self, net: NetId) -> &[PinId] {
        self.idx.pins_row(net)
    }

    /// Whether an edit must leave the flat net of `net` whole: a pin or port on it has no known
    /// direction (a bidirectional, internal or unknown leaf pin, a module pin whose port is
    /// unknown or bidirectional) or a bidirectional port is on it. The one predicate of every
    /// repair that moves pins to a new net (the buffer plan, the split, the clone, the hold
    /// buffer): it asks [`Hier::pin_drives`] and the port direction, the questions the check of an
    /// edit (`verify`, `drivers_of`) asks, over the module segments of the flat net (the same
    /// walk that makes the trees leave such a net) and over the local net.
    #[must_use]
    pub fn keeps_whole(&self, net: NetId) -> bool {
        let d = self.design;
        matches!(
            self.segments(net),
            Err(SegError::Inout(_) | SegError::UnknownPin(_))
        ) || self
            .pins_of(net)
            .iter()
            .any(|&p| self.pin_drives(d, p).is_none())
            || self
                .ports_of(net)
                .iter()
                .any(|&q| *d.ports.dir.get(q.raw()) == PortDir::Inout)
    }

    /// The live ports bound to `net`, in port ID order.
    #[must_use]
    pub fn ports_of(&self, net: NetId) -> &[PortId] {
        self.idx.ports_row(net)
    }

    /// The one instance of `module`, `None` for the top and for a module nobody instantiates.
    #[must_use]
    pub fn parent_inst(&self, module: ModuleId) -> Option<InstId> {
        self.idx.parent_inst.get(module.index()).copied().flatten()
    }

    /// True when `module` is a block or a copy of one: its ports are a fixed boundary, so no
    /// step adds a port to it. A design with no hierarchy record has no block.
    #[must_use]
    pub fn is_block(&self, module: ModuleId) -> bool {
        let d = self.design;
        d.ext::<sc_db::HierRecord>(&sc_db::HIER)
            .is_some_and(|r| r.is_block(d.name(*d.modules.name.get(module.raw()))))
    }

    /// The pin of the one instance of the module of `port` that stands for it, in the snapshot
    /// of the index; `None` for a port of the top and for a port with no pin there.
    #[must_use]
    pub fn pin_of_port(&self, d: &Design, port: PortId) -> Option<PinId> {
        let inst = self.parent_inst(*d.ports.module.get(port.raw()))?;
        let key = (
            inst.raw(),
            d.ports.name.get(port.raw()).raw(),
            bit_key(d.ports.bit_of(port)),
        );
        self.idx.pin_of.get(&key).copied()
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
        self.idx.port_of.get(&key).copied()
    }

    /// The role of a pin of a leaf cell of `d`, `None` when the master has no such pin.
    fn leaf_role(&self, d: &Design, pin: PinId) -> Option<PinRole> {
        let inst = *d.pins.inst.get(pin.raw());
        let MasterRef::LibCell(c) = *d.insts.master.get(inst.raw()) else {
            return None;
        };
        let name = d.name(*d.pins.port.get(pin.raw()));
        let m = self.libs.master(c);
        m.pins
            .binary_search_by(|p| p.name.as_str().cmp(name))
            .ok()
            .map(|i| PinRole::of_master_pin(&m.pins[i]))
    }

    /// Whether `pin` drives its net, as seen from its own module: an output pin of a leaf cell,
    /// or a pin of a module instance whose port is an output port. `None` when the direction is
    /// not known or the pin is bidirectional. `d` is the snapshot of the index or a later design
    /// of the same database (new instances are leaf cells; module instances keep their ports).
    #[must_use]
    pub fn pin_drives(&self, d: &Design, pin: PinId) -> Option<bool> {
        let inst = *d.pins.inst.get(pin.raw());
        match *d.insts.master.get(inst.raw()) {
            MasterRef::LibCell(_) => drives_of(self.leaf_role(d, pin)?),
            MasterRef::Module(sub) => {
                let key = (
                    sub.raw(),
                    d.pins.port.get(pin.raw()).raw(),
                    bit_key(d.pins.bit_of(pin)),
                );
                let q = self.idx.port_of.get(&key)?;
                drives_of(PinRole::of_instance_port(*d.ports.dir.get(q.raw())))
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
        // A net of a module the top does not reach (inside a block) has no segment.
        let home = *d.nets.parent.get(start.raw());
        if self.idx.parent_inst[home.index()].is_none() && d.top != Some(home) {
            return Err(SegError::Unreachable(start));
        }
        let mut segs: Vec<Segment> = vec![Segment {
            module: home,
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
            for &p in self.idx.ports_row(net) {
                if entry == Entry::Port(p) {
                    continue;
                }
                let dir = *d.ports.dir.get(p.raw());
                if dir == PortDir::Inout {
                    return Err(SegError::Inout(Entry::Port(p)));
                }
                let mut link = Link::Open;
                match self.idx.parent_inst[module.index()] {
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
                        if let Some(&pin) = self.idx.pin_of.get(&key)
                            && let Some(m) = *d.pins.net.get(pin.raw())
                        {
                            link =
                                reach(Entry::Pin(pin), m, *d.nets.parent.get(m.raw()), &mut seen);
                        }
                    }
                }
                ports.push(PortEdge { port: p, link });
            }
            for &pin in self.idx.pins_row(net) {
                if entry == Entry::Pin(pin) {
                    continue;
                }
                let inst = *d.pins.inst.get(pin.raw());
                match *d.insts.master.get(inst.raw()) {
                    MasterRef::LibCell(_) => match self.leaf_role(d, pin) {
                        Some(PinRole::Driver) => {
                            if entry != Entry::Driver(pin) {
                                drivers.push(Entry::Driver(pin));
                            }
                        }
                        Some(PinRole::Sink) => sinks.push(pin),
                        Some(PinRole::Unknown) | None => return Err(SegError::UnknownPin(pin)),
                        Some(_) => return Err(SegError::Inout(Entry::Driver(pin))),
                    },
                    MasterRef::Module(sub) if self.idx.is_cut(sub) => {
                        // A block instance is a leaf: the direction of its port says what its
                        // pin is.
                        let key = (
                            sub.raw(),
                            d.pins.port.get(pin.raw()).raw(),
                            bit_key(d.pins.bit_of(pin)),
                        );
                        match self
                            .idx
                            .port_of
                            .get(&key)
                            .map(|q| PinRole::of_instance_port(*d.ports.dir.get(q.raw())))
                        {
                            Some(PinRole::Driver) => {
                                if entry != Entry::Driver(pin) {
                                    drivers.push(Entry::Driver(pin));
                                }
                            }
                            Some(PinRole::Sink) => sinks.push(pin),
                            Some(PinRole::Unknown) | None => {
                                return Err(SegError::UnknownPin(pin));
                            }
                            Some(_) => return Err(SegError::Inout(Entry::Driver(pin))),
                        }
                    }
                    MasterRef::Module(sub) => {
                        let key = (
                            sub.raw(),
                            d.pins.port.get(pin.raw()).raw(),
                            bit_key(d.pins.bit_of(pin)),
                        );
                        let mut link = Link::Open;
                        if let Some(&q) = self.idx.port_of.get(&key) {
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
