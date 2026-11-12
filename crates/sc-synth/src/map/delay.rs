//! Time inside the mapper: integer femtoseconds, the delay of a match ([`MatchDelay`]) and the
//! times of a module's cut points ([`ModuleTimes`]).
//!
//! Every arrival, required time and delay of the mapper is an [`Fs`], an `i64` count of
//! femtoseconds. A library delay (`f64` ps) is rounded once per table entry and a provider time
//! once at the entry, both half to even ([`fs_of_ps`]). An infinite required time is
//! [`FS_INF`]; additions saturate and [`sub`] keeps [`FS_INF`]. Then `a + d <= r` and `r - d`
//! are exact, so the incumbent of a node always meets the required time computed from it.
//!
//! The default model [`CellLine`] is the gain-based line of the cell the cover places: for each
//! input pin, `d = p + g*h_t` of the cell's fitted plane at the reference slew of its library
//! and the target stage gain `h_t`, the larger of rise and fall (Sutherland, Sproull and
//! Harris, *Logical Effort*, 1999). It ignores the load in [`MatchDelay::pin_delay`]. Its
//! fanout term gives a candidate whose node load `C` exceeds `h_t` times the largest input
//! capacitance `C_in` of its cell the delay of an ideal buffer tree: `n` stages of the reference
//! buffer at `h_t`, with `n` from [`sc_db::library::ideal_tree_stages`] (the function of the
//! timer's gain mode) (Rezvani and Pedram, 2003).

use std::collections::BTreeMap;

use sc_bit::Lit;
use sc_core::id::LibCellId;
use sc_db::LibSet;
use sc_db::library::{PinDirection, PinUse, ideal_tree_stages};

use super::cover::CoverTiming;
use crate::matchlib::{
    MatchLib,
    delay::{arc_delays_ps, pin_delays_ps},
};
use crate::timing::{NetShape, WireModel};

/// A time or delay in femtoseconds.
pub type Fs = i64;

/// The infinite required time: no constraint.
pub const FS_INF: Fs = i64::MAX;

/// `ps` in femtoseconds, rounded half to even, saturating; `None` for a value that is not a
/// number.
#[must_use]
#[allow(
    clippy::cast_possible_truncation,
    reason = "the value is clamped to the i64 range first"
)]
pub fn fs_of_ps(ps: f64) -> Option<Fs> {
    if ps.is_nan() {
        return None;
    }
    let x = (ps * 1000.0).round_ties_even();
    // `as` saturates at the bounds and maps the infinities to them.
    Some(x as i64)
}

/// `ps` in femtoseconds as a number, rounded half to even like [`fs_of_ps`]; `None` for a value
/// that is not a number.
fn fs_f64(ps: f64) -> Option<f64> {
    (!ps.is_nan()).then(|| (ps * 1000.0).round_ties_even())
}

/// `a + d`, saturating; an infinite `a` stays infinite.
#[must_use]
pub fn add(a: Fs, d: Fs) -> Fs {
    if a == FS_INF {
        FS_INF
    } else {
        a.saturating_add(d)
    }
}

/// `r - d`, saturating; an infinite `r` stays infinite.
#[must_use]
pub fn sub(r: Fs, d: Fs) -> Fs {
    if r == FS_INF {
        FS_INF
    } else {
        r.saturating_sub(d)
    }
}

/// The delay of a match (extension point E1 of the design page "Mapping with timing").
pub trait MatchDelay: Send + Sync {
    /// The name of the model, for records.
    fn name(&self) -> &str;

    /// The delay from input pin `pin` (index in `Master::pins`) of `cell` to its output, at the
    /// load `load_ff` of its node; `None` when the model has no usable delay for the arc, which
    /// makes the cell no candidate.
    fn pin_delay(&self, cell: LibCellId, pin: u16, load_ff: f64) -> Option<Fs>;

    /// The delay from input pin `from` of `cell` to its output pin `to` (indices in
    /// `Master::pins`) at the load `load_ff` of its node: the arc of a cell with several
    /// outputs. `None` when the model has no usable delay for the pair. The default is the
    /// delay of the input pin whatever the output, which is the larger one for a model that
    /// keeps one delay per input pin.
    fn arc_delay(&self, cell: LibCellId, from: u16, to: u16, load_ff: f64) -> Option<Fs> {
        let _ = to;
        self.pin_delay(cell, from, load_ff)
    }

    /// The delay of the fanout of a candidate whose root cell is `cell` at the node load
    /// `load_ff`.
    fn fanout_delay(&self, load_ff: f64, cell: LibCellId) -> Fs;

    /// The reference input capacitance `C_ref` in fF: the load of one logic sink.
    fn c_ref_ff(&self) -> f64;
}

/// The delay of one pin or arc between the load 0 and the target gain, in fs: the line that a
/// load-aware model reads at the load of the net (see [`CellLine::load_aware`]).
#[derive(Clone, Copy, Debug, PartialEq)]
struct Span {
    /// The delay at load 0.
    d0: f64,
    /// The delay at the target gain.
    dg: f64,
    /// The input capacitance of the pin in fF.
    cap: f64,
}

impl Span {
    /// The delay at load `load_ff`: linear between load 0 and the target gain `gain` times the
    /// pin capacitance, held at the target gain above it (the fanout term prices what lies
    /// beyond). A pin without capacitance has no gain: its delay is the one at the target
    /// gain.
    fn at(self, load_ff: f64, gain: f64) -> Fs {
        let h = if self.cap > 0.0 {
            (load_ff / self.cap).clamp(0.0, gain)
        } else {
            gain
        };
        let d = self.d0 + (self.dg - self.d0) * (h / gain);
        // `as` saturates; the value is a finite number of femtoseconds.
        #[allow(clippy::cast_possible_truncation, reason = "saturating, finite")]
        let out = d.round_ties_even() as Fs;
        out
    }
}

/// The default [`MatchDelay`]: the own-cell line at the target gain. See the module
/// documentation.
#[derive(Clone, Debug)]
pub struct CellLine {
    gain: f64,
    fanout_term: bool,
    c_ref: f64,
    /// Per cell: the delay of each pin by index in `Master::pins`, and the largest input pin
    /// capacitance.
    cells: BTreeMap<LibCellId, (Vec<Option<Fs>>, f64)>,
    /// Per (cell, input pin, output pin) of a cell with several outputs: the delay of the arc.
    arcs: BTreeMap<(LibCellId, u16, u16), Fs>,
    /// One stage of the reference buffer at the target gain.
    stage: Fs,
    /// With [`CellLine::load_aware`]: per cell, the span of each pin by index in
    /// `Master::pins`, and the span of each arc of a cell with several outputs.
    spans: Option<Spans>,
}

/// The spans of a load-aware [`CellLine`].
#[derive(Clone, Debug, Default)]
struct Spans {
    pins: BTreeMap<LibCellId, Vec<Option<Span>>>,
    arcs: BTreeMap<(LibCellId, u16, u16), Span>,
}

impl CellLine {
    /// The model for the cells of `lib` at target gain `gain` (above 1), with the fanout term
    /// when `fanout_term`.
    ///
    /// `C_ref` is the smallest input pin capacitance of the smallest usable 2-input AND cell
    /// (any phase), else of the inverter. The reference buffer is the smallest usable buffer;
    /// a library without one gets two inverters per stage.
    #[must_use]
    pub fn new(libs: &LibSet, lib: &MatchLib, gain: f64, fanout_term: bool) -> CellLine {
        let mut cells = BTreeMap::new();
        let (inv, _) = lib.inverter();
        for cell in lib.comb_cells().chain(std::iter::once(inv)) {
            let m = libs.master(cell);
            let library = &libs.libs[libs.lib_of(cell).0].library;
            let d: Vec<Option<Fs>> = pin_delays_ps(library, m, gain)
                .into_iter()
                .map(|d| d.and_then(fs_of_ps))
                .collect();
            let cin = m
                .pins
                .iter()
                .filter(|p| p.direction == PinDirection::Input && p.use_ == PinUse::Signal)
                .map(|p| p.cap_ff)
                .fold(0.0, f64::max);
            cells.insert(cell, (d, cin));
        }
        // The cells with several outputs: the delay of each arc at the same gain, and the input
        // capacitance for the fanout term. They have no per-pin line.
        let mut arcs = BTreeMap::new();
        for mc in lib.multi_cells() {
            let m = libs.master(mc.cell);
            let library = &libs.libs[libs.lib_of(mc.cell).0].library;
            for a in arc_delays_ps(library, m, gain) {
                if let Some(d) = fs_of_ps(a.ps) {
                    arcs.insert((mc.cell, a.from, a.to), d);
                }
            }
            let cin = m
                .pins
                .iter()
                .filter(|p| p.direction == PinDirection::Input && p.use_ == PinUse::Signal)
                .map(|p| p.cap_ff)
                .fold(0.0, f64::max);
            cells.entry(mc.cell).or_insert((Vec::new(), cin));
        }
        let min_cap = |c: LibCellId| {
            libs.master(c)
                .pins
                .iter()
                .filter(|p| p.direction == PinDirection::Input && p.use_ == PinUse::Signal)
                .map(|p| p.cap_ff)
                .fold(f64::INFINITY, f64::min)
        };
        let c_ref = lib
            .smallest(0b1000, 2)
            .map_or_else(|| min_cap(inv), |(c, _)| min_cap(c));
        let c_ref = if c_ref.is_finite() { c_ref } else { 0.0 };
        // Every usable buffer is a combinational cell of the classes, so it is in `cells`.
        let slowest = |c: LibCellId| {
            cells.get(&c).map_or(0, |(d, _): &(Vec<Option<Fs>>, f64)| {
                d.iter().flatten().copied().max().unwrap_or(0)
            })
        };
        // The NPN class of a buffer holds the inverters too: the smallest cell of the class
        // whose own function is the buffer, without a negation.
        let buffer = lib
            .matches(0b10, 1)
            .into_iter()
            .find(|m| !m.out_neg && m.in_neg == 0);
        let stage = match buffer {
            Some(b) => slowest(b.cell),
            None => add(slowest(inv), slowest(inv)),
        };
        CellLine {
            gain,
            fanout_term,
            c_ref,
            cells,
            arcs,
            stage,
            spans: None,
        }
    }

    /// The same model reading each arc at the load it is asked for instead of at the target
    /// gain: the delay of a pin is the line between its delay at load 0 and at the target gain
    /// `h_t` times the pin capacitance (the gain `h = C / C_in` of logical effort, Sutherland,
    /// Sproull and Harris, 1999), and the delay at a larger load is the one at `h_t`, because
    /// the fanout term prices the buffer tree above it. At `C = h_t * C_in` it is the delay of
    /// the model without loads, and below it is smaller. The ends are the values of
    /// [`pin_delays_ps`] and [`arc_delays_ps`] at gain 0 and at `h_t`, so a table-only arc
    /// and a fitted arc are read the same way.
    #[must_use]
    pub fn load_aware(mut self, libs: &LibSet, lib: &MatchLib) -> CellLine {
        let mut spans = Spans::default();
        let (inv, _) = lib.inverter();
        let comb: Vec<LibCellId> = lib.comb_cells().chain(std::iter::once(inv)).collect();
        for cell in comb {
            let m = libs.master(cell);
            let library = &libs.libs[libs.lib_of(cell).0].library;
            let at = |g: f64| pin_delays_ps(library, m, g);
            let (lo, hi) = (at(0.0), at(self.gain));
            let line = lo
                .iter()
                .zip(&hi)
                .zip(&m.pins)
                .map(|((a, b), p)| {
                    Some(Span {
                        d0: fs_f64((*a)?)?,
                        dg: fs_f64((*b)?)?,
                        cap: p.cap_ff,
                    })
                })
                .collect();
            spans.pins.insert(cell, line);
        }
        for mc in lib.multi_cells() {
            let m = libs.master(mc.cell);
            let library = &libs.libs[libs.lib_of(mc.cell).0].library;
            let lo = arc_delays_ps(library, m, 0.0);
            for hi in arc_delays_ps(library, m, self.gain) {
                let a = lo.iter().find(|x| (x.from, x.to) == (hi.from, hi.to));
                let cap = m.pins.get(usize::from(hi.from)).map_or(0.0, |p| p.cap_ff);
                if let (Some(a), Some(b)) = (a.and_then(|x| fs_f64(x.ps)), fs_f64(hi.ps)) {
                    spans
                        .arcs
                        .insert((mc.cell, hi.from, hi.to), Span { d0: a, dg: b, cap });
                }
            }
        }
        self.spans = Some(spans);
        self
    }

    /// One stage of the reference buffer at the target gain.
    #[must_use]
    pub fn stage(&self) -> Fs {
        self.stage
    }
}

impl MatchDelay for CellLine {
    fn name(&self) -> &'static str {
        "cell_line"
    }

    fn pin_delay(&self, cell: LibCellId, pin: u16, load_ff: f64) -> Option<Fs> {
        if let Some(sp) = &self.spans {
            return sp
                .pins
                .get(&cell)
                .and_then(|v| v.get(usize::from(pin)).copied().flatten())
                .map(|s| s.at(load_ff, self.gain));
        }
        self.cells
            .get(&cell)
            .and_then(|(d, _)| d.get(usize::from(pin)).copied().flatten())
    }

    fn arc_delay(&self, cell: LibCellId, from: u16, to: u16, load_ff: f64) -> Option<Fs> {
        // Only a cell with several outputs has arcs; the line does not read the load unless
        // the model is load aware.
        if let Some(sp) = &self.spans {
            return sp
                .arcs
                .get(&(cell, from, to))
                .map(|s| s.at(load_ff, self.gain));
        }
        self.arcs.get(&(cell, from, to)).copied()
    }

    fn fanout_delay(&self, load_ff: f64, cell: LibCellId) -> Fs {
        if !self.fanout_term {
            return 0;
        }
        let cin = self.cells.get(&cell).map_or(0.0, |c| c.1);
        if cin <= 0.0 {
            return 0;
        }
        let n = ideal_tree_stages(load_ff / cin, self.gain);
        self.stage.saturating_mul(i64::from(n))
    }

    fn c_ref_ff(&self) -> f64 {
        self.c_ref
    }
}

/// The sinks of a node for its structural load: the fanins of logic nodes, each one `C_ref`,
/// and the cut-point sinks of the demands with their own capacitance.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub(crate) struct Sinks {
    /// The fanins of logic nodes that read the node.
    pub(crate) logic: u32,
    /// The demands of the node.
    pub(crate) points: u32,
    /// The capacitance of the sinks of those demands in fF.
    pub(crate) cap_ff: f64,
}

/// The sinks of each node by local index (`loc` of a node ID): `logic` gives the fanins of
/// logic nodes, and each demand adds its sink with the capacitance of `caps` at its position
/// (`None`: every demand is one `c_ref`).
pub(crate) fn sinks_of(
    logic: &[u32],
    demands: &[Lit],
    caps: Option<&[f64]>,
    c_ref: f64,
    loc: impl Fn(u32) -> Option<usize>,
) -> Vec<Sinks> {
    let mut out: Vec<Sinks> = logic
        .iter()
        .map(|&l| Sinks {
            logic: l,
            ..Sinks::default()
        })
        .collect();
    for (i, d) in demands.iter().enumerate() {
        if let Some(x) = loc(d.node().raw()).and_then(|x| out.get_mut(x)) {
            x.points += 1;
            x.cap_ff += caps.and_then(|c| c.get(i)).copied().unwrap_or(c_ref);
        }
    }
    out
}

/// The number of sinks of a node and the capacitance of their pins in fF: `C_ref` per logic
/// fanin plus the capacitance of the cut-point sinks; a node without sinks is one `C_ref`.
pub(crate) fn sink_pins(s: Sinks, c_ref: f64) -> (u32, f64) {
    match s.logic.saturating_add(s.points) {
        0 => (1, c_ref),
        n => (n, f64::from(s.logic) * c_ref + s.cap_ff),
    }
}

/// The structural load of a node with the sinks `s` in fF and the delay its wire adds: `C_ref`
/// per logic fanin plus the capacitance of its cut-point sinks, plus the capacitance of the
/// wire model for that shape; the wire adds the lumped delay `R * (C_wire / 2 + C_pins)`,
/// rounded to fs. A node without sinks is one `C_ref`. One function for the cut ranking and
/// the cover, so their arrivals agree.
#[must_use]
pub(crate) fn node_load(s: Sinks, c_ref: f64, wire: &dyn WireModel) -> (f64, Fs) {
    let (sinks, pin_cap) = sink_pins(s, c_ref);
    // A node the buffered-net model selects has its load and its worst hop.
    if let Some(m) = wire.buffered()
        && let Some((load, hop)) = crate::timing::buffered_load(m, sinks, pin_cap)
    {
        return (load, fs_of_ps(hop).unwrap_or(0).max(0));
    }
    let shape = NetShape {
        sinks,
        pin_cap_ff: pin_cap,
    };
    match wire.net(&shape) {
        Some(w) => {
            // kOhm times fF is ps.
            let d = w.res_kohm * (w.cap_ff / 2.0 + pin_cap);
            (pin_cap + w.cap_ff, fs_of_ps(d).unwrap_or(0).max(0))
        }
        None => (pin_cap, 0),
    }
}

/// The loads of the nets of a module estimated from a cover: for each node, the load in fF on
/// the net of each phase (the node, its complement), the sum of the input capacitances of the
/// pins of the cells that read the phase and of the sinks of its demands. A phase that no cell
/// of the cover reads has no estimate (0). Ascending by node.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Loads {
    nodes: Vec<(u32, [f64; 2])>,
}

impl Loads {
    /// The loads from the sinks `sinks`: (literal, capacitance in fF) in any order; the
    /// capacitances of one literal add up. A literal of the constant node is left out.
    #[must_use]
    pub fn from_sinks(sinks: impl IntoIterator<Item = (Lit, f64)>) -> Loads {
        let mut by: BTreeMap<u32, [f64; 2]> = BTreeMap::new();
        for (l, c) in sinks {
            if l.node().raw() == 0 {
                continue;
            }
            by.entry(l.node().raw()).or_default()[usize::from(l.is_compl())] += c;
        }
        Loads {
            nodes: by.into_iter().collect(),
        }
    }

    /// The load of each phase of node `raw`, 0 for a phase without an estimate; `None` for a
    /// node no cell reads.
    #[must_use]
    pub fn of(&self, raw: u32) -> Option<[f64; 2]> {
        self.nodes
            .binary_search_by_key(&raw, |e| e.0)
            .ok()
            .map(|i| self.nodes[i].1)
    }
}

/// The times of the cut points of one module, in femtoseconds, as the provider gave them,
/// collapsed over scenarios (the latest arrival and the earliest required time per cut point).
#[derive(Clone, Debug, Default, PartialEq)]
pub struct ModuleTimes {
    /// The arrival at each input literal, ascending by literal. A source without an entry
    /// arrives at 0.
    pub inputs: Vec<(Lit, Fs)>,
    /// The required time of each output literal, ascending by literal. An output without an
    /// entry is unconstrained.
    pub outputs: Vec<(Lit, Fs)>,
    /// The cut points whose arrival was missing (NaN) and taken as 0.
    pub missing: u32,
    /// The load in fF of the sinks of each output literal outside the module (output ports
    /// with their `set_load`, the pins behind instance inputs), ascending by literal: the
    /// largest over the scenarios. An output without an entry has its port and instance sinks
    /// priced at `C_ref` each.
    pub loads: Vec<(Lit, f64)>,
}

impl ModuleTimes {
    /// The times of `b` (ps, scenario by scenario) in femtoseconds: per cut point the latest
    /// arrival and the earliest required time over the scenarios. A missing arrival is 0 and
    /// counted; an infinite required time is no entry.
    #[must_use]
    pub fn from_bounds(b: &crate::timing::Bounds) -> ModuleTimes {
        let s = b.scenarios.max(1);
        let mut missing = 0;
        let mut inputs = Vec::with_capacity(b.inputs.len());
        for (i, &l) in b.inputs.iter().enumerate() {
            let vals = b.arrival.get(i * s..(i + 1) * s).unwrap_or(&[]);
            let a = vals.iter().filter_map(|&v| fs_of_ps(v)).max();
            if a.is_none() {
                missing += 1;
            }
            inputs.push((l, a.unwrap_or(0)));
        }
        let mut outputs = Vec::with_capacity(b.outputs.len());
        let mut loads = Vec::with_capacity(b.outputs.len());
        for (i, &l) in b.outputs.iter().enumerate() {
            let vals = b.required.get(i * s..(i + 1) * s).unwrap_or(&[]);
            if let Some(r) = vals.iter().filter_map(|&v| fs_of_ps(v)).min()
                && r != FS_INF
            {
                outputs.push((l, r));
            }
            let caps = b.load.get(i * s..(i + 1) * s).unwrap_or(&[]);
            if let Some(c) = caps
                .iter()
                .copied()
                .filter(|c| c.is_finite())
                .reduce(f64::max)
            {
                loads.push((l, c));
            }
        }
        inputs.sort_by_key(|e| e.0.raw());
        outputs.sort_by_key(|e| e.0.raw());
        loads.sort_by_key(|e| e.0.raw());
        // A literal with copies of its gate has a row for each copy: the largest load, and the
        // least required time (the bounds hold it on every row already).
        outputs.dedup_by(|b, a| {
            a.0 == b.0 && {
                a.1 = a.1.min(b.1);
                true
            }
        });
        loads.dedup_by(|b, a| {
            a.0 == b.0 && {
                a.1 = a.1.max(b.1);
                true
            }
        });
        ModuleTimes {
            inputs,
            outputs,
            missing,
            loads,
        }
    }

    /// The times for a new cover of the module, after the timer judged this one. `trial` is
    /// the arrival of the timer at the inputs of the module (a list by literal, from
    /// [`ModuleTimes::from_bounds`] of the trial netlist). An input takes the arrival of the
    /// timer where that is later. An output whose arrival in `timing` plus its slack under
    /// the timer (`slack`, by literal, in femtoseconds) is earlier than its required time
    /// takes that time. The timer slack is the slack of the arrival of the model, so the new
    /// time holds the timer, not the model, to the period. The slack contains the lateness of
    /// the inputs (the timer sees upstream logic later than the times the cover assumed), and
    /// that lateness is now in the arrival of the inputs: the output time is moved later by
    /// the largest of it, so that a path through several modules is charged for each stretch
    /// once, in the module that has it, and not by every module after it. An output with no
    /// slack or no arrival keeps its time; a time is never moved later than the one it had, so
    /// slack that the timer sees is not spent by this step. A module that the netlist has
    /// several copies of is timed in its first copy, as the times of the provider are.
    #[must_use]
    pub fn calibrated(
        &self,
        timing: &CoverTiming,
        slack: &[(Lit, Fs)],
        trial: &[(Lit, Fs)],
    ) -> ModuleTimes {
        // Sorted by literal, so a module costs its demands and outputs, not their product.
        let sorted = |v: &[(Lit, Fs)]| {
            let mut v = v.to_vec();
            v.sort_by_key(|e| e.0.raw());
            v
        };
        let find = |v: &[(Lit, Fs)], l: Lit| {
            v.binary_search_by_key(&l.raw(), |e| e.0.raw())
                .ok()
                .map(|i| v[i].1)
        };
        let (arrival, slack, trial) = (sorted(&timing.arrival), sorted(slack), sorted(trial));
        let mut out = self.clone();
        let mut drift: Fs = 0;
        for (l, a) in &mut out.inputs {
            if let Some(t) = find(&trial, *l)
                && t != FS_INF
                && t > *a
            {
                drift = drift.max(t - *a);
                *a = t;
            }
        }
        for (l, req) in &mut out.outputs {
            let (Some(arr), Some(s)) = (find(&arrival, *l), find(&slack, *l)) else {
                continue;
            };
            if s != FS_INF && arr != FS_INF {
                *req = (*req).min(add(add(arr, s), drift));
            }
        }
        out
    }

    /// The load of the sinks of output literal `l` outside the module, if given.
    #[must_use]
    pub fn load(&self, l: Lit) -> Option<f64> {
        self.loads
            .binary_search_by_key(&l.raw(), |e| e.0.raw())
            .ok()
            .map(|i| self.loads[i].1)
    }

    /// The arrival of input literal `l`, if given.
    #[must_use]
    pub fn arrival(&self, l: Lit) -> Option<Fs> {
        self.inputs
            .binary_search_by_key(&l.raw(), |e| e.0.raw())
            .ok()
            .map(|i| self.inputs[i].1)
    }

    /// The required time of output literal `l`, [`FS_INF`] without an entry.
    #[must_use]
    pub fn required(&self, l: Lit) -> Fs {
        self.outputs
            .binary_search_by_key(&l.raw(), |e| e.0.raw())
            .map_or(FS_INF, |i| self.outputs[i].1)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn picoseconds_round_half_to_even() {
        assert_eq!(fs_of_ps(1.0), Some(1000));
        assert_eq!(fs_of_ps(0.0005), Some(0));
        assert_eq!(fs_of_ps(0.0015), Some(2));
        assert_eq!(fs_of_ps(0.0025), Some(2));
        assert_eq!(fs_of_ps(-0.0015), Some(-2));
        assert_eq!(fs_of_ps(f64::NAN), None);
        assert_eq!(fs_of_ps(f64::INFINITY), Some(FS_INF));
    }

    #[test]
    fn the_load_of_an_output_is_its_largest_over_the_scenarios() {
        let (a, b, c) = (Lit::from_raw(10), Lit::from_raw(4), Lit::from_raw(6));
        let bounds = crate::timing::Bounds {
            scenarios: 2,
            inputs: Vec::new(),
            arrival: Vec::new(),
            outputs: vec![a, b, c],
            required: vec![1.0; 6],
            load: vec![3.0, 5.0, f64::NAN, 2.0, f64::NAN, f64::NAN],
            drives: Vec::new(),
        };
        let t = ModuleTimes::from_bounds(&bounds);
        assert_eq!(t.loads, vec![(b, 2.0), (a, 5.0)]);
        assert_eq!(t.load(a), Some(5.0));
        assert_eq!(t.load(c), None);
    }

    #[test]
    fn infinite_times_stay_infinite() {
        assert_eq!(add(FS_INF, 5), FS_INF);
        assert_eq!(sub(FS_INF, 5), FS_INF);
        assert_eq!(sub(10, 3), 7);
        assert_eq!(add(i64::MAX - 1, 5), FS_INF);
        // Required times invert arrivals exactly.
        for (a, d) in [(123_456, 789), (0, 1), (-5, 7)] {
            assert_eq!(sub(add(a, d), d), a);
        }
    }

    #[test]
    fn a_node_the_buffered_model_selects_takes_its_load_and_hop() {
        use crate::timing::{BufferedWire, FromSinks, NoWire};
        let wire = BufferedWire::new(Box::new(NoWire), std::sync::Arc::new(FromSinks(4)));
        let sinks = |logic, points| Sinks {
            logic,
            points,
            cap_ff: f64::from(points) * 2.0,
        };
        // Not selected: the structural load (C_ref 3 per logic fanin, 2 per demand).
        assert_eq!(node_load(sinks(2, 1), 3.0, &wire), (8.0, 0));
        // Selected, in logic fanins, demands or both: the larger edge of the load and the hop
        // of 2 ps, in femtoseconds.
        for (l, p) in [(4, 0), (0, 4), (2, 2)] {
            assert_eq!(node_load(sinks(l, p), 3.0, &wire), (6.0, 2000), "{l} {p}");
        }
        // Without the model the same node keeps its structural load.
        assert_eq!(node_load(sinks(4, 0), 3.0, &NoWire), (12.0, 0));
    }

    #[test]
    fn the_timer_slack_tightens_an_output_and_never_loosens_it() {
        let (late, spent, free, unknown) = (
            Lit::from_raw(2),
            Lit::from_raw(4),
            Lit::from_raw(6),
            Lit::from_raw(8),
        );
        let times = ModuleTimes {
            inputs: vec![(Lit::from_raw(0), 7)],
            outputs: vec![(late, 1000), (spent, 1000), (free, 1000)],
            missing: 0,
            loads: vec![(late, 1.5)],
        };
        let timing = CoverTiming {
            arrival: vec![(late, 990), (spent, 900), (free, 800), (unknown, 100)],
            required: Vec::new(),
            relaxed: 0,
            latest_miss: (0, 0),
            worst: Vec::new(),
        };
        // late: the timer is 30 fs late (slack -30), so the cover may only reach 960;
        // spent: 150 fs of real slack, the time stays 1000; free: unconstrained; unknown: no required time.
        let slack = [(late, -30), (spent, 150), (free, FS_INF), (unknown, -5)];
        let cal = times.calibrated(&timing, &slack, &[]);
        assert_eq!(cal.outputs, vec![(late, 960), (spent, 1000), (free, 1000)]);
        assert_eq!(cal.inputs, times.inputs);
        assert_eq!(cal.loads, times.loads);
        // Positive slack tightens too when the timer is later than the model: arrival 800 plus
        // slack 100 is 900, earlier than the required time 1000.
        let more = [(late, 500), (spent, 150), (free, 100), (unknown, 0)];
        let cal = times.calibrated(&timing, &more, &[]);
        assert_eq!(cal.outputs, vec![(late, 1000), (spent, 1000), (free, 900)]);
        // A literal the cover does not time keeps its time.
        let none = CoverTiming {
            arrival: Vec::new(),
            ..timing
        };
        assert_eq!(times.calibrated(&none, &slack, &[]), times);
    }

    #[test]
    fn the_drift_of_the_inputs_is_taken_as_an_arrival_and_not_charged_to_the_outputs() {
        let (i, j, o, p) = (
            Lit::from_raw(2),
            Lit::from_raw(4),
            Lit::from_raw(6),
            Lit::from_raw(8),
        );
        let times = ModuleTimes {
            inputs: vec![(i, 100), (j, 300)],
            outputs: vec![(o, 2000), (p, 2000)],
            missing: 0,
            loads: Vec::new(),
        };
        let timing = CoverTiming {
            arrival: vec![(o, 1000), (p, 1000)],
            required: Vec::new(),
            relaxed: 0,
            latest_miss: (0, 0),
            worst: Vec::new(),
        };
        // The timer sees input i 500 later than the cover assumed and input j 50 earlier. The
        // timer slack of o is 300 and that of p 900. Without the drift o would be held to
        // 1000 + 300; the drift is upstream of the module (it is in the new arrival of i), so
        // it is not charged to the outputs again: 1000 + 300 + 500. p keeps its time.
        let slack = [(o, 300), (p, 1500)];
        let trial = [(i, 600), (j, 250)];
        let cal = times.calibrated(&timing, &slack, &trial);
        assert_eq!(cal.outputs, vec![(o, 1800), (p, 2000)]);
        // An arrival is only moved later: j stays at 300.
        assert_eq!(cal.inputs, vec![(i, 600), (j, 300)]);
        // No drift (the timer is earlier everywhere): the outputs are held as without trial.
        let early = [(i, 50), (j, 250)];
        let cal = times.calibrated(&timing, &slack, &early);
        assert_eq!(cal.outputs, vec![(o, 1300), (p, 2000)]);
        assert_eq!(cal.inputs, times.inputs);
    }
}
