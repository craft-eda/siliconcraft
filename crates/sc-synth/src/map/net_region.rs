//! Regions read from the netlist as it is now.
//!
//! A scoped map does not need the literal table of an earlier map. The gates of a module are
//! the library cells named `g<k>` (after the last `/` of a flattened name) whose Liberty
//! function is a truth table; a region is a set of them; [`import_region`] reads it from
//! those functions into a scratch Bit IR (one input per leaf net, the logic of the gates, an
//! output per net read outside), with a fresh literal table of its own. The netlist is the
//! truth: a gate that was resized or swapped is read as it is, and a buffer or any other cell
//! is a leaf.
//!
//! Every table here is sized by the region, never by the module or the design. The module-wide
//! parts are one pass over the instances ([`design_gates`], [`NetView::new`]) and the growth
//! of the seeds, which is linear in the gates it reaches.

#![allow(
    clippy::many_single_char_names,
    clippy::similar_names,
    reason = "gates, nets and literals are named as in the formulas"
)]

use std::collections::{BTreeMap, BTreeSet};
use std::sync::Arc;

use sc_api::diag::Diagnostic;
use sc_bit::{BModuleId, BitIr, Lit, NodeId, NodeKind};
use sc_check::{CheckOpts, CutPoint, OutStatus, check_simulated, comb_cut, pair};
use sc_core::hier_name;
use sc_core::id::{InstId, ModuleId, NetId, PinId};
use sc_core::names::NameLookup;
use sc_db::library::{Master, MasterClass, PinDirection, PinUse};
use sc_db::{Csr, Design, LibSet, MasterRef};

use super::import::{CombFn, comb_fn, is_gate_name, table_lit, tie_outputs};
use super::scope::{Region, is_buffer};
use super::scopes::ScopeSet;
use crate::codes::{SYN0428, SYN0429, SYN0432, SYN0433, SYN0507, SYN0515, SYN0517, SYN0521};
use crate::timing::ModuleNets;

type Res<T> = Result<T, Diagnostic>;

/// A gate of a netlist module that a region may take: a library cell whose leaf name (after
/// the last '/') is `g<k>` (any name with [`FixedCells::with_any_name`]), whose function the
/// import reads from Liberty, that is not a buffer and not a tie cell, and that the RTL did not
/// instantiate.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct GateInst {
    /// The instance.
    pub inst: InstId,
    /// The nets of its connected outputs, in master pin order.
    pub outputs: Vec<NetId>,
}

/// The cells the RTL instantiates: a region never holds one, whatever it is called.
///
/// A cell of a body with a scope tree (the inline) is kept by its full
/// flat name, so the RTL cell `u0/g3` leaves `u1/g3` alone. A cell of a module that is no
/// inlined body is kept by its local name in every scope, because the module may be flattened
/// into a scope later and then has the name `<path>/<name>` (over-excluding is safe: a gate
/// is left out of a region).
#[derive(Clone, Debug, Default, PartialEq, Eq, PartialOrd, Ord)]
pub struct FixedCells {
    exact: BTreeSet<String>,
    leaves: BTreeSet<String>,
    /// Whether a buffer or an inverter is a gate whatever it is called (see
    /// [`FixedCells::with_repeaters`]).
    repeaters: bool,
    /// Whether a combinational cell is a gate whatever it is called (see
    /// [`FixedCells::with_any_name`]).
    any_name: bool,
}

impl FixedCells {
    /// Keeps the cell with the flat name `name` only.
    pub fn insert_exact(&mut self, name: &str) {
        self.exact.insert(name.to_owned());
    }

    /// Keeps every cell whose local name (the part after the last separator) is the local name
    /// of `name`.
    pub fn insert_leaf(&mut self, name: &str) {
        self.leaves.insert(hier_name::split_leaf(name).1.to_owned());
    }

    /// The same set with every repeater a gate: a cell that is a buffer or an inverter
    /// (`Master::repeater`) is a gate of a region whatever its name, so the buffers and
    /// inverters a repair step inserted are gates too, and a cover decides again whether
    /// each is needed. The keep mark and the cells the RTL instantiates still stay. Only the
    /// restructuring of a placed netlist asks for it; without it a buffer is a leaf and a gate
    /// is named `g<k>`.
    #[must_use]
    pub fn with_repeaters(mut self, on: bool) -> Self {
        self.repeaters = on;
        self
    }

    /// Whether a buffer or an inverter is a gate whatever its name.
    #[must_use]
    pub fn repeaters(&self) -> bool {
        self.repeaters
    }

    /// The same set with a gate known by what it is, not by its name: every combinational
    /// library cell whose function the import reads is a gate of a region, also one that is
    /// not named `g<k>` (a netlist of another writer). The keep mark and the cells the RTL
    /// instantiates still stay, and so does a cell that is no core cell (a pad, a macro block)
    /// or has a signal input that is not connected. Only the restructuring of a placed netlist asks for it: the
    /// name `g<k>` says that the mapper of this session made the cell, which a netlist read
    /// from a file cannot say, and the cells the RTL instantiates are known from the Bit IR
    /// when there is one. The synthesis remap keeps the name: the import of the function
    /// check reads a cell of another name as a cell of the RTL.
    #[must_use]
    pub fn with_any_name(mut self, on: bool) -> Self {
        self.any_name = on;
        self
    }

    /// The rule of this set with no names: what [`import_region_with`] reads a region by.
    #[must_use]
    pub fn rule(&self) -> FixedCells {
        FixedCells::default()
            .with_repeaters(self.repeaters)
            .with_any_name(self.any_name)
    }

    /// Whether the instance named `name` (flat name) is an RTL cell.
    #[must_use]
    pub fn contains(&self, name: &str) -> bool {
        self.exact.contains(name) || self.leaves.contains(hier_name::split_leaf(name).1)
    }

    /// The full names and the local names, in that order, each ascending.
    #[must_use]
    pub fn names(&self) -> (Vec<&str>, Vec<&str>) {
        (
            self.exact.iter().map(String::as_str).collect(),
            self.leaves.iter().map(String::as_str).collect(),
        )
    }
}

fn libs_of(d: &Design) -> Res<&LibSet> {
    d.libs.as_deref().ok_or_else(|| {
        Diagnostic::new(
            SYN0507,
            "the design holds no library set: run `lib.load` first",
        )
    })
}

/// Why instance `i` is no gate, or its function. `fixed` holds the names of the cells the RTL
/// instantiates (leaf names): such a cell stays whatever it is called.
fn read_gate(
    d: &Design,
    libs: &LibSet,
    i: InstId,
    fixed: &FixedCells,
    buffers: bool,
    cache: &mut BTreeMap<u32, Result<Arc<CombFn>, String>>,
) -> Result<Arc<CombFn>, NoGate> {
    if !*d.insts.alive.get(i.raw()) {
        return Err(NoGate::Other("it is deleted".to_owned()));
    }
    let MasterRef::LibCell(c) = *d.insts.master.get(i.raw()) else {
        return Err(NoGate::Other("it is a module instance".to_owned()));
    };
    // The mark decides, not the name: a cell the flow keeps (a boundary buffer of a pin that a
    // constraint names, a kept register) is no gate of a region, whatever it is called.
    let m = libs.master(c);
    // Logic a region could hold: a core cell (no macro block, pad or physical-only cell) that
    // is not sequential, no tie cell, and has a signal output.
    let logic = m.class == MasterClass::Core
        && m.seq.is_none()
        && tie_outputs(m).is_none()
        && m.pins
            .iter()
            .any(|p| p.direction == PinDirection::Output && p.use_ == PinUse::Signal);
    if d.insts.keep_of(i) {
        return Err(if logic {
            NoGate::Kept
        } else {
            NoGate::Other("it is marked keep".to_owned())
        });
    }
    let name = d.inst_name(i);
    let leaf = hier_name::split_leaf(&name).1;
    // With the repeaters as gates the function decides for a buffer or an inverter, not the
    // name: a repair step names its cells its own way.
    let repeater = fixed.repeaters && m.repeater().is_some();
    if !repeater && !fixed.any_name && !is_gate_name(leaf) {
        return Err(NoGate::Other(format!("its name `{name}` is not `g<k>`")));
    }
    // By kind, only a core cell is a gate: a pad or a macro block with a function is not.
    if fixed.any_name && m.class != MasterClass::Core {
        return Err(NoGate::Other("it is no core cell".to_owned()));
    }
    if fixed.contains(&name) {
        return Err(if logic {
            NoGate::Rtl
        } else {
            NoGate::Other(NoGate::Rtl.why())
        });
    }
    if m.seq.is_some() {
        return Err(NoGate::Other("it is sequential".to_owned()));
    }
    if is_buffer(m) && !buffers && !repeater {
        return Err(NoGate::Other("it is a buffer".to_owned()));
    }
    if tie_outputs(m).is_some() {
        return Err(NoGate::Other("it is a tie cell".to_owned()));
    }
    cache
        .entry(c.raw())
        .or_insert_with(|| comb_fn(m).map(Arc::new))
        .clone()
        .map_err(|why| {
            if logic {
                NoGate::Unread(why)
            } else {
                NoGate::Other(why)
            }
        })
}

/// Why an instance is no gate of a region. The first three are logic a region could hold and
/// leaves on purpose ([`left_out`] counts them); `Other` is what is no logic for a region (a
/// sequential cell, a tie cell, a module instance, a cell with no signal output, a cell that
/// is no core cell) or is left by the name rule.
#[derive(Clone, Debug, PartialEq, Eq)]
enum NoGate {
    /// A combinational cell marked keep.
    Kept,
    /// A combinational cell the RTL instantiates.
    Rtl,
    /// A combinational cell whose function a region does not read (the reason of `comb_fn`).
    Unread(String),
    /// Anything else, with its reason.
    Other(String),
}

impl NoGate {
    fn why(&self) -> String {
        match self {
            NoGate::Kept => "it is marked keep".to_owned(),
            NoGate::Rtl => "the RTL instantiates a cell of this name".to_owned(),
            NoGate::Unread(why) | NoGate::Other(why) => why.clone(),
        }
    }
}

/// Whether the gate `i` is left out because a signal input of it is not connected: only under
/// [`FixedCells::with_any_name`], where a netlist of another writer may hold such a cell. Under
/// the name rule it stays a gate, and a region with it is `SYN0515`.
fn open_gate(d: &Design, libs: &LibSet, i: InstId, fixed: &FixedCells) -> Res<bool> {
    if !fixed.any_name {
        return Ok(false);
    }
    let MasterRef::LibCell(c) = *d.insts.master.get(i.raw()) else {
        return Ok(false);
    };
    let m = libs.master(c);
    let nets = pin_nets(d, m, i)?;
    Ok(m.pins.iter().enumerate().any(|(k, p)| {
        p.direction == PinDirection::Input && p.use_ == PinUse::Signal && nets[k].is_none()
    }))
}

/// The combinational cells of a design that are no gates of a region although they are logic:
/// what a pass that takes its gates by kind ([`FixedCells::with_any_name`]) leaves on purpose.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct LeftOut {
    /// Cells marked keep.
    pub kept: u32,
    /// Cells the RTL instantiates.
    pub rtl: u32,
    /// Cells whose function a region does not read: a three-state output, an output that is
    /// no truth table of 1 to 6 signal inputs, a signal inout pin.
    pub unread: u32,
    /// Cells with a signal input that is not connected, under [`FixedCells::with_any_name`]
    /// (a region with such a gate is `SYN0515`; the cells the mapper makes have none).
    pub open: u32,
}

impl LeftOut {
    /// The sum of the counts.
    #[must_use]
    pub fn total(&self) -> u32 {
        self.kept
            .saturating_add(self.rtl)
            .saturating_add(self.unread)
            .saturating_add(self.open)
    }
}

/// Counts the combinational cells of `d` that [`design_gates`] leaves out under `fixed`
/// although they are logic. One serial pass over the instances, as [`design_gates`] is; a
/// caller runs it once per command.
///
/// # Errors
/// `SYN0507` without a library set; `SYN0521` for a pin that a master lacks.
pub fn left_out(d: &Design, fixed: &FixedCells) -> Res<LeftOut> {
    let libs = libs_of(d)?;
    let mut cache = BTreeMap::new();
    let mut out = LeftOut::default();
    for k in 0..d.insts.len() {
        let i = InstId::new(k);
        let slot = match read_gate(d, libs, i, fixed, false, &mut cache) {
            Err(NoGate::Kept) => &mut out.kept,
            Err(NoGate::Rtl) => &mut out.rtl,
            Err(NoGate::Unread(_)) => &mut out.unread,
            Ok(_) if open_gate(d, libs, i, fixed)? => &mut out.open,
            Ok(_) | Err(NoGate::Other(_)) => continue,
        };
        *slot = slot.saturating_add(1);
    }
    Ok(out)
}

/// The nets of the pins of `i`, by pin index of the master. A pin name the master lacks is
/// `SYN0521`.
fn pin_nets(d: &Design, m: &Master, i: InstId) -> Res<Vec<Option<NetId>>> {
    let mut nets = vec![None; m.pins.len()];
    for p in d.pins_of(i) {
        let name = d.name(*d.pins.port.get(p.raw()));
        let Some(k) = m.pins.iter().position(|q| q.name == name) else {
            return Err(Diagnostic::new(
                SYN0521,
                format!(
                    "instance {} has a pin {name}, which cell {} lacks",
                    d.inst_name(i),
                    m.name
                ),
            ));
        };
        nets[k] = *d.pins.net.get(p.raw());
    }
    Ok(nets)
}

/// The gates of every module of `d`, grouped by module, ascending by module and then by
/// instance ID. One pass over the instances. `fixed` is the set of leaf names of the cells
/// the RTL instantiates.
///
/// # Errors
/// `SYN0507` without a library set; `SYN0521` for a pin that a master lacks.
pub fn design_gates(d: &Design, fixed: &FixedCells) -> Res<Vec<(ModuleId, Vec<GateInst>)>> {
    let libs = libs_of(d)?;
    let mut cache = BTreeMap::new();
    let mut out: BTreeMap<u32, Vec<GateInst>> = BTreeMap::new();
    for k in 0..d.insts.len() {
        let i = InstId::new(k);
        let Ok(f) = read_gate(d, libs, i, fixed, false, &mut cache) else {
            continue;
        };
        let MasterRef::LibCell(c) = *d.insts.master.get(k) else {
            continue;
        };
        if open_gate(d, libs, i, fixed)? {
            continue;
        }
        let nets = pin_nets(d, libs.master(c), i)?;
        let outputs = f
            .outs
            .iter()
            .filter_map(|o| nets[usize::from(o.pin)])
            .collect();
        out.entry(d.insts.parent.get(k).raw())
            .or_default()
            .push(GateInst { inst: i, outputs });
    }
    Ok(out
        .into_iter()
        .map(|(m, g)| (ModuleId::new(m), g))
        .collect())
}

/// The gate that instance `i` is, as [`design_gates`] reads it: `None` when it is no gate (a
/// buffer, a tie cell, a sequential cell, a module instance, a cell the RTL instantiates, a name
/// that is not `g<k>`; under [`FixedCells::with_any_name`] the name is not asked, and a cell
/// that is no core cell or has an open signal input is no gate). Work: the pins of the instance.
///
/// # Errors
/// `SYN0507` without a library set; `SYN0521` for a pin that a master lacks.
pub fn gate_inst(d: &Design, i: InstId, fixed: &FixedCells) -> Res<Option<GateInst>> {
    let libs = libs_of(d)?;
    let mut cache = BTreeMap::new();
    let Ok(f) = read_gate(d, libs, i, fixed, false, &mut cache) else {
        return Ok(None);
    };
    let MasterRef::LibCell(c) = *d.insts.master.get(i.raw()) else {
        return Ok(None);
    };
    if open_gate(d, libs, i, fixed)? {
        return Ok(None);
    }
    let nets = pin_nets(d, libs.master(c), i)?;
    let outputs = f
        .outs
        .iter()
        .filter_map(|o| nets[usize::from(o.pin)])
        .collect();
    Ok(Some(GateInst { inst: i, outputs }))
}

/// Whether the cells of `cover` are the cells the region has now: as many cells, and each cover
/// cell is of the same sizing family (the same function and pins, any drive) as the region gate
/// that drives its root, and the region keeps the drive it has, and reads the same nets on
/// its input pins (literals are matched to nets through the literal table of the region). A
/// cover with an output that needs a buffer, or that reads a constant, is not current. Such a
/// region is left as it is: a splice would only make the same cells again under new names.
#[must_use]
pub fn cover_is_current(d: &Design, r: &NetRegion, c: &super::scope::RegionCover) -> bool {
    use super::netlist::gate_pins;
    let Ok(libs) = libs_of(d) else {
        return false;
    };
    let insts: BTreeSet<u32> = r.region.gates.iter().map(|g| g.1.raw()).collect();
    if c.gates.len() + c.feeds.len() != insts.len() {
        return false;
    }
    let mut seen: BTreeSet<u32> = BTreeSet::new();
    // An output the cover drives by a buffer is current when a buffer of the region drives its
    // net from the net of the same source (a region holds a buffer only when the repeaters are
    // gates, `FixedCells::with_repeaters`; else no feed is current).
    for &(out, src) in &c.feeds {
        let Ok(k) = r
            .region
            .gates
            .binary_search_by_key(&out.raw(), |x| x.0.raw())
        else {
            return false;
        };
        let inst = r.region.gates[k].1;
        let MasterRef::LibCell(cell) = *d.insts.master.get(inst.raw()) else {
            return false;
        };
        let m = libs.master(cell);
        let (Some(pins), Ok(nets)) = (m.repeater(), pin_nets(d, m, inst)) else {
            return false;
        };
        let want = (src.node().raw() != 0).then(|| r.nets.net(src)).flatten();
        if !is_buffer(m)
            || want.is_none()
            || nets[usize::from(pins.input)] != want
            || !seen.insert(inst.raw())
        {
            return false;
        }
    }
    for g in &c.gates {
        let Ok(k) = r
            .region
            .gates
            .binary_search_by_key(&g.root.raw(), |x| x.0.raw())
        else {
            return false;
        };
        let inst = r.region.gates[k].1;
        let MasterRef::LibCell(cell) = *d.insts.master.get(inst.raw()) else {
            return false;
        };
        let same_family =
            cell == g.cell || sc_buffer::sizes::compatible(libs.master(cell), libs.master(g.cell));
        if !same_family || !seen.insert(inst.raw()) {
            return false;
        }
        let m = libs.master(cell);
        let (Some((ins, _)), Ok(nets)) = (gate_pins(m), pin_nets(d, m, inst)) else {
            return false;
        };
        if ins.len() != g.inputs.len() {
            return false;
        }
        for (pin, lit) in ins.iter().zip(&g.inputs) {
            let want = if lit.node().raw() == 0 {
                None
            } else {
                r.nets.net(*lit)
            };
            if want.is_none() || nets[usize::from(*pin)] != want {
                return false;
            }
        }
    }
    true
}

/// The gates of `module`, ascending by instance ID. One pass over the instances of the design.
///
/// # Errors
/// As [`design_gates`].
pub fn region_gates(d: &Design, module: ModuleId, fixed: &FixedCells) -> Res<Vec<GateInst>> {
    Ok(design_gates(d, fixed)?
        .into_iter()
        .find(|(m, _)| *m == module)
        .map(|(_, g)| g)
        .unwrap_or_default())
}

/// The connected signal input nets of instance `i` (constant nets left out), in master pin
/// order.
fn input_nets(d: &Design, libs: &LibSet, i: InstId) -> Vec<NetId> {
    let MasterRef::LibCell(c) = *d.insts.master.get(i.raw()) else {
        return Vec::new();
    };
    let m = libs.master(c);
    let mut out: Vec<(usize, NetId)> = Vec::new();
    for p in d.pins_of(i) {
        let name = d.name(*d.pins.port.get(p.raw()));
        let Some(k) = m.pins.iter().position(|q| q.name == name) else {
            continue;
        };
        let q = &m.pins[k];
        if q.direction == PinDirection::Input
            && q.use_ == PinUse::Signal
            && let Some(n) = *d.pins.net.get(p.raw())
            && d.nets.constant_of(n).is_none()
        {
            out.push((k, n));
        }
    }
    out.sort_unstable();
    out.into_iter().map(|e| e.1).collect()
}

/// The regions of `seeds` grown by `halo` levels of fan-in gates (each level adds the gates
/// that drive the inputs of the gates so far; a cell with several outputs is one gate, so it
/// is taken whole), split into the components connected by gate to gate nets. Each region is
/// ascending by instance ID; the regions are ordered by their smallest instance ID. A seed
/// that is not in `gates` is ignored. The work is linear in the gates of the module (one table
/// of drivers) and in the pins of the gates reached.
#[must_use]
pub fn grow(d: &Design, gates: &[GateInst], seeds: &[InstId], halo: u32) -> Vec<Vec<InstId>> {
    grow_with(d, gates, seeds, halo, false)
}

/// [`grow`], and with `siblings` also joining two gates of a region that read the same two
/// nets: the two roots of a cell with two outputs (a half or full adder) split into single
/// output cells read their leaves in common but are no gate to gate pair, so without this a
/// cover could never put the cell back (it needs both roots in one region). The cost is the
/// pairs of input nets of the gates of the region, a constant per gate.
#[must_use]
pub fn grow_with(
    d: &Design,
    gates: &[GateInst],
    seeds: &[InstId],
    halo: u32,
    siblings: bool,
) -> Vec<Vec<InstId>> {
    let Some(libs) = d.libs.as_deref() else {
        return Vec::new();
    };
    let at = |i: InstId| gates.binary_search_by_key(&i.raw(), |g| g.inst.raw()).ok();
    let mut driver: BTreeMap<u32, usize> = BTreeMap::new();
    for (k, g) in gates.iter().enumerate() {
        for n in &g.outputs {
            driver.insert(n.raw(), k);
        }
    }
    let mut inside: BTreeSet<usize> = seeds.iter().filter_map(|&i| at(i)).collect();
    let mut frontier: Vec<usize> = inside.iter().copied().collect();
    for _ in 0..halo {
        let mut next = Vec::new();
        for &k in &frontier {
            for n in input_nets(d, libs, gates[k].inst) {
                if let Some(&j) = driver.get(&n.raw())
                    && inside.insert(j)
                {
                    next.push(j);
                }
            }
        }
        if next.is_empty() {
            break;
        }
        frontier = next;
    }
    components(
        d,
        libs,
        gates,
        &driver,
        &inside.into_iter().collect::<Vec<_>>(),
        siblings,
    )
}

fn find(p: &mut [usize], mut x: usize) -> usize {
    while p[x] != x {
        p[x] = p[p[x]];
        x = p[x];
    }
    x
}

/// The connected components of `members` (indices of `gates`, ascending) by gate to gate nets,
/// as instance lists, ordered by the smallest instance ID.
fn components(
    d: &Design,
    libs: &LibSet,
    gates: &[GateInst],
    driver: &BTreeMap<u32, usize>,
    members: &[usize],
    siblings: bool,
) -> Vec<Vec<InstId>> {
    let pos: BTreeMap<usize, usize> = members.iter().enumerate().map(|(p, &k)| (k, p)).collect();
    let mut parent: Vec<usize> = (0..members.len()).collect();
    // The first member that reads a pair of nets, for `siblings`.
    let mut pair_of: BTreeMap<(u32, u32), usize> = BTreeMap::new();
    for (p, &k) in members.iter().enumerate() {
        if siblings {
            let mut ins: Vec<u32> = input_nets(d, libs, gates[k].inst)
                .iter()
                .map(|n| n.raw())
                .collect();
            ins.sort_unstable();
            ins.dedup();
            for (i, &x) in ins.iter().enumerate() {
                for &y in &ins[i + 1..] {
                    let q = *pair_of.entry((x, y)).or_insert(p);
                    let (a, b) = (find(&mut parent, p), find(&mut parent, q));
                    if a != b {
                        parent[a.max(b)] = a.min(b);
                    }
                }
            }
        }
        for n in input_nets(d, libs, gates[k].inst) {
            if let Some(q) = driver.get(&n.raw()).and_then(|j| pos.get(j)) {
                let (a, b) = (find(&mut parent, p), find(&mut parent, *q));
                if a != b {
                    // The smaller position stays the root, so the order is the input order.
                    parent[a.max(b)] = a.min(b);
                }
            }
        }
    }
    let mut by_root: BTreeMap<usize, Vec<InstId>> = BTreeMap::new();
    for (p, &k) in members.iter().enumerate() {
        let r = find(&mut parent, p);
        by_root.entry(r).or_default().push(gates[k].inst);
    }
    // Members ascend, so each list ascends and the smallest position of a root is its own.
    by_root.into_values().collect()
}

/// `region` (a list of gates of `gates`, ascending) cut into parts of at most `bound` cost,
/// where the cost of a gate is one plus its pins. A region within the bound is returned as it
/// is. A larger one is ordered by logic level (the longest path from a leaf of the region,
/// then instance ID) and cut into consecutive parts of about `bound` cost, so that parts are
/// many and small (work stealing) and each net between two parts is a leaf of one and an
/// output of the other. Each part ascends by instance ID; the parts are ordered by the level of
/// their first gate. The work is linear in the region.
#[must_use]
pub fn split_by_cost(
    d: &Design,
    gates: &[GateInst],
    region: &[InstId],
    bound: u64,
) -> Vec<Vec<InstId>> {
    let Some(libs) = d.libs.as_deref() else {
        return vec![region.to_vec()];
    };
    let cost = |i: InstId| -> u64 {
        match *d.insts.master.get(i.raw()) {
            MasterRef::LibCell(c) => 1 + u64::try_from(libs.master(c).pins.len()).unwrap_or(1),
            MasterRef::Module(_) => 1,
        }
    };
    let total: u64 = region.iter().map(|&i| cost(i)).sum();
    if total <= bound.max(1) {
        return vec![region.to_vec()];
    }
    let mut driver: BTreeMap<u32, usize> = BTreeMap::new();
    for (k, i) in region.iter().enumerate() {
        if let Ok(p) = gates.binary_search_by_key(&i.raw(), |g| g.inst.raw()) {
            for n in &gates[p].outputs {
                driver.insert(n.raw(), k);
            }
        }
    }
    // Kahn's algorithm: the level of a gate is one more than the largest level it reads.
    let ins: Vec<Vec<usize>> = region
        .iter()
        .map(|&i| {
            input_nets(d, libs, i)
                .iter()
                .filter_map(|n| driver.get(&n.raw()).copied())
                .collect()
        })
        .collect();
    let mut readers: Vec<Vec<usize>> = vec![Vec::new(); region.len()];
    let mut left: Vec<usize> = vec![0; region.len()];
    for (k, f) in ins.iter().enumerate() {
        for &j in f {
            readers[j].push(k);
            left[k] += 1;
        }
    }
    let mut level = vec![0u32; region.len()];
    let mut ready: Vec<usize> = (0..region.len()).filter(|&k| left[k] == 0).collect();
    while let Some(k) = ready.pop() {
        for &r in &readers[k] {
            level[r] = level[r].max(level[k] + 1);
            left[r] -= 1;
            if left[r] == 0 {
                ready.push(r);
            }
        }
    }
    // A loop leaves gates with a count above 0; they keep level 0 and `import_region` reports
    // the loop (`SYN0517`).
    let mut order: Vec<usize> = (0..region.len()).collect();
    order.sort_by_key(|&k| (level[k], region[k].raw()));
    let mut parts: Vec<Vec<InstId>> = Vec::new();
    let (mut cur, mut used) = (Vec::new(), 0u64);
    for k in order {
        cur.push(region[k]);
        used += cost(region[k]);
        if used >= bound.max(1) {
            parts.push(std::mem::take(&mut cur));
            used = 0;
        }
    }
    if !cur.is_empty() {
        parts.push(cur);
    }
    for p in &mut parts {
        p.sort_unstable();
    }
    parts
}

/// The readers of the nets of a design: the pins on each net and the nets of ports. Built once
/// per design (one pass over the pins and ports), read by every [`import_region`]. A commit
/// that changes the pins of some nets is a layer over the built rows ([`NetView::push_layer`]),
/// taken off again ([`NetView::pop_layer`]) when the commit is undone, so a loop of rounds
/// never builds the view again.
pub struct NetView {
    pins: Csr,
    port_nets: BTreeSet<u32>,
    /// The nets that are a boundary signal of a live arithmetic region, whatever drives or
    /// reads them (the operands of a counter tree are read by untagged gates only).
    role_nets: BTreeSet<u32>,
    layers: Vec<BTreeMap<u32, Vec<PinId>>>,
}

impl NetView {
    /// The view of `d`.
    #[must_use]
    pub fn new(d: &Design) -> NetView {
        let mut port_nets = BTreeSet::new();
        for p in 0..d.ports.len() {
            let id = sc_core::id::PortId::new(p);
            if d.ports.is_alive(id)
                && let Some(n) = d.ports.net_of(id)
            {
                port_nets.insert(n.raw());
            }
        }
        let mut role_nets = BTreeSet::new();
        for r in 0..d.dp_regions.len() {
            let id = sc_core::id::DpRegionId::new(r);
            role_nets.extend(
                d.dp_regions
                    .ports(id)
                    .iter()
                    .filter_map(|p| p.1)
                    .map(NetId::raw),
            );
        }
        NetView {
            pins: d.net_pins(),
            port_nets,
            role_nets,
            layers: Vec::new(),
        }
    }

    /// The pins on net `n` as of the newest layer, ascending.
    #[must_use]
    pub fn pins_on(&self, n: NetId) -> &[PinId] {
        for l in self.layers.iter().rev() {
            if let Some(r) = l.get(&n.raw()) {
                return r;
            }
        }
        if n.index() < self.pins.rows() {
            self.pins.row(n.index())
        } else {
            &[]
        }
    }

    /// A layer for the commit that made `created` and touched `nets` (every net a created or
    /// deleted instance has a pin on): each net's row is its old row less the pins no longer
    /// on it, plus the pins of the created instances on it. `d` is the design after the commit.
    /// Work: the touched nets and the length of their old rows.
    pub fn push_layer(&mut self, d: &Design, created: &[InstId], nets: &[NetId]) {
        let mut fresh: Vec<PinId> = Vec::new();
        for &i in created {
            fresh.extend(d.pins_of(i));
        }
        let mut layer: BTreeMap<u32, Vec<PinId>> = BTreeMap::new();
        for &n in nets {
            if n.raw() >= d.nets.len() {
                layer.insert(n.raw(), Vec::new());
                continue;
            }
            let mut row: Vec<PinId> = self
                .pins_on(n)
                .iter()
                .copied()
                .filter(|p| *d.pins.alive.get(p.raw()) && *d.pins.net.get(p.raw()) == Some(n))
                .collect();
            row.extend(
                fresh
                    .iter()
                    .copied()
                    .filter(|p| *d.pins.net.get(p.raw()) == Some(n)),
            );
            row.sort_unstable();
            row.dedup();
            layer.insert(n.raw(), row);
        }
        self.layers.push(layer);
    }

    /// Takes the newest layer off: the view is as it was before that commit.
    pub fn pop_layer(&mut self) {
        self.layers.pop();
    }

    /// Whether net `n` is read by a port or by an instance outside `inside`.
    fn read_outside(&self, d: &Design, n: NetId, inside: &BTreeSet<u32>) -> bool {
        self.port_nets.contains(&n.raw())
            || self
                .pins_on(n)
                .iter()
                .any(|p| !inside.contains(&d.pins.inst.get(p.raw()).raw()))
    }

    /// Whether net `n`, driven by the gate `driver`, must stay a net of the region's boundary
    /// for the mark: it is a role net of the arithmetic region of its driver, or a gate of
    /// another region reads it where either side is an arithmetic region. The scratch region
    /// then has it as an output, so a splice keeps the net and the mark with it.
    fn marked_boundary(&self, d: &Design, n: NetId, driver: InstId) -> bool {
        if self.role_nets.contains(&n.raw()) {
            return true;
        }
        let rd = d.insts.dp_region_of(driver);
        let arith = |r: Option<sc_core::id::DpRegionId>| {
            r.is_some_and(|r| d.dp_regions.record(r).is_some())
        };
        self.pins_on(n).iter().any(|p| {
            let reader = d.insts.dp_region_of(*d.pins.inst.get(p.raw()));
            reader != rd && (arith(rd) || arith(reader))
        })
    }
}

/// One region read from the netlist as it is now.
pub struct NetRegion {
    /// One scratch Bit IR module: an input per leaf net, the logic of the gates (Liberty
    /// functions), an output per region root net read outside the region. Inputs and outputs
    /// are named `n<net>`.
    pub ir: BitIr,
    /// The module of `ir`.
    pub module: BModuleId,
    /// The fresh literal table of the region: the net of every leaf and every root, the gate
    /// (instance) of every root. Sized by the region.
    pub nets: ModuleNets,
    /// All gates, all nodes, the leaves (as `scope::Region`).
    pub region: Region,
    /// The root literals read outside the region (pins outside, ports), ascending.
    pub outputs: Vec<Lit>,
    /// The net of each of `region.leaves`.
    pub leaf_nets: Vec<NetId>,
    /// The net of each of `outputs`.
    pub output_nets: Vec<NetId>,
    /// The scope table row of each scope of the module of `ir` (the scope tree of the region),
    /// where a splice puts the cells of a cover.
    pub scope_ids: Vec<sc_core::id::ScopeId>,
}

/// The leaf inputs of a region in creation order.
#[derive(Default)]
struct Leaves {
    nets: Vec<NetId>,
    lits: Vec<Lit>,
}

impl Leaves {
    /// A new input for net `n`.
    fn make(
        &mut self,
        ir: &mut BitIr,
        bm: BModuleId,
        lit: &mut BTreeMap<u32, Lit>,
        n: NetId,
    ) -> Res<Lit> {
        let l = ir.add_input(bm, &format!("n{}", n.raw()), 0)?;
        lit.insert(n.raw(), l);
        self.nets.push(n);
        self.lits.push(l);
        Ok(l)
    }
}

/// What to read besides the gates: extra leaf nets that stay inputs although nothing reads
/// them, and the output nets, when they are given and not found from the readers.
#[derive(Default)]
struct Want<'a> {
    leaves: &'a [NetId],
    outputs: Option<&'a [NetId]>,
    /// The region is read again after a splice: the buffers of an output that is a wire are
    /// read as wires, and an output may be constant or carry the literal of another net.
    after_splice: bool,
    /// A buffer or an inverter of the region is a gate whatever its name
    /// ([`FixedCells::with_repeaters`]).
    repeaters: bool,
    /// A combinational cell of the region is a gate whatever its name
    /// ([`FixedCells::with_any_name`]).
    any_name: bool,
}

/// Reads the gates `gates` of `module` into a [`NetRegion`]. A net on a constant net reads
/// `Lit::FALSE` or `Lit::TRUE`; every other net that a region gate reads and no region gate
/// drives, a tie cell output included, is a leaf. `view` says which nets are read outside the
/// region.
///
/// # Errors
/// `SYN0428` for an instance in `gates` that is not a gate of `module`; `SYN0515` for an input
/// pin of a gate that is not connected; `SYN0517` for a loop among the gates; `SYN0521` for a
/// pin a master lacks; `SYN0432` (a warning) when every gate of the region is constant (a
/// single such gate is cut out of the region); `SYN0433` (a warning) for a cell with several
/// outputs of which only some are constant.
pub fn import_region(
    d: &Design,
    view: &NetView,
    module: ModuleId,
    gates: &[InstId],
) -> Res<NetRegion> {
    import_region_with(d, view, module, gates, &FixedCells::default())
}

/// [`import_region`] for the gates of a state whose repeaters are gates
/// ([`FixedCells::with_repeaters`]) when `repeaters`: a buffer of the region is read as the
/// wire it is (its output net gets a node of its own, so the nets stay apart) and an inverter
/// as a complement, whatever their names.
///
/// # Errors
/// As [`import_region`].
pub fn import_region_with(
    d: &Design,
    view: &NetView,
    module: ModuleId,
    gates: &[InstId],
    rule: &FixedCells,
) -> Res<NetRegion> {
    import_inner(
        d,
        Some(view),
        module,
        gates,
        &Want {
            repeaters: rule.repeaters,
            any_name: rule.any_name,
            ..Want::default()
        },
    )
}

/// The region of `gates` read again after a splice, to compare with `before`: the leaves and
/// the outputs of `before`, whatever the new gates read, and no reader table.
///
/// # Errors
/// `SYN0429` for any error of the read and for an output net of `before` that no gate drives.
pub fn import_after(
    d: &Design,
    before: &NetRegion,
    module: ModuleId,
    gates: &[InstId],
) -> Res<NetRegion> {
    import_inner(
        d,
        None,
        module,
        gates,
        &Want {
            leaves: &before.leaf_nets,
            outputs: Some(&before.output_nets),
            after_splice: true,
            repeaters: false,
            any_name: false,
        },
    )
    .map_err(|e| {
        if e.code().as_str() == SYN0429.as_str() {
            e
        } else {
            Diagnostic::new(
                SYN0429,
                format!(
                    "the remap of the region cannot be read again: {}",
                    e.message
                ),
            )
        }
    })
}

#[allow(
    clippy::too_many_lines,
    reason = "the steps of one region read, in order"
)]
fn import_inner(
    d: &Design,
    view: Option<&NetView>,
    module: ModuleId,
    gates: &[InstId],
    want: &Want<'_>,
) -> Res<NetRegion> {
    let libs = libs_of(d)?;
    let after = want.after_splice;
    let mut ids: Vec<InstId> = gates.to_vec();
    ids.sort_unstable();
    ids.dedup();
    let inside: BTreeSet<u32> = ids.iter().map(|i| i.raw()).collect();
    let mname = d.name(*d.modules.name.get(module.raw())).to_owned();
    // Every instance is a gate of the module. The names of the RTL cells are the caller's:
    // a region never holds one, and this check is by name and function only.
    let mut cache = BTreeMap::new();
    let none = FixedCells::default()
        .with_repeaters(want.repeaters)
        .with_any_name(want.any_name);
    let mut gs: Vec<(InstId, Arc<CombFn>, Vec<Option<NetId>>)> = Vec::with_capacity(ids.len());
    for &i in &ids {
        let why = if i.raw() >= d.insts.len() {
            Some("no such instance".to_owned())
        } else if *d.insts.parent.get(i.raw()) != module {
            Some(format!("it is not in module {mname}"))
        } else {
            None
        };
        let f = match why {
            Some(w) => Err(w),
            None => read_gate(d, libs, i, &none, after, &mut cache).map_err(|e| e.why()),
        };
        let f = f.map_err(|why| {
            let name = if i.raw() < d.insts.len() {
                d.inst_name(i).into_owned()
            } else {
                format!("#{}", i.raw())
            };
            Diagnostic::new(
                SYN0428,
                format!("module {mname}: instance {name} is no gate of a region: {why}"),
            )
        })?;
        let MasterRef::LibCell(c) = *d.insts.master.get(i.raw()) else {
            continue;
        };
        let m = libs.master(c);
        let nets = pin_nets(d, m, i)?;
        for (k, p) in m.pins.iter().enumerate() {
            if p.direction == PinDirection::Input && p.use_ == PinUse::Signal && nets[k].is_none() {
                return Err(Diagnostic::new(
                    SYN0515,
                    format!(
                        "module {mname}: pin {} of instance {} (cell {}) is not connected",
                        p.name,
                        d.inst_name(i),
                        m.name
                    ),
                ));
            }
        }
        gs.push((i, f, nets));
    }
    // The net of each gate output, with its gate and position.
    let mut driven: BTreeMap<u32, (usize, usize)> = BTreeMap::new();
    for (gi, (_, f, nets)) in gs.iter().enumerate() {
        for (oi, o) in f.outs.iter().enumerate() {
            if let Some(n) = nets[usize::from(o.pin)] {
                driven.insert(n.raw(), (gi, oi));
            }
        }
    }
    let mut ir = BitIr::new();
    let bm = ir.add_module("region");
    // The scopes of the gates (by the path of their names) are the scopes of the scratch
    // module, so that the cells of a cover carry the scope of the root they are chosen for and
    // a splice can name them there. A region of gates with no scope has none.
    let scopes = ScopeSet::of_scopes(d, ids.iter().map(|&i| *d.insts.scope.get(i.raw())));
    let scope_of: Option<BTreeMap<u32, u32>> = scopes.is_scoped().then(|| {
        ids.iter()
            .map(|&i| (i.raw(), scopes.index_of(*d.insts.scope.get(i.raw()))))
            .collect()
    });
    if scope_of.is_some() {
        let names: Vec<&str> = scopes.names.iter().map(String::as_str).collect();
        let count = u32::try_from(names.len()).unwrap_or(u32::MAX);
        ir.set_module_scopes(bm, count)?;
        ir.set_scope_tree(bm, &scopes.parents, &names)?;
    }
    let mut lit: BTreeMap<u32, Lit> = BTreeMap::new();
    let mut leaves = Leaves::default();
    for &n in want.leaves {
        if !lit.contains_key(&n.raw()) && !driven.contains_key(&n.raw()) {
            leaves.make(&mut ir, bm, &mut lit, n)?;
        }
    }
    // Fanins first, with an explicit stack; `open` holds the nets on it.
    let roots_in_order: Vec<u32> = driven.keys().copied().collect();
    for r in roots_in_order {
        let mut stack = vec![NetId::new(r)];
        let mut open: BTreeSet<u32> = BTreeSet::from([r]);
        while let Some(&n) = stack.last() {
            if lit.contains_key(&n.raw()) {
                stack.pop();
                open.remove(&n.raw());
                continue;
            }
            let (gi, oi) = driven[&n.raw()];
            let (inst, f, nets) = &gs[gi];
            let out = &f.outs[oi];
            let mut ls = Vec::with_capacity(out.vars.len());
            let mut waiting = None;
            for &v in &out.vars {
                let Some(inet) = nets[usize::from(v)] else {
                    continue;
                };
                if let Some(c) = d.nets.constant_of(inet) {
                    ls.push(if c { Lit::TRUE } else { Lit::FALSE });
                } else if let Some(&l) = lit.get(&inet.raw()) {
                    ls.push(l);
                } else if driven.contains_key(&inet.raw()) {
                    waiting = Some(inet);
                    break;
                } else {
                    ls.push(leaves.make(&mut ir, bm, &mut lit, inet)?);
                }
            }
            if let Some(w) = waiting {
                if open.contains(&w.raw()) {
                    return Err(Diagnostic::new(
                        SYN0517,
                        format!(
                            "module {mname}: net {} is read by the logic that drives it",
                            d.net_name(w)
                        ),
                    ));
                }
                stack.push(w);
                open.insert(w.raw());
                continue;
            }
            // A new input made while the variables were read stays; the variables of this
            // gate that were read before `waiting` are read again on the next visit.
            let first = ir.node_count();
            let l = table_lit(
                &mut ir,
                bm,
                d.insts.dp_region_of(*inst),
                out.bits,
                ls.len(),
                &ls,
            )?;
            if let Some(s) = scope_of.as_ref().and_then(|m| m.get(&inst.raw())) {
                for k in first..ir.node_count() {
                    ir.set_node_origin(NodeId::new(k), *s)?;
                }
            }
            lit.insert(n.raw(), l);
            stack.pop();
            open.remove(&n.raw());
        }
    }
    // The roots: the literal of each net a region gate drives.
    let mut nets_rows: BTreeMap<u32, NetId> = BTreeMap::new();
    for (l, n) in leaves.lits.iter().zip(&leaves.nets) {
        nets_rows.insert(l.raw(), *n);
    }
    let mut root_rows: Vec<(Lit, InstId, NetId)> = Vec::new();
    // A gate whose function is a constant (an input tied so that it decides the output) has no
    // logic to replace. It is cut out of the region: its readers inside read the constant (the
    // literal is `TRUE` or `FALSE`, so they fold it), the gate stays as it is, and the nets it
    // reads count as read outside the region.
    let mut cut: Vec<(u32, usize)> = Vec::new();
    let mut inside = inside;
    // A cell with several outputs is one gate that a splice deletes whole: it is cut only when
    // every output is constant (`all_const`), never when only some are.
    let mut all_const: BTreeMap<usize, bool> = BTreeMap::new();
    for (&n, &(gi, _)) in &driven {
        let c = lit[&n].node().raw() == 0;
        let e = all_const.entry(gi).or_insert(true);
        *e = *e && c;
    }
    for (&n, &(gi, _)) in &driven {
        let mut l = lit[&n];
        if l.node().raw() == 0 {
            if !after {
                if !all_const[&gi] {
                    return Err(Diagnostic::new(
                        SYN0433,
                        format!(
                            "module {mname}: net {} of instance {} is a constant and the cell has an output that is not; the region is left as it is",
                            d.net_name(n),
                            d.inst_name(gs[gi].0.raw()),
                        ),
                    ));
                }
                cut.push((n, gi));
                inside.remove(&gs[gi].0.raw());
                continue;
            }
        } else if nets_rows.contains_key(&l.raw()) && !after {
            // The same function as a leaf or another root: the net gets a node of its own, so
            // the nets stay apart as the netlist has them (readers inside still read `l`).
            l = ir.and(bm, l, l, d.insts.dp_region_of(gs[gi].0))?;
            if let Some(s) = scope_of.as_ref().and_then(|m| m.get(&gs[gi].0.raw())) {
                ir.set_node_origin(l.node(), *s)?;
            }
            nets_rows.insert(l.raw(), NetId::new(n));
        } else {
            nets_rows.insert(l.raw(), NetId::new(n));
        }
        root_rows.push((l, gs[gi].0, NetId::new(n)));
    }
    if root_rows.is_empty()
        && let Some(&(n, gi)) = cut.first()
    {
        return Err(Diagnostic::new(
            SYN0432,
            format!(
                "module {mname}: net {} of instance {} is a constant; the region is left as it is",
                d.net_name(n),
                d.inst_name(gs[gi].0.raw()),
            ),
        ));
    }
    root_rows.sort_by_key(|r| r.0.raw());
    let mut nets_sorted: Vec<(Lit, NetId)> = nets_rows
        .into_iter()
        .map(|(l, n)| (Lit::from_raw(l), n))
        .collect();
    nets_sorted.sort_by_key(|r| r.0.raw());
    // The outputs: the roots read outside the region, or the nets that are asked for.
    let root_of_net: BTreeMap<u32, Lit> = root_rows.iter().map(|r| (r.2.raw(), r.0)).collect();
    let mut outs: Vec<(Lit, NetId)> = Vec::new();
    match (want.outputs, view) {
        (Some(asked), _) => {
            for &n in asked {
                let Some(&l) = root_of_net.get(&n.raw()) else {
                    return Err(Diagnostic::new(
                        SYN0429,
                        format!(
                            "module {mname}: output net {} is driven by no gate of the region",
                            d.net_name(n)
                        ),
                    ));
                };
                outs.push((l, n));
            }
        }
        (None, Some(v)) => {
            for r in &root_rows {
                if v.read_outside(d, r.2, &inside) || v.marked_boundary(d, r.2, r.1) {
                    outs.push((r.0, r.2));
                }
            }
        }
        (None, None) => {}
    }
    outs.sort_by_key(|o| o.0.raw());
    for &(l, n) in &outs {
        ir.add_output(bm, &format!("n{}", n.raw()), 0, l)?;
    }
    let nodes: Vec<NodeId> = ir
        .nodes_of(bm)
        .into_iter()
        .filter(|&n| matches!(ir.node_kind(n), NodeKind::And | NodeKind::Xor))
        .collect();
    let mut leaf_pairs: Vec<(Lit, NetId)> = leaves.lits.into_iter().zip(leaves.nets).collect();
    leaf_pairs.sort_by_key(|p| p.0.raw());
    let region = Region {
        gates: root_rows.iter().map(|r| (r.0, r.1)).collect(),
        nodes,
        leaves: leaf_pairs.iter().map(|p| p.0).collect(),
    };
    Ok(NetRegion {
        nets: ModuleNets {
            bit: bm,
            module,
            nets: nets_sorted,
            gates: root_rows.iter().map(|r| (r.0, r.1)).collect(),
        },
        region,
        outputs: outs.iter().map(|o| o.0).collect(),
        output_nets: outs.iter().map(|o| o.1).collect(),
        leaf_nets: leaf_pairs.iter().map(|p| p.1).collect(),
        scope_ids: scopes.ids,
        ir,
        module: bm,
    })
}

/// The region self-check: `before` and the region read again after the splice (the same leaf
/// nets and output nets, [`import_after`]) compared on random patterns from `opts.seed`,
/// the first two all zeros and all ones, paired by net. No solver runs.
///
/// # Errors
/// `SYN0429` for a net on which they differ, or for nets that do not pair.
pub fn check_region(before: &NetRegion, after: &NetRegion, opts: &CheckOpts) -> Res<()> {
    let (ca, cb) = (
        comb_cut(&before.ir, before.module),
        comb_cut(&after.ir, after.module),
    );
    let name_of = |ir: &BitIr, p: &CutPoint| match p {
        CutPoint::Port { name, .. } => Some(ir.str(*name).to_owned()),
        _ => None,
    };
    let pairs = pair(&ca, &cb, &|p| name_of(&before.ir, p), &|p| {
        name_of(&after.ir, p)
    })
    .map_err(|e| {
        Diagnostic::new(
            SYN0429,
            format!("the region and its remap do not pair: {}", e.message),
        )
    })?;
    let rep = check_simulated(
        (&before.ir, before.module),
        (&after.ir, after.module),
        &pairs,
        opts,
    )
    .map_err(|e| {
        Diagnostic::new(
            SYN0429,
            format!("the region and its remap cannot be compared: {}", e.message),
        )
    })?;
    for (pt, st) in &rep.outputs {
        if let OutStatus::Differs(_) = st {
            let name = match pt {
                CutPoint::Port { name, .. } => before.ir.str(*name).to_owned(),
                _ => "?".to_owned(),
            };
            return Err(Diagnostic::new(
                SYN0429,
                format!("the remap of the region differs from the region on output net {name}"),
            ));
        }
    }
    Ok(())
}
