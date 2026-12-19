//! The Bit IR of one module with every instance copied into it: the flat view of the stage `lower`
//! and the measurement of `bench footprint`.
//!
//! The copy is the flat netlist of the module: one node per node of each occurrence, one
//! sequential element, cell and fixed cell per occurrence, no instance. Names of sequential
//! elements and fixed cells are the instance path, a `/`, and the name in the callee.
//!
//! # Layout
//!
//! An occurrence is one instance in the tree of the top. The top is occurrence 0 and the
//! others follow depth first in the order of the instance rows (a child right after its parent,
//! the occurrences below an earlier instance before a later instance), the order of the
//! hierarchy record. The raw rows of the body follow from the occurrences alone: node 0, one
//! node for each input of the top, then for each occurrence its gates and sequential elements
//! in the node order of its module and the outputs of its cells in cell order. The first row
//! of an occurrence in each table (nodes, sequential elements, cells, cell input literals,
//! master pins) is a prefix sum of the sizes of the occurrences before it, so a raw row is a
//! function of its occurrence and its place in the module.
//!
//! A literal of a callee is followed through the bindings (an input is the literal on the
//! pin of its instance in the parent, an output of an instance is the driver of the output
//! port of its callee) to the node that holds its value, with the complement of the bindings.
//! The walk keeps no state but a counter. Its length is the length of a chain of
//! bindings, in practice the depth of the hierarchy, and at most the number of ports of the
//! tree (more is a loop through the ports).
//!
//! # Order
//!
//! The numbering of the body is the raw order: the occurrences depth first, in each the
//! nodes in the module's own order, the outputs of a cell after the gates. It is a function
//! of the design only (the instance rows and the node rows), so it does not depend on the
//! schedule, the thread count or the block size. It is not a topological order of the whole
//! body (a gate of a parent reads the outputs of its children, which come later), and that is
//! the choice: each module keeps the order and the locality that its own passes already
//! see (the cover still breaks ties by node number). A
//! numbering by logic level (a topological order, found by the pass below and a counting
//! sort) spreads the gates of one cone over the whole body. The logic optimisation does not
//! depend on the numbering (it orders by structure, see the design page); `build_numbered`
//! gives the level numbering to the tests that show it.
//!
//! The same parallel breadth-first pass over the nodes (every round one map over the
//! frontier, tasks of at most 4,096 nodes) finds a loop that no instance of one module shows
//! and gives the polarity of the XOR nodes:
//!
//! The polarity of an XOR node (the flat node holds the XOR of the nodes that its operands
//! name; the node of the source differs by the complements of the operands, and the
//! complement of an operand that is itself an XOR is its polarity) is computed in the same
//! pass, when the node is reached, so a long XOR chain costs one step for each gate, once
//! (and one round of the pass for each gate on the chain).
//!
//! # Origin and regions
//!
//! The origin of every row is the number of its occurrence (the scope count of the flat module
//! is the number of occurrences; the rows of cell outputs read the origin of their cell). The
//! module carries the scope tree: the parent occurrence and the instance name of each scope
//! ([`BitIr::scope_tree`]), so a pass can name the common parent of two origins.
//!
//! A region tag of a row of a callee is carried as a new region, one for each occurrence and
//! tag of its module: the new ids follow from the prefix sum of the number of tags of each
//! occurrence. The tags of two occurrences of one module are two regions, and the tags of one
//! occurrence stay apart. The caller creates the regions in the design
//! ([`FlatPlan::for_each_region`] lists the occurrence and old tag of each new region, in
//! order) and passes the first id to [`FlatPlan::build`].
//!
//! # Scale and parallelism
//!
//! The unit of work of a table is a block of rows (one column chunk of 65,536 rows), made by
//! a [`Par`] and placed by block index, so the result is identical at any thread count. The
//! pass over the nodes works on frontiers cut into tasks of at most 4,096 nodes.
//!
//! Memory: the output, plus the raw body (about the same size), plus about 17 bytes for each
//! node for the pass (degrees, successor lists, polarity), plus the occurrence
//! table (about 30 bytes for each occurrence), a layout of each module (the size of its
//! source, shared by its occurrences) and, for each thread, one block. A walk keeps no table. The wires
//! add about 60 bytes for each wire member of each occurrence while they are joined.
//!
//! What is not parallel, and what it costs:
//!
//! - the walk of the module tree for the occurrence table: one step for each occurrence;
//! - the prefix sums over the occurrences: one add for each occurrence and table;
//! - the ports of the top and the scope names: one step for each port and occurrence;
//! - the flat names: one insert into the string table for each register and fixed cell (the
//!   table is also the collision check, `SYN1007`; the check that a name below the top is one
//!   segment, `SYN1013`, is made with the layout of its module);
//! - the wires: one entry of an ordered map for each wire member of each occurrence, and the
//!   union of the entries (the places of the members in each module are made in parallel with
//!   the layouts);
//! - the rounds of the pass: one barrier for each level of the longest path;
//! - `BitIr::from_flat_tables`: one pass over the rows for the per-module row lists.
//!
//! The copy refuses what it cannot do correctly ([`FlatRefusal`]): a tri-state port in any
//! module of the tree, an instance whose pins do not match the ports of its callee, an input
//! node that no port binds, a node with no copy, a cell without outputs that no wire names, a wire that an instance of a module drives, a loop through logic
//! (also through the ports of instances) and two elements with the same flat name. Nothing
//! becomes constant zero silently.

#![allow(
    clippy::many_single_char_names,
    reason = "ids of the source and the copy read best as c, i, k, m, n, s"
)]
#![allow(
    clippy::cast_possible_truncation,
    reason = "every count here is a row count of the source or of the copy: the source has fewer than 2^32 rows (u32 ids) and `FlatPlan::new` refuses a copy above `MAX_NODES` rows"
)]

use std::collections::{BTreeMap, BTreeSet};
use std::fmt;
use std::sync::Arc;
use std::sync::atomic::{AtomicU8, AtomicU32, Ordering};

use sc_api::diag::Diagnostic;
use sc_core::hier_name::{self, HierPath, SegError};
use sc_core::id::{DpRegionId, LibCellId};
use sc_db::{Column, LibSet};

use crate::codes::{BIT0002, BIT0105};
use crate::ids::{BInstId, BModuleId, BStrId, CellId, MAX_NODES, NONE, NodeId, SeqId};
use crate::ir::{BitIr, CellTable, InstTable, ModTable, NodeTable, PortTable, SeqTable, TriTable};
use crate::kind::{BitPortDir, CellKind, NodeKind};
use crate::lit::Lit;
use crate::verify::{
    Comb, ReadsAll, cell_kind_name, comb_from, comb_inputs, comb_mask, comb_why, loop_path,
    master_comb, node_kind_name,
};
use crate::wires::{Wire, WireMember};

/// What a flat copy holds besides the value.
#[derive(Copy, Clone, Debug, Default, PartialEq, Eq)]
pub struct FlatStats {
    /// Occurrences of modules copied, the top included.
    pub occurrences: u64,
}

/// Why a copy was refused. Each case has its own meaning, and a caller gives each its own code.
#[derive(Copy, Clone, Debug, PartialEq, Eq)]
pub enum FlatRefusal {
    /// A module of the tree has a tri-state port.
    TriState,
    /// An instance or a cell has other pin counts than its callee or its outputs.
    PortCount,
    /// An input node that no port binds, or a node that has no copy.
    Unbound,
    /// Two sequential elements, or two fixed cells, get the same flat name.
    Name,
    /// The name of an instance, a sequential element or a fixed cell holds the hierarchy
    /// separator `/`, so its flat name would read back as two names.
    Segment,
    /// A cell with no outputs.
    NoOutputs,
    /// A loop through logic that no instance breaks.
    Loop,
    /// A wire the copy cannot keep: an instance of a module drives it (the driver would be a
    /// node of the logic of the callee), or one of its members has no copy.
    Wire,
    /// A boundary pin that names a port bit the occurrence does not have, or one that is no
    /// input or output of its module.
    Pin,
}

/// The error of the flat copy.
#[derive(Clone, Debug)]
pub enum FlatError {
    /// The copy was refused; the text names the module, instance or element.
    Refused(FlatRefusal, String),
    /// A builder of the new value failed.
    Build(Diagnostic),
}

impl fmt::Display for FlatError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            FlatError::Refused(_, m) => f.write_str(m),
            FlatError::Build(d) => f.write_str(&d.message),
        }
    }
}

impl std::error::Error for FlatError {}

impl From<Diagnostic> for FlatError {
    fn from(d: Diagnostic) -> Self {
        FlatError::Build(d)
    }
}

fn refuse<T>(kind: FlatRefusal, message: String) -> Result<T, FlatError> {
    Err(FlatError::Refused(kind, message))
}

/// The refusal of `name`, the name of a `what` (instance, sequential element, fixed cell) of
/// module `mname`, that is no one segment of a path.
fn segment_refusal<T>(what: &str, name: &str, e: &SegError, mname: &str) -> Result<T, FlatError> {
    let why = match e {
        SegError::Empty => "is empty".to_owned(),
        SegError::Separator { .. } => "has the hierarchy separator `/` in its name".to_owned(),
    };
    refuse(
        FlatRefusal::Segment,
        format!("the {what} {name} of module {mname} {why}"),
    )
}

/// Refuses `name` of a `what` of module `mname` unless it is one segment of a path.
fn check_segment(what: &str, name: &str, mname: &str) -> Result<(), FlatError> {
    match hier_name::seg(name) {
        Ok(_) => Ok(()),
        Err(e) => segment_refusal(what, name, &e, mname),
    }
}

/// The path of the element or fixed cell `name` of a module at the instance path `path`. The
/// top (the root path) keeps its names as they are: a body that is already flat has names
/// of several segments (`u0/r[0]`) and the copy of it gives the same names. Below the top the
/// name is one segment ([`check_segment`] has refused anything else).
fn leaf_name(path: &HierPath, what: &str, name: &str, mname: &str) -> Result<HierPath, FlatError> {
    if path.is_root() {
        HierPath::parse(hier_name::Form::Flat, name)
            .or_else(|e| segment_refusal(what, name, &e, mname))
    } else {
        match hier_name::seg(name) {
            Ok(s) => Ok(path.join(s)),
            Err(e) => segment_refusal(what, name, &e, mname),
        }
    }
}

/// A parallel map: the one thing the copy needs from a runtime. `map(n, f)` is `f(0)` to
/// `f(n - 1)` in index order, in any schedule. A caller above this crate passes its own pool.
pub trait Par: Sync {
    /// The values `f(0)` to `f(n - 1)`, in index order.
    fn map<R: Send, F: Fn(usize) -> R + Sync>(&self, n: usize, f: F) -> Vec<R>;

    /// `f(k, part)` for the parts of `data` that `bounds` cut, in any schedule, and the values in
    /// part order: part `k` is `data[bounds[k]..bounds[k + 1]]`, so every element has one writer
    /// and the result does not depend on the schedule. A pool that runs the parts on several
    /// threads overrides it; the default runs them in order on the calling thread.
    ///
    /// # Panics
    /// When `bounds` is not ascending or ends past `data`.
    fn parts_mut<T: Send, R: Send, F: Fn(usize, &mut [T]) -> R + Sync>(
        &self,
        data: &mut [T],
        bounds: &[usize],
        f: F,
    ) -> Vec<R> {
        split_parts(data, bounds)
            .into_iter()
            .enumerate()
            .map(|(k, s)| f(k, s))
            .collect()
    }
}

/// The parts of `data` that `bounds` cut (see [`Par::parts_mut`]).
///
/// # Panics
/// When `bounds` is not ascending or ends past `data`.
pub fn split_parts<'a, T>(data: &'a mut [T], bounds: &[usize]) -> Vec<&'a mut [T]> {
    let mut parts = Vec::with_capacity(bounds.len().saturating_sub(1));
    let (_, mut rest) = data.split_at_mut(bounds.first().copied().unwrap_or(0));
    for w in bounds.windows(2) {
        let (head, tail) = rest.split_at_mut(w[1] - w[0]);
        parts.push(head);
        rest = tail;
    }
    parts
}

/// The map on the calling thread.
#[derive(Copy, Clone, Debug, Default)]
pub struct Serial;

impl Par for Serial {
    fn map<R: Send, F: Fn(usize) -> R + Sync>(&self, n: usize, f: F) -> Vec<R> {
        (0..n).map(f).collect()
    }
}

/// `f` on `0..n` through `par`, with the error of the lowest index.
fn run<P: Par, R: Send>(
    par: &P,
    n: usize,
    f: impl Fn(usize) -> Result<R, FlatError> + Sync,
) -> Result<Vec<R>, FlatError> {
    let v = par.map(n, f);
    if v.len() != n {
        return Err(FlatError::Build(Diagnostic::new(
            BIT0105,
            "the parallel map of the flat copy returned a wrong number of results",
        )));
    }
    v.into_iter().collect()
}

/// Rows of one column chunk of [`Column`]; the size of a block of rows.
const CHUNK: u32 = 65_536;

fn too_big(what: &str) -> FlatError {
    FlatError::Build(Diagnostic::new(
        BIT0002,
        format!("the flat copy would hold more {what} than a Bit IR holds"),
    ))
}

/// The layout of one module, shared by all its occurrences. Its size follows the module.
struct ModLayout {
    module: BModuleId,
    /// The gates and sequential nodes of the module, by node id: the rank is the position.
    gates: Vec<u32>,
    /// (rank, element row) of each sequential element, by rank.
    seqs: Vec<(u32, u32)>,
    /// The live cells, by row.
    cells: Vec<u32>,
    /// Before each cell, the output nodes, the input literals and the master pin rows of the
    /// cells before it; one more entry at the end.
    cell_out: Vec<u32>,
    cell_pin: Vec<u32>,
    cell_master: Vec<u32>,
    /// (input node, ordinal among the input ports), by node.
    inputs: Vec<(u32, u32)>,
    /// The raw driver literal of each output port.
    outs: Vec<u32>,
    /// The live instances, by row.
    insts: Vec<u32>,
    /// The instances that the copy keeps as instances (their callee is a stop module), by
    /// place in `insts`.
    stops: Vec<Stop>,
    /// Before each stopped instance, the output nodes and the input literals of the stopped
    /// instances before it; one more entry at the end.
    stop_out: Vec<u32>,
    stop_pin: Vec<u32>,
    /// The wires of the module, each as its members by place in this layout.
    wires: Vec<Vec<WireRef>>,
    /// The distinct region tags of the gates, elements and cells, sorted.
    regions: Vec<u32>,
}

/// An instance of a module in the stop set: the copy keeps it as an instance.
#[derive(Copy, Clone)]
struct Stop {
    /// Its place among the live instances of the module.
    k: u32,
    n_in: u32,
    n_out: u32,
}

impl ModLayout {
    /// Nodes of one occurrence: gates, cell outputs, then the outputs of the stopped instances.
    fn n_nodes(&self) -> u32 {
        self.gates.len() as u32
            + self.cell_out.last().copied().unwrap_or(0)
            + self.stop_out.last().copied().unwrap_or(0)
    }

    /// The first node (rank) of the outputs of the stopped instances.
    fn stop_rank(&self) -> u32 {
        self.gates.len() as u32 + self.cell_out.last().copied().unwrap_or(0)
    }

    fn n_stops(&self) -> u32 {
        self.stops.len() as u32
    }

    fn n_stop_pins(&self) -> u32 {
        self.stop_pin.last().copied().unwrap_or(0)
    }

    fn n_seqs(&self) -> u32 {
        self.seqs.len() as u32
    }

    fn n_cells(&self) -> u32 {
        self.cells.len() as u32
    }

    fn n_pins(&self) -> u32 {
        self.cell_pin.last().copied().unwrap_or(0)
    }

    fn n_masters(&self) -> u32 {
        self.cell_master.last().copied().unwrap_or(0)
    }

    fn rank_of_gate(&self, n: u32) -> Option<u32> {
        self.gates.binary_search(&n).ok().map(|r| r as u32)
    }
}

/// The key of a node of the wire union: the kind (0 port bit, 1 cell pin, 2 driver, 3 load) and
/// two numbers.
type WireKey = (u8, u32, u32);

/// The root of the set of `i` in the union `parent`.
fn find(parent: &mut [usize], mut i: usize) -> usize {
    while parent[i] != i {
        parent[i] = parent[parent[i]];
        i = parent[i];
    }
    i
}

/// A member of a wire of a module, by place in its layout, so that the members of each
/// occurrence are found without a search.
#[derive(Copy, Clone)]
enum WireRef {
    /// The port bit, by row in the source.
    Port(u32),
    /// The `inout` port bit `port` (row in the source) of the callee of the live instance `kid`.
    InstPin { kid: u32, port: u32 },
    /// The pin of the cell at place `cell` of the layout.
    CellPin { cell: u32, pin: u16 },
    /// The input `input` of the cell at place `cell`.
    Load { cell: u32, input: u32 },
    /// The output `out` of the cell at place `cell`.
    Drive { cell: u32, out: u32 },
}

/// The wires of module `m` as [`WireRef`]s. Done for each module once, in parallel with the
/// other modules; the merge over the occurrences is serial and small.
///
/// A member that has no place (an instance or a cell that is not live) and a driver that is an
/// output of an instance, whose logic would be the logic of the callee, are refused
/// ([`FlatRefusal::Wire`]).
fn wire_members(
    src: &BitIr,
    m: BModuleId,
    wires: &[Wire<'_>],
    insts: &[u32],
    cells: &[u32],
) -> Result<Vec<Vec<WireRef>>, FlatError> {
    let mname = src.module_name(m);
    let mut out = Vec::with_capacity(wires.len());
    for w in wires {
        let lost = |what: &str| -> FlatError {
            FlatError::Refused(
                FlatRefusal::Wire,
                format!(
                    "a member of the wire {:?} of module {mname} has no copy: {what}",
                    w.name
                ),
            )
        };
        let mut refs = Vec::with_capacity(w.members.len());
        for mem in &w.members {
            refs.push(match *mem {
                WireMember::Port(p) => WireRef::Port(p.raw()),
                WireMember::InstPin { inst, port } => {
                    let kid = insts
                        .binary_search(&inst.raw())
                        .map_err(|_| lost("an instance that is not live"))?;
                    WireRef::InstPin {
                        kid: kid as u32,
                        port: port.raw(),
                    }
                }
                WireMember::CellPin { cell, pin } => WireRef::CellPin {
                    cell: cells
                        .binary_search(&cell.raw())
                        .map_err(|_| lost("a cell that is not live"))? as u32,
                    pin,
                },
                WireMember::Load { cell, input } => WireRef::Load {
                    cell: cells
                        .binary_search(&cell.raw())
                        .map_err(|_| lost("a cell that is not live"))? as u32,
                    input,
                },
                WireMember::Drive(n) => {
                    let [row, k] = src.fanins(n).map(Lit::raw);
                    if src.node_kind(n) != NodeKind::CellOut {
                        return refuse(
                            FlatRefusal::Wire,
                            format!(
                                "the instance {} of module {mname} drives the wire {:?} with the logic of its callee, which a flat copy cannot keep as a wire",
                                src.str(src.inst_name(BInstId::new(row))),
                                w.name
                            ),
                        );
                    }
                    WireRef::Drive {
                        cell: cells
                            .binary_search(&row)
                            .map_err(|_| lost("a cell that is not live"))? as u32,
                        out: k,
                    }
                }
            });
        }
        out.push(refs);
    }
    Ok(out)
}

/// A column from whole chunks.
fn col<T: Clone>(chunks: Vec<Vec<T>>, b: u32) -> Result<Column<T>, FlatError> {
    let chunks = if b == CHUNK {
        chunks
    } else {
        // Blocks of another size (a test): cut the rows again into chunks.
        let mut out: Vec<Vec<T>> = Vec::new();
        for x in chunks.into_iter().flatten() {
            if out.last().is_none_or(|c| c.len() == CHUNK as usize) {
                out.push(Vec::new());
            }
            if let Some(c) = out.last_mut() {
                c.push(x);
            }
        }
        out
    };
    Column::from_chunks(chunks).map_err(|_| too_big("rows"))
}

fn count(n: usize) -> Result<u32, FlatError> {
    u32::try_from(n).map_err(|_| too_big("rows"))
}

/// The layout of module `m`, and the refusals that follow from the module alone.
///
/// `outs_of` is the number of output ports of a module.
#[allow(
    clippy::too_many_lines,
    reason = "one pass over the rows of the module"
)]
fn layout(
    src: &BitIr,
    m: BModuleId,
    is_top: bool,
    outs_of: &dyn Fn(u32) -> u32,
    stop_of: &dyn Fn(u32) -> Option<(u32, u32)>,
    comb: &Comb,
) -> Result<ModLayout, FlatError> {
    let mname = src.module_name(m);
    // The cells that a wire names as a pin or a load: a pad cell has no output, and is kept
    // when a wire names it.
    let wire_rows = src.wires_of(m);
    let mut wired: BTreeSet<u32> = BTreeSet::new();
    for w in &wire_rows {
        for mem in &w.members {
            if let WireMember::CellPin { cell, .. } | WireMember::Load { cell, .. } = mem {
                wired.insert(cell.raw());
            }
        }
    }
    let mut inputs = Vec::new();
    let mut outs = Vec::new();
    let mut n_in = 0u32;
    for p in src.ports_of(m) {
        let driver = *src.ports.driver.get(p.raw());
        match src.ports.dir.get(p.raw()) {
            BitPortDir::In => {
                inputs.push((Lit::from_raw(driver).node().raw(), n_in));
                n_in += 1;
            }
            BitPortDir::Out => outs.push(driver),
            BitPortDir::Inout => {}
            BitPortDir::TriOut => {
                return refuse(
                    FlatRefusal::TriState,
                    format!(
                        "module {mname} has the tri-state port {}[{}]",
                        src.str(BStrId::new(*src.ports.name.get(p.raw()))),
                        *src.ports.bit.get(p.raw())
                    ),
                );
            }
        }
    }
    inputs.sort_unstable();
    let mut gates = Vec::new();
    let mut seqs = Vec::new();
    let mut regions = BTreeSet::new();
    let insts_rows = src.insts_of(m);
    for &i in &insts_rows {
        check_segment("instance", src.str(src.inst_name(i)), mname)?;
    }
    for n in src.nodes_of(m) {
        match src.node_kind(n) {
            NodeKind::And | NodeKind::Xor => {
                gates.push(n.raw());
                regions.extend(src.node_dp_region(n).map(DpRegionId::raw));
            }
            NodeKind::Dff | NodeKind::Latch | NodeKind::ClockGate => {
                let Some(s) = src.seq_of(n) else {
                    return Err(FlatError::Build(Diagnostic::new(
                        BIT0105,
                        format!("{n} is a sequential node with no element row"),
                    )));
                };
                if !is_top {
                    check_segment("sequential element", src.str(src.seq_name(s)), mname)?;
                }
                seqs.push((count(gates.len())?, s.raw()));
                gates.push(n.raw());
                regions.extend(src.node_dp_region(n).map(DpRegionId::raw));
            }
            NodeKind::Input => {
                if inputs.binary_search_by_key(&n.raw(), |x| x.0).is_err() {
                    return refuse(
                        FlatRefusal::Unbound,
                        format!("input {n} of module {mname} is bound by no port"),
                    );
                }
            }
            NodeKind::InstOut => {
                let [i, k] = src.fanins(n).map(Lit::raw);
                // An output of an instance that is not live has no copy to check.
                if *src.insts.alive.get(i) {
                    let have = outs_of(*src.insts.callee.get(i));
                    if k >= have {
                        return refuse(
                            FlatRefusal::PortCount,
                            format!(
                                "output {k} of instance {} in module {mname} does not exist: it has {have}",
                                src.str(src.inst_name(BInstId::new(i)))
                            ),
                        );
                    }
                }
            }
            NodeKind::Const0 | NodeKind::CellOut => {}
        }
    }
    let mut cells = Vec::new();
    let (mut cell_out, mut cell_pin, mut cell_master) = (vec![0u32], vec![0u32], vec![0u32]);
    for c in src.cells_of(m) {
        let n_out = src.cell_output_count(c);
        if n_out == 0 && !wired.contains(&c.raw()) {
            return refuse(
                FlatRefusal::NoOutputs,
                format!("the cell {c} of module {mname} has no outputs"),
            );
        }
        let n_ins = src.cells.pins.get(c.raw())[1];
        let mut masters = 0;
        if src.cell_kind(c) == CellKind::Fixed {
            if !is_top {
                check_segment("fixed cell", src.str(src.cell_name(c)), mname)?;
            }
            let (pi, po) = src.cell_master_pins(c);
            if pi.len() != n_ins as usize {
                return refuse(
                    FlatRefusal::PortCount,
                    format!(
                        "the fixed cell {} of module {mname} has {} input pins and {n_ins} inputs",
                        src.str(src.cell_name(c)),
                        pi.len(),
                    ),
                );
            }
            if po.len() != n_out as usize {
                return refuse(
                    FlatRefusal::PortCount,
                    format!(
                        "the fixed cell {} of module {mname} has {} output pins and {n_out} outputs",
                        src.str(src.cell_name(c)),
                        po.len(),
                    ),
                );
            }
            masters = n_ins + n_out;
        }
        regions.extend(src.cell_dp_region(c).map(DpRegionId::raw));
        cells.push(c.raw());
        let last = |v: &Vec<u32>| v.last().copied().unwrap_or(0);
        let (o, p, ms) = (last(&cell_out), last(&cell_pin), last(&cell_master));
        cell_out.push(o.checked_add(n_out).ok_or_else(|| too_big("nodes"))?);
        cell_pin.push(p.checked_add(n_ins).ok_or_else(|| too_big("pins"))?);
        cell_master.push(ms.checked_add(masters).ok_or_else(|| too_big("pins"))?);
    }
    let insts: Vec<u32> = insts_rows.into_iter().map(BInstId::raw).collect();
    let mut stops = Vec::new();
    let (mut stop_out, mut stop_pin) = (vec![0u32], vec![0u32]);
    for (k, &i) in insts.iter().enumerate() {
        if let Some((n_in, n_out)) = stop_of(*src.insts.callee.get(i)) {
            stops.push(Stop {
                k: k as u32,
                n_in,
                n_out,
            });
            let last = |v: &Vec<u32>| v.last().copied().unwrap_or(0);
            let (o, p) = (last(&stop_out), last(&stop_pin));
            stop_out.push(o.checked_add(n_out).ok_or_else(|| too_big("nodes"))?);
            stop_pin.push(p.checked_add(n_in).ok_or_else(|| too_big("pins"))?);
        }
    }
    let wire_refs = wire_members(src, m, &wire_rows, &insts, &cells)?;
    let l = ModLayout {
        module: m,
        gates,
        seqs,
        cells,
        cell_out,
        cell_pin,
        cell_master,
        inputs,
        outs,
        insts,
        stops,
        stop_out,
        stop_pin,
        wires: wire_refs,
        regions: regions.into_iter().collect(),
    };
    if let Some((what, path)) = find_loop(src, &l, comb) {
        return refuse(
            FlatRefusal::Loop,
            format!(
                "loop through {what} in module {mname} without an instance: {}",
                path.join(" -> ")
            ),
        );
    }
    Ok(l)
}

/// The nodes a gate or cell output of the module reads, as ranks, for the loop search. Sources
/// (inputs, instance outputs, elements, the constant) have no edges: an instance or an element
/// breaks a loop.
fn succ(src: &BitIr, l: &ModLayout, comb: &Comb, rank: u32) -> Vec<u32> {
    let g = l.gates.len() as u32;
    let rank_of = |lit: Lit| -> Option<u32> {
        let n = lit.node();
        match src.node_kind(n) {
            NodeKind::And | NodeKind::Xor => l.rank_of_gate(n.raw()),
            NodeKind::CellOut => {
                let [c, pin] = src.fanins(n).map(Lit::raw);
                let ci = l.cells.binary_search(&c).ok()?;
                let out = l.cell_out[ci + 1] - l.cell_out[ci];
                (pin < out).then(|| g + l.cell_out[ci] + pin)
            }
            _ => None,
        }
    };
    if rank < g {
        let n = NodeId::new(l.gates[rank as usize]);
        match src.node_kind(n) {
            NodeKind::And | NodeKind::Xor => {
                src.fanins(n).into_iter().filter_map(rank_of).collect()
            }
            _ => Vec::new(),
        }
    } else {
        let k = rank - g;
        let ci = l.cell_out.partition_point(|&p| p <= k) - 1;
        let c = CellId::new(l.cells[ci]);
        let reads = comb_mask(src, comb, c, k - l.cell_out[ci]);
        src.cell_inputs(c)
            .into_iter()
            .enumerate()
            .filter(|(i, _)| reads.as_ref().is_none_or(|r| r[*i]))
            .filter_map(|(_, x)| rank_of(x))
            .collect()
    }
}

/// A description of a node on a loop through gates and cells of the module, and the nodes of
/// the loop in order (the first again at the end, at most [`crate::verify::LOOP_SHOWN`] of
/// them), if there is one. An iterative search with the size of the module.
fn find_loop(src: &BitIr, l: &ModLayout, comb: &Comb) -> Option<(String, Vec<String>)> {
    let total = l.stop_rank() as usize;
    let g = l.gates.len() as u32;
    // 0 not seen, 1 on the stack, 2 done.
    let mut color = vec![0u8; total];
    let what = |rank: u32| -> String {
        if rank < g {
            let n = NodeId::new(l.gates[rank as usize]);
            format!("{n} ({})", node_kind_name(src.node_kind(n)))
        } else {
            let ci = l.cell_out.partition_point(|&p| p <= rank - g) - 1;
            let c = CellId::new(l.cells[ci]);
            format!(
                "output {} of the {} cell {}",
                rank - g - l.cell_out[ci],
                cell_kind_name(src.cell_kind(c)),
                src.str(src.cell_name(c))
            )
        }
    };
    for start in 0..total {
        if color[start] != 0 {
            continue;
        }
        let mut stack: Vec<(u32, Vec<u32>, usize)> = Vec::new();
        color[start] = 1;
        stack.push((start as u32, succ(src, l, comb, start as u32), 0));
        while let Some(top) = stack.last_mut() {
            if top.2 < top.1.len() {
                let next = top.1[top.2];
                top.2 += 1;
                match color[next as usize] {
                    0 => {
                        color[next as usize] = 1;
                        let s = succ(src, l, comb, next);
                        stack.push((next, s, 0));
                    }
                    1 => {
                        let at = stack.iter().position(|e| e.0 == next).unwrap_or(0);
                        let ring: Vec<u32> = stack[at..].iter().map(|e| e.0).collect();
                        return Some((what(next), loop_path(&ring, what)));
                    }
                    _ => {}
                }
            } else {
                color[top.0 as usize] = 2;
                stack.pop();
            }
        }
    }
    None
}

/// What the fallback list of a plan holds for one library cell: the cell, the number of cell
/// rows of it, and the reasons that its outputs read every input, sorted.
pub type Fallback = (LibCellId, u32, Vec<ReadsAll>);

/// [`FlatPlan::cells_without_arcs`] of the tree of `top`, with no plan: for a design whose plan
/// is refused. `libs` is the library set of [`FlatPlan::new_with`].
#[must_use]
pub fn cells_without_arcs(src: &BitIr, top: BModuleId, libs: Option<&LibSet>) -> Vec<Fallback> {
    let comb = libs.map(|l| comb_inputs(src, l)).unwrap_or_default();
    let mut seen: BTreeSet<u32> = BTreeSet::new();
    seen.insert(top.raw());
    let mut stack = vec![top];
    let mut cells = Vec::new();
    while let Some(m) = stack.pop() {
        cells.extend(src.cells_of(m).into_iter().map(CellId::raw));
        for i in src.insts_of(m) {
            let c = src.inst_callee(i);
            if seen.insert(c.raw()) {
                stack.push(c);
            }
        }
    }
    fallbacks(src, &comb, cells.into_iter())
}

/// The library cells of the fixed cells `cells` that have an output whose inputs `comb` does not
/// list, with the number of cells of each and the reasons, in library cell order.
fn fallbacks(src: &BitIr, comb: &Comb, cells: impl Iterator<Item = u32>) -> Vec<Fallback> {
    let mut by: BTreeMap<u32, (u32, BTreeSet<ReadsAll>)> = BTreeMap::new();
    for c in cells {
        let c = CellId::new(c);
        if src.cell_kind(c) != CellKind::Fixed {
            continue;
        }
        let id = src.cell_libcell(c).raw();
        let (_, outs) = src.cell_master_pins(c);
        let whys: Vec<ReadsAll> = outs
            .iter()
            .filter_map(|&to| comb_why(comb, id, to))
            .collect();
        if !whys.is_empty() {
            let e = by.entry(id).or_default();
            e.0 += 1;
            e.1.extend(whys);
        }
    }
    by.into_iter()
        .map(|(id, (n, w))| (LibCellId::new(id), n, w.into_iter().collect()))
        .collect()
}

/// One occurrence in the tree of the top.
#[derive(Copy, Clone)]
struct Occ {
    /// Index of its module's layout.
    layout: u32,
    /// The parent occurrence, `NONE` for the top.
    parent: u32,
    /// The row of its instance in the parent, `NONE` for the top.
    inst: u32,
}

/// The instance path of occurrence `o`.
///
/// Only for messages: the names of the instances are checked by the plan, so the error text
/// that stands for a failure cannot occur on a plan.
fn path_of(src: &BitIr, occs: &[Occ], o: u32) -> String {
    occs_path(src, occs, o).map_or_else(|e| format!("<{e}>"), |p| p.as_flat().to_owned())
}

/// The instance path of occurrence `o`, as a [`HierPath`].
fn occs_path(src: &BitIr, occs: &[Occ], mut o: u32) -> Result<HierPath, SegError> {
    let mut parts: Vec<&str> = Vec::new();
    while o != 0 && o != NONE {
        let occ = occs[o as usize];
        parts.push(src.str(src.inst_name(BInstId::new(occ.inst))));
        o = occ.parent;
    }
    parts.reverse();
    parts.into_iter().try_fold(HierPath::root(), |p, n| {
        hier_name::seg(n).map(|s| p.join(s))
    })
}

/// The buffer cell of the boundary pins: its library cell and the pin indices (of the master) of
/// its input and output.
#[derive(Copy, Clone, Debug, PartialEq, Eq)]
pub struct PinBuffer {
    /// The library cell.
    pub cell: LibCellId,
    /// The input pin.
    pub input: u16,
    /// The output pin.
    pub output: u16,
}

/// A port bit of one occurrence that the copy keeps as a buffer ([`FlatPlan::hold_pins`]).
#[derive(Copy, Clone, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub struct PinPick {
    /// The occurrence (its scope in the copy); never the top.
    pub occ: u32,
    /// The row of the port in the source.
    pub port: crate::ids::BPortId,
    /// The port is a scalar of its module (one bit, bit 0, no declared range).
    pub scalar: bool,
}

/// The port bits that [`FlatPlan::pin_matches`] found.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct PinMatches {
    /// The input and output bits, in occurrence order and port order.
    pub picks: Vec<PinPick>,
    /// The `inout` bits: no buffer can stand there. (A tri-state port is refused by the layout.)
    pub inouts: Vec<PinPick>,
}

/// One kept port bit as the copy builds it.
#[derive(Clone, Debug)]
struct PinRow {
    pick: PinPick,
    out: bool,
    /// The place among the input ports, or among the output ports, of the module.
    ord: u32,
}

/// The boundary pins of a plan: their rows and where a walk meets them.
#[derive(Clone, Debug, Default)]
struct PinSet {
    rows: Vec<PinRow>,
    buffer: Option<PinBuffer>,
    in_at: BTreeMap<(u32, u32), u32>,
    out_at: BTreeMap<(u32, u32), u32>,
    /// A test fault: the buffer of an output stands on the wrong side of the binding, so the
    /// readers inside the scope read it too. The driver node of the output of an occurrence to
    /// the row of its buffer and whether the driver literal is complemented.
    inner: BTreeMap<(u32, u32), (u32, bool)>,
}

/// The flat copy of a module, laid out and checked, before any row of it is made.
pub struct FlatPlan<'a> {
    src: &'a BitIr,
    top: BModuleId,
    layouts: Vec<ModLayout>,
    /// The occurrences in depth-first order of the instances (the top is 0, a child follows
    /// its parent and the occurrences below the earlier instances).
    occs: Vec<Occ>,
    /// The occurrence of the k-th live instance of occurrence `o` is
    /// `kids[kid_base[o] + k]`.
    kid_base: Vec<u32>,
    kids: Vec<u32>,
    /// First row of each occurrence in each table, and the total; `occs.len() + 1` entries.
    node_base: Vec<u32>,
    seq_base: Vec<u32>,
    cell_base: Vec<u32>,
    pin_base: Vec<u32>,
    master_base: Vec<u32>,
    reg_base: Vec<u32>,
    /// First stopped instance row of each occurrence, and the first input literal of each, in
    /// the instance table of the copy; `occs.len() + 1` entries.
    stop_base: Vec<u32>,
    stop_pin_base: Vec<u32>,
    /// The number of input nodes of the top: they are nodes 1 to this.
    top_inputs: u32,
    /// The most bindings a literal can pass before it is a loop: the number of ports of all
    /// occurrences.
    max_chain: u32,
    /// What the outputs of the fixed cells read ([`comb_inputs`]); empty without a library set.
    comb: Comb,
    /// The boundary pins: with some, each base table above has one more entry, the rows of the
    /// buffers after those of the last occurrence (a pseudo-occurrence numbered `occs.len()`).
    pins: PinSet,
}

fn prefix(sizes: impl Iterator<Item = u32>, what: &str) -> Result<Vec<u32>, FlatError> {
    let mut out = vec![0u32];
    let mut at = 0u32;
    for s in sizes {
        at = at.checked_add(s).ok_or_else(|| too_big(what))?;
        out.push(at);
    }
    Ok(out)
}

impl<'a> FlatPlan<'a> {
    /// Checks the tree of `top` and lays the flat body out. The layouts of the modules are made
    /// by `par`, one task for each module.
    ///
    /// # Errors
    /// [`FlatError::Refused`] for what the modules of the tree make impossible (a tri-state
    /// port, an unbound input, a missing output pin, a cell without outputs, a loop, pin counts
    /// that do not fit), [`FlatError::Build`] when the flat body would be too large.
    #[allow(
        clippy::too_many_lines,
        reason = "the steps of the layout in their order"
    )]
    pub fn new<P: Par>(src: &'a BitIr, top: BModuleId, par: &P) -> Result<FlatPlan<'a>, FlatError> {
        Self::new_with(src, top, par, None, &[])
    }

    /// [`FlatPlan::new`] with the library set of the fixed cells. An output of a fixed cell
    /// reads the inputs that [`crate::verify::verify_with`] gives it in definite checks (the pins
    /// of its function and the `from` pins of its combinational arcs, with bidirectional pins cut
    /// at the cell boundary); an output with no arc from an input to an output, such as a memory
    /// with a registered read or an uncharacterized cell without arcs (`ReadsAll::NoArcs`), breaks
    /// paths through it in the copy (`BIT0128` warns on `NoArcs` cycles in the verifier). For a
    /// cell that the set does not have, a master without Liberty data, any other uncharacterized
    /// output, or without a set, an output reads every input ([`FlatPlan::cells_without_arcs`]
    /// lists them). The checks of the modules and of the flat body use this one rule.
    ///
    /// An instance of a module in `stop` stays an instance in the copy: its inputs are the
    /// literals that its parent binds, its outputs are `InstOut` nodes of the copy and its name
    /// is the instance path. The tree below it is not walked. With an empty `stop` the copy
    /// has no instance.
    ///
    /// # Errors
    /// As [`FlatPlan::new`].
    #[allow(
        clippy::too_many_lines,
        reason = "the steps of the layout in their order"
    )]
    pub fn new_with<P: Par>(
        src: &'a BitIr,
        top: BModuleId,
        par: &P,
        libs: Option<&LibSet>,
        stop: &[BModuleId],
    ) -> Result<FlatPlan<'a>, FlatError> {
        let comb = libs.map(|l| comb_inputs(src, l)).unwrap_or_default();
        let mut stops: Vec<BModuleId> = stop.to_vec();
        stops.sort_unstable();
        let is_stop = |m: BModuleId| m != top && stops.binary_search(&m).is_ok();
        // The modules below the top, with the top, by id: the walk does not go below a stop
        // module, which is listed for its ports only.
        let mut seen: BTreeSet<u32> = BTreeSet::new();
        seen.insert(top.raw());
        let mut stack = vec![top];
        while let Some(m) = stack.pop() {
            for i in src.insts_of(m) {
                let c = src.inst_callee(i);
                if seen.insert(c.raw()) && !is_stop(c) {
                    stack.push(c);
                }
            }
        }
        let modules: Vec<u32> = seen
            .iter()
            .copied()
            .filter(|&m| !is_stop(BModuleId::new(m)))
            .collect();
        // The input and output ports of every module in the tree and of the stop modules.
        let ports_of: BTreeMap<u32, (u32, u32)> = seen
            .iter()
            .map(|&m| {
                let (mut n_in, mut n_out) = (0u32, 0u32);
                for p in src.ports_of(BModuleId::new(m)) {
                    match src.ports.dir.get(p.raw()) {
                        BitPortDir::In => n_in += 1,
                        BitPortDir::Out => n_out += 1,
                        _ => {}
                    }
                }
                (m, (n_in, n_out))
            })
            .collect();
        let outs_of = |m: u32| ports_of.get(&m).map_or(0, |p| p.1);
        let stop_of = |m: u32| -> Option<(u32, u32)> {
            if is_stop(BModuleId::new(m)) {
                ports_of.get(&m).copied()
            } else {
                None
            }
        };
        let layouts = run(par, modules.len(), |k| {
            layout(
                src,
                BModuleId::new(modules[k]),
                modules[k] == top.raw(),
                &outs_of,
                &stop_of,
                &comb,
            )
        })?;
        let lidx =
            |m: BModuleId| -> u32 { modules.binary_search(&m.raw()).map_or(NONE, |k| k as u32) };
        let n_in_of = |l: &ModLayout| l.inputs.len() as u32;
        // The occurrences, depth first.
        let mut occs = vec![Occ {
            layout: lidx(top),
            parent: NONE,
            inst: NONE,
        }];
        let mut kid_base = vec![0u32];
        let mut kids = vec![NONE; layouts[occs[0].layout as usize].insts.len()];
        let mut work: Vec<(u32, usize)> = vec![(0, 0)];
        while let Some(&(o, k)) = work.last() {
            let l = &layouts[occs[o as usize].layout as usize];
            if k == l.insts.len() {
                work.pop();
                continue;
            }
            if let Some(w) = work.last_mut() {
                w.1 += 1;
            }
            let ir = l.insts[k];
            let callee = BModuleId::new(*src.insts.callee.get(ir));
            let cl = lidx(callee);
            let have = src.insts.pins.get(ir)[1];
            let want = match stop_of(callee.raw()) {
                Some((n_in, _)) => n_in,
                None => n_in_of(&layouts[cl as usize]),
            };
            if have != want {
                let path = occs_path(src, &occs, o)
                    .and_then(|p| {
                        hier_name::seg(src.str(src.inst_name(BInstId::new(ir)))).map(|s| p.join(s))
                    })
                    .map_or_else(|e| format!("<{e}>"), |p| p.as_flat().to_owned());
                return refuse(
                    FlatRefusal::PortCount,
                    format!(
                        "the instance {path} of module {} binds {have} inputs, the module has {want}",
                        src.module_name(callee)
                    ),
                );
            }
            if stop_of(callee.raw()).is_some() {
                // Kept as an instance: no occurrence, no walk below it.
                continue;
            }
            if work.len() > layouts.len() {
                return refuse(
                    FlatRefusal::Loop,
                    format!("the module {} instantiates itself", src.module_name(callee)),
                );
            }
            let id = count(occs.len())?;
            occs.push(Occ {
                layout: cl,
                parent: o,
                inst: ir,
            });
            kid_base.push(count(kids.len())?);
            kids.resize(kids.len() + layouts[cl as usize].insts.len(), NONE);
            kids[(kid_base[o as usize] as usize) + k] = id;
            work.push((id, 0));
        }
        count(occs.len())?;
        let layouts_ref = &layouts;
        let of =
            |f: fn(&ModLayout) -> u32| occs.iter().map(move |o| f(&layouts_ref[o.layout as usize]));
        let top_inputs = n_in_of(&layouts[occs[0].layout as usize]);
        let mut node_base = prefix(of(ModLayout::n_nodes), "nodes")?;
        // Node 0 and the inputs of the top come first.
        let head = 1 + top_inputs;
        for b in &mut node_base {
            *b = b.checked_add(head).ok_or_else(|| too_big("nodes"))?;
        }
        if *node_base.last().unwrap_or(&0) > MAX_NODES {
            return Err(too_big("nodes"));
        }
        let seq_base = prefix(of(ModLayout::n_seqs), "elements")?;
        let cell_base = prefix(of(ModLayout::n_cells), "cells")?;
        let pin_base = prefix(of(ModLayout::n_pins), "pins")?;
        let master_base = prefix(of(ModLayout::n_masters), "pins")?;
        let reg_base = prefix(of(|l| l.regions.len() as u32), "regions")?;
        let stop_base = prefix(of(ModLayout::n_stops), "instances")?;
        let stop_pin_base = prefix(of(ModLayout::n_stop_pins), "pins")?;
        let ports: u64 = layouts_ref
            .iter()
            .map(|l| (l.inputs.len() + l.outs.len()) as u64)
            .sum();
        let max_chain = u32::try_from(ports + 4).map_err(|_| too_big("ports"))?;
        Ok(FlatPlan {
            src,
            top,
            layouts,
            occs,
            kid_base,
            kids,
            node_base,
            seq_base,
            cell_base,
            pin_base,
            master_base,
            reg_base,
            stop_base,
            stop_pin_base,
            top_inputs,
            max_chain,
            comb,
            pins: PinSet::default(),
        })
    }

    /// The fixed cells of the tree that the loop checks take as reading every input at some
    /// output, because the library set gives no data for it (no library set, a cell the set
    /// does not have, a master without Liberty data, or an output with no function that is not
    /// clocked only, or a pin the data does not have): the library cell and the number of cell
    /// rows in the modules of the tree and the reasons, in library cell order.
    #[must_use]
    pub fn cells_without_arcs(&self) -> Vec<Fallback> {
        fallbacks(
            self.src,
            &self.comb,
            self.layouts.iter().flat_map(|l| l.cells.iter().copied()),
        )
    }

    /// The number of occurrences, the top included.
    #[must_use]
    pub fn occurrences(&self) -> u64 {
        self.occs.len() as u64
    }

    /// The number of regions the copy needs: one for each tag of each occurrence.
    #[must_use]
    pub fn region_count(&self) -> u32 {
        self.reg_base.last().copied().unwrap_or(0)
    }

    /// Calls `f` with the occurrence and the tag of the callee of each new region, in the
    /// order of their ids.
    pub fn for_each_region(&self, mut f: impl FnMut(u32, DpRegionId)) {
        for (o, occ) in self.occs.iter().enumerate() {
            for &r in &self.layouts[occ.layout as usize].regions {
                f(o as u32, DpRegionId::new(r));
            }
        }
    }

    /// The instance path of occurrence `o`: empty for the top.
    #[must_use]
    pub fn path(&self, o: u32) -> String {
        path_of(self.src, &self.occs, o)
    }

    /// The module of occurrence `o` in the source.
    #[must_use]
    pub fn module(&self, o: u32) -> BModuleId {
        self.layouts[self.occs[o as usize].layout as usize].module
    }

    /// The parent row of each occurrence (`u32::MAX` for the top): the scope tree of the origins
    /// of the flat body.
    #[must_use]
    pub fn origin_parents(&self) -> Vec<u32> {
        self.occs.iter().map(|o| o.parent).collect()
    }

    /// The port bits of the occurrences below the top whose pin the caller wants: `scope_ok` is
    /// asked once for the path of each occurrence and says whether any pin of it can match (a
    /// cheap test, so the ports of the other occurrences are not looked at), and `pin_ok` for
    /// the flat text of each pin of an accepted occurrence (`path/port`, or `path/port[bit]` for
    /// a vector port). The matches are in occurrence order and port order. Parallel by block of
    /// occurrences, the same at any thread count.
    ///
    /// # Errors
    /// [`FlatError::Build`] when a task is lost.
    pub fn pin_matches<P: Par>(
        &self,
        par: &P,
        scope_ok: &(dyn Fn(&str) -> bool + Sync),
        pin_ok: &(dyn Fn(&str) -> bool + Sync),
    ) -> Result<PinMatches, FlatError> {
        const BLOCK: u32 = 256;
        let n = count(self.occs.len())?;
        let parts = run(par, nblocks(n, BLOCK), |blk| {
            let mut out = PinMatches::default();
            for o in span(blk, n, BLOCK) {
                if o == 0 {
                    continue;
                }
                let path = self.path(o);
                if !scope_ok(&path) {
                    continue;
                }
                let m = self.layout_of(o).module;
                let mut ports = self.src.ports_of(m);
                ports.extend(self.src.inouts_of(m));
                let mut groups: BTreeMap<u32, (u32, u32, bool)> = BTreeMap::new();
                for &p in &ports {
                    let g = groups
                        .entry(*self.src.ports.name.get(p.raw()))
                        .or_insert((0, 0, false));
                    g.0 += 1;
                    g.1 = g.1.max(*self.src.ports.bit.get(p.raw()));
                    g.2 |= *self.src.ports.vector.get(p.raw()) != 0;
                }
                for p in ports {
                    let (name_id, bit) = (
                        *self.src.ports.name.get(p.raw()),
                        *self.src.ports.bit.get(p.raw()),
                    );
                    let name = self.src.strings.get(name_id);
                    let scalar = groups
                        .get(&name_id)
                        .is_some_and(|g| g.0 == 1 && g.1 == 0 && !g.2);
                    let local = if scalar {
                        name.to_string()
                    } else {
                        format!("{name}[{bit}]")
                    };
                    if !pin_ok(&hier_name::object_parts(&path, &local).concat()) {
                        continue;
                    }
                    let pick = PinPick {
                        occ: o,
                        port: p,
                        scalar,
                    };
                    match self.src.ports.dir.get(p.raw()) {
                        BitPortDir::In | BitPortDir::Out => out.picks.push(pick),
                        _ => out.inouts.push(pick),
                    }
                }
            }
            Ok(out)
        })?;
        let mut all = PinMatches::default();
        for mut part in parts {
            all.picks.append(&mut part.picks);
            all.inouts.append(&mut part.inouts);
        }
        Ok(all)
    }

    /// The flat text of the pin `pick` (`path/port` or `path/port[bit]`).
    #[must_use]
    pub fn pin_label(&self, pick: &PinPick) -> String {
        let name = self
            .src
            .strings
            .get(*self.src.ports.name.get(pick.port.raw()));
        let local = if pick.scalar {
            name.to_string()
        } else {
            format!("{name}[{}]", self.src.ports.bit.get(pick.port.raw()))
        };
        hier_name::object_parts(&self.path(pick.occ), &local).concat()
    }

    /// The module of the occurrence of `pick`, whether the port is an output, and its place among
    /// the input ports or the output ports of the module (the position that the facts of the
    /// ports use). `None` when the pick is no input or output of the module of its occurrence.
    #[must_use]
    pub fn pin_place(&self, pick: &PinPick) -> Option<(BModuleId, bool, u32)> {
        let m = self
            .layouts
            .get(self.occs.get(pick.occ as usize)?.layout as usize)?
            .module;
        let row = pick.port.raw();
        if row >= self.src.ports.dir.len() || *self.src.ports.module.get(row) != m.raw() {
            return None;
        }
        let dir = *self.src.ports.dir.get(row);
        if !matches!(dir, BitPortDir::In | BitPortDir::Out) {
            return None;
        }
        let ord = self
            .src
            .ports_of(m)
            .into_iter()
            .take_while(|p| p.raw() != row)
            .filter(|p| self.src.ports.dir.get(p.raw()) == &dir)
            .count();
        Some((m, dir == BitPortDir::Out, ord as u32))
    }

    /// Keeps the port bits `picks` as buffers of the copy: each is a fixed cell of `buffer` named
    /// by [`hier_name::boundary_pin_local`] in the scope of its occurrence, which stands where the
    /// value crosses the port (on the output of the child, or on the input of the child). The
    /// walk from a literal stops at the buffer. The picks are put in order and repeats dropped.
    /// With `libs` the arcs of the buffer are known to the loop checks.
    ///
    /// # Errors
    /// [`FlatRefusal::Pin`] for a pick that is no input or output of the module of its occurrence
    /// or is the top, [`FlatError::Build`] when the copy would be too large.
    pub fn hold_pins(
        mut self,
        picks: &[PinPick],
        buffer: PinBuffer,
        libs: Option<&LibSet>,
    ) -> Result<Self, FlatError> {
        let mut sorted = picks.to_vec();
        sorted.sort_unstable();
        sorted.dedup();
        let mut set = PinSet {
            buffer: Some(buffer),
            ..PinSet::default()
        };
        for pick in sorted {
            let place = if pick.occ == 0 {
                None
            } else {
                self.pin_place(&pick)
            };
            let Some((_, out, ord)) = place else {
                return refuse(
                    FlatRefusal::Pin,
                    format!(
                        "the port row {} has no binding at the occurrence {}",
                        pick.port.raw(),
                        pick.occ
                    ),
                );
            };
            let j = count(set.rows.len())?;
            let map = if out { &mut set.out_at } else { &mut set.in_at };
            map.insert((pick.occ, ord), j);
            set.rows.push(PinRow { pick, out, ord });
        }
        if set.rows.is_empty() {
            return Ok(self);
        }
        let n = count(set.rows.len())?;
        let last = |v: &[u32]| v.last().copied().unwrap_or(0);
        let nodes = last(&self.node_base)
            .checked_add(n)
            .ok_or_else(|| too_big("nodes"))?;
        if nodes > MAX_NODES {
            return Err(too_big("nodes"));
        }
        self.node_base.push(nodes);
        self.cell_base.push(last(&self.cell_base) + n);
        self.pin_base.push(last(&self.pin_base) + n);
        self.master_base.push(last(&self.master_base) + 2 * n);
        if let Some(l) = libs
            && buffer.cell.raw() < l.cell_count()
        {
            self.comb
                .entry(buffer.cell.raw())
                .or_insert_with(|| master_comb(l.master(buffer.cell)));
        }
        self.pins = set;
        Ok(self)
    }

    /// A test hook: the buffer of an output stands on the wrong side of the binding. The readers
    /// inside the scope read the buffer too, not the driver of the output, so the logic of the
    /// scope sits behind its own pin.
    #[doc(hidden)]
    #[must_use]
    pub fn buffers_on_the_wrong_side(mut self) -> Self {
        let mut inner = BTreeMap::new();
        for (j, row) in self.pins.rows.iter().enumerate() {
            if !row.out {
                continue;
            }
            let Some(&d) = self.layout_of(row.pick.occ).outs.get(row.ord as usize) else {
                continue;
            };
            let d = Lit::from_raw(d);
            inner.insert((row.pick.occ, d.node().raw()), (j as u32, d.is_compl()));
        }
        self.pins.inner = inner;
        self
    }

    /// The number of boundary pins the copy holds.
    #[must_use]
    pub fn held_pins(&self) -> usize {
        self.pins.rows.len()
    }

    /// The index of the pseudo-occurrence that holds the rows of the pin buffers (the number of
    /// occurrences), meaningful only with pins.
    fn tail(&self) -> u32 {
        self.occs.len() as u32
    }

    /// The module that the plan is for.
    #[must_use]
    pub fn top(&self) -> BModuleId {
        self.top
    }

    /// The text of a loop through the flat body, given as raw nodes in order, each reading the
    /// next and the last reading the first: the first cell on it with its occurrence path, and
    /// a path of nodes, each as the occurrence and the node or cell output.
    fn explain_loop(&self, nodes: &Blocks<RawNodes>, ring: &[u32]) -> String {
        let src = self.src;
        let top = |o: u32| -> String {
            let p = self.path(o);
            if p.is_empty() { "<top>".to_owned() } else { p }
        };
        let text = |v: u32| -> String {
            let head = 1 + self.top_inputs;
            if v < head {
                return format!("input {v} of the top");
            }
            let o = Self::occ_of(&self.node_base, v);
            if o == self.tail() {
                let pick = self.pins.rows[(v - self.node_base[o as usize]) as usize].pick;
                return format!("{} (boundary pin)", self.pin_label(&pick));
            }
            let l = self.layout_of(o);
            let rank = v - self.node_base[o as usize];
            let g = l.gates.len() as u32;
            if rank < g {
                let n = NodeId::new(l.gates[rank as usize]);
                format!("{} {n} ({})", top(o), node_kind_name(src.node_kind(n)))
            } else if rank >= l.stop_rank() {
                let k = rank - l.stop_rank();
                let si = l.stop_out.partition_point(|&p| p <= k) - 1;
                let i = BInstId::new(l.insts[l.stops[si].k as usize]);
                format!(
                    "{} output {} (instance)",
                    sc_core::hier_name::object(&top(o), src.str(src.inst_name(i))),
                    k - l.stop_out[si]
                )
            } else {
                let k = rank - g;
                let ci = l.cell_out.partition_point(|&p| p <= k) - 1;
                let c = CellId::new(l.cells[ci]);
                format!(
                    "{} output {} ({} cell)",
                    sc_core::hier_name::object(&top(o), src.str(src.cell_name(c))),
                    k - l.cell_out[ci],
                    cell_kind_name(src.cell_kind(c))
                )
            }
        };
        let cell = ring.iter().find(|&&v| {
            nodes.get(v).0 == NodeKind::CellOut && Self::occ_of(&self.node_base, v) != self.tail()
        });
        let lead = cell.map_or(String::new(), |&v| {
            let o = Self::occ_of(&self.node_base, v);
            let l = self.layout_of(o);
            let k = v - self.node_base[o as usize] - l.gates.len() as u32;
            let ci = l.cell_out.partition_point(|&p| p <= k) - 1;
            let c = CellId::new(l.cells[ci]);
            let p = occs_path(src, &self.occs, o)
                .map_err(|e| e.to_string())
                .and_then(|p| {
                    leaf_name(&p, "fixed cell", src.str(src.cell_name(c)), "")
                        .map_err(|e| e.to_string())
                })
                .map_or_else(|e| format!("<{e}>"), |p| p.as_flat().to_owned());
            format!(" through the cell {p}")
        });
        format!(
            "loop through logic across the ports of the instances{lead}: {}",
            loop_path(ring, text).join(" -> ")
        )
    }

    fn layout_of(&self, o: u32) -> &ModLayout {
        &self.layouts[self.occs[o as usize].layout as usize]
    }

    /// The occurrence of row `r` of a table with the first rows `base`.
    fn occ_of(base: &[u32], r: u32) -> u32 {
        (base.partition_point(|&b| b <= r) - 1) as u32
    }

    fn tag(&self, o: u32, old: Option<DpRegionId>, region_base: Option<u32>) -> Option<DpRegionId> {
        let base = region_base?;
        let old = old?;
        let l = self.layout_of(o);
        let k = l.regions.binary_search(&old.raw()).ok()?;
        Some(DpRegionId::new(base + self.reg_base[o as usize] + k as u32))
    }

    /// The flat body, with the tags carried as the regions from `region_base` on (the ids of
    /// [`FlatPlan::for_each_region`]), or no tags with `None`.
    ///
    /// # Errors
    /// [`FlatError::Refused`] for a node with no copy or a pin that does not exist, a loop, a
    /// flat name that two elements or two fixed cells have; [`FlatError::Build`] for a builder.
    pub fn build<P: Par>(&self, par: &P, region_base: Option<u32>) -> Result<BitIr, FlatError> {
        self.build_blocks(par, region_base, CHUNK)
    }

    /// [`FlatPlan::build`] with blocks of `block` rows (a hook for the tests: the result does
    /// not depend on it).
    ///
    /// # Errors
    /// As [`FlatPlan::build`].
    #[doc(hidden)]
    pub fn build_blocks<P: Par>(
        &self,
        par: &P,
        region_base: Option<u32>,
        block: u32,
    ) -> Result<BitIr, FlatError> {
        self.build_numbered(par, region_base, block, false)
    }

    /// [`FlatPlan::build_blocks`] with the numbering by logic level and raw row when `level` is
    /// set, instead of the raw layout order (a hook for the tests: the same design under two
    /// numberings).
    ///
    /// # Errors
    /// As [`FlatPlan::build`].
    #[doc(hidden)]
    #[allow(clippy::too_many_lines, reason = "the stages of the copy in order")]
    pub fn build_numbered<P: Par>(
        &self,
        par: &P,
        region_base: Option<u32>,
        block: u32,
        level: bool,
    ) -> Result<BitIr, FlatError> {
        let b = block.max(1);
        let src = self.src;
        let top = self.top;
        // Stage 1, serial and small: the strings, the ports of the top and the names.
        let mut st = Strings::default();
        let mname = st.intern(src.module_name(top));
        let mut ports = PortTable::default();
        let mut top_in_ports: Vec<u32> = Vec::new();
        let mut out_ports: Vec<(u32, u32)> = Vec::new();
        for p in src.ports_of(top) {
            let row = ports.bit.len();
            let name = st.intern(src.str(BStrId::new(*src.ports.name.get(p.raw()))));
            ports.bit.push(*src.ports.bit.get(p.raw()));
            ports.vector.push(*src.ports.vector.get(p.raw()));
            ports.dir.push(*src.ports.dir.get(p.raw()));
            ports.module.push(0);
            ports.name.push(name);
            if src.ports.dir.get(p.raw()) == &BitPortDir::In {
                let node = 1 + top_in_ports.len() as u32;
                ports.driver.push(node << 1);
                top_in_ports.push(row);
            } else {
                ports.driver.push(NONE);
                out_ports.push((row, *src.ports.driver.get(p.raw())));
            }
        }
        // The `inout` ports of the top: port rows with no driver, by the row of the source.
        let mut top_inouts: BTreeMap<u32, u32> = BTreeMap::new();
        for p in src.inouts_of(top) {
            let row = ports.bit.len();
            let name = st.intern(src.str(BStrId::new(*src.ports.name.get(p.raw()))));
            ports.bit.push(*src.ports.bit.get(p.raw()));
            ports.vector.push(*src.ports.vector.get(p.raw()));
            ports.dir.push(BitPortDir::Inout);
            ports.module.push(0);
            ports.name.push(name);
            ports.driver.push(NONE);
            top_inouts.insert(p.raw(), row);
        }
        let walk = Walk {
            p: self,
            bypass: false,
        };
        let mut out_raw = Vec::with_capacity(out_ports.len());
        for &(_, driver) in &out_ports {
            out_raw.push(walk.resolve(0, Lit::from_raw(driver))?);
        }
        let empty = st.intern("");
        let names = self.names(&mut st, empty)?;
        let mut pin_rows = crate::ir::PinCellMap::new();
        for (row, &name) in self.pins.rows.iter().zip(&names.pin) {
            let port = row.pick.port.raw();
            let port_id = st.intern(src.strings.get(*src.ports.name.get(port)));
            pin_rows.insert(
                (0, name),
                crate::ir::PinCell {
                    scope: row.pick.occ,
                    port: port_id,
                    bit: if row.pick.scalar {
                        0
                    } else {
                        *src.ports.bit.get(port)
                    },
                    scalar: row.pick.scalar,
                    output: row.out,
                },
            );
        }
        let scope_modules: Vec<u32> = (0..count(self.occs.len())?)
            .map(|o| st.intern(src.module_name(self.layout_of(o).module)))
            .collect();
        let scope_names: Vec<u32> = self
            .occs
            .iter()
            .map(|o| {
                if o.inst == NONE {
                    empty
                } else {
                    st.intern(src.str(src.inst_name(BInstId::new(o.inst))))
                }
            })
            .collect();

        // Stage 2, parallel: the raw body. Its node numbers are the layout order (the
        // occurrences depth first); a literal names the node that holds the value and the
        // complement of the bindings only.
        let head = 1 + self.top_inputs;
        let total = *self.node_base.last().unwrap_or(&head);
        let raw_nodes = Blocks::new(
            b,
            run(par, nblocks(total, b), |j| {
                self.node_block(span(j, total, b), &top_in_ports, region_base)
            })?,
        );
        let total_seqs = *self.seq_base.last().unwrap_or(&0);
        let raw_seqs = run(par, nblocks(total_seqs, b), |j| {
            self.seq_block(span(j, total_seqs, b), &names.seq)
        })?;
        let total_cells = *self.cell_base.last().unwrap_or(&0);
        let raw_cells = Blocks::new(
            b,
            run(par, nblocks(total_cells, b), |j| {
                Ok(self.cell_block(span(j, total_cells, b), &names.cell, region_base))
            })?,
        );
        let total_pins = *self.pin_base.last().unwrap_or(&0);
        let raw_pins = Blocks::new(
            b,
            run(par, nblocks(total_pins, b), |j| {
                self.pin_block(span(j, total_pins, b))
            })?,
        );
        let total_masters = *self.master_base.last().unwrap_or(&0);
        let masters = Blocks::new(
            b,
            run(par, nblocks(total_masters, b), |j| {
                Ok(self.master_block(span(j, total_masters, b)))
            })?,
        );

        let total_insts = *self.stop_base.last().unwrap_or(&0);
        let total_stop_pins = *self.stop_pin_base.last().unwrap_or(&0);
        let raw_stop_pins = run(par, nblocks(total_stop_pins, b), |j| {
            self.stop_pin_block(span(j, total_stop_pins, b))
        })?;
        let raw_insts = run(par, nblocks(total_insts, b), |j| {
            Ok(self.inst_block(span(j, total_insts, b), &names.inst))
        })?;

        // Stage 3: the order and the polarity of the XOR nodes.
        let arcs = Arcs {
            comb: &self.comb,
            masters: &masters,
        };
        let explain = |ring: &[u32]| self.explain_loop(&raw_nodes, ring);
        let raw = RawTables {
            nodes: &raw_nodes,
            cells: &raw_cells,
            pins: &raw_pins,
            arcs: &arcs,
        };
        let order = Order::new(par, &raw, total, b, level, &explain)?;
        let fix = |l: u32| -> u32 {
            if l == NONE {
                return NONE;
            }
            let t = l >> 1;
            (order.new_id(t) << 1) | ((l & 1) ^ u32::from(order.polarity(t)))
        };

        // Stage 4, parallel: the final tables, in the new order.
        let node_blocks = run(par, nblocks(total, b), |j| {
            let mut nb = NodeBlock::with_capacity(
                (span(j, total, b).end - span(j, total, b).start) as usize,
            );
            for jn in span(j, total, b) {
                let r = order.old_id(jn);
                let (kind, f, dp, origin) = raw_nodes.get(r);
                let fanin = match kind {
                    NodeKind::And => {
                        let (x, y) = (fix(f[0]), fix(f[1]));
                        if x <= y { [x, y] } else { [y, x] }
                    }
                    NodeKind::Xor => {
                        let (x, y) = (order.new_id(f[0] >> 1) << 1, order.new_id(f[1] >> 1) << 1);
                        if x <= y { [x, y] } else { [y, x] }
                    }
                    _ => f,
                };
                nb.row(kind, fanin, dp, origin, if r == 0 { NONE } else { 0 });
            }
            Ok(nb)
        })?;
        let seq_blocks = run(par, raw_seqs.len(), |j| {
            let s = &raw_seqs[j];
            let mut o = SeqBlock::default();
            for k in 0..s.data.len() {
                o.ctrl.push([fix(s.ctrl[k][0]), fix(s.ctrl[k][1])]);
                o.async_.push(fix(s.async_[k]));
                o.sync.push(fix(s.sync[k]));
                o.data.push(fix(s.data[k]));
                o.flags.push(s.flags[k]);
                o.kind.push(s.kind[k]);
                o.name.push(s.name[k]);
                o.node.push(order.new_id(s.node[k]));
            }
            Ok(o)
        })?;
        let pin_blocks = run(par, raw_pins.v.len(), |j| {
            Ok(raw_pins.v[j].iter().map(|&l| fix(l)).collect::<Vec<u32>>())
        })?;
        let spin_blocks = run(par, raw_stop_pins.len(), |j| {
            Ok(raw_stop_pins[j]
                .iter()
                .map(|&l| fix(l))
                .collect::<Vec<u32>>())
        })?;
        for (row, d) in out_ports.iter().map(|x| x.0).zip(out_raw) {
            ports.driver.set(row, fix(d));
        }

        let mut n = NodeBlocks::default();
        for nb in node_blocks {
            n.push(nb);
        }
        let nodes = NodeTable {
            alive: col(n.alive, b)?,
            fanin: col(n.fanin, b)?,
            kind: col(n.kind, b)?,
            module: col(n.module, b)?,
            dp_region: col(n.dp, b)?,
            origin: col(n.origin, b)?,
        };
        let mut s = SeqBlocks::default();
        for sb in seq_blocks {
            s.push(sb);
        }
        let seqs = SeqTable {
            async_: col(s.async_, b)?,
            ctrl: col(s.ctrl, b)?,
            data: col(s.data, b)?,
            flags: col(s.flags, b)?,
            kind: col(s.kind, b)?,
            name: col(s.name, b)?,
            node: col(s.node, b)?,
            sync: col(s.sync, b)?,
        };
        let mut c = CellBlocks::default();
        for cb in raw_cells.v {
            c.push(cb);
        }
        let cells = CellTable {
            alive: col(c.alive, b)?,
            kind: col(c.kind, b)?,
            libcell: col(c.libcell, b)?,
            module: col(c.module, b)?,
            n_out: col(c.n_out, b)?,
            name: col(c.name, b)?,
            pins: col(c.pins, b)?,
            dp_region: col(c.dp, b)?,
            origin: col(c.origin, b)?,
            pin_lit: col(pin_blocks, b)?,
            master_pin: col(masters.v, b)?,
            master_start: col(c.master_start, b)?,
        };
        let mut ib = InstBlocks::default();
        for blk in raw_insts {
            ib.push(blk);
        }
        let insts = InstTable {
            alive: col(ib.alive, b)?,
            callee: col(ib.callee, b)?,
            module: col(ib.module, b)?,
            name: col(ib.name, b)?,
            pins: col(ib.pins, b)?,
            pin_lit: col(spin_blocks, b)?,
            origin: col(ib.origin, b)?,
        };
        let mut modules = ModTable::default();
        modules.alive.push(true);
        modules.name.push(mname);
        modules.scopes.push(count(self.occs.len())?);
        let strings = col(
            st.rows.chunks(CHUNK as usize).map(<[_]>::to_vec).collect(),
            CHUNK,
        )?;
        let mut ir = BitIr::from_flat_tables(
            modules,
            nodes,
            ports,
            seqs,
            cells,
            insts,
            TriTable::default(),
            crate::wires::WireTable::default(),
            strings,
            st.interner,
        );
        // A copy counts into the counters of its source.
        ir.set_probes(src.probes().clone());
        ir.set_pin_cells(pin_rows);
        // The scope tree: one scope for each occurrence, parents first.
        for (o, occ) in self.occs.iter().enumerate() {
            let _ = o;
            ir.scope_rows.module.push(0);
            ir.scope_rows.parent.push(occ.parent);
            ir.scope_rows.name.push(scope_names[o]);
            ir.scope_rows.inst_module.push(scope_modules[o]);
        }
        self.write_wires(&mut ir, &order, &top_inouts)?;
        // The boundary literals of the arithmetic regions, on the new region of each
        // occurrence: parallel by block of occurrences, set in occurrence order. A region with
        // a role that has no copy is left without ports (the caller dissolves it with a note).
        if region_base.is_some() && src.arith_regions().next().is_some() {
            let n_occ = count(self.occs.len())?;
            let per_block = run(par, nblocks(n_occ, b), |blk| {
                let mut out: Vec<(u32, Vec<(sc_db::Role, Lit)>)> = Vec::new();
                for o in span(blk, n_occ, b) {
                    let m = self.layout_of(o).module;
                    for (r, ports) in src.arith_regions_of(m) {
                        let Some(new) = self.tag(o, Some(r), region_base) else {
                            continue;
                        };
                        let mapped: Option<Vec<(sc_db::Role, Lit)>> = ports
                            .iter()
                            .map(|&(role, l)| {
                                walk.resolve(o, l)
                                    .ok()
                                    .map(|raw| (role, Lit::from_raw(fix(raw))))
                            })
                            .collect();
                        if let Some(v) = mapped {
                            out.push((new.raw(), v));
                        }
                    }
                }
                Ok(out)
            })?;
            for (new, v) in per_block.into_iter().flatten() {
                ir.set_arith_ports(BModuleId::new(0), DpRegionId::new(new), v);
            }
        }
        Ok(ir)
    }

    /// The wires of the copy: the wires of the occurrences, joined through the `inout` ports
    /// of the modules between, one wire for each set that has a leaf.
    ///
    /// A bit of a port of an occurrence is a node, named by the occurrence and the row of the
    /// port; the pin of an instance is the node of the port of its callee. A leaf is the `inout`
    /// port of the top, a pin of a cell, a driver or a load, each named by its row in the copy.
    /// The nodes are in an ordered map, so the wires and their members come in the order of
    /// their keys at any thread count.
    ///
    /// Serial, and sized by the members of the wires of all occurrences (one map entry for each,
    /// about 60 bytes); a design without wires costs one test. The per-module part (the places
    /// of the members) is made in parallel with the layouts.
    ///
    /// # Errors
    /// [`FlatError::Build`] when the builder of the wire refuses a member.
    #[allow(
        clippy::too_many_lines,
        reason = "the members, the union and the wires in order"
    )]
    fn write_wires(
        &self,
        ir: &mut BitIr,
        order: &Order,
        top_inouts: &BTreeMap<u32, u32>,
    ) -> Result<(), FlatError> {
        if self.layouts.iter().all(|l| l.wires.is_empty()) {
            return Ok(());
        }
        let mut index: BTreeMap<WireKey, usize> = BTreeMap::new();
        let mut parent: Vec<usize> = Vec::new();
        let mut leaf: Vec<Option<WireMember>> = Vec::new();
        for o in 0..self.occs.len() as u32 {
            let l = self.layout_of(o);
            for w in &l.wires {
                let mut first: Option<usize> = None;
                for m in w {
                    let (key, member): (WireKey, Option<WireMember>) = match *m {
                        WireRef::Port(p) => (
                            (0, o, p),
                            if o == 0 {
                                top_inouts
                                    .get(&p)
                                    .map(|row| WireMember::Port(crate::ids::BPortId::new(*row)))
                            } else {
                                None
                            },
                        ),
                        WireRef::InstPin { kid, port } => {
                            let child = self.kids[(self.kid_base[o as usize] + kid) as usize];
                            if child == NONE {
                                // Kept as an instance: the pin is a leaf of the wire.
                                let row = l
                                    .stops
                                    .binary_search_by_key(&kid, |s| s.k)
                                    .map(|si| self.stop_base[o as usize] + si as u32)
                                    .map_err(|_| {
                                        FlatError::Refused(
                                            FlatRefusal::Wire,
                                            "a pin of an instance with no copy".to_owned(),
                                        )
                                    })?;
                                (
                                    (4, row, port),
                                    Some(WireMember::InstPin {
                                        inst: BInstId::new(row),
                                        port: crate::ids::BPortId::new(port),
                                    }),
                                )
                            } else {
                                ((0, child, port), None)
                            }
                        }
                        WireRef::CellPin { cell, pin } => {
                            let dst = self.cell_base[o as usize] + cell;
                            (
                                (1, dst, u32::from(pin)),
                                Some(WireMember::CellPin {
                                    cell: CellId::new(dst),
                                    pin,
                                }),
                            )
                        }
                        WireRef::Load { cell, input } => {
                            let dst = self.cell_base[o as usize] + cell;
                            (
                                (3, dst, input),
                                Some(WireMember::Load {
                                    cell: CellId::new(dst),
                                    input,
                                }),
                            )
                        }
                        WireRef::Drive { cell, out } => {
                            let dst = self.cell_base[o as usize] + cell;
                            let raw = self.node_base[o as usize]
                                + l.gates.len() as u32
                                + l.cell_out[cell as usize]
                                + out;
                            (
                                (2, dst, out),
                                Some(WireMember::Drive(NodeId::new(order.new_id(raw)))),
                            )
                        }
                    };
                    let i = *index.entry(key).or_insert_with(|| {
                        parent.push(parent.len());
                        leaf.push(None);
                        parent.len() - 1
                    });
                    if member.is_some() {
                        leaf[i] = member;
                    }
                    match first {
                        None => first = Some(i),
                        Some(f) => {
                            let (rf, ri) = (find(&mut parent, f), find(&mut parent, i));
                            if rf != ri {
                                parent[ri] = rf;
                            }
                        }
                    }
                }
            }
        }
        // The sets with a leaf, each with its leaves in key order, in the order of the first key.
        let mut sets: BTreeMap<usize, Vec<WireMember>> = BTreeMap::new();
        let mut order_of_sets: Vec<usize> = Vec::new();
        for &i in index.values() {
            let Some(member) = leaf[i] else { continue };
            let r = find(&mut parent, i);
            sets.entry(r)
                .or_insert_with(|| {
                    order_of_sets.push(r);
                    Vec::new()
                })
                .push(member);
        }
        // `index.values()` is in key order, so the first leaf of a set is its smallest key; the
        // wires come in the order of those first leaves, not of the roots.
        for r in order_of_sets {
            let members = sets.remove(&r).unwrap_or_default();
            let name = match members[0] {
                WireMember::Port(p) => format!(
                    "{}[{}]",
                    ir.str(BStrId::new(*ir.ports.name.get(p.raw()))),
                    *ir.ports.bit.get(p.raw())
                ),
                WireMember::CellPin { cell, pin } => {
                    format!("{}.pin{pin}", ir.str(ir.cell_name(cell)))
                }
                WireMember::Load { cell, input } => {
                    format!("{}.in{input}", ir.str(ir.cell_name(cell)))
                }
                WireMember::Drive(n) => {
                    let [cell, k] = ir.fanins(n).map(Lit::raw);
                    format!("{}.out{k}", ir.str(ir.cell_name(CellId::new(cell))))
                }
                WireMember::InstPin { .. } => String::new(),
            };
            ir.add_wire_apart(BModuleId::new(0), &name, &members)?;
        }
        Ok(())
    }

    /// The flat names of the elements and fixed cells, in row order, in the string table. A
    /// name that two elements, or two fixed cells, share is refused.
    fn names(&self, st: &mut Strings, empty: u32) -> Result<Names, FlatError> {
        let src = self.src;
        let mut out = Names::default();
        for o in 0..self.occs.len() as u32 {
            let l = self.layout_of(o);
            let path = occs_path(src, &self.occs, o).map_err(|e| {
                FlatError::Refused(FlatRefusal::Segment, format!("an instance path: {e}"))
            })?;
            let mname = src.module_name(l.module);
            for &(_, srow) in &l.seqs {
                let name = leaf_name(
                    &path,
                    "sequential element",
                    src.str(src.seq_name(SeqId::new(srow))),
                    mname,
                )?;
                let (id, fresh) = st.use_name(name.as_flat(), 1);
                if !fresh {
                    return refuse(
                        FlatRefusal::Name,
                        format!(
                            "the sequential element {} of module {} gets a flat name that another element has",
                            name.as_flat(),
                            src.module_name(l.module)
                        ),
                    );
                }
                out.seq.push(id);
            }
            for &c in &l.cells {
                let cell = CellId::new(c);
                if src.cell_kind(cell) == CellKind::Fixed {
                    let name = leaf_name(&path, "fixed cell", src.str(src.cell_name(cell)), mname)?;
                    let (id, fresh) = st.use_name(name.as_flat(), 2);
                    if !fresh {
                        return refuse(
                            FlatRefusal::Name,
                            format!(
                                "the fixed cell {} of module {} gets a flat name that another cell has",
                                name.as_flat(),
                                src.module_name(l.module)
                            ),
                        );
                    }
                    out.cell.push(id);
                } else {
                    out.cell.push(empty);
                }
            }
            for s in &l.stops {
                let name = leaf_name(
                    &path,
                    "instance",
                    src.str(src.inst_name(BInstId::new(l.insts[s.k as usize]))),
                    mname,
                )?;
                let (id, fresh) = st.use_name(name.as_flat(), 4);
                if !fresh {
                    return refuse(
                        FlatRefusal::Name,
                        format!(
                            "the instance {} of module {} gets a flat name that another instance has",
                            name.as_flat(),
                            src.module_name(l.module)
                        ),
                    );
                }
                out.inst.push(id);
            }
        }
        for row in &self.pins.rows {
            let port = row.pick.port.raw();
            let bit = *src.ports.bit.get(port);
            let local = hier_name::boundary_pin_local(
                src.strings.get(*src.ports.name.get(port)),
                (!row.pick.scalar).then_some(bit),
            );
            let path = occs_path(src, &self.occs, row.pick.occ).map_err(|e| {
                FlatError::Refused(FlatRefusal::Segment, format!("an instance path: {e}"))
            })?;
            let name = path.object(&local);
            let (id, fresh) = st.use_name(&name, 2);
            if !fresh {
                return refuse(
                    FlatRefusal::Name,
                    format!(
                        "the boundary pin buffer {name} gets a flat name that another cell has"
                    ),
                );
            }
            out.pin.push(id);
            out.cell.push(id);
        }
        Ok(out)
    }

    /// The rows of the raw nodes `rows`: kind, raw fanin, tag and origin. A raw literal is
    /// `node << 1 | complement` with the nodes in the layout order and the complement of the
    /// bindings only.
    fn node_block(
        &self,
        rows: std::ops::Range<u32>,
        top_in_ports: &[u32],
        region_base: Option<u32>,
    ) -> Result<RawNodes, FlatError> {
        let src = self.src;
        let mut b = RawNodes::default();
        let head = 1 + self.top_inputs;
        let walk = Walk {
            p: self,
            bypass: false,
        };
        let mut o = u32::MAX;
        for r in rows {
            if r == 0 {
                b.push(NodeKind::Const0, [0, 0], None, 0);
                continue;
            }
            if r < head {
                b.push(
                    NodeKind::Input,
                    [top_in_ports[(r - 1) as usize], 0],
                    None,
                    0,
                );
                continue;
            }
            if o == u32::MAX || (o != self.tail() && r >= self.node_base[o as usize + 1]) {
                o = Self::occ_of(&self.node_base, r);
            }
            if o == self.tail() && !self.pins.rows.is_empty() {
                // The output of the buffer of a boundary pin.
                let j = r - self.node_base[o as usize];
                b.push(
                    NodeKind::CellOut,
                    [self.cell_base[o as usize] + j, 0],
                    None,
                    0,
                );
                continue;
            }
            let l = self.layout_of(o);
            let rank = r - self.node_base[o as usize];
            let g = l.gates.len() as u32;
            if rank < g {
                let n = NodeId::new(l.gates[rank as usize]);
                let kind = src.node_kind(n);
                let dp = self.tag(o, src.node_dp_region(n), region_base);
                match kind {
                    NodeKind::And | NodeKind::Xor => {
                        let [a, c] = src.fanins(n);
                        b.push(kind, [walk.resolve(o, a)?, walk.resolve(o, c)?], dp, o);
                    }
                    _ => {
                        let q = l.seqs.binary_search_by_key(&rank, |s| s.0).map_err(|_| {
                            FlatError::Build(Diagnostic::new(
                                BIT0105,
                                format!("{n} is a sequential node with no element row"),
                            ))
                        })?;
                        b.push(kind, [self.seq_base[o as usize] + q as u32, 0], dp, o);
                    }
                }
            } else if rank < l.stop_rank() {
                let k = rank - g;
                let ci = l.cell_out.partition_point(|&p| p <= k) - 1;
                let cell = CellId::new(l.cells[ci]);
                let pin = k - l.cell_out[ci];
                let dp = self.tag(o, src.cell_dp_region(cell), region_base);
                b.push(
                    NodeKind::CellOut,
                    [self.cell_base[o as usize] + ci as u32, pin],
                    dp,
                    0,
                );
            } else {
                // An output of a stopped instance: the row of the instance in the copy and
                // the output.
                let k = rank - l.stop_rank();
                let si = l.stop_out.partition_point(|&p| p <= k) - 1;
                b.push(
                    NodeKind::InstOut,
                    [self.stop_base[o as usize] + si as u32, k - l.stop_out[si]],
                    None,
                    0,
                );
            }
        }
        Ok(b)
    }

    fn seq_block(&self, rows: std::ops::Range<u32>, names: &[u32]) -> Result<RawSeq, FlatError> {
        let src = self.src;
        let mut b = RawSeq::default();
        let walk = Walk {
            p: self,
            bypass: false,
        };
        let mut o = Self::occ_of(&self.seq_base, rows.start);
        for r in rows {
            while r >= self.seq_base[o as usize + 1] {
                o += 1;
            }
            let l = self.layout_of(o);
            let q = r - self.seq_base[o as usize];
            let (rank, srow) = l.seqs[q as usize];
            let image = |raw: u32| -> Result<u32, FlatError> {
                if raw == NONE {
                    Ok(NONE)
                } else {
                    walk.resolve(o, Lit::from_raw(raw))
                }
            };
            let ctrl = *src.seqs.ctrl.get(srow);
            b.ctrl.push([image(ctrl[0])?, image(ctrl[1])?]);
            b.async_.push(image(*src.seqs.async_.get(srow))?);
            b.sync.push(image(*src.seqs.sync.get(srow))?);
            b.data.push(image(*src.seqs.data.get(srow))?);
            b.flags.push(*src.seqs.flags.get(srow));
            b.kind.push(*src.seqs.kind.get(srow));
            b.name.push(names[r as usize]);
            b.node.push(self.node_base[o as usize] + rank);
        }
        Ok(b)
    }

    fn cell_block(
        &self,
        rows: std::ops::Range<u32>,
        names: &[u32],
        region_base: Option<u32>,
    ) -> CellBlock {
        let src = self.src;
        let mut b = CellBlock::default();
        let mut o = Self::occ_of(&self.cell_base, rows.start);
        for r in rows {
            while o != self.tail() && r >= self.cell_base[o as usize + 1] {
                o += 1;
            }
            if o == self.tail() && !self.pins.rows.is_empty() {
                let j = r - self.cell_base[o as usize];
                let row = &self.pins.rows[j as usize];
                b.alive.push(true);
                b.kind.push(CellKind::Fixed);
                b.libcell.push(self.pins.buffer.map_or(0, |x| x.cell.raw()));
                b.module.push(0);
                b.n_out.push(1);
                b.name.push(names[r as usize]);
                b.pins.push([self.pin_base[o as usize] + j, 1]);
                b.dp.push(None);
                b.origin.push(row.pick.occ);
                b.master_start.push(self.master_base[o as usize] + 2 * j);
                continue;
            }
            let l = self.layout_of(o);
            let ci = (r - self.cell_base[o as usize]) as usize;
            let cell = CellId::new(l.cells[ci]);
            let n_in = src.cells.pins.get(cell.raw())[1];
            b.alive.push(true);
            b.kind.push(src.cell_kind(cell));
            b.libcell.push(src.cell_libcell(cell).raw());
            b.module.push(0);
            b.n_out.push(src.cell_output_count(cell));
            b.name.push(names[r as usize]);
            b.pins
                .push([self.pin_base[o as usize] + l.cell_pin[ci], n_in]);
            b.dp.push(self.tag(o, src.cell_dp_region(cell), region_base));
            b.origin.push(o);
            b.master_start
                .push(if src.cell_kind(cell) == CellKind::Fixed {
                    self.master_base[o as usize] + l.cell_master[ci]
                } else {
                    NONE
                });
        }
        b
    }

    fn pin_block(&self, rows: std::ops::Range<u32>) -> Result<Vec<u32>, FlatError> {
        let src = self.src;
        let mut v = Vec::with_capacity((rows.end - rows.start) as usize);
        let walk = Walk {
            p: self,
            bypass: false,
        };
        let held = Walk {
            p: self,
            bypass: true,
        };
        let mut o = Self::occ_of(&self.pin_base, rows.start);
        for r in rows {
            while o != self.tail() && r >= self.pin_base[o as usize + 1] {
                o += 1;
            }
            if o == self.tail() && !self.pins.rows.is_empty() {
                // The value that crosses the port: the driver of an output in the child, the
                // literal on the pin of the instance in the parent.
                let row = &self.pins.rows[(r - self.pin_base[o as usize]) as usize];
                let occ = self.occs[row.pick.occ as usize];
                if row.out {
                    let d = self.layout_of(row.pick.occ).outs[row.ord as usize];
                    v.push(held.resolve(row.pick.occ, Lit::from_raw(d))?);
                } else {
                    let [start, n_in] = *src.insts.pins.get(occ.inst);
                    if row.ord >= n_in {
                        return refuse(
                            FlatRefusal::Pin,
                            format!(
                                "the input {} of the occurrence {} has no pin on its instance: it has {n_in}",
                                row.ord, row.pick.occ
                            ),
                        );
                    }
                    let pin = Lit::from_raw(*src.insts.pin_lit.get(start + row.ord));
                    v.push(held.resolve(occ.parent, pin)?);
                }
                continue;
            }
            let l = self.layout_of(o);
            let j = r - self.pin_base[o as usize];
            let ci = l.cell_pin.partition_point(|&p| p <= j) - 1;
            let k = j - l.cell_pin[ci];
            let start = src.cells.pins.get(l.cells[ci])[0];
            let lit = Lit::from_raw(*src.cells.pin_lit.get(start + k));
            v.push(walk.resolve(o, lit)?);
        }
        Ok(v)
    }

    /// The raw input literals of the stopped instances `rows`.
    fn stop_pin_block(&self, rows: std::ops::Range<u32>) -> Result<Vec<u32>, FlatError> {
        let src = self.src;
        let mut v = Vec::with_capacity((rows.end - rows.start) as usize);
        let walk = Walk {
            p: self,
            bypass: false,
        };
        let mut o = Self::occ_of(&self.stop_pin_base, rows.start);
        for r in rows {
            while r >= self.stop_pin_base[o as usize + 1] {
                o += 1;
            }
            let l = self.layout_of(o);
            let j = r - self.stop_pin_base[o as usize];
            let si = l.stop_pin.partition_point(|&p| p <= j) - 1;
            let k = j - l.stop_pin[si];
            let inst = l.insts[l.stops[si].k as usize];
            let start = src.insts.pins.get(inst)[0];
            let lit = Lit::from_raw(*src.insts.pin_lit.get(start + k));
            v.push(walk.resolve(o, lit)?);
        }
        Ok(v)
    }

    /// The rows of the stopped instances `rows`.
    fn inst_block(&self, rows: std::ops::Range<u32>, names: &[u32]) -> InstBlock {
        let src = self.src;
        let mut b = InstBlock::default();
        let mut o = Self::occ_of(&self.stop_base, rows.start);
        for r in rows {
            while r >= self.stop_base[o as usize + 1] {
                o += 1;
            }
            let l = self.layout_of(o);
            let si = (r - self.stop_base[o as usize]) as usize;
            let s = l.stops[si];
            let inst = l.insts[s.k as usize];
            b.alive.push(true);
            b.callee.push(*src.insts.callee.get(inst));
            b.module.push(0);
            b.name.push(names[r as usize]);
            b.pins
                .push([self.stop_pin_base[o as usize] + l.stop_pin[si], s.n_in]);
            b.origin.push(o);
        }
        b
    }

    fn master_block(&self, rows: std::ops::Range<u32>) -> Vec<u16> {
        let src = self.src;
        let mut v = Vec::with_capacity((rows.end - rows.start) as usize);
        let mut o = Self::occ_of(&self.master_base, rows.start);
        for r in rows {
            while o != self.tail() && r >= self.master_base[o as usize + 1] {
                o += 1;
            }
            if o == self.tail() && !self.pins.rows.is_empty() {
                let b = self.pins.buffer.unwrap_or(PinBuffer {
                    cell: LibCellId::new(0),
                    input: 0,
                    output: 0,
                });
                v.push(if (r - self.master_base[o as usize]).is_multiple_of(2) {
                    b.input
                } else {
                    b.output
                });
                continue;
            }
            let l = self.layout_of(o);
            let j = r - self.master_base[o as usize];
            let ci = l.cell_master.partition_point(|&p| p <= j) - 1;
            let k = j - l.cell_master[ci];
            let start = *src.cells.master_start.get(l.cells[ci]);
            v.push(*src.cells.master_pin.get(start + k));
        }
        v
    }
}

/// The number of blocks of `b` rows of a table of `rows` rows.
fn nblocks(rows: u32, b: u32) -> usize {
    rows.div_ceil(b) as usize
}

/// The rows of block `j` of a table of `rows` rows.
fn span(j: usize, rows: u32, b: u32) -> std::ops::Range<u32> {
    let lo = j as u32 * b;
    lo..(lo + b).min(rows)
}

/// The string table under construction and the uses of its names.
#[derive(Default)]
struct Strings {
    rows: Vec<Arc<str>>,
    interner: BTreeMap<Arc<str>, u32>,
    /// Bit 0: a name of a sequential element; bit 1: a name of a fixed cell; bit 2: a name of
    /// a stopped instance.
    used: BTreeMap<u32, u8>,
}

impl Strings {
    fn intern(&mut self, s: &str) -> u32 {
        if let Some(&id) = self.interner.get(s) {
            return id;
        }
        let id = self.rows.len() as u32;
        let a: Arc<str> = Arc::from(s);
        self.rows.push(Arc::clone(&a));
        self.interner.insert(a, id);
        id
    }

    /// The id of `s` and whether no other name of the same sort (`bit`) had it.
    fn use_name(&mut self, s: &str, bit: u8) -> (u32, bool) {
        let id = self.intern(s);
        let u = self.used.entry(id).or_insert(0);
        let fresh = *u & bit == 0;
        *u |= bit;
        (id, fresh)
    }
}

#[derive(Default)]
struct Names {
    seq: Vec<u32>,
    cell: Vec<u32>,
    /// The flat names of the stopped instances, in row order.
    inst: Vec<u32>,
    /// The flat names of the boundary pin buffers, in pin order.
    pin: Vec<u32>,
}

/// The walk from a literal of an occurrence to the node that holds its value: it follows
/// the bindings (an input is the literal on the pin of its instance in the parent, an output
/// of an instance the driver of the output port in the child) and keeps nothing: the state is
/// a counter, so the memory of a walk is constant, and its length is the length of a chain of
/// bindings (the depth of the hierarchy and any pass-through wires), at most `max_chain`.
struct Walk<'p, 'a> {
    p: &'p FlatPlan<'a>,
    /// The walk that finds what a boundary pin buffer reads: it never meets a buffer of the
    /// fault of the wrong side.
    bypass: bool,
}

impl Walk<'_, '_> {
    fn no_copy<T>(&self, o: u32, n: NodeId) -> Result<T, FlatError> {
        refuse(
            FlatRefusal::Unbound,
            format!(
                "{n} of module {} has no copy: a signal with no binding",
                self.p.src.module_name(self.p.layout_of(o).module)
            ),
        )
    }

    /// The raw literal (`node << 1 | complement`, the node in the layout order, the
    /// complement of the literal and the bindings) of the literal `lit` of occurrence `o`.
    #[allow(
        clippy::too_many_lines,
        reason = "one walk through the bindings, with a case per kind of source"
    )]
    fn resolve(&self, mut o: u32, lit: Lit) -> Result<u32, FlatError> {
        let p = self.p;
        let src = p.src;
        let mut compl = lit.is_compl();
        let mut n = lit.node();
        for _ in 0..p.max_chain {
            if n.raw() == 0 {
                return Ok(u32::from(compl));
            }
            let l = p.layout_of(o);
            let at = |rank: u32| (p.node_base[o as usize] + rank) << 1 | u32::from(compl);
            match src.node_kind(n) {
                NodeKind::Const0 => return Ok(u32::from(compl)),
                NodeKind::And
                | NodeKind::Xor
                | NodeKind::Dff
                | NodeKind::Latch
                | NodeKind::ClockGate => {
                    if !self.bypass
                        && !p.pins.inner.is_empty()
                        && let Some(&(j, driver_compl)) = p.pins.inner.get(&(o, n.raw()))
                    {
                        // The test fault of the wrong side: a reader inside the scope reads
                        // the buffer of the output that the node drives.
                        let buf = p.node_base[p.tail() as usize] + j;
                        return Ok(buf << 1 | u32::from(compl ^ driver_compl));
                    }
                    return match l.rank_of_gate(n.raw()) {
                        Some(r) => Ok(at(r)),
                        None => self.no_copy(o, n),
                    };
                }
                NodeKind::CellOut => {
                    let [c, pin] = src.fanins(n).map(Lit::raw);
                    let Ok(ci) = l.cells.binary_search(&c) else {
                        return self.no_copy(o, n);
                    };
                    let out = l.cell_out[ci + 1] - l.cell_out[ci];
                    if pin >= out {
                        return refuse(
                            FlatRefusal::PortCount,
                            format!(
                                "output {pin} of cell {} in module {} does not exist: it has {out}",
                                CellId::new(c),
                                src.module_name(l.module)
                            ),
                        );
                    }
                    return Ok(at(l.gates.len() as u32 + l.cell_out[ci] + pin));
                }
                NodeKind::Input => {
                    let Ok(k) = l.inputs.binary_search_by_key(&n.raw(), |x| x.0) else {
                        return refuse(
                            FlatRefusal::Unbound,
                            format!(
                                "input {n} of module {} is bound by no port",
                                src.module_name(l.module)
                            ),
                        );
                    };
                    let ord = l.inputs[k].1;
                    let occ = p.occs[o as usize];
                    if occ.parent == NONE {
                        return Ok((1 + ord) << 1 | u32::from(compl));
                    }
                    let [start, n_in] = *src.insts.pins.get(occ.inst);
                    if ord >= n_in {
                        return self.no_copy(o, n);
                    }
                    if let Some(&j) = p.pins.in_at.get(&(o, ord)) {
                        return Ok((p.node_base[p.tail() as usize] + j) << 1 | u32::from(compl));
                    }
                    let pin = Lit::from_raw(*src.insts.pin_lit.get(start + ord));
                    compl ^= pin.is_compl();
                    n = pin.node();
                    o = occ.parent;
                }
                NodeKind::InstOut => {
                    let [i, k] = src.fanins(n).map(Lit::raw);
                    let Ok(idx) = l.insts.binary_search(&i) else {
                        return self.no_copy(o, n);
                    };
                    let child = p.kids[(p.kid_base[o as usize] as usize) + idx];
                    if child == NONE {
                        // Kept as an instance: the value is its output node in the copy.
                        let Ok(si) = l.stops.binary_search_by_key(&(idx as u32), |s| s.k) else {
                            return self.no_copy(o, n);
                        };
                        let have = l.stops[si].n_out;
                        if k >= have {
                            return refuse(
                                FlatRefusal::PortCount,
                                format!(
                                    "output {k} of instance {} in module {} does not exist: it has {have}",
                                    src.str(src.inst_name(BInstId::new(i))),
                                    src.module_name(l.module),
                                ),
                            );
                        }
                        return Ok(at(l.stop_rank() + l.stop_out[si] + k));
                    }
                    if let Some(&j) = p.pins.out_at.get(&(child, k)) {
                        return Ok((p.node_base[p.tail() as usize] + j) << 1 | u32::from(compl));
                    }
                    let cl = p.layout_of(child);
                    let Some(&d) = cl.outs.get(k as usize) else {
                        return refuse(
                            FlatRefusal::PortCount,
                            format!(
                                "output {k} of instance {} in module {} does not exist: it has {}",
                                src.str(src.inst_name(BInstId::new(i))),
                                src.module_name(l.module),
                                cl.outs.len()
                            ),
                        );
                    };
                    let d = Lit::from_raw(d);
                    compl ^= d.is_compl();
                    n = d.node();
                    o = child;
                }
            }
        }
        refuse(
            FlatRefusal::Loop,
            format!(
                "loop through {n} in module {} through the ports of its instances",
                src.module_name(p.layout_of(o).module)
            ),
        )
    }
}

/// Rows in blocks of `b`.
struct Blocks<T> {
    b: u32,
    v: Vec<T>,
}

impl<T> Blocks<T> {
    fn new(b: u32, v: Vec<T>) -> Self {
        Blocks { b, v }
    }
}

impl<X> Blocks<Vec<X>> {
    fn at(&self, i: u32) -> &X {
        &self.v[(i / self.b) as usize][(i % self.b) as usize]
    }
}

/// The columns of a block of raw nodes.
#[derive(Default)]
struct RawNodes {
    kind: Vec<NodeKind>,
    fanin: Vec<[u32; 2]>,
    dp: Vec<Option<DpRegionId>>,
    origin: Vec<u32>,
}

impl RawNodes {
    fn push(&mut self, kind: NodeKind, fanin: [u32; 2], dp: Option<DpRegionId>, origin: u32) {
        self.kind.push(kind);
        self.fanin.push(fanin);
        self.dp.push(dp);
        self.origin.push(origin);
    }
}

type RawNode = (NodeKind, [u32; 2], Option<DpRegionId>, u32);

impl Blocks<RawNodes> {
    fn get(&self, i: u32) -> RawNode {
        let blk = &self.v[(i / self.b) as usize];
        let k = (i % self.b) as usize;
        (blk.kind[k], blk.fanin[k], blk.dp[k], blk.origin[k])
    }
}

/// What the outputs of the fixed cells read: the library data and the master pins of the cells
/// of the raw tables.
struct Arcs<'a> {
    comb: &'a Comb,
    masters: &'a Blocks<Vec<u16>>,
}

/// A raw node is a gate with two fanins, a cell output with the inputs of its cell (a fixed
/// cell with library data: the inputs of the combinational arcs to the output), or a source.
fn deps(
    nodes: &Blocks<RawNodes>,
    cells: &Blocks<CellBlock>,
    pins: &Blocks<Vec<u32>>,
    arcs: &Arcs<'_>,
    v: u32,
    mut f: impl FnMut(u32),
) {
    let blk = &nodes.v[(v / nodes.b) as usize];
    let k = (v % nodes.b) as usize;
    match blk.kind[k] {
        NodeKind::And | NodeKind::Xor => {
            f(blk.fanin[k][0] >> 1);
            f(blk.fanin[k][1] >> 1);
        }
        NodeKind::CellOut => {
            let [c, out] = blk.fanin[k];
            let cb = &cells.v[(c / cells.b) as usize];
            let ci = (c % cells.b) as usize;
            let [start, n_in] = cb.pins[ci];
            let ms = cb.master_start[ci];
            let from = if arcs.comb.is_empty() || cb.kind[ci] != CellKind::Fixed || ms == NONE {
                None
            } else {
                comb_from(arcs.comb, cb.libcell[ci], *arcs.masters.at(ms + n_in + out))
            };
            for i in 0..n_in {
                if from.is_none_or(|fr| fr.binary_search(arcs.masters.at(ms + i)).is_ok()) {
                    f(*pins.at(start + i) >> 1);
                }
            }
        }
        _ => {}
    }
}

/// The raw tables that the order reads: the nodes, the cells, their pin lists and the arcs of
/// the masters.
struct RawTables<'a> {
    nodes: &'a Blocks<RawNodes>,
    cells: &'a Blocks<CellBlock>,
    pins: &'a Blocks<Vec<u32>>,
    arcs: &'a Arcs<'a>,
}

/// The polarity of the XOR nodes of the flat body, and the check that no loop runs through the
/// ports of instances.
///
/// A parallel breadth-first pass over the raw nodes (every round is one map over the frontier).
/// The flat node of an XOR holds `a ^ b` of the nodes its operands name, so the value of the
/// source node differs by the complements of the two operands, and the complement of an
/// operand that is itself an XOR node is its polarity, known one round before.
struct Order {
    pol: Vec<AtomicU8>,
    /// The numbering by logic level, when asked for (the tests), else empty.
    new: Vec<Vec<u32>>,
    inv: Vec<AtomicU32>,
    b: u32,
}

impl Order {
    #[allow(clippy::too_many_lines, reason = "the passes in order")]
    fn new<P: Par>(
        par: &P,
        raw: &RawTables<'_>,
        total: u32,
        b: u32,
        by_level: bool,
        explain: &dyn Fn(&[u32]) -> String,
    ) -> Result<Order, FlatError> {
        let RawTables {
            nodes,
            cells,
            pins,
            arcs,
        } = *raw;
        let n = total as usize;
        let nb = nblocks(total, b);
        let atomic = |n: usize| -> Vec<AtomicU32> { (0..n).map(|_| AtomicU32::new(0)).collect() };
        let indeg = atomic(n);
        let outdeg = atomic(n);
        // Degrees.
        par.map(nb, |j| {
            for v in span(j, total, b) {
                deps(nodes, cells, pins, arcs, v, |t| {
                    indeg[v as usize].fetch_add(1, Ordering::Relaxed);
                    outdeg[t as usize].fetch_add(1, Ordering::Relaxed);
                });
            }
        });
        // The starts of the successor lists: a scan over the blocks.
        let sums = par.map(nb, |j| {
            span(j, total, b)
                .map(|v| u64::from(outdeg[v as usize].load(Ordering::Relaxed)))
                .sum::<u64>()
        });
        let mut base = Vec::with_capacity(nb + 1);
        let mut at = 0u64;
        for s in &sums {
            base.push(at);
            at += s;
        }
        let edges = usize::try_from(at).map_err(|_| too_big("edges"))?;
        if at > u64::from(u32::MAX) {
            return Err(too_big("edges"));
        }
        let start = atomic(n);
        par.map(nb, |j| {
            let mut acc = base[j] as u32;
            for v in span(j, total, b) {
                let d = outdeg[v as usize].load(Ordering::Relaxed);
                start[v as usize].store(acc, Ordering::Relaxed);
                outdeg[v as usize].store(0, Ordering::Relaxed);
                acc += d;
            }
        });
        let succ = atomic(edges);
        par.map(nb, |j| {
            for v in span(j, total, b) {
                deps(nodes, cells, pins, arcs, v, |t| {
                    let k = outdeg[t as usize].fetch_add(1, Ordering::Relaxed);
                    succ[(start[t as usize].load(Ordering::Relaxed) + k) as usize]
                        .store(v, Ordering::Relaxed);
                });
            }
        });
        // The rounds.
        // The level of each node, kept only for the numbering by level (a test hook).
        let level = if by_level { atomic(n) } else { Vec::new() };
        let mut round = 0u32;
        let pol: Vec<AtomicU8> = (0..n).map(|_| AtomicU8::new(0)).collect();
        let mut frontier: Vec<Vec<u32>> = par.map(nb, |j| {
            span(j, total, b)
                .filter(|&v| indeg[v as usize].load(Ordering::Relaxed) == 0)
                .collect()
        });
        let mut done = 0usize;
        let tot =
            |l: u32| -> u8 { ((l & 1) as u8) ^ pol[(l >> 1) as usize].load(Ordering::Relaxed) };
        while frontier.iter().any(|f| !f.is_empty()) {
            // Tasks of at most 4096 nodes, so that one long part does not hold a thread.
            let tasks: Vec<&[u32]> = frontier.iter().flat_map(|f| f.chunks(4096)).collect();
            done += tasks.iter().map(|t| t.len()).sum::<usize>();
            let next: Vec<Vec<u32>> = par.map(tasks.len(), |i| {
                let mut out = Vec::new();
                for &v in tasks[i] {
                    if by_level {
                        level[v as usize].store(round, Ordering::Relaxed);
                    }
                    let (kind, f, _, _) = nodes.get(v);
                    if kind == NodeKind::Xor {
                        pol[v as usize].store(tot(f[0]) ^ tot(f[1]), Ordering::Relaxed);
                    }
                    let s0 = start[v as usize].load(Ordering::Relaxed) as usize;
                    let d = outdeg[v as usize].load(Ordering::Relaxed) as usize;
                    for e in &succ[s0..s0 + d] {
                        let s = e.load(Ordering::Relaxed);
                        if indeg[s as usize].fetch_sub(1, Ordering::AcqRel) == 1 {
                            out.push(s);
                        }
                    }
                }
                out
            });
            frontier = next;
            round += 1;
        }
        if done != n {
            // Every node left reads a node that is left: follow one such read from the first
            // until a node repeats. Serial, and only on the way to an error.
            let left = |v: u32| indeg[v as usize].load(Ordering::Relaxed) > 0;
            let mut at: BTreeMap<u32, usize> = BTreeMap::new();
            let mut walk: Vec<u32> = Vec::new();
            let mut v = (0..total).find(|&v| left(v)).unwrap_or(0);
            while !at.contains_key(&v) {
                at.insert(v, walk.len());
                walk.push(v);
                let mut next = None;
                deps(nodes, cells, pins, arcs, v, |t| {
                    if next.is_none() && left(t) {
                        next = Some(t);
                    }
                });
                let Some(t) = next else { break };
                v = t;
            }
            let ring = at.get(&v).map_or(&walk[..], |&i| &walk[i..]);
            return refuse(FlatRefusal::Loop, explain(ring));
        }
        if !by_level {
            return Ok(Order {
                pol,
                new: Vec::new(),
                inv: Vec::new(),
                b,
            });
        }
        let levels = round as usize;
        let hist: Vec<Vec<u32>> = par.map(nb, |j| {
            let mut h = vec![0u32; levels];
            for v in span(j, total, b) {
                h[level[v as usize].load(Ordering::Relaxed) as usize] += 1;
            }
            h
        });
        let mut first = vec![0u32; levels * nb];
        let mut at = 0u32;
        for l in 0..levels {
            for j in 0..nb {
                first[j * levels + l] = at;
                at += hist[j][l];
            }
        }
        let inv: Vec<AtomicU32> = atomic(n);
        let new: Vec<Vec<u32>> = par.map(nb, |j| {
            let mut cur: Vec<u32> = first[j * levels..(j + 1) * levels].to_vec();
            span(j, total, b)
                .map(|v| {
                    let l = level[v as usize].load(Ordering::Relaxed) as usize;
                    let id = cur[l];
                    cur[l] += 1;
                    inv[id as usize].store(v, Ordering::Relaxed);
                    id
                })
                .collect()
        });
        Ok(Order { pol, new, inv, b })
    }

    fn new_id(&self, r: u32) -> u32 {
        if self.new.is_empty() {
            return r;
        }
        self.new[(r / self.b) as usize][(r % self.b) as usize]
    }

    fn old_id(&self, j: u32) -> u32 {
        if self.inv.is_empty() {
            return j;
        }
        self.inv[j as usize].load(Ordering::Relaxed)
    }

    fn polarity(&self, r: u32) -> u8 {
        self.pol[r as usize].load(Ordering::Relaxed)
    }
}

struct NodeBlock {
    alive: Vec<bool>,
    fanin: Vec<[u32; 2]>,
    kind: Vec<NodeKind>,
    module: Vec<u32>,
    dp: Vec<Option<DpRegionId>>,
    origin: Vec<u32>,
}

impl NodeBlock {
    fn with_capacity(n: usize) -> Self {
        NodeBlock {
            alive: Vec::with_capacity(n),
            fanin: Vec::with_capacity(n),
            kind: Vec::with_capacity(n),
            module: Vec::with_capacity(n),
            dp: Vec::with_capacity(n),
            origin: Vec::with_capacity(n),
        }
    }

    fn row(
        &mut self,
        kind: NodeKind,
        fanin: [u32; 2],
        dp: Option<DpRegionId>,
        origin: u32,
        module: u32,
    ) {
        self.alive.push(true);
        self.fanin.push(fanin);
        self.kind.push(kind);
        self.module.push(module);
        self.dp.push(dp);
        self.origin.push(origin);
    }
}

#[derive(Default)]
struct NodeBlocks {
    alive: Vec<Vec<bool>>,
    fanin: Vec<Vec<[u32; 2]>>,
    kind: Vec<Vec<NodeKind>>,
    module: Vec<Vec<u32>>,
    dp: Vec<Vec<Option<DpRegionId>>>,
    origin: Vec<Vec<u32>>,
}

impl NodeBlocks {
    fn push(&mut self, b: NodeBlock) {
        self.alive.push(b.alive);
        self.fanin.push(b.fanin);
        self.kind.push(b.kind);
        self.module.push(b.module);
        self.dp.push(b.dp);
        self.origin.push(b.origin);
    }
}

#[derive(Default)]
struct RawSeq {
    async_: Vec<u32>,
    ctrl: Vec<[u32; 2]>,
    data: Vec<u32>,
    flags: Vec<u8>,
    kind: Vec<NodeKind>,
    name: Vec<u32>,
    node: Vec<u32>,
    sync: Vec<u32>,
}

type SeqBlock = RawSeq;

#[derive(Default)]
struct SeqBlocks {
    async_: Vec<Vec<u32>>,
    ctrl: Vec<Vec<[u32; 2]>>,
    data: Vec<Vec<u32>>,
    flags: Vec<Vec<u8>>,
    kind: Vec<Vec<NodeKind>>,
    name: Vec<Vec<u32>>,
    node: Vec<Vec<u32>>,
    sync: Vec<Vec<u32>>,
}

impl SeqBlocks {
    fn push(&mut self, b: SeqBlock) {
        self.async_.push(b.async_);
        self.ctrl.push(b.ctrl);
        self.data.push(b.data);
        self.flags.push(b.flags);
        self.kind.push(b.kind);
        self.name.push(b.name);
        self.node.push(b.node);
        self.sync.push(b.sync);
    }
}

#[derive(Default)]
struct CellBlock {
    alive: Vec<bool>,
    kind: Vec<CellKind>,
    libcell: Vec<u32>,
    module: Vec<u32>,
    n_out: Vec<u32>,
    name: Vec<u32>,
    pins: Vec<[u32; 2]>,
    dp: Vec<Option<DpRegionId>>,
    origin: Vec<u32>,
    master_start: Vec<u32>,
}

#[derive(Default)]
struct InstBlock {
    alive: Vec<bool>,
    callee: Vec<u32>,
    module: Vec<u32>,
    name: Vec<u32>,
    pins: Vec<[u32; 2]>,
    origin: Vec<u32>,
}

#[derive(Default)]
struct InstBlocks {
    alive: Vec<Vec<bool>>,
    callee: Vec<Vec<u32>>,
    module: Vec<Vec<u32>>,
    name: Vec<Vec<u32>>,
    pins: Vec<Vec<[u32; 2]>>,
    origin: Vec<Vec<u32>>,
}

impl InstBlocks {
    fn push(&mut self, b: InstBlock) {
        self.alive.push(b.alive);
        self.callee.push(b.callee);
        self.module.push(b.module);
        self.name.push(b.name);
        self.pins.push(b.pins);
        self.origin.push(b.origin);
    }
}

#[derive(Default)]
struct CellBlocks {
    alive: Vec<Vec<bool>>,
    kind: Vec<Vec<CellKind>>,
    libcell: Vec<Vec<u32>>,
    module: Vec<Vec<u32>>,
    n_out: Vec<Vec<u32>>,
    name: Vec<Vec<u32>>,
    pins: Vec<Vec<[u32; 2]>>,
    dp: Vec<Vec<Option<DpRegionId>>>,
    origin: Vec<Vec<u32>>,
    master_start: Vec<Vec<u32>>,
}

impl CellBlocks {
    fn push(&mut self, b: CellBlock) {
        self.alive.push(b.alive);
        self.kind.push(b.kind);
        self.libcell.push(b.libcell);
        self.module.push(b.module);
        self.n_out.push(b.n_out);
        self.name.push(b.name);
        self.pins.push(b.pins);
        self.dp.push(b.dp);
        self.origin.push(b.origin);
        self.master_start.push(b.master_start);
    }
}

/// The module `top` of `ir` with every instance copied, as a new value of one module named
/// like `top`, on the calling thread and with no region tags. Dead rows are not copied. The
/// origins are carried.
///
/// # Errors
/// [`FlatError::Refused`] with the case ([`FlatRefusal`]): a tri-state port in a module of the
/// tree, pin counts that do not match, an input or node with no binding, a cell without
/// outputs, a loop through logic, or two elements with one flat name; [`FlatError::Build`] for
/// an error of a builder of the new value.
pub fn inline_all(ir: &BitIr, top: BModuleId) -> Result<(BitIr, FlatStats), FlatError> {
    let plan = FlatPlan::new(ir, top, &Serial)?;
    let flat = plan.build(&Serial, None)?;
    Ok((
        flat,
        FlatStats {
            occurrences: plan.occurrences(),
        },
    ))
}
