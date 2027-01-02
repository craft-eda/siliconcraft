//! Constants: tie cells, nets tied in the design, case analysis, and their propagation through
//! combinational cells.
//!
//! The graph disables the net arcs of a net tied to 0 or 1, or driven by a tie cell
//! (`Graph::build`), so the net and its sinks have no arrival. `propagate` then carries the
//! values on through the logic by the Liberty function of each cell (a three-valued
//! evaluation of its truth table): an output the function holds constant under the constant
//! inputs is a constant net, and a cell arc whose input cannot change the output under those
//! constants (a controlling value on another input, a constant output) is disabled. The seeds
//! of case analysis (`set_case_analysis`) are values on ports and pins. An endpoint that only
//! constant nets reach is not timed (`TIM0275`).
//!
//! The rule is the timer's own; no held source states the algorithm (design page
//! `timing-graph`, section "Constant propagation"). Values do not pass sequential cells, and a
//! cell whose output has no function over its own pins (a register, a three-state output, more
//! than 6 variables) is not evaluated.

use std::collections::{BTreeMap, BTreeSet};
use std::sync::atomic::{AtomicBool, Ordering};

use crate::cons::clocks::ClockNet;
use crate::delay::ArcModel;
use crate::delay::{PackedLib, PinFunc};
use crate::graph::{ArcKind, Graph, NONE};
use crate::prop::VInfo;
use crate::types::{NetIdx, VertexId};

/// What `propagate` did.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Propagated {
    /// Nets that became constant: by a cell function, or by case analysis on a driver.
    pub nets: u32,
    /// Sink pins (not drivers) that case analysis gave a value.
    pub sink_pins: u32,
    /// Cell arcs disabled because an input is constant, the output is constant or the input
    /// cannot change the output.
    pub cell_arcs: u32,
    /// Net arcs disabled by the new constants.
    pub net_arcs: u32,
    /// Seeds on a pin that has no net, as vertices.
    pub unconnected: Vec<u32>,
    /// Seeds on a vertex a tie or an earlier seed holds at the other value: the seed wins.
    pub conflicts: Vec<u32>,
}

/// The known inputs of a function: `None` is not known.
type Known = [Option<bool>; 6];

/// The output of `f` under the known inputs when it is the same for every value of the
/// unknown ones, and for each input whether it can change the output.
fn eval(f: &PinFunc, known: Known) -> (Option<bool>, [bool; 6]) {
    let n = usize::from(f.n);
    let mut base = 0u32;
    let mut free: Vec<usize> = Vec::new();
    for (i, k) in known.iter().enumerate().take(n) {
        match k {
            Some(true) => base |= 1 << i,
            Some(false) => {}
            None => free.push(i),
        }
    }
    let mut sens = [false; 6];
    let mut seen = [false; 2];
    for c in 0..(1u32 << free.len()) {
        let mut row = base;
        for (j, &i) in free.iter().enumerate() {
            if c >> j & 1 == 1 {
                row |= 1 << i;
            }
        }
        let out = f.at(row);
        seen[usize::from(out)] = true;
        for &i in &free {
            if row >> i & 1 == 0 && f.at(row | 1 << i) != out {
                sens[i] = true;
            }
        }
    }
    let out = match seen {
        [true, false] => Some(false),
        [false, true] => Some(true),
        _ => None,
    };
    (out, sens)
}

struct Prop<'a> {
    g: &'a mut Graph,
    lib: &'a PackedLib,
    info: &'a [VInfo],
    /// The value at each vertex that has one.
    val: BTreeMap<u32, bool>,
    /// The vertices a case analysis gave a value: their function is not evaluated.
    seeded: BTreeSet<u32>,
    /// The vertices to evaluate, by level and number.
    work: BTreeSet<(u32, u32)>,
    /// The outputs whose function the constants hold, also those on no net.
    held: BTreeSet<u32>,
    out: Propagated,
}

impl Prop<'_> {
    fn net_of_driver(&self, v: u32) -> Option<u32> {
        self.g
            .fanout
            .row(v as usize)
            .iter()
            .find_map(|a| match self.g.arcs.kind[a.0 as usize] {
                ArcKind::Net(n) => Some(n.0),
                _ => None,
            })
    }

    fn net_arc_into(&self, v: u32) -> Option<usize> {
        self.g
            .fanin
            .row(v as usize)
            .iter()
            .map(|a| a.0 as usize)
            .find(|&a| matches!(self.g.arcs.kind[a], ArcKind::Net(_)))
    }

    fn disable(&mut self, a: usize, net: bool) {
        if !self.g.arcs.disabled[a] {
            self.g.arcs.disabled[a] = true;
            self.g.prop_off.push(u32::try_from(a).unwrap_or(NONE));
            if net {
                self.out.net_arcs += 1;
            } else {
                self.out.cell_arcs += 1;
            }
        }
    }

    /// Queues the outputs of the cells that vertex `v` is an input of.
    fn wake(&mut self, v: u32) {
        let row: Vec<usize> = self
            .g
            .fanout
            .row(v as usize)
            .iter()
            .map(|a| a.0 as usize)
            .collect();
        for a in row {
            if matches!(self.g.arcs.kind[a], ArcKind::Cell(_)) && !self.g.arcs.cut[a] {
                let to = self.g.arcs.to[a];
                self.work.insert((self.g.vlevel[to as usize], to));
            }
        }
    }

    /// Makes net `n` a constant `b`: its net arcs go, its sinks take the value.
    fn settle_net(&mut self, n: u32, b: bool) {
        let ni = n as usize;
        self.g.nets.tie[ni] = true;
        self.g.nets.val[ni] = b;
        let d = self.g.nets.driver[ni];
        let arcs: Vec<usize> = if d == NONE {
            Vec::new()
        } else {
            self.g
                .fanout
                .row(d as usize)
                .iter()
                .map(|a| a.0 as usize)
                .filter(|&a| self.g.arcs.kind[a] == ArcKind::Net(NetIdx(n)))
                .collect()
        };
        for a in arcs {
            self.disable(a, true);
        }
        let sinks: Vec<u32> = self.g.nets.sinks.row(ni).to_vec();
        for s in sinks {
            if !self.seeded.contains(&s) {
                self.val.insert(s, b);
            }
            self.wake(s);
        }
    }

    /// Evaluates output vertex `v` under the values of its inputs.
    fn eval_output(&mut self, v: u32) {
        if self.seeded.contains(&v) {
            return;
        }
        let Some(i) = self.info.get(v as usize) else {
            return;
        };
        let Some(f) = i.cell.and_then(|c| self.lib.pin_func(c, i.pin)) else {
            return;
        };
        if f.n == 0 {
            return;
        }
        // The combinational arcs into `v`, with the library pin each starts at.
        let mut arcs: Vec<(usize, u16)> = Vec::new();
        for a in self.g.fanin.row(v as usize) {
            let ai = a.0 as usize;
            let ArcKind::Cell(m) = self.g.arcs.kind[ai] else {
                continue;
            };
            if self.g.arcs.cut[ai] {
                continue;
            }
            if let ArcModel::Lib(la) = &self.g.models[m as usize] {
                arcs.push((ai, self.lib.arcs[*la as usize].from_pin));
            }
        }
        let mut known: Known = [None; 6];
        for (k, &p) in known.iter_mut().zip(&f.vars[..usize::from(f.n)]) {
            *k = arcs
                .iter()
                .find(|&&(_, from)| from == p)
                .and_then(|&(ai, _)| self.val.get(&self.g.arcs.from[ai]).copied());
        }
        let (out, sens) = eval(&f, known);
        for (ai, from) in arcs {
            let var = f.vars[..usize::from(f.n)].iter().position(|&p| p == from);
            let off = out.is_some() || var.is_some_and(|i| known[i].is_some() || !sens[i]);
            if off {
                self.disable(ai, false);
            }
        }
        if out.is_some() {
            self.held.insert(v);
        }
        if let Some(b) = out
            && let Some(n) = self.net_of_driver(v)
            && !self.g.nets.tie[n as usize]
        {
            self.val.insert(v, b);
            self.out.nets += 1;
            self.settle_net(n, b);
        }
    }

    fn seed(&mut self, v: u32, b: bool) {
        if self.val.get(&v).is_some_and(|&o| o != b) {
            self.out.conflicts.push(v);
        }
        if let Some(n) = self.net_of_driver(v) {
            self.seeded.insert(v);
            self.val.insert(v, b);
            let held = self.g.nets.tie[n as usize];
            if !(held && self.g.nets.val[n as usize] == b) {
                self.out.nets += u32::from(!held);
                self.settle_net(n, b);
            }
        } else if self.net_arc_into(v).is_some()
            || self.val.contains_key(&v)
            || !self.g.fanout.row(v as usize).is_empty()
        {
            // A sink pin, also of a net tied in the design or with no driver (no net arc).
            self.seeded.insert(v);
            self.val.insert(v, b);
            self.out.sink_pins += 1;
            self.g.sink_const.push(v);
            if let Some(a) = self.net_arc_into(v) {
                self.disable(a, true);
            }
            self.wake(v);
        } else {
            self.out.unconnected.push(v);
        }
    }
}

/// Propagates the constants of the graph through its combinational cells and applies the case
/// analysis `seeds` (a value on a port or pin; of two seeds on a vertex the later wins).
///
/// Work is proportional to the cone of the constants: vertices are taken in level order from a
/// queue that holds only the outputs a new value reaches. The pass is serial, so the result
/// does not depend on the number of threads, and seeds are applied in vertex order whatever
/// order they come in. Values do not leave a sequential cell or enter its state. The vertices
/// that hold a constant go to `Graph::const_pins` and the arcs the pass disabled to
/// `Graph::prop_off`, both sized by the cone of the constants.
pub(crate) fn propagate(
    graph: &mut Graph,
    lib: &PackedLib,
    info: &[VInfo],
    seeds: &[(VertexId, bool)],
) -> Propagated {
    let mut p = Prop {
        g: graph,
        lib,
        info,
        val: BTreeMap::new(),
        seeded: BTreeSet::new(),
        work: BTreeSet::new(),
        held: BTreeSet::new(),
        out: Propagated::default(),
    };
    // The constants of the build: the sinks of a tied net take its value.
    for n in 0..p.g.nets.tie.len() {
        if p.g.nets.tie[n] {
            let b = p.g.nets.val[n];
            let d = p.g.nets.driver[n];
            if d != NONE {
                p.val.insert(d, b);
            }
            let sinks: Vec<u32> = p.g.nets.sinks.row(n).to_vec();
            for s in sinks {
                p.val.insert(s, b);
                p.wake(s);
            }
        }
    }
    // Of several values on a pin the last command wins.
    let last: BTreeMap<u32, bool> = seeds.iter().map(|&(v, b)| (v.0, b)).collect();
    for (v, b) in last {
        p.seed(v, b);
    }
    while let Some((_, v)) = p.work.pop_first() {
        p.eval_output(v);
    }
    p.g.derived = p.out.nets + p.out.sink_pins + p.out.cell_arcs + p.out.net_arcs > 0;
    p.g.sink_const.sort_unstable();
    p.g.sink_const.dedup();
    p.g.prop_off.sort_unstable();
    p.g.prop_off.dedup();
    let mut held: BTreeSet<u32> = std::mem::take(&mut p.held);
    held.extend(p.val.keys().copied());
    held.extend(p.seeded.iter().copied());
    held.extend(p.out.unconnected.iter().copied());
    p.g.const_pins = held.into_iter().collect();
    p.out.conflicts.sort_unstable();
    p.out.conflicts.dedup();
    p.out
}

/// Whether only constant nets reach each vertex: it is a sink of a constant net (tied, or
/// driven by a tie cell, whose arcs are disabled), a sink pin that case analysis gave a value,
/// or it has fan-in arcs and every one of them is a timed arc from such a vertex. Clock pins
/// and the arcs that start paths (clock to output, latch data to output) never count: they
/// launch. Vertices are visited level by level, so the start of a timed arc is computed first.
pub(crate) fn tied_vertices(graph: &Graph, clk: &ClockNet) -> Vec<bool> {
    let nv = graph.vertices();
    let mut tied = vec![false; nv];
    // The constant nets are the cone of the constants; found in parallel.
    for n in craft_kernel::compact(graph.nets.tie.len(), |n| graph.nets.tie[n]) {
        for &s in graph.nets.sinks.row(n as usize) {
            tied[s as usize] = true;
        }
    }
    for &s in &graph.sink_const {
        tied[s as usize] = true;
    }
    // A level reads only lower levels and each vertex writes its own flag, so a level runs in
    // parallel. Levels run in order, with their barrier between them.
    let tied: Vec<AtomicBool> = craft_kernel::map_range(nv, |v| AtomicBool::new(tied[v]));
    let flag = |v: usize| tied[v].load(Ordering::Relaxed);
    let step = |v: usize| {
        if flag(v) || clk.is_member(VertexId(u32::try_from(v).unwrap_or(NONE))) {
            return;
        }
        let mut any = false;
        let mut all = true;
        for &a in graph.fanin.row(v) {
            let ai = a.0 as usize;
            if matches!(graph.arcs.kind[ai], ArcKind::Check(_)) {
                continue;
            }
            any = true;
            let from = graph.arcs.from[ai] as usize;
            if graph.arcs.disabled[ai]
                || graph.arcs.cut[ai]
                || graph.vlevel[from] >= graph.vlevel[v]
                || !flag(from)
            {
                all = false;
            }
        }
        tied[v].store(any && all, Ordering::Relaxed);
    };
    for l in 0..graph.levels() {
        let verts = graph.level_verts(l);
        if verts.len() < craft_kernel::GRAIN {
            for &v in &verts {
                step(v as usize);
            }
        } else {
            let _: Vec<()> = craft_kernel::map_range(verts.len(), |i| step(verts[i] as usize));
        }
    }
    // A vertex of the clock network is never tied.
    craft_kernel::map_range(nv, |v| {
        flag(v) && !clk.is_member(VertexId(u32::try_from(v).unwrap_or(NONE)))
    })
}

/// Whether only constant nets reach vertex `v`, from the flags of the vertices before it: the
/// rule of [`tied_vertices`] for one vertex. `base` is whether `v` is a sink of a tied net or a
/// tie cell output. A vertex of the clock network is never tied. `tied` is read only at the
/// start of an arc of a lower level, so a pass in level order gives the same flags as the full
/// function.
pub(crate) fn tied_at(
    graph: &Graph,
    clk: &ClockNet,
    tied: &crate::cons::clocks::BitSet,
    v: u32,
    base: bool,
) -> bool {
    if clk.is_member(VertexId(v)) {
        return false;
    }
    if base {
        return true;
    }
    let mut any = false;
    let mut all = true;
    for &a in graph.fanin.row(v as usize) {
        let ai = a.0 as usize;
        if matches!(graph.arcs.kind[ai], ArcKind::Check(_)) {
            continue;
        }
        any = true;
        let from = graph.arcs.from[ai];
        if graph.arcs.disabled[ai]
            || graph.arcs.cut[ai]
            || graph.vlevel[from as usize] >= graph.vlevel[v as usize]
            || !tied.contains(VertexId(from))
        {
            all = false;
        }
    }
    any && all
}
