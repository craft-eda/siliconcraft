//! The objects of the flat Bit IR that a constraint can name, for the lookup of the timer.
//!
//! [`BitObjects`] is an [`ObjectIndex`] of the flat Bit IR (its top module) and its kept blocks
//! (the instances of the top). The timer resolves `get_ports`, `get_pins` and `get_cells` of the
//! stored constraints through it before the design is mapped, with the names that
//! [`sc_timing::source::netlist::NetlistSource`] gives the same objects after the mapping.
//!
//! The objects, each with its dense [`SrcPin`] number (a row of the object table, in the order
//! of the build):
//!
//! - the port bits of the top, named as the writer of the mapper names the ports: a scalar port
//!   `name`, a vector bit `name[bit]` (a port of one bit that the RTL declares with a range is a
//!   vector), and every bit of a vector also by the name of the vector (as `Design::port_names`);
//! - the output pins of the fixed cells (black boxes included), `cell/pin` by the name of the
//!   master pin; the cells themselves are objects of the kind cell;
//! - the output pin of a boundary pin cell (`BitIr::pin_cells`) also by `scope/port[bit]`
//!   ([`craft_core::hier_name::port_pin`]);
//! - the pins of the instances of the top (kept blocks) as hierarchy pins `inst/port[bit]`, each
//!   with one far-side object.
//!
//! What an object stands for is its literal in the Bit IR ([`BitObjects::root`]): an input port
//! bit its `Input` node, a cell output pin its `CellOut` node (for that pin only), a pin buffer
//! its output node, a hierarchy pin the node on its far side: the `Input` node of the callee for
//! an input pin, the parent-side `InstOut` node for an output pin. An output port is an object
//! with no root: a clock defined on it reaches no register, as in the timer. A pin that has no
//! node (an input pin of a fixed cell, a register pin, a tri-state or `inout` port) is no
//! object.
//!
//! The Bit IR has no nets. A "net" of [`LookupNets`] is the raw literal of the signal: the signal
//! on the input of a boundary buffer, the node the buffer drives, the signal on a pin of an
//! instance. `tie` is true for the literals of node 0, `has_sink(net, far)` for the pairs of the
//! hierarchy pins. A pin of a scope the inline dissolved (a scope of the scope tree of the top
//! that no buffer keeps) is found by [`ObjectIndex::dissolved_pin_scope`], so a lookup says why a
//! pin is not there.
//!
//! Cost: the live nodes of the top (`BitIr::nodes_of`, as long as the module) are cut into
//! chunks and scanned in parallel to find the output nodes of cells and instances (skipped when
//! the top has no fixed cell and no instance); the objects are made in parallel by chunks of
//! ports, cells and instances; results are joined in item order, so the numbers and the tables are
//! the same at any thread count. Serial and linear in the objects: the numbering, the name
//! tables, the port names of the top (one pass over its ports) and the scope tree of the top.
//! Peak memory: the object table, the scope tree, plus one chunk of drafts for each thread.

use std::collections::{BTreeMap, BTreeSet};
use std::sync::OnceLock;

use craft_api::diag::Diagnostic;
use craft_bit::{
    BInstId, BModuleId, BPortId, BitIr, BitPortDir, CellId, CellKind, Lit, NodeId, NodeKind,
};
use craft_core::hier_name;
use craft_core::id::LibCellId;
use craft_core::scope::ScopeTree;
use craft_db::LibSet;
use craft_kernel::map_range;
use craft_text::glob::Pattern;
use sc_timing::cons::LookupNets;
use sc_timing::source::{
    Far, HierDir, HierPin, ObjKinds, ObjRef, ObjectIndex, PinKind, QueryKind, SrcPin, join_pin,
    names_matching,
};

use crate::codes::SYN1021;

/// The items of a chunk of the build.
const CHUNK: usize = 256;
/// The nodes of a chunk of the scan.
const NODE_CHUNK: usize = 1 << 16;

/// A test fault of the index (the pass `clock_gating` hosts them as `ClockGateFault`).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum IndexTestSwitch {
    /// Every port is named as a scalar: a port of one bit with a vector mark loses `name[bit]`.
    PortBitName,
    /// The fixed cells and pin buffers inside kept blocks are not indexed.
    NoBlockCells,
}

/// The occurrences of the kept blocks below the top and their fixed cells.
#[derive(Default)]
struct Blocks {
    /// One entry for each occurrence: its module and its path (`u_blk` or `u_blk/u_inner`).
    occs: Vec<Occ>,
    /// The output nodes and the scope tree of each module that has an occurrence and fixed cells.
    modules: BTreeMap<u32, (Outputs, Option<ScopeTree>)>,
    /// (occurrence, fixed cell) for every occurrence of a module with fixed cells, in order.
    cells: Vec<(usize, CellId)>,
}

struct Occ {
    module: BModuleId,
    prefix: String,
}

impl Blocks {
    /// The occurrences below `insts` (the instances of the top), depth first in instance order.
    /// Cost: the occurrences and the fixed cells of each distinct module once for the output
    /// scan (parallel by chunks of nodes), and one row for each fixed cell of each occurrence.
    fn of(ir: &BitIr, insts: &[BInstId]) -> Blocks {
        let mut b = Blocks::default();
        let mut fixed: BTreeMap<u32, Vec<CellId>> = BTreeMap::new();
        // The stack holds (instance, path of its parent); children are pushed in reverse so the
        // order is the instance order.
        let mut stack: Vec<(BInstId, Option<String>)> =
            insts.iter().rev().map(|&i| (i, None)).collect();
        while let Some((i, parent)) = stack.pop() {
            let name = ir.str(ir.inst_name(i)).to_owned();
            let prefix = parent.map_or_else(|| name.clone(), |p| hier_name::object(&p, &name));
            let module = ir.inst_callee(i);
            let cells = fixed.entry(module.raw()).or_insert_with(|| {
                ir.cells_of(module)
                    .into_iter()
                    .filter(|&c| ir.cell_kind(c) == CellKind::Fixed)
                    .collect()
            });
            if !cells.is_empty() {
                let occ = b.occs.len();
                b.cells.extend(cells.iter().map(|&c| (occ, c)));
            }
            b.occs.push(Occ {
                module,
                prefix: prefix.clone(),
            });
            for &j in ir.insts_of(module).iter().rev() {
                stack.push((j, Some(prefix.clone())));
            }
        }
        for (m, cells) in &fixed {
            if !cells.is_empty() {
                let module = BModuleId::new(*m);
                b.modules
                    .insert(*m, (scan_outputs(ir, module), ir.scope_table(module)));
            }
        }
        b
    }
}

/// What an object is.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Kind {
    /// A port bit of the top.
    Port(PinKind),
    /// An output pin of a fixed cell.
    Pin,
    /// The far side of a hierarchy pin: found through the hierarchy pin only.
    Far,
}

/// One object.
#[derive(Clone, Debug)]
struct Obj {
    kind: Kind,
    /// The names it is found by; the first one is its name.
    names: Vec<String>,
    /// The signal the object stands for.
    lit: Option<Lit>,
    /// For the output pin of a boundary buffer: the input signal and the output signal, as
    /// raw literals.
    buffer: Option<[u32; 2]>,
}

/// A fixed cell, an object of the kind cell.
#[derive(Clone, Debug)]
struct CellObj {
    name: String,
    lib: LibCellId,
}

/// A hierarchy pin of a name.
#[derive(Clone, Copy, Debug)]
struct HierRow {
    /// The raw literal on the parent side.
    net: u32,
    /// The object on the far side.
    far: u32,
    dir: HierDir,
}

/// What one item of the build makes. `far` rows name objects of `objs` by their place in it.
#[derive(Default)]
struct Draft {
    objs: Vec<Obj>,
    cell: Option<CellObj>,
    /// The hierarchy pins: name, parent-side literal, far object (by place in `objs`), direction.
    hier: Vec<(String, u32, u32, HierDir)>,
}

/// The index of the objects of a flat Bit IR and its kept blocks.
#[derive(Debug)]
pub struct BitObjects {
    objs: Vec<Obj>,
    cells: Vec<CellObj>,
    ports: BTreeMap<String, Vec<ObjRef>>,
    pins: BTreeMap<String, Vec<ObjRef>>,
    cell_names: BTreeMap<String, Vec<ObjRef>>,
    hier: BTreeMap<String, Vec<HierRow>>,
    /// The nets of the hierarchy pins and boundary buffers (raw literals), sorted.
    nets: Vec<u32>,
    /// The (net, far-side object) pairs of the hierarchy pins, sorted.
    sinks: Vec<(u32, u32)>,
    /// The scope tree of the top: every scope but the root is dissolved.
    scopes: Option<ScopeTree>,
    /// The flat paths of the dissolved scopes, made on the first lookup of one.
    dissolved: OnceLock<BTreeSet<String>>,
    pin_files: Option<u32>,
    /// The global index of each file of the constraints a lookup reads now (`use_files`): a
    /// lookup of one mode counts its files from 0, `pin_files` counts all stored files.
    files: std::sync::Mutex<Vec<u32>>,
}

/// The output nodes found by the scan, by (owner row, output index).
#[derive(Default)]
struct Outputs {
    cells: Vec<(u32, u32, NodeId)>,
    insts: Vec<(u32, u32, NodeId)>,
}

impl Outputs {
    fn cell(&self, cell: u32, k: u32) -> Option<NodeId> {
        let i = self
            .cells
            .binary_search_by_key(&(cell, k), |e| (e.0, e.1))
            .ok()?;
        Some(self.cells[i].2)
    }

    fn inst(&self, inst: u32, k: u32) -> Option<NodeId> {
        let i = self
            .insts
            .binary_search_by_key(&(inst, k), |e| (e.0, e.1))
            .ok()?;
        Some(self.insts[i].2)
    }
}

/// The ports of a module by name: the number of bits, the largest bit and the vector mark. A port
/// is a scalar when it is one bit 0 with no mark, as `FlatPlan::pin_matches` and the writer of
/// the mapper decide it.
fn scalar_ports(ir: &BitIr, m: BModuleId) -> BTreeMap<u32, bool> {
    let mut groups: BTreeMap<u32, (u32, u32, bool)> = BTreeMap::new();
    for p in ir.ports_of(m).into_iter().chain(ir.inouts_of(m)) {
        let info = ir.port_info(p);
        let g = groups.entry(info.name.raw()).or_insert((0, 0, false));
        g.0 += 1;
        g.1 = g.1.max(info.bit);
        g.2 |= info.vector;
    }
    groups
        .into_iter()
        .map(|(n, g)| (n, g.0 == 1 && g.1 == 0 && !g.2))
        .collect()
}

/// The port bit `p` as the text of its bit when it is a vector bit.
fn bit_of(ir: &BitIr, p: BPortId, scalar: &BTreeMap<u32, bool>) -> Option<u32> {
    let info = ir.port_info(p);
    (!scalar.get(&info.name.raw()).copied().unwrap_or(false)).then_some(info.bit)
}

impl BitObjects {
    /// The objects of `top`, the flat body of the design, and of the instances in it.
    /// `pin_files` is the number of constraint files the stage `lower` saw when it chose the pins
    /// to keep (`Tops`), `None` when it chose none.
    ///
    /// # Errors
    /// `SYN1021` for a name or a boundary pin cell that the index cannot make: a port bit above
    /// the range of a bit number, or a pin cell whose scope or name is not what the scope tree and
    /// `hier_name::boundary_pin_local` give.
    pub fn new(
        ir: &BitIr,
        top: BModuleId,
        libs: &LibSet,
        pin_files: Option<u32>,
    ) -> Result<BitObjects, Diagnostic> {
        Self::build(ir, top, libs, pin_files, None)
    }

    /// [`BitObjects::new`] with a test fault of the pass `clock_gating` (`IndexTestSwitch`). Never set
    /// in a flow.
    ///
    /// # Errors
    /// As [`BitObjects::new`].
    pub fn new_faulty(
        ir: &BitIr,
        top: BModuleId,
        libs: &LibSet,
        pin_files: Option<u32>,
        fault: Option<IndexTestSwitch>,
    ) -> Result<BitObjects, Diagnostic> {
        Self::build(ir, top, libs, pin_files, fault)
    }

    fn build(
        ir: &BitIr,
        top: BModuleId,
        libs: &LibSet,
        pin_files: Option<u32>,
        fault: Option<IndexTestSwitch>,
    ) -> Result<BitObjects, Diagnostic> {
        let all_scalar = fault == Some(IndexTestSwitch::PortBitName);
        let ports: Vec<BPortId> = ir
            .ports_of(top)
            .into_iter()
            .chain(ir.inouts_of(top))
            .collect();
        let cells: Vec<CellId> = ir
            .cells_of(top)
            .into_iter()
            .filter(|&c| ir.cell_kind(c) == CellKind::Fixed)
            .collect();
        let insts = ir.insts_of(top);
        let found = if cells.is_empty() && insts.is_empty() {
            Outputs::default()
        } else {
            scan_outputs(ir, top)
        };
        let mut scalar = scalar_ports(ir, top);
        if all_scalar {
            for v in scalar.values_mut() {
                *v = true;
            }
        }
        let scopes = ir.scope_table(top);
        // The fixed cells and pin buffers inside the kept blocks, once for each occurrence of a
        // block (a block is one definition, so a pin named at one occurrence is the node of the
        // definition; the names are the paths of the occurrences).
        let blocks = if fault == Some(IndexTestSwitch::NoBlockCells) {
            Blocks::default()
        } else {
            Blocks::of(ir, &insts)
        };
        let (np, nc, ni) = (ports.len(), cells.len(), insts.len());
        let items = np + nc + ni + blocks.cells.len();
        let drafts: Vec<Result<Vec<Draft>, Diagnostic>> =
            map_range(items.div_ceil(CHUNK), |chunk| {
                (chunk * CHUNK..items.min((chunk + 1) * CHUNK))
                    .map(|i| {
                        if i < np {
                            port_draft(ir, ports[i], &scalar)
                        } else if i < np + nc {
                            cell_draft(ir, libs, cells[i - np], &found, scopes.as_ref(), None)
                        } else if i < np + nc + ni {
                            Ok(inst_draft(ir, insts[i - np - nc], &found))
                        } else {
                            let (occ, c) = blocks.cells[i - np - nc - ni];
                            let o = &blocks.occs[occ];
                            let m = &blocks.modules[&o.module.raw()];
                            cell_draft(ir, libs, c, &m.0, m.1.as_ref(), Some(&o.prefix))
                        }
                    })
                    .collect()
            });
        // The first error in item order.
        let mut all = Vec::new();
        for chunk in drafts {
            all.extend(chunk?);
        }
        Ok(Self::assemble(all.into_iter(), scopes, pin_files))
    }

    /// Numbers the objects in item order and builds the name tables.
    fn assemble(
        drafts: impl Iterator<Item = Draft>,
        scopes: Option<ScopeTree>,
        pin_files: Option<u32>,
    ) -> BitObjects {
        let mut objs: Vec<Obj> = Vec::new();
        let mut cells: Vec<CellObj> = Vec::new();
        let mut names: [Vec<(String, ObjRef)>; 3] = Default::default();
        let mut hier: Vec<(String, HierRow)> = Vec::new();
        let mut nets: Vec<u32> = Vec::new();
        for d in drafts {
            let base = u32::try_from(objs.len()).unwrap_or(u32::MAX);
            for (k, o) in d.objs.iter().enumerate() {
                let id = SrcPin(base + u32::try_from(k).unwrap_or(0));
                let (slot, obj) = match o.kind {
                    Kind::Port(_) => (Some(0), ObjRef::Port(id)),
                    Kind::Pin => (Some(1), ObjRef::Pin(id)),
                    Kind::Far => (None, ObjRef::Pin(id)),
                };
                if let Some(s) = slot {
                    names[s].extend(o.names.iter().map(|n| (n.clone(), obj)));
                }
            }
            if let Some(c) = d.cell {
                let id = u32::try_from(cells.len()).unwrap_or(u32::MAX);
                names[2].push((c.name.clone(), ObjRef::Cell(id)));
                cells.push(c);
            }
            nets.extend(d.objs.iter().filter_map(|o| o.buffer).flatten());
            nets.extend(d.hier.iter().map(|h| h.1));
            hier.extend(d.hier.into_iter().map(|(name, net, far, dir)| {
                (
                    name,
                    HierRow {
                        net,
                        far: base + far,
                        dir,
                    },
                )
            }));
            objs.extend(d.objs);
        }
        let table = |mut v: Vec<(String, ObjRef)>| {
            // The sort is total, so the table is the same however the pairs came.
            v.sort();
            v.dedup();
            let mut m: BTreeMap<String, Vec<ObjRef>> = BTreeMap::new();
            for (n, o) in v {
                m.entry(n).or_default().push(o);
            }
            m
        };
        let [p, q, r] = names;
        nets.sort_unstable();
        nets.dedup();
        let mut sinks: Vec<(u32, u32)> = hier.iter().map(|(_, r)| (r.net, r.far)).collect();
        sinks.sort_unstable();
        sinks.dedup();
        hier.sort_by(|a, b| (&a.0, a.1.far).cmp(&(&b.0, b.1.far)));
        let mut hier_map: BTreeMap<String, Vec<HierRow>> = BTreeMap::new();
        for (n, r) in hier {
            hier_map.entry(n).or_default().push(r);
        }
        BitObjects {
            objs,
            cells,
            ports: table(p),
            pins: table(q),
            cell_names: table(r),
            hier: hier_map,
            nets,
            sinks,
            scopes,
            dissolved: OnceLock::new(),
            pin_files,
            files: std::sync::Mutex::new(Vec::new()),
        }
    }

    /// The number of objects, far sides of hierarchy pins included. The numbers of the objects
    /// are `0..len()`.
    #[must_use]
    pub fn len(&self) -> usize {
        self.objs.len()
    }

    /// Whether there is no object.
    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.objs.is_empty()
    }

    /// Sets the global index of each file of the constraints that the next lookups read (the
    /// files of one mode, in order), so `pins_chosen_before` compares the stored file index with
    /// the record. A lookup over the whole constraints needs none.
    pub fn use_files(&self, global: Vec<u32>) {
        if let Ok(mut f) = self.files.lock() {
            *f = global;
        }
    }

    /// The signal an object stands for: the literal of its node. `None` for a cell, a net and an
    /// object with no node.
    #[must_use]
    pub fn root(&self, obj: ObjRef) -> Option<Lit> {
        match obj {
            ObjRef::Port(p) | ObjRef::Pin(p) => self.objs.get(p.0 as usize)?.lit,
            ObjRef::Cell(_) | ObjRef::Net(_) => None,
        }
    }

    /// The signal on the far side of a hierarchy pin of [`ObjectIndex::hier_pins`].
    #[must_use]
    pub fn hier_root(&self, pin: &HierPin) -> Option<Lit> {
        self.objs.get(pin.pin as usize)?.lit
    }

    /// Whether `text` is `cell/pin` of a fixed cell and `pin` is not one of its output pins: the
    /// pins the index holds are outputs only, so a clock defined on an input pin of a cell finds
    /// no object.
    #[must_use]
    pub fn names_input_pin_of_fixed_cell(&self, text: &str) -> bool {
        let (cell, leaf) = hier_name::split_leaf(text);
        match (cell, leaf) {
            (Some(cell), leaf) if !leaf.is_empty() => {
                self.cell_names.contains_key(cell) && !self.pins.contains_key(text)
            }
            _ => false,
        }
    }

    /// The nodes of the objects and hierarchy pins, ascending and once each.
    #[must_use]
    pub fn roots(&self, objs: &[ObjRef], hier: &[HierPin]) -> Vec<NodeId> {
        let mut out: Vec<NodeId> = objs
            .iter()
            .filter_map(|&o| self.root(o))
            .chain(hier.iter().filter_map(|h| self.hier_root(h)))
            .map(Lit::node)
            .collect();
        out.sort_unstable();
        out.dedup();
        out
    }

    fn table(&self, kind: QueryKind) -> Option<&BTreeMap<String, Vec<ObjRef>>> {
        match kind {
            QueryKind::Port => Some(&self.ports),
            QueryKind::Pin => Some(&self.pins),
            QueryKind::Cell => Some(&self.cell_names),
            QueryKind::Net | QueryKind::Register => None,
        }
    }
}

/// The output nodes of the fixed cells and instances of `top`: the live nodes of the module
/// (`BitIr::nodes_of`, one list as long as the module) cut into chunks, scanned in parallel,
/// joined in chunk order and sorted by owner.
fn scan_outputs(ir: &BitIr, top: BModuleId) -> Outputs {
    let nodes = ir.nodes_of(top);
    let parts: Vec<Outputs> = map_range(nodes.len().div_ceil(NODE_CHUNK), |chunk| {
        let mut out = Outputs::default();
        for &node in &nodes[chunk * NODE_CHUNK..nodes.len().min((chunk + 1) * NODE_CHUNK)] {
            let kind = ir.node_kind(node);
            if !matches!(kind, NodeKind::CellOut | NodeKind::InstOut) {
                continue;
            }
            let [a, b] = ir.fanins(node).map(Lit::raw);
            if kind == NodeKind::CellOut {
                if ir.cell_kind(CellId::new(a)) == CellKind::Fixed {
                    out.cells.push((a, b, node));
                }
            } else {
                out.insts.push((a, b, node));
            }
        }
        out
    });
    let mut all = Outputs::default();
    for p in parts {
        all.cells.extend(p.cells);
        all.insts.extend(p.insts);
    }
    all.cells.sort_unstable();
    all.insts.sort_unstable();
    all
}

fn invariant(what: String) -> Diagnostic {
    Diagnostic::new(SYN1021, what)
}

/// The names of the port bit `p` of the module that `scalar` describes.
fn port_names(
    ir: &BitIr,
    p: BPortId,
    scalar: &BTreeMap<u32, bool>,
) -> Result<Vec<String>, Diagnostic> {
    let info = ir.port_info(p);
    let bit = bit_of(ir, p, scalar)
        .map(|b| {
            i32::try_from(b).map_err(|_| {
                invariant(format!(
                    "the port {}[{b}] has a bit number that no name can carry",
                    ir.str(info.name)
                ))
            })
        })
        .transpose()?;
    let (name, vector) = craft_core::names::port_bit_names(ir.str(info.name), bit);
    Ok(std::iter::once(name).chain(vector).collect())
}

fn port_draft(ir: &BitIr, p: BPortId, scalar: &BTreeMap<u32, bool>) -> Result<Draft, Diagnostic> {
    let info = ir.port_info(p);
    // Only an input port has a node of its own. A clock defined on an output port reaches no
    // register (the timer's rule), so an output port is an object with no root.
    let (kind, lit) = match info.dir {
        BitPortDir::In => (PinKind::InPort, Some(Lit::from_raw(info.driver))),
        BitPortDir::Out | BitPortDir::TriOut => (PinKind::OutPort, None),
        BitPortDir::Inout => (PinKind::InOutPort, None),
    };
    Ok(Draft {
        objs: vec![Obj {
            kind: Kind::Port(kind),
            names: port_names(ir, p, scalar)?,
            lit,
            buffer: None,
        }],
        ..Draft::default()
    })
}

fn cell_draft(
    ir: &BitIr,
    libs: &LibSet,
    c: CellId,
    found: &Outputs,
    scopes: Option<&ScopeTree>,
    prefix: Option<&str>,
) -> Result<Draft, Diagnostic> {
    let plain = ir.str(ir.cell_name(c)).to_owned();
    let name = prefix.map_or_else(|| plain.clone(), |p| hier_name::object(p, &plain));
    let lib = ir.cell_libcell(c);
    let master = libs.master(lib);
    let (_, outputs) = ir.cell_master_pins(c);
    let pin_cell = ir.pin_cell_of(c);
    // The scope of a boundary buffer is the scope its row names, and the cell is named by the
    // one rule (`hier_name::boundary_pin_local` in the scope path): a row that says otherwise is
    // a fault of the table, never a pin to leave out.
    let alias = match pin_cell {
        None => None,
        Some(pc) => {
            let port = ir.pin_cell_port(pc);
            let bit = (!pc.scalar).then_some(pc.bit);
            let Some(scope) = scopes
                .and_then(|t| t.paths().get(pc.scope as usize))
                .map(craft_core::hier_name::HierPath::as_flat)
            else {
                return Err(invariant(format!(
                    "the boundary pin cell {plain} names scope {}, which the scope tree of the \
                     module does not have",
                    pc.scope
                )));
            };
            let local = hier_name::boundary_pin_local(port, bit);
            if hier_name::object(scope, &local) != plain {
                return Err(invariant(format!(
                    "the boundary pin cell {plain} is not the cell {local} of scope {scope:?}"
                )));
            }
            let alias = hier_name::port_pin(scope, port, bit);
            Some(prefix.map_or_else(|| alias.clone(), |p| hier_name::object(p, &alias)))
        }
    };
    let mut objs = Vec::new();
    for (k, &pin) in outputs.iter().enumerate() {
        let Some(p) = master.pins.get(usize::from(pin)) else {
            continue;
        };
        let Some(node) = u32::try_from(k).ok().and_then(|k| found.cell(c.raw(), k)) else {
            continue;
        };
        let mut names = vec![join_pin(&name, &p.name)];
        let buffer = pin_cell.and(alias.as_ref()).map(|a| {
            names.push(a.clone());
            let input = ir.cell_inputs(c).first().map_or(0, |l| l.raw());
            [input, Lit::new(node, false).raw()]
        });
        objs.push(Obj {
            kind: Kind::Pin,
            names,
            lit: Some(Lit::new(node, false)),
            buffer,
        });
    }
    Ok(Draft {
        objs,
        cell: Some(CellObj { name, lib }),
        ..Draft::default()
    })
}

fn inst_draft(ir: &BitIr, i: BInstId, found: &Outputs) -> Draft {
    let callee = ir.inst_callee(i);
    let inst_name = ir.str(ir.inst_name(i)).to_owned();
    let scalar = scalar_ports(ir, callee);
    let ports = ir.ports_of(callee);
    let side = |dir: BitPortDir| -> Vec<BPortId> {
        ports
            .iter()
            .copied()
            .filter(|&p| ir.port_info(p).dir == dir)
            .collect()
    };
    let pin_name = |p: BPortId| {
        let info = ir.port_info(p);
        hier_name::port_pin(&inst_name, ir.str(info.name), bit_of(ir, p, &scalar))
    };
    let mut d = Draft::default();
    let inputs = ir.inst_inputs(i);
    for (p, lit) in side(BitPortDir::In).into_iter().zip(inputs) {
        let name = pin_name(p);
        let far = Lit::from_raw(ir.port_info(p).driver);
        d.hier.push((
            name.clone(),
            lit.raw(),
            u32::try_from(d.objs.len()).unwrap_or(0),
            HierDir::Input,
        ));
        d.objs.push(Obj {
            kind: Kind::Far,
            names: vec![name],
            lit: Some(far),
            buffer: None,
        });
    }
    for (k, p) in side(BitPortDir::Out).into_iter().enumerate() {
        let Some(node) = u32::try_from(k).ok().and_then(|k| found.inst(i.raw(), k)) else {
            continue;
        };
        let name = pin_name(p);
        let lit = Lit::new(node, false);
        d.hier.push((
            name.clone(),
            lit.raw(),
            u32::try_from(d.objs.len()).unwrap_or(0),
            HierDir::Output,
        ));
        d.objs.push(Obj {
            kind: Kind::Far,
            names: vec![name],
            lit: Some(lit),
            buffer: None,
        });
    }
    d
}

impl ObjectIndex for BitObjects {
    fn kinds(&self) -> ObjKinds {
        ObjKinds::none()
            .with(QueryKind::Port)
            .with(QueryKind::Pin)
            .with(QueryKind::Cell)
    }

    fn find(
        &self,
        kind: QueryKind,
        pattern: &Pattern,
        budget: &mut u64,
    ) -> Result<Vec<ObjRef>, Diagnostic> {
        let Some(map) = self.table(kind) else {
            return Ok(Vec::new());
        };
        let mut hits: Vec<ObjRef> = names_matching(map, pattern, budget)?
            .into_iter()
            .map(|(_, o)| *o)
            .collect();
        hits.sort_unstable();
        hits.dedup();
        Ok(hits)
    }

    fn hier_pins(&self, pattern: &Pattern, budget: &mut u64) -> Result<Vec<HierPin>, Diagnostic> {
        let mut hits: Vec<HierPin> = names_matching(&self.hier, pattern, budget)?
            .into_iter()
            .map(|(name, r)| HierPin {
                name: name.to_owned(),
                net: r.net,
                pin: r.far,
                record: u32::MAX,
                dir: r.dir,
            })
            .collect();
        hits.sort_unstable();
        hits.dedup();
        Ok(hits)
    }

    fn boundary_input_net(&self, out: SrcPin) -> Option<Option<u32>> {
        let b = self.objs.get(out.0 as usize)?.buffer?;
        Some(Some(b[0]))
    }

    fn boundary_output_net(&self, out: SrcPin) -> Option<u32> {
        Some(self.objs.get(out.0 as usize)?.buffer?[1])
    }

    fn dissolved_pin_scope(&self, pattern: &Pattern) -> Option<String> {
        let tree = self.scopes.as_ref()?;
        // The scope of the pin is the part of the pattern before its last separator, written
        // out: `u1/clk_o` names the scope `u1`, `u*/clk_o` names none.
        let (scope, _) = hier_name::split_leaf(pattern.as_str());
        let scope = Pattern::parse(scope?).literal()?;
        let index = self.dissolved.get_or_init(|| {
            tree.paths()
                .iter()
                .skip(1)
                .map(|p| p.as_flat().to_owned())
                .collect()
        });
        index.contains(&scope).then_some(scope)
    }

    fn pins_chosen_before(&self, file: u32) -> bool {
        // The file index of a lookup is the index in the constraints of its mode; the record
        // counts the stored files of all modes, so it is compared by the global index.
        let global = self
            .files
            .lock()
            .ok()
            .and_then(|f| f.get(file as usize).copied())
            .unwrap_or(file);
        self.pin_files.is_some_and(|n| global >= n)
    }

    fn hier_far(&self, pin: &HierPin) -> Result<Far, String> {
        match self.objs.get(pin.pin as usize) {
            Some(o) if o.kind == Kind::Far => Ok(Far {
                pins: vec![SrcPin(pin.pin)],
                nets: Vec::new(),
                names: Vec::new(),
            }),
            _ => Err(format!("the pin {} is not a pin of this index", pin.name)),
        }
    }

    fn name(&self, obj: ObjRef) -> String {
        match obj {
            ObjRef::Port(p) | ObjRef::Pin(p) => self
                .objs
                .get(p.0 as usize)
                .and_then(|o| o.names.first().cloned())
                .unwrap_or_default(),
            ObjRef::Cell(c) => self
                .cells
                .get(c as usize)
                .map(|c| c.name.clone())
                .unwrap_or_default(),
            ObjRef::Net(_) => String::new(),
        }
    }

    fn all_names(&self, obj: ObjRef) -> Vec<String> {
        match obj {
            ObjRef::Port(p) | ObjRef::Pin(p) => self
                .objs
                .get(p.0 as usize)
                .map(|o| o.names.clone())
                .unwrap_or_default(),
            ObjRef::Cell(_) | ObjRef::Net(_) => vec![self.name(obj)],
        }
    }

    fn port_kind(&self, pin: SrcPin) -> Option<PinKind> {
        match self.objs.get(pin.0 as usize)?.kind {
            Kind::Port(k) => Some(k),
            Kind::Pin | Kind::Far => None,
        }
    }

    fn lib_cell(&self, cell: u32) -> Option<LibCellId> {
        self.cells.get(cell as usize).map(|c| c.lib)
    }
}

impl LookupNets for BitObjects {
    fn has_net(&self, net: u32) -> bool {
        self.nets.binary_search(&net).is_ok()
    }

    /// A net is the raw literal of a signal: node 0 is the constant, with either polarity.
    fn tie(&self, net: u32) -> bool {
        net >> 1 == 0
    }

    fn has_sink(&self, net: u32, pin: SrcPin) -> bool {
        self.sinks.binary_search(&(net, pin.0)).is_ok()
    }
}
