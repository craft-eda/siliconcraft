//! The LUT cover: every cut of at most `k` leaves is one lookup table, and a cover is the least
//! number of tables, or the least number of levels and then the least number of tables.
//!
//! This is an objective of the mapper engine, not a second cover. The engine's state
//! (`engine/state.rs`) and its passes run unchanged: the candidates of a node are its kept cuts,
//! made by a set of virtual cells (`LutCells`, one table cell per leaf count, no library
//! match), priced by the unit cost model (`UnitCost`: one per table, a complement free
//! because a table absorbs it) through the area-flow objective of the cell mapper.
//!
//! - `Size` is the area cover: the area-flow pass, the reference counts and `exact_passes` exact
//!   local area passes (Manohararajah et al. 2006; Mishchenko, Chatterjee and Brayton, IEEE TCAD
//!   2007, `mishchenko07b` in the references), in rounds on a pool of more than one thread.
//! - `Depth` is the delay cover (`timed.rs` `delay_passes`): pass D takes the earliest arrival
//!   of each node (ties by area flow), the outputs are required at the worst arrival (the
//!   relaxation of `Relax::Worst` with a required time of zero), then the area-flow pass and
//!   the exact passes run under those required times. The arrival model is `LutTiming`: a
//!   table is one level, a complement and a source cost none. The depth is the least over the
//!   kept cuts (the priority cuts of Mishchenko et al. 2007, ranked by `LutDepth`), not the
//!   `FlowMap` optimum of Cong and Ding 1994.
//!
//! A cut that depends on one leaf or none is a wire to it or a constant, not a table. The
//! tables of the result are the gates of the cover with the leaves that wires carry followed and
//! their functions adjusted for the complements, constants and repeated leaves that follows
//! (`assemble`).
//!
//! Parallel and serial parts are the engine's: the cut enumeration and the candidates are
//! parallel (waves, chunks by cost), the area-flow pass and the delay passes are one walk in
//! visit order, the exact passes of `Size` run in rounds and those of `Depth` serially, as for
//! the cell mapper; the result is the same at any thread count. `assemble` is one linear pass
//! over the gates (edit-sized next to the passes). Memory: the engine's tables, sized by the
//! module's own nodes.

#![allow(
    clippy::cast_possible_truncation,
    clippy::many_single_char_names,
    reason = "a cut has at most six leaves, a node has at most u16::MAX cuts and fewer than 2^32 nodes, and a, b, i, j, m, n are nodes, cuts and counts"
)]

use std::collections::BTreeMap;

use sc_api::diag::Diagnostic;
use sc_bit::{BModuleId, BitIr, BitPortDir, Lit, NodeId};
use sc_core::id::LibCellId;
use sc_kernel::TASK_COST;

use super::cost::{AREA_TIE, CostModel, Site};
use super::cover::{Cover, Relax};
use super::delay::{Fs, add};
use super::engine::body::{Body, Kind};
use super::engine::cands::{CellSet, Packed, node_candidates, reduce};
use super::engine::cuts::{Cut, CutMatcher, Unit};
use super::engine::cuts::{Limits, Ranking, enumerate_ranked};
use super::engine::state::{Covered, Run, Shape, cover_run, exact_mode};
use super::objective::AreaObjective;
use super::timed::{Arrivals, delay_passes};
use crate::codes::SYN0413;
use crate::matchlib::{Excluded, MultiCell};

/// What the cover minimises first.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum LutMode {
    /// The number of tables; levels are whatever they come out as.
    Size,
    /// The number of levels (the least over the kept cuts), then the number of tables.
    Depth,
}

/// The knobs of a LUT cover.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct LutOpts {
    /// The most inputs of a table, 2 to 6.
    pub k: u8,
    /// The priority cuts kept for each node.
    pub keep: u16,
    /// The exact local area passes after the area-flow pass.
    pub exact_passes: u8,
}

impl Default for LutOpts {
    /// Six inputs, eight cuts per node and two exact passes (the schedule of the published
    /// mapper).
    fn default() -> Self {
        LutOpts {
            k: 6,
            keep: 8,
            exact_passes: 2,
        }
    }
}

/// One table of a cover: the function of `root` over `leaves`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Lut {
    /// The node the table computes (its true phase).
    pub root: NodeId,
    /// The inputs, ascending by node ID; input `i` is bit `i` of a row index.
    pub leaves: Vec<NodeId>,
    /// The truth table: bit `r` is the output for the row `r`.
    pub tt: u64,
}

/// A cover of the logic that the outputs of a module read.
#[derive(Clone, Debug, PartialEq)]
pub struct LutCover {
    /// The tables, in dependency order (a table after the tables of its leaves).
    pub luts: Vec<Lut>,
    /// The literal that carries each output port bit, in port order: a table root or a cut
    /// point, complemented when the port reads the complement, or a constant.
    pub outputs: Vec<Lit>,
    /// The longest path of tables from a cut point to an output.
    pub levels: u32,
    /// In `Depth` mode the least levels over the kept cuts (the worst arrival of pass D), which
    /// the cover has as `levels`; in `Size` mode the levels of the cover.
    pub label_depth: u32,
    /// The number of tables after the area-flow pass and after each exact pass, as the engine
    /// counts them (a wire costs none).
    pub passes: Vec<f64>,
}

/// The arrival ranking of a LUT mapper: a cut is as late as its latest leaf plus one level.
pub(in crate::map) struct LutDepth;

impl Ranking for LutDepth {
    type Scratch = ();
    type Aux = i32;
    const BY_ARRIVAL: bool = true;

    fn scratch(&self) {}
    fn source(&self, _: usize, _: u32) -> i32 {
        0
    }
    fn area(&self, (): &mut (), _tt: u64, _k: usize) -> f64 {
        1.0
    }
    fn share(&self, flow: f64, uses: f64) -> f64 {
        flow / uses
    }
    fn arrival<A: Fn(NodeId) -> usize>(
        &self,
        (): &mut (),
        _: usize,
        c: &Cut,
        aux: &[i32],
        at: &A,
    ) -> i32 {
        if c.size() == 0 {
            return 0;
        }
        1 + c.leaves().iter().map(|l| aux[at(*l)]).max().unwrap_or(0)
    }
    fn settle(&self, (): &mut (), _: usize, best: Option<&Cut>) -> i32 {
        best.map_or(0, |c| c.arr)
    }
    fn area_slot(&self) -> bool {
        true
    }
}

/// The price of a table cover: one for each table, nothing for a complement. A leaf's flow is
/// shared evenly among its uses.
struct UnitCost;

impl CostModel for UnitCost {
    fn cell(&self, _: LibCellId, _: Site<'_>) -> f64 {
        1.0
    }
    fn inverter(&self, _: Site<'_>) -> f64 {
        0.0
    }
    fn flop_complement(&self, _: f64, _: Site<'_>) -> f64 {
        0.0
    }
    fn group(&self, _: LibCellId, _: Site<'_>) -> f64 {
        0.0
    }
    fn group_share(&self, total: f64, mine: f64, all: f64) -> f64 {
        total * mine / all
    }
    fn share(&self, flow: f64, uses: f64) -> f64 {
        flow / uses
    }
    fn cut(&self, _: u64, _: u8) -> f64 {
        1.0
    }
    fn tie(&self) -> f64 {
        AREA_TIE
    }
}

/// The complement of a table: the cell of the engine's inverter phase, which costs and delays
/// nothing and is no table.
const INVERTER: LibCellId = LibCellId::new(0);

/// The virtual cells of the LUT cover: the table cell of `k` inputs is `LibCellId::new(k)`, and
/// every cut of at least two leaves, with the leaves its function does not read removed, is a
/// candidate of that cell with the leaves in order and no negation.
struct LutCells;

impl CellSet for LutCells {
    const TABLES: bool = true;

    fn inverter_cell(&self) -> LibCellId {
        INVERTER
    }

    fn multi_cell(&self, _: LibCellId) -> Option<&MultiCell> {
        None
    }

    fn area_of(&self, cell: LibCellId) -> Option<f64> {
        Some(if cell == INVERTER { 0.0 } else { 1.0 })
    }

    fn inverter_area(&self) -> f64 {
        0.0
    }

    fn excluded_for(&self, _: u64, _: u8) -> &[Excluded] {
        &[]
    }

    fn candidates<F: FnMut(LibCellId) -> u32>(
        &self,
        cuts: &[Cut],
        _: &mut CutMatcher,
        intern: &mut F,
        out: &mut Vec<Packed>,
    ) {
        node_candidates(cuts, out, |ci, keep, leaves, _, seen, out| {
            let key = (
                Some(false),
                leaves.iter().map(|l| l.raw()).collect::<Vec<u32>>(),
            );
            if seen.contains(&key) {
                return;
            }
            seen.push(key);
            let mut ins = 0u32;
            for (slot, &pos) in keep.iter().enumerate() {
                ins |= (pos as u32) << (4 * slot);
            }
            out.push(Packed {
                cell: intern(LibCellId::new(leaves.len() as u32)),
                ins,
                cut: u16::try_from(ci).unwrap_or(u16::MAX),
                flags: leaves.len() as u8,
            });
        });
    }
}

/// The arrival model of the LUT cover: a table is one level after its latest input, a source
/// is at level 0, and a complement, a wire and the fanout cost nothing.
struct LutTiming {
    ids: Vec<u32>,
    logic: Vec<bool>,
}

impl LutTiming {
    fn new(shape: &Shape) -> LutTiming {
        LutTiming {
            ids: shape.ids.clone(),
            logic: shape.logic.clone(),
        }
    }
}

impl Arrivals for LutTiming {
    fn idx(&self, raw: u32) -> usize {
        self.ids.binary_search(&raw).unwrap_or(0)
    }
    fn is_logic(&self, n: usize) -> bool {
        self.logic[n]
    }
    fn source(&self, _: usize) -> Fs {
        0
    }
    fn cell_at(&self, _: LibCellId, _: usize, _: usize, leaves: &[Fs]) -> Option<Fs> {
        Some(add(leaves.iter().copied().max().unwrap_or(0), 1))
    }
    fn group_at(&self, _: LibCellId, _: usize, _: usize, _: usize, _: &[Fs]) -> Option<Fs> {
        None
    }
    fn inv_delay(&self, _: usize, _: usize) -> Option<Fs> {
        Some(0)
    }
    fn fanout(&self, _: LibCellId, _: usize, _: usize) -> Fs {
        0
    }
    fn pin(&self, _: LibCellId, _: usize, _: usize, _: usize) -> Fs {
        1
    }
    fn group_back(&self, _: LibCellId, _: usize, _: usize, _: usize, _: usize) -> Option<(Fs, Fs)> {
        None
    }
}

/// The literals the output port bits of module `m` read, in port order.
fn demands_of(ir: &BitIr, m: BModuleId) -> Vec<Lit> {
    let mut v = Vec::new();
    for p in ir.ports_of(m) {
        let info = ir.port_info(p);
        if info.dir == BitPortDir::Out {
            v.push(Lit::from_raw(info.driver));
        }
    }
    v
}

/// The LUT cover of the logic that the output ports of module `m` read.
///
/// The outputs are the drivers of the output port bits; a driver that is a cut point (an input,
/// a register or cell output, the constant) needs no table.
///
/// # Errors
/// A diagnostic when the engine cannot cover a demand: no node lacks the cut of its fanins, so
/// this is a fault of the cover and not of the input.
pub fn lut_cover(
    ir: &BitIr,
    m: BModuleId,
    mode: LutMode,
    opts: &LutOpts,
) -> Result<LutCover, Diagnostic> {
    let body = Body::new(ir, m, &ir.nodes_of(m), None);
    let lim = Limits {
        k: opts.k,
        keep: opts.keep,
        slot: false,
    };
    let cuts = match mode {
        LutMode::Size => enumerate_ranked(&body, &Unit, lim, TASK_COST).0,
        LutMode::Depth => enumerate_ranked(&body, &LutDepth, lim, TASK_COST).0,
    };
    let demands = demands_of(ir, m);
    let area = AreaObjective::new(&UnitCost, &[]);
    let run = Run {
        ir,
        module: m,
        cuts: &cuts,
        lib: &LutCells,
        demands: &demands,
        groups: &[],
        role_nodes: &[],
        exact: opts.exact_passes,
        flop_qn: &[],
        live: None,
        chunk_cost: TASK_COST,
    };
    let covered = match mode {
        LutMode::Size => cover_run(&run, &area, exact_mode(TASK_COST))?,
        LutMode::Depth => delay_passes(
            &run,
            &area,
            LutTiming::new,
            |_| 0,
            Relax::Worst,
            |_, _, _, miss| {
                Diagnostic::new(
                    SYN0413,
                    format!(
                        "the LUT arrival model has no arrival for literal {}",
                        miss.raw()
                    ),
                )
            },
        )?,
    };
    Ok(assemble(&covered, &demands, mode))
}

/// What carries each literal that a wire or an inverter of the engine implements: the literal at
/// the end of the wire. A complement of a table or a cut point is the literal itself; the
/// inverter of the engine costs and delays nothing and is no table. On a wire's other phase it
/// is a gate that reads the end of the wire and the literals that read the node name it as their
/// signal, so that literal is the complement of the gate's input; on the phase of a table it
/// reads that table's own node, a table absorbs the complement and there is nothing to carry.
fn carries(cover: &Cover) -> BTreeMap<u32, Lit> {
    let mut carry: BTreeMap<u32, Lit> = BTreeMap::new();
    for &(a, b) in &cover.wires {
        carry.insert(a.raw(), b);
    }
    for g in &cover.gates {
        if g.cell == INVERTER
            && let [input] = g.inputs[..]
            && input.node() != g.root.node()
        {
            carry.insert(g.root.raw(), input.not());
        }
    }
    carry
}

/// The tables, outputs and levels of a cover of the engine.
///
/// The gates of the cover are tables over the nodes of their cuts; a node that a wire carries
/// reads as the node or constant at the end of the wire, and a complement is the inverter of
/// the engine (on a table it is the complement of the node, on a wire it is a gate that reads
/// the end of the wire), so the inputs of a table are followed through both, and the table is changed
/// to read them: a complemented input swaps the rows, a constant input fixes them, two inputs
/// on one node merge. A table that is then a constant or one input is a wire like the others
/// (this does not happen unless a node's own wire chain ends on a node the cuts did not see as
/// equal). The gates come in ascending node order, which is dependency order.
fn assemble(covered: &Covered, demands: &[Lit], mode: LutMode) -> LutCover {
    let cover = &covered.cover;
    let carry = carries(cover);
    // The nodes that became a wire after their table was adjusted.
    let mut repl: BTreeMap<u32, Lit> = BTreeMap::new();
    let follow = |repl: &BTreeMap<u32, Lit>, mut l: Lit| -> Lit {
        for _ in 0..=carry.len() + repl.len() {
            if let Some(&t) = carry.get(&l.raw()) {
                l = t;
            } else if let Some(&t) = repl.get(&l.node().raw()) {
                l = Lit::new(t.node(), t.is_compl() ^ l.is_compl());
            } else {
                break;
            }
        }
        l
    };
    let mut luts: Vec<Lut> = Vec::new();
    let mut level: BTreeMap<u32, u32> = BTreeMap::new();
    for g in &cover.gates {
        if g.cell == INVERTER {
            continue;
        }
        let root = g.root.node();
        let Ok(at) = covered.tables.binary_search_by_key(&root.raw(), |t| t.0) else {
            continue;
        };
        let tt = covered.tables[at].1;
        let ins: Vec<Lit> = g.inputs.iter().map(|l| follow(&repl, *l)).collect();
        let mut vars: Vec<u32> = ins
            .iter()
            .map(|l| l.node().raw())
            .filter(|&r| r != 0)
            .collect();
        vars.sort_unstable();
        vars.dedup();
        let mut nt = 0u64;
        for row in 0..1usize << vars.len() {
            let mut old = 0usize;
            for (i, l) in ins.iter().enumerate() {
                let base = l.node().raw() != 0
                    && vars
                        .binary_search(&l.node().raw())
                        .is_ok_and(|v| row >> v & 1 == 1);
                old |= usize::from(base ^ l.is_compl()) << i;
            }
            nt |= (tt >> old & 1) << row;
        }
        let nodes: Vec<NodeId> = vars.iter().map(|&r| NodeId::new(r)).collect();
        let (keep, nt) = reduce(&Cut::new(&nodes, nt));
        match keep.len() {
            0 => {
                repl.insert(root.raw(), Lit::new(NodeId::new(0), nt & 1 == 1));
            }
            1 => {
                repl.insert(root.raw(), Lit::new(nodes[keep[0]], nt & 0b11 == 0b01));
            }
            _ => {
                let leaves: Vec<NodeId> = keep.iter().map(|&i| nodes[i]).collect();
                let lv = leaves
                    .iter()
                    .map(|l| level.get(&l.raw()).copied().unwrap_or(0))
                    .max()
                    .map_or(0, |m| m + 1);
                level.insert(root.raw(), lv);
                luts.push(Lut {
                    root,
                    leaves,
                    tt: nt,
                });
            }
        }
    }
    let outputs: Vec<Lit> = demands.iter().map(|d| follow(&repl, *d)).collect();
    let levels = outputs
        .iter()
        .map(|o| level.get(&o.node().raw()).copied().unwrap_or(0))
        .max()
        .unwrap_or(0);
    let label_depth = match (mode, &cover.timing) {
        (LutMode::Depth, Some(t)) => t
            .worst
            .first()
            .map_or(levels, |&w| u32::try_from(w).unwrap_or(0)),
        _ => levels,
    };
    LutCover {
        luts,
        outputs,
        levels,
        label_depth,
        passes: cover.objective_passes.clone(),
    }
}

/// Checks `cover` against the Bit IR by simulation: each table equals the cone it replaces
/// (its root has the value of the node, on the values the network computes for its leaves) and
/// each output literal has the value of the output port of the Bit IR, on `64 * rounds`
/// patterns drawn from `seed` over every cut point of the logic. Returns the first difference.
///
/// # Errors
/// A text that names the root node of the first table that differs, or the output.
pub fn lut_check(
    ir: &BitIr,
    m: BModuleId,
    cover: &LutCover,
    rounds: u32,
    seed: u64,
) -> Result<(), String> {
    let body = Body::new(ir, m, &ir.nodes_of(m), None);
    let n = body.len();
    let want = demands_of(ir, m);
    if want.len() != cover.outputs.len() {
        return Err(format!(
            "the cover has {} outputs, the module {}",
            cover.outputs.len(),
            want.len()
        ));
    }
    let mut aig = vec![0u64; n];
    let mut net = vec![0u64; n];
    let mut is_lut = vec![false; n];
    for l in &cover.luts {
        let i = body
            .index(l.root)
            .ok_or_else(|| format!("table root {} is not a node of the module", l.root.raw()))?;
        is_lut[i] = true;
    }
    let mask = |l: Lit| if l.is_compl() { u64::MAX } else { 0 };
    for round in 0..rounds {
        for &v in body.waves.all() {
            let i = v as usize;
            let raw = body.ids[i];
            if body.kind(i) == Kind::Source {
                let x = if raw == 0 {
                    0
                } else {
                    mix(seed ^ (u64::from(round) << 40) ^ u64::from(raw))
                };
                aig[i] = x;
                net[i] = x;
                continue;
            }
            let [fa, fb] = ir.fanins(NodeId::new(raw));
            let [a, b] = body.fanin(i);
            let va = aig[a] ^ if fa.is_compl() { u64::MAX } else { 0 };
            let vb = aig[b] ^ if fb.is_compl() { u64::MAX } else { 0 };
            aig[i] = if body.kind(i) == Kind::And {
                va & vb
            } else {
                va ^ vb
            };
        }
        for l in &cover.luts {
            let i = body.index(l.root).unwrap_or(0);
            let mut out = 0u64;
            for lane in 0..64 {
                let mut row = 0usize;
                for (j, leaf) in l.leaves.iter().enumerate() {
                    let li = body
                        .index(*leaf)
                        .ok_or_else(|| format!("leaf {} is unknown", leaf.raw()))?;
                    row |= (((net[li] >> lane) & 1) as usize) << j;
                }
                out |= ((l.tt >> row) & 1) << lane;
            }
            net[i] = out;
            if out != aig[i] {
                return Err(format!(
                    "the table of node {} differs from its cone (round {round})",
                    l.root.raw()
                ));
            }
        }
        for (w, o) in want.iter().zip(&cover.outputs) {
            let value = |l: &Lit, v: &[u64], carried: bool| -> Result<u64, String> {
                if l.node().raw() == 0 {
                    return Ok(mask(*l));
                }
                let i = body
                    .index(l.node())
                    .ok_or_else(|| format!("output node {} is unknown", l.node().raw()))?;
                if carried && !is_lut[i] && body.kind(i) != Kind::Source {
                    return Err(format!(
                        "output node {} is logic and has no table",
                        l.node().raw()
                    ));
                }
                Ok(v[i] ^ mask(*l))
            };
            if value(w, &aig, false)? != value(o, &net, true)? {
                return Err(format!("output node {} differs", w.node().raw()));
            }
        }
    }
    Ok(())
}

/// `SplitMix64` finaliser: the pattern of a cut point.
fn mix(x: u64) -> u64 {
    let mut z = x.wrapping_add(0x9E37_79B9_7F4A_7C15);
    z = (z ^ (z >> 30)).wrapping_mul(0xBF58_476D_1CE4_E5B9);
    z = (z ^ (z >> 27)).wrapping_mul(0x94D0_49BB_1331_11EB);
    z ^ (z >> 31)
}
