//! The Bit IR verifier.
//!
//! The verifier reads the tables directly and never panics on a value that is out of range:
//! a value built through the builder and edits, or loaded, or written by a test. Messages
//! are formatted only when a rule is broken.

use std::collections::{BTreeMap, BTreeSet};
use std::fmt::Display;

use sc_api::diag::{Code, Diagnostic};
use sc_core::id::DpRegionId;
use sc_core::id::LibCellId;
use sc_db::DpRegionTable;
use sc_db::LibSet;
use sc_db::library::{
    ArcKind, FnVar, Function, Master, PinDirection, SeqKind, Sequential, TimingArc,
};

use crate::codes::{
    BIT0101, BIT0102, BIT0103, BIT0104, BIT0105, BIT0106, BIT0107, BIT0108, BIT0109, BIT0110,
    BIT0111, BIT0112, BIT0113, BIT0115, BIT0116, BIT0117, BIT0118, BIT0119, BIT0120, BIT0121,
    BIT0123, BIT0124, BIT0402, BIT0403, BIT0404, BIT0405,
};
use crate::ids::{BInstId, BModuleId, BPortId, CellId, NONE, NodeId, SeqId, TriId};
use crate::ir::BitIr;
use crate::kind::{ASYNC_SETS, BitPortDir, CellKind, NodeKind, SEQ_KEEP, SYNC_SETS};
use crate::wires::{WireMember, member_row};

/// The diagnostics of one verification.
#[derive(Clone, Debug, Default)]
pub struct Report {
    /// The diagnostics, sorted by code, then object kind (module, node, sequential row,
    /// port, cell, instance, tri-state row, region), then ID.
    pub diags: Vec<Diagnostic>,
}

impl Report {
    /// Whether no rule is broken.
    #[must_use]
    pub fn is_ok(&self) -> bool {
        self.diags.is_empty()
    }
}

/// The kind of object a diagnostic names, in sort order.
#[derive(Copy, Clone, Eq, PartialEq, Ord, PartialOrd)]
enum Obj {
    Module,
    Node,
    Seq,
    Port,
    Cell,
    Inst,
    Tri,
    Wire,
    Region,
}

/// Checks every rule of the Bit IR: fanins, sorted operands, loops through logic, ports,
/// sequential rows, element names, cell and instance shapes, master pin rows of fixed cells,
/// region tags, tri-state ports and the hierarchy.
///
/// A region tag must be in range on every node and cell row, live or dead, because the
/// loader checks every row; it must name a live region, and one region must tag one
/// module, on live rows only. Each region is reported once for each of the three faults.
///
/// A loop through logic is reported once for each node that closes one. Instance summaries
/// are computed callees first. In a recursive hierarchy (reported as `BIT0111`) a callee on
/// the cycle has no summary, or a partial one, when its caller is checked, and a missing
/// summary reads as no combinational path. The summaries then only under-approximate, so
/// they can hide a loop in a module that is part of the recursion, and never invent one.
#[must_use]
pub fn verify(ir: &BitIr, dp_regions: &DpRegionTable) -> Report {
    verify_with(ir, dp_regions, None)
}

/// [`verify`] with the library set of the fixed cells. With it, an output of a fixed cell reads
/// the pins of its function and three-state function and the `from` pins of its combinational
/// arcs (`master_comb`); an output with no function and only clocked arcs, such as the output of
/// a memory, reads none, so a path from it back to an input of the cell is no loop. Without the
/// set, for a cell the set does not have and for a master without Liberty data, an output reads
/// every input.
#[must_use]
pub fn verify_with(ir: &BitIr, dp_regions: &DpRegionTable, libs: Option<&LibSet>) -> Report {
    let mut v = Verifier::new(ir);
    if let Some(libs) = libs {
        v.comb = comb_inputs(ir, libs);
    }
    v.nodes();
    v.seq_rows();
    v.seq_names();
    v.cells();
    v.master_pins();
    v.cell_names();
    v.insts();
    v.ports();
    v.tris();
    v.wires();
    v.regions(dp_regions);
    v.origins();
    v.hierarchy();
    let mut found = v.found;
    found.sort_by(|a, b| {
        a.2.code()
            .as_str()
            .cmp(b.2.code().as_str())
            .then(a.0.cmp(&b.0))
            .then(a.1.cmp(&b.1))
    });
    Report {
        diags: found.into_iter().map(|f| f.2).collect(),
    }
}

pub(crate) enum LitFault {
    Missing(u32),
    Dead(u32),
    Foreign(u32),
}

impl LitFault {
    pub(crate) fn describe(&self, raw: u32) -> String {
        let (n, what) = match *self {
            LitFault::Missing(n) => (n, "does not exist"),
            LitFault::Dead(n) => (n, "is dead"),
            LitFault::Foreign(n) => (n, "is in another module"),
        };
        format!("literal {raw} names {}, which {what}", NodeId::new(n))
    }
}

/// Why the literal `raw` is not a valid literal of `module`, `None` when it is. The one rule of
/// `BIT0101` for a literal, shared by the whole verifier and [`BitIr::verify_rows`].
pub(crate) fn lit_fault_of(ir: &BitIr, module: u32, raw: u32) -> Option<LitFault> {
    let n = raw >> 1;
    if n >= ir.nodes.alive.len() {
        Some(LitFault::Missing(n))
    } else if !*ir.nodes.alive.get(n) {
        Some(LitFault::Dead(n))
    } else if n != 0 && *ir.nodes.module.get(n) != module {
        Some(LitFault::Foreign(n))
    } else {
        None
    }
}

/// For each module: what each output port reads combinationally, as sorted input indices.
type Summary = Vec<Vec<u32>>;

/// The output nodes of one defining row, as `(node, pin)` pairs in node order.
type Outs = Vec<(u32, u32)>;

enum Fault {
    Shape,
    Order,
}

/// The range of `pins` (`[start, count]`) when it lies in a column of `len` rows.
fn pin_range(pins: [u32; 2], len: u32) -> Option<std::ops::Range<u32>> {
    let end = pins[0].checked_add(pins[1])?;
    (end <= len).then_some(pins[0]..end)
}

/// The pins `outs` must be exactly `0..expected`, once each, in node order and with
/// consecutive node IDs.
fn output_fault(outs: &[(u32, u32)], expected: u32) -> Option<Fault> {
    let mut pins: Vec<u32> = outs.iter().map(|o| o.1).collect();
    pins.sort_unstable();
    if !pins.iter().copied().eq(0..expected) {
        return Some(Fault::Shape);
    }
    let first = outs.first().map_or(0, |o| o.0);
    let in_place = outs
        .iter()
        .zip(0u32..)
        .all(|(&(node, pin), k)| pin == k && node == first + k);
    (!in_place).then_some(Fault::Order)
}

struct Verifier<'a> {
    ir: &'a BitIr,
    found: Vec<(Obj, u32, Diagnostic)>,
    /// Per module row: input port count, output ports (row index) in order, tri-state port.
    ins: Vec<u32>,
    outs: Vec<Vec<u32>>,
    has_tri: Vec<bool>,
    /// Per port row: the input index of an input port.
    in_index: Vec<u32>,
    /// Per library cell of a fixed cell, per master pin: the master input pins that reach it
    /// through a combinational arc (`verify_with`); empty without a library set.
    comb: Comb,
}

/// Why an output of a fixed cell reads every input in the loop checks.
#[derive(Copy, Clone, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub enum ReadsAll {
    /// The library set has no data for the cell (no set, or a cell it does not have).
    NoData,
    /// The view of the cell has no Liberty data.
    NoLiberty,
    /// The output has no function and no timing arcs.
    NoArcs,
    /// The cell has buses or no function, and the output has a function or timing that is not
    /// clock edges only.
    NotClockOnly,
    /// The output has no function in a cell that has functions.
    NoFunction,
    /// The function reads the state of a latch or clock gate, read as transparent.
    Transparent,
    /// The function or an arc names a pin or state that is no input, output or bidirectional pin
    /// of the cell.
    OtherPin,
}

impl ReadsAll {
    /// The reason as text, for the note of the step.
    #[must_use]
    pub fn reason(self) -> &'static str {
        match self {
            ReadsAll::NoData => "the library set has no data for the cell",
            ReadsAll::NoLiberty => "its view has no Liberty data",
            ReadsAll::NoArcs => "the output has no function and no timing arcs",
            ReadsAll::NotClockOnly => {
                "the cell has buses or no function, and the output has a function or timing that is not clock edges only"
            }
            ReadsAll::NoFunction => "the output has no function",
            ReadsAll::Transparent => {
                "its function reads the state of a latch or clock gate, which is read as transparent"
            }
            ReadsAll::OtherPin => {
                "its function or an arc names a pin or state that is no input, output or bidirectional pin of the cell"
            }
        }
    }
}

/// What one pin of a library cell reads without a clock.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum Reads {
    /// These master input pins, sorted.
    Pins(Vec<u16>),
    /// Every input.
    All(ReadsAll),
}

/// For each library cell of a fixed cell, for each master pin, what it reads without a clock
/// ([`comb_inputs`]).
pub(crate) type Comb = BTreeMap<u32, Vec<Reads>>;

/// The master input pins that the output pin `to` of library cell `libcell` reads without a
/// clock. `None` for a cell or a pin that `comb` does not have, or one that reads every input.
pub(crate) fn comb_from(comb: &Comb, libcell: u32, to: u16) -> Option<&[u16]> {
    match comb.get(&libcell)?.get(usize::from(to))? {
        Reads::Pins(p) => Some(p),
        Reads::All(_) => None,
    }
}

/// Why the output pin `to` of library cell `libcell` reads every input, or `None` when
/// [`comb_from`] lists its pins.
pub(crate) fn comb_why(comb: &Comb, libcell: u32, to: u16) -> Option<ReadsAll> {
    match comb.get(&libcell).and_then(|v| v.get(usize::from(to))) {
        None => Some(ReadsAll::NoData),
        Some(Reads::Pins(_)) => None,
        Some(Reads::All(w)) => Some(*w),
    }
}

/// Which inputs of the fixed cell `c` its output `out` reads without a clock, by input
/// position: `None` when `comb` has no data for the cell or the pin, or the pins of the cell do
/// not fit its inputs; the output then reads every input. The one rule of the verifier and of
/// the loop checks of the flat copy.
pub(crate) fn comb_mask(ir: &BitIr, comb: &Comb, c: CellId, out: u32) -> Option<Vec<bool>> {
    if comb.is_empty() || ir.cell_kind(c) != CellKind::Fixed {
        return None;
    }
    let (ins, outs) = ir.cell_master_pins(c);
    let to = *outs.get(out as usize)?;
    let from = comb_from(comb, ir.cell_libcell(c).raw(), to)?;
    (ins.len() == ir.cells.pins.get(c.raw())[1] as usize)
        .then(|| ins.iter().map(|p| from.binary_search(p).is_ok()).collect())
}

/// The kind of a node as text, for messages.
pub(crate) fn node_kind_name(k: NodeKind) -> &'static str {
    match k {
        NodeKind::Const0 => "constant",
        NodeKind::Input => "input",
        NodeKind::And => "and",
        NodeKind::Xor => "xor",
        NodeKind::Dff => "flop",
        NodeKind::Latch => "latch",
        NodeKind::ClockGate => "clock gate",
        NodeKind::CellOut => "cell output",
        NodeKind::InstOut => "instance output",
    }
}

/// The kind of a cell as text, for messages.
pub(crate) fn cell_kind_name(k: CellKind) -> &'static str {
    match k {
        CellKind::FullAdder => "full adder",
        CellKind::HalfAdder => "half adder",
        CellKind::Compressor42 => "4:2 compressor",
        CellKind::Fixed => "fixed",
    }
}

/// The most nodes of a loop that a message lists.
pub const LOOP_SHOWN: usize = 8;

/// The nodes of `ring` as text, the first again at the end, with the middle left out past
/// [`LOOP_SHOWN`] nodes.
pub(crate) fn loop_path(ring: &[u32], text: impl Fn(u32) -> String) -> Vec<String> {
    let mut out: Vec<String> = ring.iter().take(LOOP_SHOWN).map(|&r| text(r)).collect();
    if ring.len() > LOOP_SHOWN {
        out.push(format!("... {} more", ring.len() - LOOP_SHOWN));
    }
    if let Some(&first) = ring.first() {
        out.push(text(first));
    }
    out
}

/// A node of a loop as text: a gate by id and kind, a source by its name.
fn describe(ir: &BitIr, n: u32) -> String {
    let id = NodeId::new(n);
    let kind = ir.node_kind(id);
    match (kind, ir.leaf_label(id)) {
        (NodeKind::CellOut, Some((name, pin))) => {
            let cell = CellId::new(ir.nodes.fanin.get(n)[0]);
            format!(
                "{name} output {pin} ({} cell)",
                cell_kind_name(ir.cell_kind(cell))
            )
        }
        (NodeKind::InstOut, Some((name, pin))) => format!("instance {name} output {pin}"),
        (NodeKind::Input, Some((name, _))) => format!("input {name}"),
        (NodeKind::Dff | NodeKind::Latch | NodeKind::ClockGate, Some((name, _))) => {
            format!("{} {name}", node_kind_name(kind))
        }
        _ => format!("{id} ({})", node_kind_name(kind)),
    }
}

/// The pins and the state variables of a function.
fn function_vars(f: &Function) -> &[FnVar] {
    match f {
        Function::TruthTable { vars, .. } => vars,
        Function::Aig(aig) => &aig.vars,
    }
}

/// The pins of a function.
fn function_pins(f: &Function) -> impl Iterator<Item = u16> + '_ {
    function_vars(f).iter().filter_map(|v| match v {
        FnVar::Pin(p) => Some(*p),
        FnVar::State(_) => None,
    })
}

/// The pins that the state of the cell's storage passes to an output without a clock: the
/// pins of its asynchronous clear and preset, which act at once, and for a latch (or a
/// latch-based clock gate) also the pins of its data and enable, which reach the state while
/// it is open.
fn state_pins(seq: &Sequential) -> BTreeSet<u16> {
    let mut fs: Vec<&Function> = seq.clear.iter().chain(&seq.preset).collect();
    let transparent = match seq.kind {
        SeqKind::Latch => true,
        SeqKind::ClockGate => seq.clock_gate.as_ref().is_some_and(|g| g.latch_based),
        SeqKind::Flop => false,
    };
    if transparent {
        fs.extend(
            seq.next_state
                .iter()
                .chain(&seq.clocked_on)
                .chain(&seq.clocked_on_also),
        );
    }
    fs.into_iter().flat_map(function_pins).collect()
}

/// What each pin of `master` reads without a clock, for the loop checks.
///
/// The rule is that of the equivalence check (`sc-equiv-net`, `deps.rs`), or more conservative:
/// - A master without Liberty data: every output reads every input.
/// - A cell with buses, or with no function and no sequential group (a memory view): an output
///   reads no input when it has no function and its timing groups are all clock edges (and, for
///   a bus member, every member of the bus is such); every other output reads every input,
///   whatever combinational arcs it has.
/// - Any other cell: an output with no function reads every input. A pin that is an output or
///   bidirectional reads the input pins of its function and three-state function (a
///   bidirectional pin with none reads nothing: its drive is not described), and the `from` pin
///   of every arc to it that acts without a clock edge (a superset of the equivalence check). A
///   flop state variable is a registered value; the pins of its asynchronous clear and preset,
///   which act at once, are read. An output or bidirectional pin in a function or an arc makes
///   the pin read what that pin reads, transitively. A latch or clock-gate state variable and a
///   pin that is none of those read every input.
fn master_comb(master: &Master) -> Vec<Reads> {
    let n = master.pins.len();
    if !master.has_liberty {
        return vec![Reads::All(ReadsAll::NoLiberty); n];
    }
    let functional = master.buses.is_empty()
        && (master.seq.is_some() || master.pins.iter().any(|p| p.function.is_some()));
    let flop = master.seq.as_ref().is_some_and(|s| s.kind == SeqKind::Flop);
    let through_state = master.seq.as_ref().map(state_pins).unwrap_or_default();
    let mut reads: Vec<Result<BTreeSet<u16>, ReadsAll>> = vec![Ok(BTreeSet::new()); n];
    let mut via: Vec<BTreeSet<usize>> = vec![BTreeSet::new(); n];
    for (k, pin) in master.pins.iter().enumerate() {
        let out = pin.direction == PinDirection::Output;
        if !out && pin.direction != PinDirection::Inout {
            continue;
        }
        if !functional {
            if out {
                reads[k] = view_reads(master, k);
            }
            continue;
        }
        if out && pin.function.is_none() {
            reads[k] = Err(ReadsAll::NoFunction);
            continue;
        }
        let state = StateReads {
            flop,
            through: &through_state,
        };
        reads[k] = direct_reads(master, k, &state, &mut via[k]);
    }
    close_reads(&mut reads, &via);
    reads
        .into_iter()
        .map(|r| match r {
            Ok(s) => Reads::Pins(s.into_iter().collect()),
            Err(w) => Reads::All(w),
        })
        .collect()
}

/// The arcs of `master` to pin `k`.
fn arcs_to(master: &Master, k: usize) -> impl Iterator<Item = &TimingArc> {
    master.arcs.iter().filter(move |a| usize::from(a.to) == k)
}

/// The arcs to pin `k` are all clock edges (and there is one at least).
fn edge_only(master: &Master, k: usize) -> bool {
    arcs_to(master, k).next().is_some()
        && arcs_to(master, k).all(|a| matches!(a.kind, ArcKind::RisingEdge | ArcKind::FallingEdge))
}

/// The pin `k` has no function and only clock-edge arcs: its value is a registered one.
fn registered(master: &Master, k: usize) -> bool {
    master.pins[k].function.is_none() && edge_only(master, k)
}

/// What output pin `k` of a cell with buses or without a function reads (a memory view).
fn view_reads(master: &Master, k: usize) -> Result<BTreeSet<u16>, ReadsAll> {
    let bus_ok = master
        .buses
        .iter()
        .filter(|b| b.pins.iter().any(|&m| usize::from(m) == k))
        .all(|b| b.pins.iter().all(|&m| registered(master, usize::from(m))));
    if registered(master, k) && bus_ok {
        Ok(BTreeSet::new())
    } else if master.pins[k].function.is_none() && arcs_to(master, k).next().is_none() {
        Err(ReadsAll::NoArcs)
    } else {
        Err(ReadsAll::NotClockOnly)
    }
}

/// How the state variables of a master read: a flop state reads the pins that act at once,
/// `through`.
struct StateReads<'a> {
    flop: bool,
    through: &'a BTreeSet<u16>,
}

/// The input pins that pin `k` reads directly through its function, three-state function and
/// unclocked arcs; the output and bidirectional pins it names go to `via`.
fn direct_reads(
    master: &Master,
    k: usize,
    state: &StateReads<'_>,
    via: &mut BTreeSet<usize>,
) -> Result<BTreeSet<u16>, ReadsAll> {
    let dir = |p: u16| master.pins.get(usize::from(p)).map(|x| x.direction);
    let mut set = BTreeSet::new();
    let mut why = None;
    for f in master.pins[k]
        .function
        .iter()
        .chain(&master.pins[k].three_state)
    {
        for v in function_vars(f) {
            match v {
                FnVar::Pin(p) => match dir(*p) {
                    Some(PinDirection::Input) => {
                        set.insert(*p);
                    }
                    Some(PinDirection::Output | PinDirection::Inout) => {
                        via.insert(usize::from(*p));
                    }
                    _ => why = Some(ReadsAll::OtherPin),
                },
                FnVar::State(_) if state.flop => set.extend(state.through),
                FnVar::State(_) if master.seq.is_some() => why = Some(ReadsAll::Transparent),
                FnVar::State(_) => why = Some(ReadsAll::OtherPin),
            }
        }
    }
    for a in arcs_to(master, k) {
        let unclocked = matches!(
            a.kind,
            ArcKind::Combinational
                | ArcKind::Clear
                | ArcKind::Preset
                | ArcKind::ThreeStateEnable
                | ArcKind::ThreeStateDisable
        );
        if !unclocked {
            continue;
        }
        match dir(a.from) {
            Some(PinDirection::Input) => {
                set.insert(a.from);
            }
            Some(PinDirection::Output | PinDirection::Inout) => {
                via.insert(usize::from(a.from));
            }
            _ => why = Some(ReadsAll::OtherPin),
        }
    }
    why.map_or(Ok(set), Err)
}

/// The pins that a function or an arc names: close the sets over them, until nothing changes.
/// The sets only grow, so it ends.
fn close_reads(reads: &mut [Result<BTreeSet<u16>, ReadsAll>], via: &[BTreeSet<usize>]) {
    loop {
        let mut changed = false;
        for k in 0..reads.len() {
            for &d in &via[k] {
                let add: Vec<u16> = match (&reads[k], &reads[d]) {
                    (Err(_), _) => continue,
                    (Ok(_), Err(w)) => {
                        reads[k] = Err(*w);
                        changed = true;
                        continue;
                    }
                    (Ok(have), Ok(from)) => from.difference(have).copied().collect(),
                };
                if !add.is_empty() {
                    if let Ok(have) = &mut reads[k] {
                        have.extend(add);
                    }
                    changed = true;
                }
            }
        }
        if !changed {
            break;
        }
    }
}

/// [`master_comb`] of the library cell of every fixed cell row that `libs` has.
pub(crate) fn comb_inputs(ir: &BitIr, libs: &LibSet) -> Comb {
    let mut out = BTreeMap::new();
    for i in 0..ir.cells.libcell.len() {
        if *ir.cells.kind.get(i) != CellKind::Fixed {
            continue;
        }
        let id = *ir.cells.libcell.get(i);
        if out.contains_key(&id) || id >= libs.cell_count() {
            continue;
        }
        out.insert(id, master_comb(libs.master(LibCellId::new(id))));
    }
    out
}

impl<'a> Verifier<'a> {
    fn new(ir: &'a BitIr) -> Self {
        let mods = ir.modules.alive.len() as usize;
        let mut v = Verifier {
            ir,
            found: Vec::new(),
            ins: vec![0; mods],
            outs: vec![Vec::new(); mods],
            has_tri: vec![false; mods],
            in_index: vec![0; ir.ports.dir.len() as usize],
            comb: BTreeMap::new(),
        };
        for p in 0..ir.ports.dir.len() {
            let m = *ir.ports.module.get(p) as usize;
            if m >= mods {
                continue;
            }
            match ir.ports.dir.get(p) {
                BitPortDir::In => {
                    v.in_index[p as usize] = v.ins[m];
                    v.ins[m] += 1;
                }
                BitPortDir::Out => v.outs[m].push(p),
                BitPortDir::TriOut => v.has_tri[m] = true,
                BitPortDir::Inout => {}
            }
        }
        v
    }

    /// Records a fault. `what` runs only here, so a valid value formats nothing.
    fn err(&mut self, code: Code, obj: Obj, id: u32, what: impl FnOnce() -> String) {
        self.found.push((obj, id, Diagnostic::new(code, what())));
    }

    // ---- small accessors, all total ----

    fn node_count(&self) -> u32 {
        self.ir.nodes.alive.len()
    }

    fn live(&self, n: u32) -> bool {
        n < self.node_count() && *self.ir.nodes.alive.get(n)
    }

    fn exists_module(&self, m: u32) -> bool {
        m < self.ir.modules.alive.len()
    }

    fn live_module(&self, m: u32) -> bool {
        m < self.ir.modules.alive.len() && *self.ir.modules.alive.get(m)
    }

    fn lit_fault(&self, module: u32, raw: u32) -> Option<LitFault> {
        lit_fault_of(self.ir, module, raw)
    }

    /// `BIT0101` when `raw` is not a valid literal of `module`; `what` names the slot.
    fn check_lit(
        &mut self,
        obj: Obj,
        id: u32,
        module: u32,
        raw: u32,
        what: impl FnOnce() -> String,
    ) {
        if let Some(f) = self.lit_fault(module, raw) {
            self.err(BIT0101, obj, id, || {
                format!("{}: {}", what(), f.describe(raw))
            });
        }
    }

    // ---- nodes ----

    fn nodes(&mut self) {
        let ir = self.ir;
        let n0 = *ir.nodes.fanin.get(0);
        if !*ir.nodes.alive.get(0)
            || *ir.nodes.kind.get(0) != NodeKind::Const0
            || n0 != [0, 0]
            || *ir.nodes.module.get(0) != NONE
            || ir.nodes.dp_region.get(0).is_some()
        {
            self.err(BIT0113, Obj::Node, 0, || {
                format!(
                    "{}: node 0 is not the live untagged constant in no module",
                    NodeId::new(0)
                )
            });
        }
        for n in 1..self.node_count() {
            if !*ir.nodes.alive.get(n) {
                continue;
            }
            let id = NodeId::new(n);
            let kind = *ir.nodes.kind.get(n);
            let module = *ir.nodes.module.get(n);
            let f = *ir.nodes.fanin.get(n);
            if kind == NodeKind::Const0 {
                self.err(BIT0113, Obj::Node, n, || {
                    format!("{id}: only node 0 is a constant")
                });
            }
            if !self.live_module(module) {
                self.err(BIT0113, Obj::Node, n, || {
                    format!("{id}: its module {module} does not exist or is dead")
                });
            }
            match kind {
                NodeKind::And | NodeKind::Xor => {
                    for (k, raw) in f.into_iter().enumerate() {
                        self.check_lit(Obj::Node, n, module, raw, || format!("{id} operand {k}"));
                    }
                    if f[0] > f[1] {
                        self.err(BIT0102, Obj::Node, n, || {
                            format!("{id}: operands are not sorted by literal")
                        });
                    }
                }
                NodeKind::Input => {
                    if f[1] != 0 {
                        self.err(BIT0102, Obj::Node, n, || {
                            format!("{id}: an input has no second value")
                        });
                    }
                    self.input_node(n, module, f[0]);
                }
                NodeKind::Dff | NodeKind::Latch | NodeKind::ClockGate => {
                    if f[1] != 0 {
                        self.err(BIT0102, Obj::Node, n, || {
                            format!("{id}: a sequential node has no second value")
                        });
                    }
                    self.seq_node(n, kind, module, f[0]);
                }
                NodeKind::CellOut | NodeKind::InstOut | NodeKind::Const0 => {}
            }
        }
    }

    fn input_node(&mut self, n: u32, module: u32, port: u32) {
        let ir = self.ir;
        let ok = port < ir.ports.dir.len()
            && *ir.ports.dir.get(port) == BitPortDir::In
            && *ir.ports.module.get(port) == module
            && *ir.ports.driver.get(port) == n << 1;
        if !ok {
            self.err(BIT0104, Obj::Node, n, || {
                format!("{}: the port {port} does not name it back", NodeId::new(n))
            });
        }
    }

    /// `BIT0105` when a slot of a sequential row is missing (`want`) or used (`!want`).
    fn seq_slot(&mut self, n: u32, v: u32, slot: &'static str, want: bool) {
        if (v == NONE) == want {
            self.err(BIT0105, Obj::Node, n, || {
                let how = if want {
                    "missing"
                } else {
                    "not used by this kind"
                };
                format!("{}: {slot} is {how}", NodeId::new(n))
            });
        }
    }

    fn seq_node(&mut self, n: u32, kind: NodeKind, module: u32, s: u32) {
        let ir = self.ir;
        let id = NodeId::new(n);
        if s >= ir.seqs.node.len() {
            self.err(BIT0105, Obj::Node, n, || {
                format!("{id}: its sequential row {s} does not exist")
            });
            return;
        }
        let seq = SeqId::new(s);
        if *ir.seqs.node.get(s) != n {
            self.err(BIT0105, Obj::Node, n, || {
                format!("{id}: {seq} points at another node")
            });
        }
        if *ir.seqs.kind.get(s) != kind {
            self.err(BIT0105, Obj::Node, n, || {
                format!("{id}: {seq} has another kind than the node")
            });
        }
        let [c0, c1] = *ir.seqs.ctrl.get(s);
        let (data, a, sy) = (
            *ir.seqs.data.get(s),
            *ir.seqs.async_.get(s),
            *ir.seqs.sync.get(s),
        );
        match kind {
            NodeKind::Dff => {
                self.seq_slot(n, c0, "the clock", true);
                self.seq_slot(n, data, "the data input", true);
            }
            NodeKind::Latch => {
                self.seq_slot(n, c0, "the enable", true);
                self.seq_slot(n, c1, "the second control", false);
                self.seq_slot(n, data, "the data input", true);
                self.seq_slot(n, a, "the asynchronous control", false);
                self.seq_slot(n, sy, "the synchronous control", false);
            }
            _ => {
                self.seq_slot(n, c0, "the clock", true);
                self.seq_slot(n, c1, "the enable", true);
                self.seq_slot(n, data, "the test enable", true);
                self.seq_slot(n, a, "the asynchronous control", false);
                self.seq_slot(n, sy, "the synchronous control", false);
            }
        }
        let flags = *ir.seqs.flags.get(s);
        if flags & !(ASYNC_SETS | SYNC_SETS | SEQ_KEEP) != 0
            || (flags & ASYNC_SETS != 0 && a == NONE)
            || (flags & SYNC_SETS != 0 && sy == NONE)
        {
            self.err(BIT0105, Obj::Node, n, || {
                format!("{id}: the flags do not match the controls")
            });
        }
        for (v, slot) in [
            (c0, "control 0"),
            (c1, "control 1"),
            (data, "data"),
            (a, "asynchronous control"),
            (sy, "synchronous control"),
        ] {
            if v != NONE {
                self.check_lit(Obj::Node, n, module, v, || format!("{id} {slot}"));
            }
        }
    }

    /// Every sequential row whose node is live names that node back.
    fn seq_rows(&mut self) {
        let ir = self.ir;
        for s in 0..ir.seqs.node.len() {
            let node = *ir.seqs.node.get(s);
            let seq = SeqId::new(s);
            if node == NONE {
                // a dead element whose node a compaction dropped
            } else if node >= self.node_count() {
                self.err(BIT0105, Obj::Seq, s, || {
                    format!("{seq}: its node {node} does not exist")
                });
            } else if self.live(node) {
                let back = ir.nodes.kind.get(node).is_seq() && ir.nodes.fanin.get(node)[0] == s;
                if !back {
                    self.err(BIT0105, Obj::Seq, s, || {
                        format!("{seq}: its node {node} does not name it back")
                    });
                }
            }
        }
    }

    /// Every live sequential element has a name that no other live element of its module has.
    fn seq_names(&mut self) {
        let ir = self.ir;
        let mut seen: BTreeMap<(u32, u32), u32> = BTreeMap::new();
        for s in 0..ir.seqs.node.len() {
            let node = *ir.seqs.node.get(s);
            if !self.live(node) {
                continue;
            }
            let (name, module) = (*ir.seqs.name.get(s), *ir.nodes.module.get(node));
            let text = (name < ir.strings.len()).then(|| &**ir.strings.get(name));
            let seq = SeqId::new(s);
            if text.is_none_or(str::is_empty) {
                self.err(BIT0403, Obj::Seq, s, || {
                    format!("{seq}: the element has no name")
                });
            } else if let Some(&first) = seen.get(&(module, name)) {
                let first = SeqId::new(first);
                self.err(BIT0403, Obj::Seq, s, || {
                    format!(
                        "{seq}: the name `{}` is also the name of {first}",
                        text.unwrap_or_default()
                    )
                });
            } else {
                seen.insert((module, name), s);
            }
        }
    }

    // ---- cells and instances ----

    /// The live output nodes of cells or instances, per row.
    fn outputs(&self, kind: NodeKind) -> BTreeMap<u32, Outs> {
        let mut by_row: BTreeMap<u32, Outs> = BTreeMap::new();
        for n in 1..self.node_count() {
            if *self.ir.nodes.alive.get(n) && *self.ir.nodes.kind.get(n) == kind {
                let [row, pin] = *self.ir.nodes.fanin.get(n);
                by_row.entry(row).or_default().push((n, pin));
            }
        }
        by_row
    }

    fn cells(&mut self) {
        let ir = self.ir;
        let mut outs = self.outputs(NodeKind::CellOut);
        for (&row, o) in &outs {
            if row >= ir.cells.alive.len() || !*ir.cells.alive.get(row) {
                for &(n, _) in o {
                    self.err(BIT0106, Obj::Node, n, || {
                        format!(
                            "{}: its cell {row} does not exist or is dead",
                            NodeId::new(n)
                        )
                    });
                }
            }
        }
        for c in 0..ir.cells.alive.len() {
            if !*ir.cells.alive.get(c) {
                continue;
            }
            let id = CellId::new(c);
            let kind: CellKind = *ir.cells.kind.get(c);
            let module = *ir.cells.module.get(c);
            let pins = *ir.cells.pins.get(c);
            if let Some(n_in) = kind.input_count()
                && pins[1] != n_in
            {
                self.err(BIT0106, Obj::Cell, c, || {
                    format!("{id}: {} input pins, a {kind:?} cell has {n_in}", pins[1])
                });
            }
            let n_out = *ir.cells.n_out.get(c);
            if let Some(want) = kind.output_count()
                && n_out != want
            {
                self.err(BIT0106, Obj::Cell, c, || {
                    format!("{id}: {n_out} output pins, a {kind:?} cell has {want}")
                });
            }
            if let Some(range) = pin_range(pins, ir.cells.pin_lit.len()) {
                for (k, i) in range.enumerate() {
                    let raw = *ir.cells.pin_lit.get(i);
                    self.check_lit(Obj::Cell, c, module, raw, || format!("{id} input {k}"));
                }
            } else {
                self.err(BIT0106, Obj::Cell, c, || {
                    format!("{id}: its input pins are out of range")
                });
            }
            let o = outs.remove(&c).unwrap_or_default();
            match output_fault(&o, n_out) {
                Some(Fault::Shape) => self.err(BIT0106, Obj::Cell, c, || {
                    format!("{id}: needs exactly one live output node for each of {n_out} pins")
                }),
                Some(Fault::Order) => self.err(BIT0109, Obj::Cell, c, || {
                    format!("{id}: output nodes are not contiguous and in pin order")
                }),
                None => {}
            }
            for (n, _) in o {
                if *ir.nodes.module.get(n) != module {
                    self.err(BIT0109, Obj::Node, n, || {
                        format!("{}: not in the module of {id}", NodeId::new(n))
                    });
                }
            }
        }
    }

    /// The master pin rows of the fixed cells fill the pool exactly: each fixed cell, live or
    /// dead, owns its inputs then its outputs, in cell order.
    fn master_pins(&mut self) {
        let ir = self.ir;
        let pool = u64::from(ir.cells.master_pin.len());
        let mut next = 0u64;
        let mut last = 0;
        for c in 0..ir.cells.alive.len() {
            if *ir.cells.kind.get(c) != CellKind::Fixed {
                continue;
            }
            last = c;
            let id = CellId::new(c);
            let rows = u64::from(ir.cells.pins.get(c)[1]) + u64::from(*ir.cells.n_out.get(c));
            if u64::from(*ir.cells.master_start.get(c)) != next {
                self.err(BIT0402, Obj::Cell, c, || {
                    format!(
                        "{id}: its master pin rows do not start where the cell before them ends"
                    )
                });
            } else if next + rows > pool {
                self.err(BIT0402, Obj::Cell, c, || {
                    format!(
                        "{id}: needs {rows} master pin rows from {next}, but the pool has {pool}"
                    )
                });
            }
            if next + rows <= pool {
                let (ins, outs) = ir.cell_master_pins(id);
                let mut used = BTreeSet::new();
                for pin in ins.iter().chain(&outs) {
                    if !used.insert(*pin) {
                        self.err(BIT0405, Obj::Cell, c, || {
                            format!("{id}: master pin {pin} is used twice")
                        });
                        break;
                    }
                }
            }
            next += rows;
        }
        if next != pool {
            self.err(BIT0402, Obj::Cell, last, || {
                format!("the fixed cells own {next} master pin rows, but the pool has {pool}")
            });
        }
    }

    /// Every live fixed cell and live instance has a non-empty name, unique in its module.
    fn cell_names(&mut self) {
        let ir = self.ir;
        let text = |id: u32| (id < ir.strings.len()).then(|| &**ir.strings.get(id));
        let mut seen: BTreeMap<(u32, u32), String> = BTreeMap::new();
        for c in 0..ir.cells.alive.len() {
            if !*ir.cells.alive.get(c) || *ir.cells.kind.get(c) != CellKind::Fixed {
                continue;
            }
            let (module, name) = (*ir.cells.module.get(c), *ir.cells.name.get(c));
            let who = CellId::new(c).to_string();
            self.check_name(Obj::Cell, c, &who, module, name, text(name), &mut seen);
        }
        for i in 0..ir.insts.alive.len() {
            if !*ir.insts.alive.get(i) {
                continue;
            }
            let (module, name) = (*ir.insts.module.get(i), *ir.insts.name.get(i));
            let who = BInstId::new(i).to_string();
            self.check_name(Obj::Inst, i, &who, module, name, text(name), &mut seen);
        }
    }

    #[allow(
        clippy::too_many_arguments,
        reason = "one argument per fact of the name"
    )]
    fn check_name(
        &mut self,
        obj: Obj,
        row: u32,
        who: &str,
        module: u32,
        name: u32,
        text: Option<&str>,
        seen: &mut BTreeMap<(u32, u32), String>,
    ) {
        match text {
            None | Some("") => self.err(BIT0404, obj, row, || format!("{who}: it has no name")),
            Some(t) => {
                if let Some(first) = seen.get(&(module, name)) {
                    self.err(BIT0404, obj, row, || {
                        format!("{who}: the name `{t}` is also the name of {first}")
                    });
                } else {
                    seen.insert((module, name), who.to_owned());
                }
            }
        }
    }

    fn insts(&mut self) {
        let ir = self.ir;
        let mut outs = self.outputs(NodeKind::InstOut);
        for (&row, o) in &outs {
            if row >= ir.insts.alive.len() || !*ir.insts.alive.get(row) {
                for &(n, _) in o {
                    self.err(BIT0107, Obj::Node, n, || {
                        format!(
                            "{}: its instance {row} does not exist or is dead",
                            NodeId::new(n)
                        )
                    });
                }
            }
        }
        for i in 0..ir.insts.alive.len() {
            if !*ir.insts.alive.get(i) {
                continue;
            }
            let id = BInstId::new(i);
            let module = *ir.insts.module.get(i);
            let callee = *ir.insts.callee.get(i);
            let pins = *ir.insts.pins.get(i);
            let o = outs.remove(&i).unwrap_or_default();
            if let Some(range) = pin_range(pins, ir.insts.pin_lit.len()) {
                for (k, p) in range.enumerate() {
                    let raw = *ir.insts.pin_lit.get(p);
                    self.check_lit(Obj::Inst, i, module, raw, || format!("{id} input {k}"));
                }
            } else {
                self.err(BIT0107, Obj::Inst, i, || {
                    format!("{id}: its input pins are out of range")
                });
            }
            for &(n, _) in &o {
                if *ir.nodes.module.get(n) != module {
                    self.err(BIT0109, Obj::Node, n, || {
                        format!("{}: not in the module of {id}", NodeId::new(n))
                    });
                }
            }
            if !self.live_module(callee) {
                self.err(BIT0107, Obj::Inst, i, || {
                    format!("{id}: its callee {callee} does not exist or is dead")
                });
                continue;
            }
            let c = callee as usize;
            let (n_in, n_out) = (self.ins[c], self.outs[c].len());
            if pins[1] != n_in {
                self.err(BIT0107, Obj::Inst, i, || {
                    format!(
                        "{id}: {} inputs, {} has {n_in} input ports",
                        pins[1],
                        BModuleId::new(callee)
                    )
                });
            }
            let n_out = u32::try_from(n_out).unwrap_or(NONE);
            match output_fault(&o, n_out) {
                Some(Fault::Shape) => self.err(BIT0107, Obj::Inst, i, || {
                    format!(
                        "{id}: needs exactly one live output node for each of the {n_out} output ports"
                    )
                }),
                Some(Fault::Order) => self.err(BIT0109, Obj::Inst, i, || {
                    format!("{id}: output nodes are not contiguous and in port order")
                }),
                None => {}
            }
        }
    }

    // ---- wires ----

    /// Why `mem` is not a member that wire `module` can have, or `None`. Total: every id is
    /// range checked.
    fn member_fault(&self, module: u32, mem: WireMember) -> Option<String> {
        let ir = self.ir;
        let live_cell = |c: CellId| {
            c.raw() < ir.cells.alive.len()
                && *ir.cells.alive.get(c.raw())
                && *ir.cells.module.get(c.raw()) == module
                && *ir.cells.kind.get(c.raw()) == CellKind::Fixed
        };
        match mem {
            WireMember::Port(p) => {
                let ok = p.raw() < ir.ports.dir.len()
                    && *ir.ports.module.get(p.raw()) == module
                    && *ir.ports.dir.get(p.raw()) == BitPortDir::Inout;
                (!ok).then(|| format!("{p} is not an inout port of the module"))
            }
            WireMember::CellPin { cell, pin } => {
                if !live_cell(cell) {
                    return Some(format!("{cell} is not a live fixed cell of the module"));
                }
                let (ins, outs) = ir.cell_master_pins(cell);
                (ins.contains(&pin) || outs.contains(&pin)).then(|| {
                    format!("pin {pin} of {cell} is an input or output pin, not an inout pin")
                })
            }
            WireMember::InstPin { inst, port } => {
                let live = inst.raw() < ir.insts.alive.len()
                    && *ir.insts.alive.get(inst.raw())
                    && *ir.insts.module.get(inst.raw()) == module;
                if !live {
                    return Some(format!("{inst} is not a live instance of the module"));
                }
                let callee = *ir.insts.callee.get(inst.raw());
                let ok = port.raw() < ir.ports.dir.len()
                    && *ir.ports.module.get(port.raw()) == callee
                    && *ir.ports.dir.get(port.raw()) == BitPortDir::Inout;
                (!ok).then(|| format!("{port} is not an inout port of the callee of {inst}"))
            }
            WireMember::Drive(n) => {
                let ok = self.live(n.raw())
                    && *ir.nodes.module.get(n.raw()) == module
                    && matches!(
                        ir.nodes.kind.get(n.raw()),
                        NodeKind::CellOut | NodeKind::InstOut
                    );
                (!ok).then(|| {
                    format!("{n} is not a live output of a cell or instance of the module")
                })
            }
            WireMember::Load { cell, input } => {
                if !live_cell(cell) {
                    return Some(format!("{cell} is not a live fixed cell of the module"));
                }
                (input >= ir.cells.pins.get(cell.raw())[1])
                    .then(|| format!("{cell} has no input {input}"))
            }
        }
    }

    #[allow(
        clippy::too_many_lines,
        reason = "the rules of a wire, one after the other"
    )]
    fn wires(&mut self) {
        let ir = self.ir;
        let mut cover: BTreeMap<(u8, u32, u32), u32> = BTreeMap::new();
        let mut drive_of: BTreeMap<u32, u32> = BTreeMap::new();
        let wire_name = |w: u32| -> &str {
            let n = *ir.wires.name.get(w);
            if n < ir.strings.len() {
                ir.strings.get(n)
            } else {
                "?"
            }
        };
        for w in 0..ir.wires.module.len() {
            let module = *ir.wires.module.get(w);
            let name = wire_name(w);
            if !self.exists_module(module) {
                self.err(BIT0116, Obj::Wire, w, || {
                    format!("wire {name:?}: its module {module} does not exist")
                });
                continue;
            }
            if !self.live_module(module) {
                // The wire of a module that a merge retired: wires have no live flag.
                continue;
            }
            let [start, count] = *ir.wires.members.get(w);
            let fits = start
                .checked_add(count)
                .is_some_and(|end| end <= ir.wires.kind.len());
            if count == 0 || !fits {
                self.err(BIT0116, Obj::Wire, w, || {
                    format!("wire {name:?} has no member, or its members are past the member rows")
                });
                continue;
            }
            let members = ir.wires.members_of(w);
            if members.len() != count as usize {
                self.err(BIT0116, Obj::Wire, w, || {
                    format!("wire {name:?} has a member of an unknown kind")
                });
            }
            let mut drivers: Vec<String> = Vec::new();
            for mem in members {
                if let Some(why) = self.member_fault(module, mem) {
                    self.err(BIT0116, Obj::Wire, w, || format!("wire {name:?}: {why}"));
                    continue;
                }
                let key = member_row(mem);
                if let Some(prev) = cover.insert(key, w) {
                    let other = wire_name(prev);
                    self.err(BIT0120, Obj::Wire, w, || {
                        format!("a member of the wire {name:?} is already on the wire {other:?}: {mem:?}")
                    });
                }
                match mem {
                    WireMember::Drive(n) => {
                        drivers.push(format!("{n}"));
                        drive_of.insert(n.raw(), w);
                    }
                    WireMember::Load { cell, input } => {
                        let [pstart, _] = *ir.cells.pins.get(cell.raw());
                        let lit = *ir.cells.pin_lit.get(pstart + input);
                        if lit != 0 {
                            self.err(BIT0121, Obj::Wire, w, || {
                                format!("the load {input} of {cell} on the wire {name:?} reads literal {lit}, not the constant 0")
                            });
                        }
                    }
                    _ => {}
                }
            }
            if drivers.len() > 1 {
                self.err(BIT0118, Obj::Wire, w, || {
                    format!(
                        "the wire {name:?} has {} drivers: {}",
                        drivers.len(),
                        drivers.join(", ")
                    )
                });
            }
        }
        // Every inout port bit is on a wire.
        for p in 0..ir.ports.dir.len() {
            if *ir.ports.dir.get(p) == BitPortDir::Inout
                && self.live_module(*ir.ports.module.get(p))
                && !cover.contains_key(&(0, p, 0))
            {
                let id = BPortId::new(p);
                self.err(BIT0119, Obj::Port, p, || {
                    format!("the inout port bit {id} is on no wire")
                });
            }
        }
        // No logic reads an output that drives a wire.
        if !drive_of.is_empty() {
            for s in ir.slots() {
                let v = ir.read(s);
                if v == NONE {
                    continue;
                }
                if let Some(&w) = drive_of.get(&(v >> 1)) {
                    let name = wire_name(w);
                    let node = NodeId::new(v >> 1);
                    self.err(BIT0117, Obj::Wire, w, || {
                        format!("{node} drives the wire {name:?} and {s:?} reads it: a bit is in the graph or on a wire, not both")
                    });
                }
            }
        }
    }

    // ---- ports and tri-state rows ----

    fn ports(&mut self) {
        let ir = self.ir;
        let mut last: BTreeMap<(u32, &str, bool), u32> = BTreeMap::new();
        let mut per_name: BTreeMap<(u32, u32), u32> = BTreeMap::new();
        for p in 0..ir.ports.dir.len() {
            *per_name
                .entry((*ir.ports.module.get(p), *ir.ports.name.get(p)))
                .or_insert(0) += 1;
        }
        for p in 0..ir.ports.dir.len() {
            let id = BPortId::new(p);
            let (module, name, dir, bit) = (
                *ir.ports.module.get(p),
                *ir.ports.name.get(p),
                *ir.ports.dir.get(p),
                *ir.ports.bit.get(p),
            );
            if !self.exists_module(module) {
                self.err(BIT0104, Obj::Port, p, || {
                    format!("{id}: its module {module} does not exist")
                });
            } else if !self.live_module(module) {
                // The port of a module that a merge retired: ports have no live flag.
                continue;
            }
            if name >= ir.strings.len() {
                self.err(BIT0104, Obj::Port, p, || {
                    format!("{id}: its name {name} is not in the string pool")
                });
                continue;
            }
            let name: &str = ir.strings.get(name);
            let key = (module, name, dir == BitPortDir::In);
            if let Some(&prev) = last.get(&key) {
                if bit == prev {
                    self.err(BIT0104, Obj::Port, p, || {
                        format!("{id}: the bit {bit} of `{name}` is a duplicate")
                    });
                } else if bit < prev {
                    self.err(BIT0104, Obj::Port, p, || {
                        format!("{id}: the bits of `{name}` are not ascending")
                    });
                }
            }
            last.insert(key, bit);
            if *ir.ports.vector.get(p) != 0
                && (bit != 0 || per_name.get(&(module, *ir.ports.name.get(p))) != Some(&1))
            {
                self.err(BIT0104, Obj::Port, p, || {
                    format!("{id}: `{name}` has the vector mark and is not one bit, bit 0")
                });
            }
            let driver = *ir.ports.driver.get(p);
            match dir {
                BitPortDir::In => {
                    let n = driver >> 1;
                    let ok = driver & 1 == 0
                        && self.live(n)
                        && *ir.nodes.kind.get(n) == NodeKind::Input
                        && *ir.nodes.module.get(n) == module
                        && ir.nodes.fanin.get(n)[0] == p;
                    if !ok {
                        self.err(BIT0104, Obj::Port, p, || {
                            format!("{id}: its driver is not the input node that names it")
                        });
                    }
                }
                BitPortDir::Out => {
                    self.check_lit(Obj::Port, p, module, driver, || format!("{id} driver"));
                }
                BitPortDir::TriOut => {}
                BitPortDir::Inout => {
                    if driver != NONE {
                        self.err(BIT0104, Obj::Port, p, || {
                            format!("{id}: an inout port has no driver")
                        });
                    }
                }
            }
        }
    }

    fn tris(&mut self) {
        let ir = self.ir;
        let mut refs = vec![0u32; ir.tris.alive.len() as usize];
        for p in 0..ir.ports.dir.len() {
            if *ir.ports.dir.get(p) != BitPortDir::TriOut
                || (self.exists_module(*ir.ports.module.get(p))
                    && !self.live_module(*ir.ports.module.get(p)))
            {
                continue;
            }
            let id = BPortId::new(p);
            let t = *ir.ports.driver.get(p);
            if t >= ir.tris.alive.len() || !*ir.tris.alive.get(t) {
                self.err(BIT0110, Obj::Port, p, || {
                    format!("{id}: its tri-state row {t} does not exist or is dead")
                });
                continue;
            }
            refs[t as usize] += 1;
            if *ir.tris.module.get(t) != *ir.ports.module.get(p) {
                self.err(BIT0110, Obj::Port, p, || {
                    format!("{id}: its tri-state row is in another module")
                });
            }
        }
        for t in 0..ir.tris.alive.len() {
            if !*ir.tris.alive.get(t) {
                continue;
            }
            let id = TriId::new(t);
            let named = refs[t as usize];
            if named != 1 {
                self.err(BIT0110, Obj::Tri, t, || {
                    format!("{id}: {named} ports name it, exactly one must")
                });
            }
            let module = *ir.tris.module.get(t);
            let (en, data) = (*ir.tris.en.get(t), *ir.tris.data.get(t));
            self.check_lit(Obj::Tri, t, module, en, || format!("{id} enable"));
            self.check_lit(Obj::Tri, t, module, data, || format!("{id} data"));
        }
    }

    // ---- region tags ----

    fn regions(&mut self, table: &DpRegionTable) {
        let ir = self.ir;
        self.arith_ports(table);
        let mut seen = RegionSeen::default();
        for n in 1..self.node_count() {
            if let Some(r) = *ir.nodes.dp_region.get(n) {
                let live = *ir.nodes.alive.get(n);
                self.region_row(
                    table,
                    &mut seen,
                    &NodeId::new(n),
                    r,
                    *ir.nodes.module.get(n),
                    live,
                );
            }
        }
        for c in 0..ir.cells.alive.len() {
            if let Some(r) = *ir.cells.dp_region.get(c) {
                let live = *ir.cells.alive.get(c);
                self.region_row(
                    table,
                    &mut seen,
                    &CellId::new(c),
                    r,
                    *ir.cells.module.get(c),
                    live,
                );
            }
        }
    }

    /// The boundary literals of the arithmetic regions: the region is live, and every role
    /// literal is on a node of the module of the entry (the constant too).
    fn arith_ports(&mut self, table: &DpRegionTable) {
        let ir = self.ir;
        let nodes = ir.nodes.alive.len();
        for (m, r, ports) in ir.arith_regions() {
            if r.raw() >= table.len() || !table.is_alive(r) {
                self.err(BIT0124, Obj::Region, r.raw(), || {
                    format!("{r}: has boundary literals in module {m}, but is not a live region")
                });
                continue;
            }
            for (role, l) in ports {
                let n = l.node().raw();
                // A removed node is allowed: a pass that removes the signal of a role is followed
                // by the command's check (`sc_synth::arith::lost_regions`).
                let ok = n == 0 || (n < nodes && *ir.nodes.module.get(n) == m.raw());
                if !ok {
                    self.err(BIT0123, Obj::Region, r.raw(), || {
                        format!("{r}: the literal of {role:?} is on node {n}, which is not a node of module {m}")
                    });
                }
            }
        }
    }

    /// One tagged row. The range is checked on every row; liveness and the module on live
    /// rows. Each fault is reported once for each region.
    fn region_row(
        &mut self,
        table: &DpRegionTable,
        seen: &mut RegionSeen,
        row: &dyn Display,
        r: DpRegionId,
        module: u32,
        live: bool,
    ) {
        let key = r.raw();
        if key >= table.len() {
            if seen.range.insert(key) {
                self.err(BIT0108, Obj::Region, key, || {
                    format!("{r}: does not exist, but {row} is tagged with it")
                });
            }
        } else if !live {
        } else if !table.is_alive(r) {
            if seen.dead.insert(key) {
                self.err(BIT0108, Obj::Region, key, || {
                    format!("{r}: is dead, but {row} is tagged with it")
                });
            }
        } else if *seen.owner.entry(key).or_insert(module) != module && seen.split.insert(key) {
            self.err(BIT0108, Obj::Region, key, || {
                format!("{r}: tags rows of more than one module, {row} is one")
            });
        }
    }

    // ---- hierarchy and loops ----

    /// Origins: every module has at least one scope; every row, live or dead, names a scope of
    /// its module; node 0 and the outputs of a cell or instance store 0.
    fn origins(&mut self) {
        let ir = self.ir;
        let mods = ir.modules.scopes.len();
        for m in 0..ir.modules.alive.len() {
            if m >= mods || *ir.modules.scopes.get(m) == 0 {
                self.err(BIT0115, Obj::Module, m, || {
                    format!("module {m} has no scope (the scope count is at least 1)")
                });
            }
        }
        // A module without a scope is reported once, not once for each of its rows.
        let scopes = |m: u32| {
            (m < mods)
                .then(|| *ir.modules.scopes.get(m))
                .filter(|&c| c > 0)
        };
        for n in 0..ir.nodes.origin.len() {
            let o = *ir.nodes.origin.get(n);
            let m = *ir.nodes.module.get(n);
            let derived = matches!(ir.nodes.kind.get(n), NodeKind::CellOut | NodeKind::InstOut);
            if n == 0 || derived {
                if o != 0 {
                    self.err(BIT0115, Obj::Node, n, || {
                        format!("node {n} stores origin {o}: node 0 and the outputs of a cell or instance store 0")
                    });
                }
            } else if let Some(count) = scopes(m)
                && o >= count
            {
                self.err(BIT0115, Obj::Node, n, || {
                    format!("node {n} has origin {o}, but module {m} has {count} scopes")
                });
            }
        }
        for c in 0..ir.cells.origin.len() {
            let (o, m) = (*ir.cells.origin.get(c), *ir.cells.module.get(c));
            if let Some(count) = scopes(m)
                && o >= count
            {
                self.err(BIT0115, Obj::Cell, c, || {
                    format!("cell {c} has origin {o}, but module {m} has {count} scopes")
                });
            }
        }
        for i in 0..ir.insts.origin.len() {
            let (o, m) = (*ir.insts.origin.get(i), *ir.insts.module.get(i));
            if let Some(count) = scopes(m)
                && o >= count
            {
                self.err(BIT0115, Obj::Inst, i, || {
                    format!("instance {i} has origin {o}, but module {m} has {count} scopes")
                });
            }
        }
    }

    /// The valid callee of a live instance.
    fn callee_of(&self, i: u32) -> Option<u32> {
        let c = *self.ir.insts.callee.get(i);
        self.live_module(c).then_some(c)
    }

    fn hierarchy(&mut self) {
        let (order, is_callee) = self.hierarchy_order();
        let mut loops = Loops::new(self);
        for m in order {
            loops.module(self, m, is_callee[m as usize]);
        }
        self.found.extend(loops.found);
    }

    /// The hierarchy checks. Returns the modules, callees first, and which are instantiated.
    fn hierarchy_order(&mut self) -> (Vec<u32>, Vec<bool>) {
        let ir = self.ir;
        let mods = ir.modules.alive.len() as usize;
        let mut edges: Vec<Vec<u32>> = vec![Vec::new(); mods];
        let mut is_callee = vec![false; mods];
        for i in 0..ir.insts.alive.len() {
            let m = *ir.insts.module.get(i);
            if !*ir.insts.alive.get(i) || !self.live_module(m) {
                continue;
            }
            if let Some(c) = self.callee_of(i) {
                edges[m as usize].push(c);
                is_callee[c as usize] = true;
                if self.has_tri[c as usize] {
                    self.err(BIT0112, Obj::Inst, i, || {
                        format!(
                            "{}: {} has a tri-state port and cannot be instantiated",
                            BInstId::new(i),
                            BModuleId::new(c)
                        )
                    });
                }
            }
        }
        // Callees first, by an iterative depth-first search.
        let mut color = vec![0u8; mods];
        let mut order: Vec<u32> = Vec::new();
        let mut reported = BTreeSet::new();
        for start in 0..ir.modules.alive.len() {
            if color[start as usize] != 0 || !self.live_module(start) {
                continue;
            }
            color[start as usize] = 1;
            let mut stack = vec![(start, 0usize)];
            while let Some(top) = stack.last_mut() {
                let (m, k) = *top;
                if let Some(&c) = edges[m as usize].get(k) {
                    top.1 += 1;
                    match color[c as usize] {
                        0 => {
                            color[c as usize] = 1;
                            stack.push((c, 0));
                        }
                        1 if reported.insert(c) => self.err(BIT0111, Obj::Module, c, || {
                            format!(
                                "{}: it instantiates itself, directly or not",
                                BModuleId::new(c)
                            )
                        }),
                        _ => {}
                    }
                } else {
                    color[m as usize] = 2;
                    order.push(m);
                    stack.pop();
                }
            }
        }
        (order, is_callee)
    }
}

/// The regions already reported, by fault.
#[derive(Default)]
struct RegionSeen {
    owner: BTreeMap<u32, u32>,
    range: BTreeSet<u32>,
    dead: BTreeSet<u32>,
    split: BTreeSet<u32>,
}

/// The search for loops through logic, with the summaries of the modules checked so far.
struct Loops {
    summaries: Vec<Option<Summary>>,
    nodes_of: Vec<Vec<u32>>,
    color: Vec<u8>,
    /// Per node: the visit number and the lowest reachable visit number of the summary pass,
    /// and its component (`u32::MAX` while open). A node belongs to one module, so one
    /// summary pass per module never needs a reset.
    tindex: Vec<u32>,
    tlow: Vec<u32>,
    comp: Vec<u32>,
    counter: u32,
    /// Per node: the number of edges that read it in the summary pass.
    readers: Vec<u32>,
    found: Vec<(Obj, u32, Diagnostic)>,
}

impl Loops {
    fn new(v: &Verifier<'_>) -> Self {
        let mods = v.ir.modules.alive.len() as usize;
        let mut nodes_of = vec![Vec::new(); mods];
        for n in 1..v.node_count() {
            let m = *v.ir.nodes.module.get(n) as usize;
            if *v.ir.nodes.alive.get(n) && m < mods {
                nodes_of[m].push(n);
            }
        }
        Loops {
            summaries: vec![None; mods],
            nodes_of,
            color: vec![0; v.node_count() as usize],
            tindex: vec![0; v.node_count() as usize],
            tlow: vec![0; v.node_count() as usize],
            comp: vec![u32::MAX; v.node_count() as usize],
            counter: 0,
            readers: vec![0; v.node_count() as usize],
            found: Vec::new(),
        }
    }

    /// Pushes `raw` when it is a live node of `module` other than node 0.
    fn dep(v: &Verifier<'_>, module: u32, raw: u32, out: &mut Vec<u32>) {
        let n = raw >> 1;
        if raw != NONE && n != 0 && v.live(n) && *v.ir.nodes.module.get(n) == module {
            out.push(n);
        }
    }

    /// Appends the nodes that `n` reads through logic to `out`. A flop and a latch read
    /// nothing, a clock gate reads its clock, a cell reads every input (a fixed cell with a
    /// library set: the inputs of its combinational arcs to the output), an instance reads by
    /// the callee summary.
    fn deps(&self, v: &Verifier<'_>, n: u32, out: &mut Vec<u32>) {
        let ir = v.ir;
        let module = *ir.nodes.module.get(n);
        let [f0, f1] = *ir.nodes.fanin.get(n);
        match *ir.nodes.kind.get(n) {
            NodeKind::And | NodeKind::Xor => {
                Self::dep(v, module, f0, out);
                Self::dep(v, module, f1, out);
            }
            NodeKind::ClockGate => {
                if f0 < ir.seqs.node.len() {
                    Self::dep(v, module, ir.seqs.ctrl.get(f0)[0], out);
                }
            }
            NodeKind::CellOut => {
                if f0 < ir.cells.alive.len()
                    && *ir.cells.alive.get(f0)
                    && let Some(range) = pin_range(*ir.cells.pins.get(f0), ir.cells.pin_lit.len())
                {
                    // With the library set, the inputs of the combinational arcs to this
                    // output only; the master pins of the inputs follow them in order.
                    let reads = comb_mask(ir, &v.comb, CellId::new(f0), f1);
                    for (k, i) in range.enumerate() {
                        if reads.as_ref().is_none_or(|r| r[k]) {
                            Self::dep(v, module, *ir.cells.pin_lit.get(i), out);
                        }
                    }
                }
            }
            NodeKind::InstOut => {
                if f0 < ir.insts.alive.len() && *ir.insts.alive.get(f0) {
                    let summary = v
                        .callee_of(f0)
                        .and_then(|c| self.summaries[c as usize].as_ref());
                    let range = pin_range(*ir.insts.pins.get(f0), ir.insts.pin_lit.len());
                    if let (Some(summary), Some(range)) = (summary, range) {
                        for &j in summary.get(f1 as usize).map_or(&[][..], Vec::as_slice) {
                            let at = range.start + j;
                            if at < range.end {
                                Self::dep(v, module, *ir.insts.pin_lit.get(at), out);
                            }
                        }
                    }
                }
            }
            NodeKind::Const0 | NodeKind::Input | NodeKind::Dff | NodeKind::Latch => {}
        }
    }

    fn module(&mut self, v: &Verifier<'_>, m: u32, needs_summary: bool) {
        self.cycles(v, m);
        if needs_summary {
            self.summarize(v, m);
        }
    }

    fn cycles(&mut self, v: &Verifier<'_>, m: u32) {
        let mut reported = BTreeSet::new();
        // The dependencies of the nodes on the stack, one slice each, in one buffer.
        let mut arena: Vec<u32> = Vec::new();
        for i in 0..self.nodes_of[m as usize].len() {
            let start = self.nodes_of[m as usize][i];
            if self.color[start as usize] != 0 {
                continue;
            }
            self.color[start as usize] = 1;
            self.deps(v, start, &mut arena);
            // A frame: the node, the start and end of its slice, and the next to visit.
            let mut stack = vec![(start, 0usize, arena.len(), 0usize)];
            while let Some(top) = stack.last_mut() {
                let at = top.1 + top.3;
                if at < top.2 {
                    top.3 += 1;
                    let d = arena[at];
                    match self.color[d as usize] {
                        0 => {
                            self.color[d as usize] = 1;
                            let lo = arena.len();
                            self.deps(v, d, &mut arena);
                            stack.push((d, lo, arena.len(), 0));
                        }
                        1 if reported.insert(d) => {
                            let at = stack.iter().position(|f| f.0 == d).unwrap_or(0);
                            let ring: Vec<u32> = stack[at..].iter().map(|f| f.0).collect();
                            let path = loop_path(&ring, |r| describe(v.ir, r)).join(" -> ");
                            self.found.push((
                                Obj::Node,
                                d,
                                Diagnostic::new(
                                    BIT0103,
                                    format!(
                                        "{}: it is on a loop through logic in module {}: {path}",
                                        NodeId::new(d),
                                        v.ir.module_name(BModuleId::new(m)),
                                    ),
                                ),
                            ));
                        }
                        _ => {}
                    }
                } else {
                    self.color[top.0 as usize] = 2;
                    arena.truncate(top.1);
                    stack.pop();
                }
            }
        }
    }

    /// What each output port of `m` reads combinationally, as input port indices.
    ///
    /// Every node gets the set of input ports that it reads, as a bitset, and a node takes
    /// the union of the sets of its dependencies. This is the standard dataflow equation of
    /// a union problem; on an acyclic graph one visit in reverse topological order solves it
    /// (Aho, Lam, Sethi and Ullman, "Compilers: Principles, Techniques, and Tools", 2nd ed.,
    /// Pearson, 2006, chapter 9). A module with a loop through logic is not acyclic and is
    /// still summarised, so the nodes are grouped into strongly connected components first
    /// (R. Tarjan, "Depth-First Search and Linear Graph Algorithms", SIAM J. Comput. 1(2),
    /// 1972). Tarjan's algorithm finishes a component after every component it reads, so
    /// that order is the reverse topological order of the condensation, and all nodes of one
    /// component share one set.
    ///
    /// Two passes. The first finds the components and counts, per node, the edges that read
    /// it. The second takes the components in order, forms each set from the sets it reads
    /// and drops a set after its last reading edge, so only the sets that are still to be
    /// read are alive. The cost is a visit per node and edge plus a union of `ins / 64`
    /// words per edge between components.
    fn summarize(&mut self, v: &Verifier<'_>, m: u32) {
        let words = (v.ins[m as usize] as usize).div_ceil(64);
        let mut roots: Vec<Option<u32>> = Vec::new();
        for &p in &v.outs[m as usize] {
            let mut d = Vec::new();
            Self::dep(v, m, *v.ir.ports.driver.get(p), &mut d);
            roots.push(d.first().copied());
        }
        // The nodes grouped by component, in component order, and where each group starts.
        let mut grouped: Vec<u32> = Vec::new();
        let mut starts: Vec<usize> = Vec::new();
        for &root in roots.iter().flatten() {
            self.readers[root as usize] += 1;
            self.components(v, root, &mut grouped, &mut starts);
        }
        starts.push(grouped.len());
        // Per component: the edges that still read its set, and its set while it is needed.
        let mut left = vec![0u32; starts.len() - 1];
        let mut sets: Vec<Vec<u64>> = vec![Vec::new(); starts.len() - 1];
        let mut pool: Vec<Vec<u64>> = Vec::new();
        let mut reads = Vec::new();
        for c in 0..left.len() {
            let members = &grouped[starts[c]..starts[c + 1]];
            left[c] = members.iter().map(|&x| self.readers[x as usize]).sum();
            let mut set = pool.pop().unwrap_or_default();
            set.clear();
            set.resize(words, 0);
            for &x in members {
                if *v.ir.nodes.kind.get(x) == NodeKind::Input {
                    let port = v.ir.nodes.fanin.get(x)[0];
                    if port < v.ir.ports.dir.len() && *v.ir.ports.dir.get(port) == BitPortDir::In {
                        let i = v.in_index[port as usize] as usize;
                        set[i / 64] |= 1 << (i % 64);
                    }
                }
                reads.clear();
                self.deps(v, x, &mut reads);
                for &d in &reads {
                    let from = self.comp[d as usize] as usize;
                    if from != c {
                        for (w, &bits) in set.iter_mut().zip(&sets[from]) {
                            *w |= bits;
                        }
                    }
                    left[from] -= 1;
                    if left[from] == 0 && from != c {
                        pool.push(std::mem::take(&mut sets[from]));
                    }
                }
            }
            sets[c] = set;
        }
        let mut summary = Vec::new();
        for root in &roots {
            let mut ports = Vec::new();
            if let Some(n) = root {
                let c = self.comp[*n as usize] as usize;
                for (w, &bits) in (0u32..).zip(&sets[c]) {
                    let mut bits = bits;
                    while bits != 0 {
                        ports.push(w * 64 + bits.trailing_zeros());
                        bits &= bits - 1;
                    }
                }
                left[c] -= 1;
                if left[c] == 0 {
                    sets[c] = Vec::new();
                }
            }
            summary.push(ports);
        }
        self.summaries[m as usize] = Some(summary);
    }

    /// The strongly connected components reachable from `root` that are not yet numbered, by Tarjan's
    /// algorithm with an explicit stack. Appends their nodes to `grouped` and the start of
    /// each component to `starts`, and counts the reading edges in `readers`.
    fn components(
        &mut self,
        v: &Verifier<'_>,
        root: u32,
        grouped: &mut Vec<u32>,
        starts: &mut Vec<usize>,
    ) {
        if self.tindex[root as usize] != 0 {
            return;
        }
        let mut counter = self.counter;
        // The nodes that are not yet in a component, in visiting order.
        let mut open: Vec<u32> = Vec::new();
        let mut arena: Vec<u32> = Vec::new();
        counter += 1;
        self.tindex[root as usize] = counter;
        self.tlow[root as usize] = counter;
        open.push(root);
        self.deps(v, root, &mut arena);
        // A frame: the node, the start and end of its slice, and the next to visit.
        let mut stack = vec![(root, 0usize, arena.len(), 0usize)];
        while let Some(top) = stack.last_mut() {
            let at = top.1 + top.3;
            if at < top.2 {
                top.3 += 1;
                let (n, d) = (top.0, arena[at]);
                self.readers[d as usize] += 1;
                if self.tindex[d as usize] == 0 {
                    counter += 1;
                    self.tindex[d as usize] = counter;
                    self.tlow[d as usize] = counter;
                    open.push(d);
                    let lo = arena.len();
                    self.deps(v, d, &mut arena);
                    stack.push((d, lo, arena.len(), 0));
                } else if self.comp[d as usize] == u32::MAX {
                    // On the open stack: part of the component of `n` or below it.
                    let low = self.tlow[n as usize].min(self.tindex[d as usize]);
                    self.tlow[n as usize] = low;
                }
                continue;
            }
            let (n, lo) = (top.0, top.1);
            arena.truncate(lo);
            stack.pop();
            if let Some(parent) = stack.last() {
                let low = self.tlow[parent.0 as usize].min(self.tlow[n as usize]);
                self.tlow[parent.0 as usize] = low;
            }
            if self.tlow[n as usize] != self.tindex[n as usize] {
                continue;
            }
            // `n` closes a component. Everything it reads is in a finished component.
            let id = u32::try_from(starts.len()).unwrap_or(u32::MAX);
            starts.push(grouped.len());
            while let Some(x) = open.pop() {
                self.comp[x as usize] = id;
                grouped.push(x);
                if x == n {
                    break;
                }
            }
        }
        self.counter = counter;
    }
}

#[cfg(test)]
#[path = "verify_summary_tests.rs"]
mod summary_tests;
