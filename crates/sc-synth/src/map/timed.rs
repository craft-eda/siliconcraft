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
use std::sync::atomic::{AtomicI64, Ordering};

use sc_api::diag::Diagnostic;
use sc_bit::{BModuleId, BitIr, Lit};
use sc_core::id::LibCellId;

use super::cost::{CostModel, Site};
use super::cover::{Cover, CoverTiming, Relax};
use super::delay::{FS_INF, Fs, MatchDelay, ModuleTimes, add, node_load, sinks_of, sub};
use super::engine::cands::CellSet;
use super::engine::objective::Objective;
use super::engine::state::{CoverView, Covered, DELAY_VISIT, Run, Shape, State, Use};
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
                let node = sc_bit::NodeId::new(raw);
                let a = [false, true]
                    .into_iter()
                    .filter_map(|c| d.times.arrival(Lit::new(node, c)))
                    .max();
                if x == 0 { 0 } else { a.unwrap_or(0) }
            })
            .collect();
        let mut arcs: Vec<GroupArcs> = Vec::new();
        for &(cell, outs, len) in &shape.groups {
            let Some(c) = lib.multi_cells().iter().find(|c| c.cell == cell) else {
                continue;
            };
            for out in outs {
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
        }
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

    /// The arrival of output `out` of the cell with several outputs `cell` at (`n`, `p`): the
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
    /// Whether `a` is strictly better than `b`.
    fn better(&self, a: &Arrival, b: &Arrival) -> bool;
    /// Whether arrival `at` is too late for phase `p` of node `n`, a logic node.
    fn late(&self, n: usize, p: usize, at: Fs) -> bool;
    /// See `Objective::admits`.
    fn admits<T: Arrivals>(&self, tm: &T, n: usize, p: usize, mark: Fs, inv: Option<usize>)
    -> bool;
    /// See `Objective::admits_swap`: `p` is the phase that becomes the inverter on `q`.
    fn admits_swap<T: Arrivals>(&self, tm: &T, n: usize, q: usize, mark: Fs, p: usize) -> bool;
}

/// Pass D: the earlier arrival wins, ties by area flow.
pub(in crate::map) struct First;

impl Side for First {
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
pub(in crate::map) struct Under<'r>(&'r Required);

impl Side for Under<'_> {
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
        let Some(a) = tm.group_at(cell, out, n, usize::from(at.phase), &ats[..leaves.len()]) else {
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
        tm.group_at(cell, out, tm.idx(at.node), usize::from(at.phase), leaves)
            .unwrap_or(NO_MARK)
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
fn required_times<O: Objective, T: Arrivals>(
    view: &CoverView<'_, '_, O>,
    tm: &T,
    required: &[(Lit, Fs)],
) -> (Vec<[Fs; 2]>, Vec<[Fs; 2]>) {
    let mut req = vec![[FS_INF; 2]; view.len()];
    let mut own = req.clone();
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
                    for (slot, &(x, q)) in ins.as_slice().iter().enumerate() {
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
    (req, own)
}

/// Relaxes the demands that pass D cannot meet: the time each demand is held to, the number of
/// demands whose arrival was later than their required time, and the latest such miss as
/// (arrival, required time), `(0, 0)` without one.
fn relax(
    arrival: impl Fn(&Lit) -> Fs,
    demands: &[Lit],
    required_of: impl Fn(Lit) -> Fs,
    mode: Relax,
) -> (Vec<(Lit, Fs)>, u32, (Fs, Fs)) {
    let mut relaxed = 0;
    let mut latest_miss = (0, 0);
    let mut required = Vec::with_capacity(demands.len());
    let missed = demands.iter().any(|x| arrival(x) > required_of(*x));
    let floor = match mode {
        Relax::Worst if missed => demands.iter().map(&arrival).max().unwrap_or(0),
        _ => 0,
    };
    for x in demands {
        let a = arrival(x);
        let r = required_of(*x);
        if a > r {
            relaxed += 1;
            latest_miss = latest_miss.max((a, r));
        }
        required.push((*x, r.max(a).max(floor)));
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
/// the demands that pass D cannot meet are relaxed, `no_delay` the error for a demand that the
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
        side: First,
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
    let (r, own) = required_times(&st.view(&led), tm, &required);
    req.store(&r, &own);
    let under: UnderRequired<'_, '_, T, C> = Delay {
        area,
        tm: &cell,
        side: Under(&req),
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
        let (r, own) = required_times(&st.view(&led), tm, &required);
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
    let (gates, wires, flop_qn) = st.emit(&led);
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
}
