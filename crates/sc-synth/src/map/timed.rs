//! The delay cover as two objectives of the cover engine.
//!
//! A delay cover is the cover engine under two objectives, with the passes of the area cover:
//!
//! - [`DelayFirst`] (pass D): the value of a phase is an [`Arrival`]; the better one is the
//!   earlier, ties by the area flow ([`Objective::better`]);
//! - [`UnderRequired`] (the area-flow pass and the exact passes): the value is the same pair, but
//!   a candidate whose arrival misses the required time of its (node, phase) is no candidate,
//!   and among the others the least area flow wins. The exact passes keep the arrival of each
//!   used phase as its mark and take a change only when the objective admits it.
//!
//! Both read the delay of a match from [`MatchDelay`] (`CellLine` by default), the load of each
//! node from [`Timing`] and the area flow from the [`AreaObjective`] they wrap, so the flow
//! numbers are those of the area cover. Between the passes [`delay_cover`] relaxes the outputs
//! pass D cannot meet ([`Relax`]), walks the required times backwards over the chosen cover
//! (`required_times`, over a read-only [`CoverView`]) and checks every output against its
//! required time after each pass (`SYN0411`).
//!
//! The exact passes run serially: a delay cover runs on a region or on a module that is one task
//! among others, and the rounds of the area cover need `Mark = ()`.

#![allow(
    clippy::many_single_char_names,
    clippy::expect_used,
    clippy::cast_possible_truncation,
    reason = "n is a node, p a phase, r a required and a an arrival time throughout; every node a lookup asks for is in the sorted ID list of the cover; a cell with several outputs has at most a few outputs"
)]

use std::sync::OnceLock;
use std::sync::atomic::{AtomicI64, AtomicU32, Ordering};

use craft_api::diag::Diagnostic;
use craft_bit::{BModuleId, BitIr, Lit};
use craft_core::id::LibCellId;

use super::cost::{CostModel, Site};
use super::cover::{Cover, CoverTiming, Relax};
use super::delay::{FS_INF, Fs, MatchDelay, ModuleTimes, add, node_load, sinks_of, sub};
use super::engine::cands::CellSet;
use super::engine::cuts::MAX_LEAVES;
use super::engine::objective::{IDENTITY, Objective};
use super::engine::state::{CoverView, Covered, DELAY_VISIT, Run, Shape, ShapeGroup, State, Use};
use super::engine::{CoverInput, CoverResult, EngineStats};
use super::objective::AreaObjective;
use crate::codes::{SYN0411, SYN0413};
use crate::matchlib::MatchLib;
use crate::timing::WireModel;

/// What a delay cover reads besides the cuts and the library.
#[derive(Clone, Copy)]
pub struct DelayInputs<'a> {
    /// The delay of a match.
    pub model: &'a dyn MatchDelay,
    /// The wire model of the structural load.
    pub wire: &'a dyn WireModel,
    /// The arrivals at the inputs and the required times of the outputs of the module.
    pub times: &'a ModuleTimes,
    /// The capacitance in fF of the sink of each demand, by position (`netlist::demand_caps`);
    /// `None` prices every demand at [`MatchDelay::c_ref_ff`].
    pub sink_caps: Option<&'a [f64]>,
    /// How the outputs that pass D cannot meet are relaxed.
    pub relax: Relax,
    /// The rule for the cells with several outputs ([`GroupMargin`]); `None` takes such a
    /// cell wherever it fits.
    pub group_margin: Option<GroupMargin>,
}

/// The rule of a delay cover for the cells with several outputs and one drive
/// ([`crate::MatchLib::multi_one_drive`]): pass D takes none, and a pass under required times
/// takes one only where its output arrives at least `margin` before the required time that
/// the pass holds for the root. A root that no single-output cell and no inverter implements
/// takes the cell whatever the times (the cover would have no implementation otherwise).
///
/// The margin is the width of the critical range of the step that asks for the cover, so no
/// root inside that range is the output of such a cell: a family of one drive cannot be sized
/// by the steps that follow. A cell whose family has another drive is sized by them and is
/// chosen by its arrival, as without the rule.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct GroupMargin {
    /// The slack in fs that such a cell must leave at each of its roots.
    pub margin: Fs,
    /// The fault of the tests: the rule holds for every cell with several outputs, whatever
    /// its family. Off in a normal build.
    pub any_family: bool,
}

/// [`GroupMargin`] for one cover: the margin and the cells it holds for, ascending.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(in crate::map) struct GroupGuard {
    margin: Fs,
    cells: Vec<LibCellId>,
}

impl GroupGuard {
    /// The guard of `rule` for the cells with several outputs of `lib`; none when the rule
    /// holds for no cell of the library, so such a cover is the cover without the rule.
    pub(in crate::map) fn of(rule: GroupMargin, lib: &MatchLib) -> Option<GroupGuard> {
        let cells: Vec<LibCellId> = lib
            .multi_cells()
            .iter()
            .map(|c| c.cell)
            .filter(|&c| rule.any_family || lib.multi_one_drive(c))
            .collect();
        (!cells.is_empty()).then_some(GroupGuard {
            margin: rule.margin,
            cells,
        })
    }

    /// Whether the guard holds for `cell`.
    fn holds(&self, cell: LibCellId) -> bool {
        self.cells.binary_search(&cell).is_ok()
    }
}

/// The value of a phase in a delay cover: when the signal is there and the area flow that
/// implementing it costs.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(in crate::map) struct Arrival {
    /// The arrival time.
    pub at: Fs,
    /// The area flow.
    pub flow: f64,
}

/// The arcs of one output of a cell with several outputs.
struct GroupArcs {
    cell: LibCellId,
    /// The position of the output among the output pins.
    out: u8,
    /// The master pin of each input slot.
    ins: [u16; 6],
    /// The master pin of the output.
    pin: u16,
    /// Whether the function of the output depends on each input.
    dep: [bool; 6],
}

/// The input wirings of a cell with several outputs that the cover may choose from: the
/// permutations of its inputs that leave every output function as it is.
struct Wiring {
    cell: LibCellId,
    /// The number of inputs.
    len: u8,
    /// The wirings, identity first, then in lexicographic order: `perm[slot]` is the leaf at
    /// that input slot.
    perms: Vec<[u8; MAX_LEAVES]>,
}

/// The two roots of a group: local node, the phase the output carries, the output position.
type GroupRoots = [(u32, u8, u8); 2];

/// A required time that stands for none, so that the slack of an output without one orders the
/// wirings by its arrival.
const NO_REQUIRED: Fs = i64::MAX / 4;

/// What the choice of a wiring reads of one output of a group: the arc of each input slot at the
/// load of its root, the inputs it depends on, the fanout delay and the required time.
#[derive(Clone, Copy, Default)]
struct OutTimes {
    arcs: [Fs; MAX_LEAVES],
    dep: [bool; MAX_LEAVES],
    fanout: Fs,
    required: Fs,
}

/// The wiring among `perms` (the identity first) for the arrivals `leaves`: the incumbent is the
/// identity, and a wiring replaces the best so far only when the slack of neither output is
/// lower and the slack of one differs, so a tight output is never traded for a loose one. The
/// slack of an output is its required time less its arrival; an output with no required time
/// ([`FS_INF`]) has a large constant in its place, so its slack orders by arrival.
///
/// `kept` is the wiring the required times of the leaves were made over (the identity before
/// the first required times): it meets the required time of each output the group drives
/// while the leaves arrive within their own. A wiring is safe when no output that `kept` meets
/// misses with it and no output that `kept` misses is later with it. The identity is the
/// incumbent only when it is safe; else `kept` is, and since a wiring that is no worse on both
/// outputs than a safe one is safe, the choice is always safe. With the identity as the
/// incumbent whatever it costs, a pass whose leaves moved inside their required times could
/// fall back to it and miss an output by the difference of two arcs.
fn pick_wiring(
    perms: &[[u8; MAX_LEAVES]],
    outs: &[OutTimes; 2],
    leaves: &[Fs],
    kept: [u8; MAX_LEAVES],
) -> [u8; MAX_LEAVES] {
    let slacks = |perm: &[u8; MAX_LEAVES]| -> [Fs; 2] {
        outs.map(|o| {
            let mut t = Fs::MIN;
            for slot in 0..leaves.len() {
                if o.dep[slot] {
                    t = t.max(add(leaves[usize::from(perm[slot])], o.arcs[slot]));
                }
            }
            let required = if o.required == FS_INF {
                NO_REQUIRED
            } else {
                o.required
            };
            required.saturating_sub(add(t, o.fanout))
        })
    };
    let of_kept = slacks(&kept);
    let floor = of_kept.map(|s| s.min(0));
    let identity = slacks(&IDENTITY);
    let mut best = if identity[0] >= floor[0] && identity[1] >= floor[1] {
        (identity, IDENTITY)
    } else {
        (of_kept, kept)
    };
    let first = best.1;
    for perm in perms.iter().filter(|p| **p != first) {
        let s = slacks(perm);
        if s[0] >= best.0[0] && s[1] >= best.0[1] && s != best.0 {
            best = (s, *perm);
        }
    }
    best.1
}

/// Whether every table of `outs` is unchanged by swapping variables `i` and `j`.
fn swap_symmetric(outs: &[u64], k: usize, i: usize, j: usize) -> bool {
    outs.iter().all(|&bits| {
        (0..1usize << k).all(|r| {
            let (a, b) = (r >> i & 1, r >> j & 1);
            let s = r & !(1 << i) & !(1 << j) | b << i | a << j;
            bits >> r & 1 == bits >> s & 1
        })
    })
}

/// One step of [`class_perms`]: slot `s` takes each unused leaf of its class in turn.
fn extend_perm(
    class: &[u8],
    k: usize,
    cur: &mut [u8; MAX_LEAVES],
    used: &mut [bool; MAX_LEAVES],
    s: usize,
    out: &mut Vec<[u8; MAX_LEAVES]>,
) {
    if s == k {
        out.push(*cur);
        return;
    }
    for t in 0..k {
        if !used[t] && class[t] == class[s] {
            used[t] = true;
            cur[s] = t as u8;
            extend_perm(class, k, cur, used, s + 1, out);
            used[t] = false;
        }
    }
}

/// The permutations of `0..k` that keep every slot in the class of its leaf, ascending (the
/// identity first).
fn class_perms(class: &[u8], k: usize) -> Vec<[u8; MAX_LEAVES]> {
    let mut out = Vec::new();
    let mut cur = IDENTITY;
    extend_perm(class, k, &mut cur, &mut [false; MAX_LEAVES], 0, &mut out);
    out
}

/// The wirings of the cells of the groups of `shape`, ascending by cell.
fn wirings_of(shape: &Shape, lib: &MatchLib) -> Vec<Wiring> {
    let mut out: Vec<Wiring> = Vec::new();
    for &ShapeGroup { cell, len, .. } in &shape.groups {
        if out.iter().any(|w| w.cell == cell) {
            continue;
        }
        let Some(c) = lib.multi_cells().iter().find(|c| c.cell == cell) else {
            continue;
        };
        let k = c.inputs.len();
        if k != usize::from(len) || k > MAX_LEAVES {
            continue;
        }
        let tables: Vec<u64> = c.outputs.iter().map(|o| o.bits).collect();
        let mut class = [0u8; MAX_LEAVES];
        for j in 0..k {
            class[j] = (0..j)
                .find(|&i| swap_symmetric(&tables, k, i, j))
                .map_or(j as u8, |i| class[i]);
        }
        out.push(Wiring {
            cell,
            len,
            perms: class_perms(&class, k),
        });
    }
    out.sort_unstable_by_key(|w| w.cell);
    out
}

/// The delay data of a module's cover, by local index: the load of each node, the arrival of
/// each source and the pins of the cells. Made once from the state of the cover (`State::shape`).
pub(in crate::map) struct Timing<'a> {
    model: &'a dyn MatchDelay,
    ids: Vec<u32>,
    logic: Vec<bool>,
    /// The cells of the candidates ascending by ID, the master pin of each input slot and the
    /// number of inputs.
    cells: Vec<(LibCellId, [u16; 6], u8)>,
    inv_cell: LibCellId,
    inv_pin: u16,
    /// The load of each phase of each node in fF, and the delay the wire of the node adds.
    load: Vec<[f64; 2]>,
    wire_d: Vec<Fs>,
    /// The arrival at each source node.
    src: Vec<Fs>,
    /// The arcs of the outputs of the groups, ascending by (cell, output).
    arcs: Vec<GroupArcs>,
    /// The wirings of the cells of the groups, ascending by cell.
    wirings: Vec<Wiring>,
    /// The roots of the group of each (node, phase) that is a root, ascending by that pair.
    roots: Vec<((u32, u8), GroupRoots)>,
    /// Per entry of `roots`: the wiring the required times of the leaves of its group were
    /// last made over, an index in the wirings of its cell; 0, the identity, before the first.
    /// Set between two passes ([`Arrivals::keep_wirings`]); no pass runs while it is set.
    kept: Vec<AtomicU32>,
}

/// Whether the table `bits` of `k` variables depends on variable `i`.
fn depends(bits: u64, k: usize, i: usize) -> bool {
    (0..1usize << k)
        .filter(|r| r >> i & 1 == 0)
        .any(|r| bits >> r & 1 != bits >> (r | 1 << i) & 1)
}

impl<'a> Timing<'a> {
    fn new(shape: &Shape, lib: &MatchLib, demands: &[Lit], d: &DelayInputs<'a>) -> Timing<'a> {
        let sorted = |cell: LibCellId| {
            let mut out = [0u16; 6];
            if let Some(p) = lib.var_pins(cell) {
                let mut p = p.to_vec();
                p.sort_unstable();
                for (o, x) in out.iter_mut().zip(p) {
                    *o = x;
                }
            }
            out
        };
        let mut cells: Vec<(LibCellId, [u16; 6], u8)> = shape
            .cells
            .iter()
            .map(|&(c, k)| (c, sorted(c), k))
            .collect();
        cells.sort_unstable_by_key(|c| c.0);
        let n = shape.ids.len();
        let c_ref = d.model.c_ref_ff();
        let sinks = sinks_of(&shape.logic_reads, demands, d.sink_caps, c_ref, |raw| {
            shape.ids.binary_search(&raw).ok()
        });
        let mut load = Vec::with_capacity(n);
        let mut wire_d = Vec::with_capacity(n);
        for s in sinks {
            let (l, w) = node_load(s, c_ref, d.wire);
            load.push([l, l]);
            wire_d.push(w);
        }
        let src = shape
            .ids
            .iter()
            .enumerate()
            .map(|(x, &raw)| {
                let node = craft_bit::NodeId::new(raw);
                let a = [false, true]
                    .into_iter()
                    .filter_map(|c| d.times.arrival(Lit::new(node, c)))
                    .max();
                if x == 0 { 0 } else { a.unwrap_or(0) }
            })
            .collect();
        let mut arcs: Vec<GroupArcs> = Vec::new();
        for g in &shape.groups {
            let (cell, len) = (g.cell, g.len);
            let Some(c) = lib.multi_cells().iter().find(|c| c.cell == cell) else {
                continue;
            };
            for out in g.roots.map(|r| r.2) {
                if arcs.iter().any(|a| a.cell == cell && a.out == out) {
                    continue;
                }
                let mut g = GroupArcs {
                    cell,
                    out,
                    ins: [0; 6],
                    pin: 0,
                    dep: [false; 6],
                };
                for (o, x) in g.ins.iter_mut().zip(&c.inputs) {
                    *o = *x;
                }
                if let Some(o) = c.outputs.get(usize::from(out)) {
                    g.pin = o.pin;
                    for s in 0..usize::from(len).min(c.inputs.len()) {
                        g.dep[s] = depends(o.bits, c.inputs.len(), s);
                    }
                }
                arcs.push(g);
            }
        }
        arcs.sort_unstable_by_key(|a| (a.cell, a.out));
        let wirings = wirings_of(shape, lib);
        let mut roots: Vec<((u32, u8), GroupRoots)> = shape
            .groups
            .iter()
            .flat_map(|g| g.roots.map(|r| ((r.0, r.1), g.roots)))
            .collect();
        roots.sort_unstable_by_key(|r| r.0);
        let kept = roots.iter().map(|_| AtomicU32::new(0)).collect();
        Timing {
            model: d.model,
            ids: shape.ids.clone(),
            logic: shape.logic.clone(),
            inv_pin: sorted(shape.inv_cell)[0],
            inv_cell: shape.inv_cell,
            cells,
            load,
            wire_d,
            src,
            arcs,
            wirings,
            roots,
            kept,
        }
    }

    /// Makes `perm` the wiring the required times of the leaves of the group that (`n`, `p`)
    /// is a root of were made over. Nothing for a wiring the cell does not have or a (node,
    /// phase) that is no root.
    fn keep_wiring(&self, cell: LibCellId, n: usize, p: usize, perm: [u8; MAX_LEAVES]) {
        // The test fault: with nothing kept, the identity is always the incumbent.
        if self.model.identity_incumbent() {
            return;
        }
        let Ok(i) = self.wirings.binary_search_by_key(&cell, |w| w.cell) else {
            return;
        };
        let Some(at) = self.wirings[i].perms.iter().position(|x| *x == perm) else {
            return;
        };
        let Ok(r) = self
            .roots
            .binary_search_by_key(&(n as u32, p as u8), |r| r.0)
        else {
            return;
        };
        // Both roots of the group read the same entry.
        for (rn, rp, _) in self.roots[r].1 {
            if let Ok(x) = self.roots.binary_search_by_key(&(rn, rp), |r| r.0) {
                self.kept[x].store(u32::try_from(at).unwrap_or(0), Ordering::Relaxed);
            }
        }
    }

    /// The wiring of the inputs of `cell` for the group that (`n`, `p`) is a root of, given the
    /// arrivals `leaves` in the order of the group and the required time `req` of a (node,
    /// phase): `perm[slot]` is the index in `leaves` of the signal on that input slot.
    ///
    /// Among the permutations that keep every output function, the incumbent is the identity
    /// (the order of the group) while it is safe against the wiring the required times of the
    /// leaves were last made over ([`Arrivals::keep_wirings`], [`pick_wiring`]), else that
    /// wiring; another permutation replaces the best so far only when it is no worse on the
    /// slack of every output of the group and better on one, in the order of [`Wiring::perms`]. The slack of an output is its required time less its arrival over the
    /// loaded arcs of [`Timing::group_at`] (the required time of an output with none is a large
    /// constant, so that its slack orders by arrival). It never trades a tight output for a
    /// loose one. The identity for a cell without symmetric inputs, an unknown cell, a (node,
    /// phase) that is no root, or another number of leaves.
    fn wiring(
        &self,
        cell: LibCellId,
        n: usize,
        p: usize,
        leaves: &[Fs],
        req: &dyn Fn(usize, usize) -> Fs,
    ) -> [u8; MAX_LEAVES] {
        let Ok(i) = self.wirings.binary_search_by_key(&cell, |w| w.cell) else {
            return IDENTITY;
        };
        let w = &self.wirings[i];
        if usize::from(w.len) != leaves.len() || w.perms.len() < 2 {
            return IDENTITY;
        }
        let Ok(r) = self
            .roots
            .binary_search_by_key(&(n as u32, p as u8), |r| r.0)
        else {
            return IDENTITY;
        };
        let roots = self.roots[r].1;
        // Per output: the arcs of its inputs at the load of its root, the fanout delay and the
        // required time.
        let mut outs = [OutTimes::default(); 2];
        for (o, &(rn, rp, pos)) in outs.iter_mut().zip(&roots) {
            let Ok(a) = self
                .arcs
                .binary_search_by_key(&(cell, pos), |a| (a.cell, a.out))
            else {
                return IDENTITY;
            };
            let g = &self.arcs[a];
            let (rn, rp) = (rn as usize, usize::from(rp));
            for slot in 0..leaves.len() {
                o.dep[slot] = g.dep[slot];
                if g.dep[slot] {
                    o.arcs[slot] = self
                        .model
                        .arc_delay(cell, g.ins[slot], g.pin, self.load[rn][rp])
                        .unwrap_or(0);
                }
            }
            o.fanout = self.fo(rn, rp, cell);
            o.required = req(rn, rp);
        }
        let kept = w
            .perms
            .get(self.kept[r].load(Ordering::Relaxed) as usize)
            .copied()
            .unwrap_or(IDENTITY);
        pick_wiring(&w.perms, &outs, leaves, kept)
    }

    /// The local index of the node with raw ID `raw`.
    fn idx(&self, raw: u32) -> usize {
        self.ids
            .binary_search(&raw)
            .expect("a node the cover knows")
    }

    /// The master pin of each input slot of `cell`.
    fn pins(&self, cell: LibCellId) -> &[u16; 6] {
        match self.cells.binary_search_by_key(&cell, |c| c.0) {
            Ok(i) => &self.cells[i].1,
            Err(_) => &[0; 6],
        }
    }

    /// The delay of the fanout and the wire of node `n` driven by `cell`.
    fn fo(&self, n: usize, p: usize, cell: LibCellId) -> Fs {
        add(
            self.model.fanout_delay(self.load[n][p], cell),
            self.wire_d[n],
        )
    }

    /// The delay through the inverter that drives phase `p` of node `n`, fanout included.
    fn inv_delay(&self, n: usize, p: usize) -> Option<Fs> {
        let d = self
            .model
            .pin_delay(self.inv_cell, self.inv_pin, self.load[n][p])?;
        Some(add(d, self.fo(n, p, self.inv_cell)))
    }

    /// The arrival of `cell` at (`n`, `p`) from the arrivals of its inputs in master pin order;
    /// `None` when the model has no delay for a pin.
    fn cell_at(&self, cell: LibCellId, n: usize, p: usize, leaves: &[Fs]) -> Option<Fs> {
        let pins = self.pins(cell);
        let mut a = Fs::MIN;
        for (slot, &at) in leaves.iter().enumerate() {
            let d = self.model.pin_delay(cell, pins[slot], self.load[n][p])?;
            a = a.max(add(at, d));
        }
        Some(add(a, self.fo(n, p, cell)))
    }

    /// The arrival of output `out` of the cell with several outputs `cell` at (`n`, `p`) from
    /// the arrivals `leaves` on its input slots (already wired, see [`Timing::wiring`]): the
    /// latest over the inputs its function depends on of the leaf arrival plus the arc, plus the
    /// fanout delay of the cell. `None` when the model has no arc or no input matters.
    fn group_at(
        &self,
        cell: LibCellId,
        out: usize,
        n: usize,
        p: usize,
        leaves: &[Fs],
    ) -> Option<Fs> {
        let i = self
            .arcs
            .binary_search_by_key(&(cell, out as u8), |a| (a.cell, a.out))
            .ok()?;
        let g = &self.arcs[i];
        let mut a = Fs::MIN;
        let mut any = false;
        for (slot, &at) in leaves.iter().enumerate() {
            if !g.dep[slot] {
                continue;
            }
            let d = self
                .model
                .arc_delay(cell, g.ins[slot], g.pin, self.load[n][p])?;
            a = a.max(add(at, d));
            any = true;
        }
        any.then(|| add(a, self.fo(n, p, cell)))
    }

    /// `SYN0413` for demand `d`, which the area cover implements and the delay cover cannot:
    /// the cells the model gives no delay for, by name.
    fn no_delay(&self, ir: &BitIr, m: BModuleId, d: Lit) -> Diagnostic {
        let mut cells: Vec<LibCellId> = self
            .cells
            .iter()
            .filter(|(c, pins, k)| {
                (0..usize::from(*k)).any(|slot| self.model.pin_delay(*c, pins[slot], 0.0).is_none())
            })
            .map(|(c, _, _)| *c)
            .collect();
        if self
            .model
            .pin_delay(self.inv_cell, self.inv_pin, 0.0)
            .is_none()
        {
            cells.push(self.inv_cell);
        }
        cells.sort_unstable();
        cells.dedup();
        let module = ir.module_name(m);
        let ids: Vec<u32> = cells.iter().map(|c| c.raw()).collect();
        Diagnostic::new(
            SYN0413,
            format!(
                "module `{module}`: the delay cover cannot implement literal {}: the delay model has no delay for an arc of {} of the cells that would",
                d.raw(),
                cells.len()
            ),
        )
        .with_payload(serde_json::json!({ "module": module, "literal": d.raw(), "cells": ids }))
    }
}

/// What a delay objective and the required-time walk ask of the arrival model: the delay of
/// the cells, the inverter and the groups at a node and phase, and the arrival of a source. The
/// library cover reads it from the cell lines ([`Timing`]); another cover (the LUT cover) gives
/// its own. Every method is a pure function of its arguments.
pub(in crate::map) trait Arrivals: Send + Sync {
    /// The local index of the node with raw ID `raw`.
    fn idx(&self, raw: u32) -> usize;
    /// Whether the node at local index `n` is a logic node.
    fn is_logic(&self, n: usize) -> bool;
    /// The arrival at the source `n`.
    fn source(&self, n: usize) -> Fs;
    /// The arrival of `cell` at (`n`, `p`) from the arrivals of its inputs in master pin order.
    fn cell_at(&self, cell: LibCellId, n: usize, p: usize, leaves: &[Fs]) -> Option<Fs>;
    /// The arrival of output `out` of the cell with several outputs `cell` at (`n`, `p`).
    fn group_at(
        &self,
        cell: LibCellId,
        out: usize,
        n: usize,
        p: usize,
        leaves: &[Fs],
    ) -> Option<Fs>;
    /// The wiring of the inputs of a cell with several outputs, a root of which is (`n`, `p`),
    /// for the arrivals `leaves` and the required times `req`: `perm[slot]` is the leaf on that
    /// input slot. The identity by default.
    fn wiring(
        &self,
        _cell: LibCellId,
        _n: usize,
        _p: usize,
        _leaves: &[Fs],
        _req: &dyn Fn(usize, usize) -> Fs,
    ) -> [u8; MAX_LEAVES] {
        IDENTITY
    }
    /// Makes each `perm` the wiring that [`Arrivals::wiring`] holds its choice against for the
    /// group that (`n`, `p`) is a root of: the required-time walk calls it once, after it sent
    /// the required times of the roots to the leaves over these wirings. Nothing by default.
    fn keep_wirings(&self, _kept: &[(LibCellId, usize, usize, [u8; MAX_LEAVES])]) {}
    /// The delay through the inverter that drives phase `p` of node `n`.
    fn inv_delay(&self, n: usize, p: usize) -> Option<Fs>;
    /// The delay that a cell adds at its output, whatever input the signal comes from.
    fn fanout(&self, cell: LibCellId, n: usize, p: usize) -> Fs;
    /// The delay of input slot `slot` of `cell` at (`n`, `p`).
    fn pin(&self, cell: LibCellId, n: usize, p: usize, slot: usize) -> Fs;
    /// For input slot `slot` of output `out` of a cell with several outputs: the fanout delay
    /// and the arc delay, or `None` when the output does not depend on the input or the cell
    /// is not known.
    fn group_back(
        &self,
        cell: LibCellId,
        out: usize,
        n: usize,
        p: usize,
        slot: usize,
    ) -> Option<(Fs, Fs)>;
}

impl Arrivals for Timing<'_> {
    fn idx(&self, raw: u32) -> usize {
        Timing::idx(self, raw)
    }

    fn is_logic(&self, n: usize) -> bool {
        self.logic[n]
    }

    fn source(&self, n: usize) -> Fs {
        self.src[n]
    }

    fn cell_at(&self, cell: LibCellId, n: usize, p: usize, leaves: &[Fs]) -> Option<Fs> {
        Timing::cell_at(self, cell, n, p, leaves)
    }

    fn group_at(
        &self,
        cell: LibCellId,
        out: usize,
        n: usize,
        p: usize,
        leaves: &[Fs],
    ) -> Option<Fs> {
        Timing::group_at(self, cell, out, n, p, leaves)
    }

    fn wiring(
        &self,
        cell: LibCellId,
        n: usize,
        p: usize,
        leaves: &[Fs],
        req: &dyn Fn(usize, usize) -> Fs,
    ) -> [u8; MAX_LEAVES] {
        Timing::wiring(self, cell, n, p, leaves, req)
    }

    fn keep_wirings(&self, kept: &[(LibCellId, usize, usize, [u8; MAX_LEAVES])]) {
        for &(cell, n, p, perm) in kept {
            self.keep_wiring(cell, n, p, perm);
        }
    }

    fn inv_delay(&self, n: usize, p: usize) -> Option<Fs> {
        Timing::inv_delay(self, n, p)
    }

    fn fanout(&self, cell: LibCellId, n: usize, p: usize) -> Fs {
        self.fo(n, p, cell)
    }

    fn pin(&self, cell: LibCellId, n: usize, p: usize, slot: usize) -> Fs {
        self.model
            .pin_delay(cell, self.pins(cell)[slot], self.load[n][p])
            .unwrap_or(0)
    }

    fn group_back(
        &self,
        cell: LibCellId,
        out: usize,
        n: usize,
        p: usize,
        slot: usize,
    ) -> Option<(Fs, Fs)> {
        let i = self
            .arcs
            .binary_search_by_key(&(cell, out as u8), |a| (a.cell, a.out))
            .ok()?;
        let g = &self.arcs[i];
        if !g.dep[slot] {
            return None;
        }
        let d = self
            .model
            .arc_delay(cell, g.ins[slot], g.pin, self.load[n][p])
            .unwrap_or(0);
        Some((self.fo(n, p, cell), d))
    }
}

/// The required time of each phase of each node for the pass that runs, set between passes.
///
/// `req` is the required time of a phase from all its users; `own` the part of it that comes
/// from users other than an inverter on it. The tables are atomic cells so that the objective,
/// which the state holds by shared reference for the whole cover, reads what the serial driver
/// stores between two passes; no pass runs while it stores.
pub(in crate::map) struct Required {
    req: Vec<[AtomicI64; 2]>,
    own: Vec<[AtomicI64; 2]>,
}

impl Required {
    fn new(n: usize) -> Required {
        let table = || {
            (0..n)
                .map(|_| [AtomicI64::new(FS_INF), AtomicI64::new(FS_INF)])
                .collect()
        };
        Required {
            req: table(),
            own: table(),
        }
    }

    fn store(&self, req: &[[Fs; 2]], own: &[[Fs; 2]]) {
        for (dst, src) in [(&self.req, req), (&self.own, own)] {
            for (d, s) in dst.iter().zip(src) {
                d[0].store(s[0], Ordering::Relaxed);
                d[1].store(s[1], Ordering::Relaxed);
            }
        }
    }

    fn req(&self, n: usize, p: usize) -> Fs {
        self.req[n][p].load(Ordering::Relaxed)
    }

    fn own(&self, n: usize, p: usize) -> Fs {
        self.own[n][p].load(Ordering::Relaxed)
    }
}

/// What differs between the two delay objectives.
pub(in crate::map) trait Side: Sync {
    /// The required time of phase `p` of node `n` that the pass holds, [`FS_INF`] for none.
    fn required(&self, n: usize, p: usize) -> Fs;
    /// Whether `a` is strictly better than `b`.
    fn better(&self, a: &Arrival, b: &Arrival) -> bool;
    /// Whether arrival `at` is too late for phase `p` of node `n`, a logic node.
    fn late(&self, n: usize, p: usize, at: Fs) -> bool;
    /// See `Objective::admits`.
    fn admits<T: Arrivals>(&self, tm: &T, n: usize, p: usize, mark: Fs, inv: Option<usize>)
    -> bool;
    /// See `Objective::admits_swap`: `p` is the phase that becomes the inverter on `q`.
    fn admits_swap<T: Arrivals>(&self, tm: &T, n: usize, q: usize, mark: Fs, p: usize) -> bool;
    /// Whether the cell `cell` with several outputs may drive phase `p` of node `n` with the
    /// arrival `at` ([`GroupGuard`]); `alone` says that nothing else implements the phase.
    fn group_ok(&self, n: usize, p: usize, at: Fs, alone: bool, cell: LibCellId) -> bool;
    /// Whether the side has a [`GroupGuard`].
    fn guards(&self) -> bool;
}

/// Pass D: the earlier arrival wins, ties by area flow.
pub(in crate::map) struct First {
    /// The [`GroupGuard`] of the cover.
    guard: Option<GroupGuard>,
}

impl Side for First {
    fn required(&self, _: usize, _: usize) -> Fs {
        FS_INF
    }

    fn better(&self, a: &Arrival, b: &Arrival) -> bool {
        a.at < b.at || (a.at == b.at && a.flow < b.flow)
    }

    fn late(&self, _: usize, _: usize, _: Fs) -> bool {
        false
    }

    fn admits<T: Arrivals>(&self, _: &T, _: usize, _: usize, mark: Fs, _: Option<usize>) -> bool {
        mark != NO_MARK
    }

    fn admits_swap<T: Arrivals>(&self, _: &T, _: usize, _: usize, mark: Fs, _: usize) -> bool {
        mark != NO_MARK
    }

    fn group_ok(&self, _: usize, _: usize, _: Fs, alone: bool, cell: LibCellId) -> bool {
        alone || !self.guard.as_ref().is_some_and(|g| g.holds(cell))
    }

    fn guards(&self) -> bool {
        self.guard.is_some()
    }
}

/// The mark of a phase with no implementation. It is below every time, so it is told apart from
/// an infinite arrival (a source with no finite arrival), which fits an infinite required time.
const NO_MARK: Fs = i64::MIN;

/// A mark as a time: no implementation reads as the infinite arrival.
fn shown(mark: Fs) -> Fs {
    if mark == NO_MARK { FS_INF } else { mark }
}

/// Whether `mark` fits the required time `req` of its phase, and of the inverter `(delay,
/// required time of the phase it feeds)` on it. An arrival of [`FS_INF`] fits only a required
/// time of [`FS_INF`]; no implementation never fits.
fn fits(mark: Fs, req: Fs, inv: Option<(Fs, Fs)>) -> bool {
    if mark == NO_MARK {
        return false;
    }
    let mut r = req;
    if let Some((d, other)) = inv {
        r = r.min(sub(other, d));
    }
    mark <= r
}

/// Like [`fits`] for the swap of the two phases: `mark` against the part `own` of the required
/// time of the phase that becomes the inverter (less its delay `d`) and the required time `other`
/// of the phase it feeds.
fn fits_swap(mark: Fs, own: Fs, d: Fs, other: Fs) -> bool {
    mark != NO_MARK && mark <= sub(own, d).min(other)
}

/// The passes under required times: the least area flow among the arrivals that fit.
pub(in crate::map) struct Under<'r>(&'r Required, Option<GroupGuard>);

impl Side for Under<'_> {
    fn required(&self, n: usize, p: usize) -> Fs {
        self.0.req(n, p)
    }

    fn better(&self, a: &Arrival, b: &Arrival) -> bool {
        a.flow < b.flow
    }

    fn late(&self, n: usize, p: usize, at: Fs) -> bool {
        at > self.0.req(n, p)
    }

    fn admits<T: Arrivals>(
        &self,
        tm: &T,
        n: usize,
        p: usize,
        mark: Fs,
        inv: Option<usize>,
    ) -> bool {
        let inv = inv.map(|q| (tm.inv_delay(n, q).unwrap_or(0), self.0.req(n, q)));
        fits(mark, self.0.req(n, p), inv)
    }

    fn admits_swap<T: Arrivals>(&self, tm: &T, n: usize, q: usize, mark: Fs, p: usize) -> bool {
        let Some(d) = tm.inv_delay(n, p) else {
            return false;
        };
        fits_swap(mark, self.0.own(n, p), d, self.0.req(n, q))
    }

    fn group_ok(&self, n: usize, p: usize, at: Fs, alone: bool, cell: LibCellId) -> bool {
        let Some(g) = self.1.as_ref().filter(|g| g.holds(cell)) else {
            return true;
        };
        // No required time is no critical range.
        alone || at <= sub(self.0.req(n, p), g.margin)
    }

    fn guards(&self) -> bool {
        self.1.is_some()
    }
}

/// The delay objective: the area flow of `area`, the arrival of `tm`, and what `side` decides.
pub(in crate::map) struct Delay<'a, T: Arrivals, C: CostModel + ?Sized, S: Side> {
    area: &'a AreaObjective<'a, C>,
    tm: &'a OnceLock<T>,
    side: S,
}

/// Pass D: the delay objective that takes the earliest arrival (`Value = Arrival`, `Mark = Fs`).
pub(in crate::map) type DelayFirst<'a, T, C> = Delay<'a, T, C, First>;
/// The area-flow and exact passes under required times (`Value = Arrival`, `Mark = Fs`): a
/// candidate whose arrival misses the required time of its site is `none`; among the others, the
/// least flow. The required times are fixed for a pass, so every method is a pure function.
pub(in crate::map) type UnderRequired<'a, 'r, T, C> = Delay<'a, T, C, Under<'r>>;

impl<T: Arrivals, C: CostModel + ?Sized, S: Side> Delay<'_, T, C, S> {
    fn timing(&self) -> &T {
        self.tm
            .get()
            .expect("the timing is set before the first pass")
    }

    /// The local index of the node of `at`.
    fn idx(&self, at: &Site<'_>) -> usize {
        self.timing().idx(at.node)
    }

    /// `v` when it is on time for phase `p` of node `n`, else nothing.
    fn on_time(&self, v: Arrival, at: &Site<'_>) -> Arrival {
        let tm = self.timing();
        let n = tm.idx(at.node);
        if tm.is_logic(n) && self.side.late(n, usize::from(at.phase), v.at) {
            Self::nothing()
        } else {
            v
        }
    }

    /// The arrivals `leaves` of a group, on the input slots of the wiring that [`Objective::wiring`]
    /// gives (the same function that the required-time walk and the netlist read).
    fn wired(&self, cell: LibCellId, at: Site<'_>, leaves: &[Fs]) -> [Fs; MAX_LEAVES] {
        let perm = Objective::wiring(self, cell, at, leaves);
        let mut out = [0; MAX_LEAVES];
        for (slot, o) in out.iter_mut().enumerate().take(leaves.len()) {
            *o = leaves[usize::from(perm[slot])];
        }
        out
    }

    fn nothing() -> Arrival {
        Arrival {
            at: FS_INF,
            flow: f64::INFINITY,
        }
    }

    fn flows(leaves: &[Arrival]) -> [f64; 6] {
        let mut f = [0.0; 6];
        for (o, l) in f.iter_mut().zip(leaves) {
            *o = l.flow;
        }
        f
    }

    fn ats(leaves: &[Arrival]) -> [Fs; 6] {
        let mut f = [0; 6];
        for (o, l) in f.iter_mut().zip(leaves) {
            *o = l.at;
        }
        f
    }
}

impl<T: Arrivals, C: CostModel + ?Sized, S: Side> Objective for Delay<'_, T, C, S> {
    type Value = Arrival;

    fn none(&self) -> Arrival {
        Self::nothing()
    }

    fn is_some(&self, v: &Arrival) -> bool {
        v.flow.is_finite()
    }

    fn source(&self, at: Site<'_>) -> Arrival {
        let n = self.idx(&at);
        Arrival {
            at: self.timing().source(n),
            flow: self.area.source(at),
        }
    }

    fn better(&self, a: &Arrival, b: &Arrival) -> bool {
        self.side.better(a, b)
    }

    fn share(&self, v: Arrival, uses: f64) -> Arrival {
        Arrival {
            at: v.at,
            flow: self.area.share(v.flow, uses),
        }
    }

    fn cell(&self, cell: LibCellId, at: Site<'_>, leaves: &[Arrival]) -> Arrival {
        let tm = self.timing();
        let n = tm.idx(at.node);
        let ats = Self::ats(leaves);
        let Some(a) = tm.cell_at(cell, n, usize::from(at.phase), &ats[..leaves.len()]) else {
            return Self::nothing();
        };
        let flows = Self::flows(leaves);
        let flow = self.area.cell(cell, at, &flows[..leaves.len()]);
        self.on_time(Arrival { at: a, flow }, &at)
    }

    fn wire(&self, leaf: Arrival, at: Site<'_>) -> Arrival {
        self.on_time(leaf, &at)
    }

    fn inverted(&self, v: Arrival, at: Site<'_>) -> Arrival {
        if !v.flow.is_finite() {
            return Self::nothing();
        }
        let tm = self.timing();
        let n = tm.idx(at.node);
        let Some(d) = tm.inv_delay(n, usize::from(at.phase)) else {
            return Self::nothing();
        };
        let r = Arrival {
            at: add(v.at, d),
            flow: self.area.inverted(v.flow, at),
        };
        self.on_time(r, &at)
    }

    fn group(
        &self,
        cell: LibCellId,
        out: usize,
        at: Site<'_>,
        leaves: &[Arrival],
        mine: f64,
        all: f64,
    ) -> Arrival {
        let tm = self.timing();
        let n = tm.idx(at.node);
        let ats = Self::ats(leaves);
        let wired = self.wired(cell, at, &ats[..leaves.len()]);
        let Some(a) = tm.group_at(cell, out, n, usize::from(at.phase), &wired[..leaves.len()])
        else {
            return Self::nothing();
        };
        let flows = Self::flows(leaves);
        let flow = self
            .area
            .group(cell, out, at, &flows[..leaves.len()], mine, all);
        self.on_time(Arrival { at: a, flow }, &at)
    }

    fn own_cell(&self, cell: LibCellId, at: Site<'_>) -> f64 {
        self.area.own_cell(cell, at)
    }

    fn own_inverter(&self, at: Site<'_>) -> f64 {
        self.area.own_inverter(at)
    }

    fn own_group(&self, cell: LibCellId, at: Site<'_>) -> f64 {
        self.area.own_group(cell, at)
    }

    fn tie(&self) -> f64 {
        self.area.tie()
    }

    type Mark = Fs;

    fn mark_none(&self) -> Fs {
        NO_MARK
    }

    fn mark_source(&self, at: Site<'_>) -> Fs {
        self.timing().source(self.idx(&at))
    }

    fn mark_cell(&self, cell: LibCellId, at: Site<'_>, leaves: &[Fs]) -> Fs {
        let tm = self.timing();
        tm.cell_at(cell, tm.idx(at.node), usize::from(at.phase), leaves)
            .unwrap_or(NO_MARK)
    }

    fn mark_group(&self, cell: LibCellId, out: usize, at: Site<'_>, leaves: &[Fs]) -> Fs {
        let tm = self.timing();
        let wired = self.wired(cell, at, leaves);
        tm.group_at(
            cell,
            out,
            tm.idx(at.node),
            usize::from(at.phase),
            &wired[..leaves.len()],
        )
        .unwrap_or(NO_MARK)
    }

    fn wiring(&self, cell: LibCellId, at: Site<'_>, leaves: &[Fs]) -> [u8; MAX_LEAVES] {
        let tm = self.timing();
        tm.wiring(
            cell,
            tm.idx(at.node),
            usize::from(at.phase),
            leaves,
            &|n, p| self.side.required(n, p),
        )
    }

    fn mark_inverted(&self, other: Fs, at: Site<'_>) -> Fs {
        let tm = self.timing();
        tm.inv_delay(tm.idx(at.node), usize::from(at.phase))
            .filter(|_| other != NO_MARK)
            .map_or(NO_MARK, |d| add(other, d))
    }

    fn admits(&self, at: Site<'_>, mark: Fs, inv: Option<Site<'_>>) -> bool {
        self.side.admits(
            self.timing(),
            self.idx(&at),
            usize::from(at.phase),
            mark,
            inv.map(|s| usize::from(s.phase)),
        )
    }

    fn admits_group(&self, at: Site<'_>, v: &Arrival, alone: bool, cell: LibCellId) -> bool {
        self.side
            .group_ok(self.idx(&at), usize::from(at.phase), v.at, alone, cell)
    }

    fn guards_groups(&self) -> bool {
        self.side.guards()
    }

    fn admits_group_mark(&self, at: Site<'_>, mark: Fs, alone: bool, cell: LibCellId) -> bool {
        self.side.group_ok(
            self.idx(&at),
            usize::from(at.phase),
            shown(mark),
            alone,
            cell,
        )
    }

    fn admits_swap(&self, at: Site<'_>, mark: Fs, inv: Site<'_>) -> bool {
        self.side.admits_swap(
            self.timing(),
            self.idx(&at),
            usize::from(at.phase),
            mark,
            usize::from(inv.phase),
        )
    }
}

/// The required times of the used phases: `required` at the demands, then backwards over the
/// chosen cover in reverse visit order, `req(leaf) = min over users of (req(user) - delay)`, the
/// inverter phase of a node before the phase it reads. The second table leaves out what comes
/// through an inverter on a phase.
///
/// A group sends the required time of each root to its leaves through the arcs of the pins the
/// wiring puts them on: the wiring of `Objective::wiring`, from the marks `marks` of the leaves
/// and the required times `held` that the forward pass held (`Required`, the one the marks and the
/// netlist read). At its end the walk keeps these wirings ([`Arrivals::keep_wirings`]): the next
/// pass takes no wiring that misses an output the kept one meets ([`pick_wiring`]).
fn required_times<O: Objective, T: Arrivals>(
    view: &CoverView<'_, '_, O>,
    tm: &T,
    required: &[(Lit, Fs)],
    marks: &[[Fs; 2]],
    held: &dyn Fn(usize, usize) -> Fs,
) -> (Vec<[Fs; 2]>, Vec<[Fs; 2]>) {
    let mut req = vec![[FS_INF; 2]; view.len()];
    let mut own = req.clone();
    // The wirings the walk reads, kept at its end: both roots of a group read the same one.
    let mut wirings = Vec::new();
    for (d, r) in required {
        let x = view.local(*d);
        let p = usize::from(d.is_compl());
        req[x][p] = req[x][p].min(*r);
        own[x][p] = own[x][p].min(*r);
    }
    for n in view.backward_order() {
        for p in view.phases_backward(n) {
            let r = req[n][p];
            if !view.used(n, p) || r == FS_INF {
                continue;
            }
            match view.reads(n, p) {
                Use::Leaf => {}
                Use::Inverter => {
                    let d = tm.inv_delay(n, p).unwrap_or(0);
                    req[n][1 - p] = req[n][1 - p].min(sub(r, d));
                }
                Use::Wire { x, q } => {
                    req[x][q] = req[x][q].min(r);
                    own[x][q] = own[x][q].min(r);
                }
                Use::Cell { cell, leaves } => {
                    let r = sub(r, tm.fanout(cell, n, p));
                    for (slot, &(x, q)) in leaves.as_slice().iter().enumerate() {
                        let d = tm.pin(cell, n, p, slot);
                        req[x][q] = req[x][q].min(sub(r, d));
                        own[x][q] = own[x][q].min(sub(r, d));
                    }
                }
                Use::Group { cell, out, ins } => {
                    let ins = ins.as_slice();
                    let mut leaf_marks = [NO_MARK; MAX_LEAVES];
                    for (m, &(x, q)) in leaf_marks.iter_mut().zip(ins) {
                        *m = marks[x][q];
                    }
                    let perm = tm.wiring(cell, n, p, &leaf_marks[..ins.len()], held);
                    wirings.push((cell, n, p, perm));
                    for (slot, &leaf) in perm[..ins.len()].iter().enumerate() {
                        let (x, q) = ins[usize::from(leaf)];
                        let Some((fo, d)) = tm.group_back(cell, out, n, p, slot) else {
                            continue;
                        };
                        let r = sub(r, fo);
                        req[x][q] = req[x][q].min(sub(r, d));
                        own[x][q] = own[x][q].min(sub(r, d));
                    }
                }
            }
        }
    }
    tm.keep_wirings(&wirings);
    (req, own)
}

/// Relaxes the demands that pass D cannot meet: the time each demand is held to, the number of
/// demands whose arrival was later than their required time, and the latest such miss as
/// (arrival, required time), `(0, 0)` without one.
///
/// [`Relax::Slack`] moves every required time later by the largest miss, so each demand keeps
/// at least the worst slack of pass D. A demand that is not constrained stays so.
fn relax(
    arrival: impl Fn(&Lit) -> Fs,
    demands: &[Lit],
    required_of: impl Fn(Lit) -> Fs,
    mode: Relax,
) -> (Vec<(Lit, Fs)>, u32, (Fs, Fs)) {
    let mut relaxed = 0;
    let mut latest_miss = (0, 0);
    let mut required = Vec::with_capacity(demands.len());
    // The largest miss of a demand, 0 when every demand is met.
    let miss = demands
        .iter()
        .map(|x| arrival(x).saturating_sub(required_of(*x)))
        .max()
        .unwrap_or(0)
        .max(0);
    #[cfg(feature = "testing")]
    let latest = if miss > 0 {
        demands.iter().map(&arrival).max().unwrap_or(0)
    } else {
        0
    };
    for x in demands {
        let a = arrival(x);
        let r = required_of(*x);
        if a > r {
            relaxed += 1;
            latest_miss = latest_miss.max((a, r));
        }
        let held = match mode {
            Relax::PerOutput => r.max(a),
            // Never below the arrival: a miss that saturates would otherwise wrap the time.
            Relax::Slack => add(r, miss).max(a),
            #[cfg(feature = "testing")]
            Relax::Latest => r.max(a).max(latest),
        };
        required.push((*x, held));
    }
    (required, relaxed, latest_miss)
}

/// `SYN0411` for the first demand whose arrival exceeds the time it is held to.
fn check(
    ir: &BitIr,
    m: BModuleId,
    arrival: impl Fn(&Lit) -> Fs,
    required: &[(Lit, Fs)],
    pass: &str,
) -> Result<(), Diagnostic> {
    for (d, r) in required {
        let a = arrival(d);
        if a > *r {
            let module = ir.module_name(m);
            return Err(Diagnostic::new(
                SYN0411,
                format!(
                    "module `{module}`: after {pass} the literal {} arrives at {a} fs, later than its required time {r} fs",
                    d.raw()
                ),
            )
            .with_payload(serde_json::json!({
                "module": module, "literal": d.raw(), "arrival_fs": a, "required_fs": r, "pass": pass,
            })));
        }
    }
    Ok(())
}

/// The delay cover over the engine: pass D (`State::flow` under [`DelayFirst`]), the relaxation
/// of the outputs it cannot meet, the required times backwards over the chosen cover, the
/// area-flow pass under [`UnderRequired`], then `exact` exact passes, each with the required
/// times recomputed and a forward check (`SYN0411`). The exact passes are serial.
///
/// # Errors
/// As the area cover, `SYN0413` for a demand only the delay model cannot implement and `SYN0411`
/// when a demand misses its required time after a pass.
pub(in crate::map) fn delay_cover<C: CostModel + ?Sized>(
    input: &CoverInput<'_>,
    d: &DelayInputs<'_>,
    cost: &C,
) -> Result<CoverResult, Diagnostic> {
    let run = input.run();
    let area = AreaObjective::new(cost, input.flop_qn);
    let c = delay_passes(
        &run,
        &area,
        |shape| Timing::new(shape, input.lib, input.demands, d),
        |x| d.times.required(x),
        d.relax,
        d.group_margin
            .and_then(|rule| GroupGuard::of(rule, input.lib)),
        Timing::no_delay,
    )?;
    let mut cover = c.cover;
    crate::map::fold::fold_constant_pins(&mut cover, input.lib, &input.external_reads());
    let cell_area = cover.area;
    Ok(CoverResult {
        cover,
        cell_area,
        objective: c.objective,
        stats: c.stats,
        notes: Vec::new(),
    })
}

/// The passes of the delay cover over any set of cells and any arrival model `T` (made from the
/// shape of the cover by `timing`). `required_of` is the required time of a demand, `mode` how
/// the demands that pass D cannot meet are relaxed, `guard` the rule for the cells with several outputs, `no_delay` the error for a demand that the
/// area cover implements and the arrival model cannot.
///
/// # Errors
/// As [`delay_cover`].
#[allow(
    clippy::too_many_lines,
    reason = "the passes in order: D, relax, required times, area flow, exact passes, result"
)]
pub(in crate::map) fn delay_passes<L, T, C>(
    run: &Run<'_, L>,
    area: &AreaObjective<'_, C>,
    timing: impl FnOnce(&Shape) -> T,
    required_of: impl Fn(Lit) -> Fs,
    mode: Relax,
    guard: Option<GroupGuard>,
    no_delay: impl FnOnce(&T, &BitIr, BModuleId, Lit) -> Diagnostic,
) -> Result<Covered, Diagnostic>
where
    L: CellSet + ?Sized,
    T: Arrivals,
    C: CostModel + ?Sized,
{
    let Run {
        ir,
        module: m,
        cuts,
        lib,
        demands,
        groups,
        exact,
        flop_qn,
        chunk_cost,
        ..
    } = *run;
    // The timing is made from the state of the cover, which the objective is given first.
    let cell = OnceLock::new();
    let first: DelayFirst<'_, T, C> = Delay {
        area,
        tm: &cell,
        side: First {
            guard: guard.clone(),
        },
    };
    let (mut st, mut led) = State::new(
        ir,
        cuts,
        lib,
        demands,
        groups,
        flop_qn,
        &first,
        chunk_cost,
        DELAY_VISIT,
    );
    let shape = st.shape(ir);
    let tm = cell.get_or_init(|| timing(&shape));
    st.flow(&mut led);
    if let Some(miss) = st.unmet(demands) {
        // The area cover decides which error it is.
        let mut st = st.rebind(area);
        st.flow(&mut led);
        if st.is_met(miss) {
            return Err(no_delay(tm, ir, m, miss));
        }
        return Err(st.explain(ir, m, cuts, lib, miss));
    }
    st.select(&mut led, demands);
    let mut marks = st.blank_marks();
    st.forward_marks(&mut led, &mut marks);
    let (required, relaxed, latest_miss) = relax(
        |x| shown(st.mark_at(&marks, *x)),
        demands,
        &required_of,
        mode,
    );
    let mut worst = vec![worst_of(&st, &marks, demands)];
    let req = Required::new(shape.ids.len());
    let (r, own) = required_times(&st.view(&led), tm, &required, &marks, &|_, _| FS_INF);
    req.store(&r, &own);
    let under: UnderRequired<'_, '_, T, C> = Delay {
        area,
        tm: &cell,
        side: Under(&req, guard),
    };
    let mut st = st.rebind(&under);
    st.flow(&mut led);
    st.select(&mut led, demands);
    let mut passes = vec![st.objective(&led)];
    st.forward_marks(&mut led, &mut marks);
    check(
        ir,
        m,
        |x| shown(st.mark_at(&marks, *x)),
        &required,
        "the area-flow pass",
    )?;
    worst.push(worst_of(&st, &marks, demands));
    for i in 0..exact {
        let (r, own) = required_times(&st.view(&led), tm, &required, &marks, &|n, p| req.req(n, p));
        req.store(&r, &own);
        st.exact_marked(&mut led, &mut marks);
        passes.push(st.objective(&led));
        st.forward_marks(&mut led, &mut marks);
        check(
            ir,
            m,
            |x| shown(st.mark_at(&marks, *x)),
            &required,
            &format!("exact pass {}", i + 1),
        )?;
        worst.push(worst_of(&st, &marks, demands));
    }
    let (gates, wires, flop_qn) = st.emit_marked(&led, &marks);
    let arrival = demands
        .iter()
        .map(|x| (*x, shown(st.mark_at(&marks, *x))))
        .collect();
    let cell_area = st.cell_area(&led, lib);
    let objective = st.objective(&led);
    let tables = if L::TABLES {
        st.tables(&led)
    } else {
        Vec::new()
    };
    let cover = Cover {
        gates,
        wires,
        flop_qn,
        area: cell_area,
        objective_passes: passes,
        timing: Some(CoverTiming {
            arrival,
            required,
            relaxed,
            latest_miss,
            worst,
        }),
    };
    Ok(Covered {
        cover,
        objective,
        stats: EngineStats {
            ties: led.ties,
            ..EngineStats::default()
        },
        tables,
    })
}

/// The latest arrival of a demand.
fn worst_of<O: Objective<Mark = Fs>>(st: &State<'_, O>, marks: &[[Fs; 2]], demands: &[Lit]) -> Fs {
    demands
        .iter()
        .map(|x| shown(st.mark_at(marks, *x)))
        .max()
        .unwrap_or(0)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Two inputs and two outputs with the arcs `sum` and `carry` of the two input slots.
    fn two_outputs(sum: [Fs; 2], carry: [Fs; 2], r_sum: Fs, r_carry: Fs) -> [OutTimes; 2] {
        let out = |a: [Fs; 2], required| {
            let mut o = OutTimes {
                required,
                ..OutTimes::default()
            };
            o.arcs[..2].copy_from_slice(&a);
            o.dep[..2].copy_from_slice(&[true, true]);
            o
        };
        [out(sum, r_sum), out(carry, r_carry)]
    }

    const SWAP: [u8; MAX_LEAVES] = [1, 0, 2, 3, 4, 5];

    /// Arcs 45 and 50 to the sum, 45 and 40 to the carry, leaves arriving at 0 and 50: the
    /// identity gives sum 100 and carry 90, the swap 95 and 95.
    fn trade(r_sum: Fs, r_carry: Fs) -> [OutTimes; 2] {
        two_outputs([45, 50], [45, 40], r_sum, r_carry)
    }

    #[test]
    fn a_wiring_that_loosens_a_tight_output_is_not_taken_for_an_earlier_later_output() {
        let perms = [IDENTITY, SWAP];
        // The carry is held to 90 and meets it with the identity (slack 0); the swap makes it
        // 95 (slack -5). The later output is earlier with the swap: only the slack decides.
        assert_eq!(
            pick_wiring(&perms, &trade(100, 90), &[0, 50], IDENTITY),
            IDENTITY
        );
        // Neither output has a required time: nothing dominates, the incumbent stays.
        assert_eq!(
            pick_wiring(&perms, &trade(FS_INF, FS_INF), &[0, 50], IDENTITY),
            IDENTITY
        );
    }

    #[test]
    fn a_pass_takes_no_wiring_that_misses_an_output_the_kept_wiring_meets() {
        let perms = [IDENTITY, SWAP];
        // Both outputs are held to 95 and the leaves were given their required times over the
        // swap, which gives both outputs at 95 (slack 0). The identity gives the sum at 100
        // (slack -5) and the carry at 90 (slack 5): the swap is not better on both outputs, so
        // with the identity as the incumbent the sum would miss by 5.
        assert_eq!(pick_wiring(&perms, &trade(95, 95), &[0, 50], SWAP), SWAP);
        // Before the first required times the kept wiring is the identity, which stays.
        assert_eq!(
            pick_wiring(&perms, &trade(95, 95), &[0, 50], IDENTITY),
            IDENTITY
        );
        // The identity meets what the kept wiring meets (both held to 100: identity 0 and 10,
        // swap 5 and 5): it is the incumbent, and the swap is not better on both.
        assert_eq!(
            pick_wiring(&perms, &trade(100, 100), &[0, 50], SWAP),
            IDENTITY
        );
        // An output the kept wiring misses may not get later: the sum is held to 90, the swap
        // has it at 95 and the identity at 100.
        assert_eq!(pick_wiring(&perms, &trade(90, 95), &[0, 50], SWAP), SWAP);
        // A wiring that is no worse on both outputs replaces the kept one: arcs 50 and 45 to
        // both outputs, leaves at 0 and 10, the swap arrives at 60 and the identity at 55.
        let outs = two_outputs([50, 45], [50, 45], 100, 100);
        assert_eq!(pick_wiring(&perms, &outs, &[0, 10], SWAP), IDENTITY);
    }

    #[test]
    fn a_wiring_that_is_no_worse_on_every_output_replaces_the_incumbent() {
        let perms = [IDENTITY, SWAP];
        // Arcs 50 and 45 to both outputs, leaves at 10 and 0: the identity arrives at 60, the
        // swap at 55, on both outputs.
        let outs = two_outputs([50, 45], [50, 45], 100, 100);
        assert_eq!(pick_wiring(&perms, &outs, &[10, 0], IDENTITY), SWAP);
        // The same with no required time on one output (its slack orders by arrival).
        let outs = two_outputs([50, 45], [50, 45], FS_INF, 100);
        assert_eq!(pick_wiring(&perms, &outs, &[10, 0], IDENTITY), SWAP);
        // The leaves the other way round: the identity is the earlier and stays.
        assert_eq!(pick_wiring(&perms, &outs, &[0, 10], IDENTITY), IDENTITY);
    }

    #[test]
    fn an_infinite_arrival_fits_an_infinite_required_time_only() {
        assert!(fits(FS_INF, FS_INF, None));
        assert!(!fits(FS_INF, 5, None));
        assert!(fits(7, FS_INF, None));
        assert!(!fits(NO_MARK, FS_INF, None));
    }

    #[test]
    fn an_infinite_arrival_fits_through_an_inverter_with_no_required_time() {
        assert!(fits(FS_INF, FS_INF, Some((3, FS_INF))));
        assert!(!fits(FS_INF, FS_INF, Some((3, 10))));
    }

    #[test]
    fn a_swap_admits_an_infinite_arrival_with_no_required_time() {
        assert!(fits_swap(FS_INF, FS_INF, 3, FS_INF));
        assert!(!fits_swap(FS_INF, FS_INF, 3, 10));
        assert!(!fits_swap(NO_MARK, FS_INF, 3, FS_INF));
    }

    #[test]
    fn no_implementation_shows_as_infinite() {
        assert_eq!(shown(NO_MARK), FS_INF);
        assert_eq!(shown(42), 42);
    }

    #[test]
    fn a_miss_that_saturates_holds_no_demand_below_its_arrival() {
        // An arrival with no implementation against a required time below zero: the miss
        // saturates, and the time each demand is held to is still at or after its arrival.
        let (x, y) = (Lit::from_raw(2), Lit::from_raw(4));
        let arrival = |l: &Lit| if *l == x { FS_INF } else { 7 };
        let required_of = |l: Lit| if l == x { -5 } else { 3 };
        let (held, relaxed, _) = relax(arrival, &[x, y], required_of, Relax::Slack);
        assert_eq!(relaxed, 2);
        for (l, r) in held {
            assert!(r >= arrival(&l), "{l:?} is held to {r}");
        }
    }
}
