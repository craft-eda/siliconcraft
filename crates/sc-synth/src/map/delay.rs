//! Time inside the mapper: integer femtoseconds, the delay of a match ([`MatchDelay`]) and the
//! times of a module's cut points ([`ModuleTimes`]).
//!
//! Every arrival, required time and delay of the mapper is an [`Fs`], an `i64` count of
//! femtoseconds. A library delay (`f64` ps) is rounded once per table entry and a time of the timer view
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
//!
//! With [`CellGain::Load`] the line reads the load ([`CellLine::priced_at`]). Sizing brings a
//! stage down to the target gain, and no further: a cell of the smallest size on a net with one
//! small sink runs below the target and cannot be made smaller, and a family whose largest cell
//! is too small for a load runs above it. So a pin is priced at `p + g*h` with
//! `h = C / C_in` held between 1 and `h_t` while the largest cell of the sizing family of the
//! cell ([`sc_buffer::Sizes`], the family of the timer's gain mode) reaches `h_t` at `C`. Above
//! that the price is the one of the timer that judges the cover. Without the fanout term (a
//! placed design, whose nets have their buffers) the largest cell drives the load itself, which
//! adds its effort above `h_t`. With the fanout term the judge is the timer's gain mode, which
//! has no driver above the reach of its family: the largest cell is the root of the ideal buffer
//! tree at `h_t`, and the stages of the tree are added; the fanout term itself is then 0,
//! because the pin delay carries it. The lower bound of 1 says that a stage on a late path
//! drives at least its own input capacitance: its sinks are sized with it.

use std::collections::BTreeMap;

use sc_bit::Lit;
use sc_core::id::LibCellId;
use sc_db::LibSet;
use sc_db::library::{PinDirection, PinUse, ideal_tree_stages};

use crate::matchlib::{
    MatchLib,
    delay::{arc_delay_at_load_ps, arc_delays_ps, pin_delays_ps},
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

    /// A test fault of the delay cover: the wiring the required times were made over is not
    /// kept, so the identity is always the incumbent wiring of a cell with several outputs.
    /// `false` in every flow.
    fn identity_incumbent(&self) -> bool {
        false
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
    /// The lines that read the load ([`CellGain::Load`]), `None` for [`CellGain::Target`].
    load: Option<LoadLines>,
    /// The test fault of [`MatchDelay::identity_incumbent`].
    identity_incumbent: bool,
}

/// The gain a [`CellLine`] prices a cell at (knob `map.cell_gain`).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum CellGain {
    /// Every cell at the target gain, whatever its load.
    Target,
    /// The gain the load of the node gives, between 1 and the target gain, and the largest
    /// cell of the sizing family above it (module documentation).
    Load,
}

impl CellGain {
    /// The mode named `value` (`target` or `load`); any other value is [`CellGain::Target`],
    /// which the knob type refuses before.
    #[must_use]
    pub fn of_knob(value: &str) -> CellGain {
        if value == "load" {
            CellGain::Load
        } else {
            CellGain::Target
        }
    }
}

/// The line `p + g*h` of one arc in ps, with `h` the load over `cin_ff`.
#[derive(Clone, Copy, Debug, PartialEq)]
struct ArcLine {
    p_ps: f64,
    g_ps: f64,
    cin_ff: f64,
}

/// What [`CellGain::Load`] reads: the line of every arc and the largest cell of each family.
/// Sized by the usable cells of the library.
#[derive(Clone, Debug, Default)]
struct LoadLines {
    /// Per cell: the line of each input pin by index in `Master::pins`.
    pins: BTreeMap<LibCellId, Vec<Option<ArcLine>>>,
    /// Per (cell, input pin, output pin) of a cell with several outputs: the line of the arc.
    arcs: BTreeMap<(LibCellId, u16, u16), ArcLine>,
    /// The usable cell of the sizing family of each cell with the largest area, the last in
    /// (area, `LibCellId`) order; a cell without a larger one is absent.
    largest: BTreeMap<LibCellId, LibCellId>,
}

/// The line through the delays `at` (at gain `gain`) and `next` (at `gain + 1`) of an arc whose
/// gain is the load over `cin_ff`; `None` for an arc with no input capacitance.
fn arc_line(at: f64, next: f64, gain: f64, cin_ff: f64) -> Option<ArcLine> {
    let g_ps = next - at;
    (cin_ff > 0.0 && at.is_finite() && g_ps.is_finite() && g_ps >= 0.0).then_some(ArcLine {
        p_ps: at - g_ps * gain,
        g_ps,
        cin_ff,
    })
}

impl LoadLines {
    fn new(libs: &LibSet, lib: &MatchLib, gain: f64) -> LoadLines {
        let (inv, _) = lib.inverter();
        let usable: std::collections::BTreeSet<LibCellId> = lib
            .comb_cells()
            .chain(std::iter::once(inv))
            .chain(lib.multi_cells().iter().map(|m| m.cell))
            .collect();
        // The families of the sizing; the name filter of the cover is in `usable`.
        let sizes = sc_buffer::Sizes::new(libs, |_| false);
        let mut out = LoadLines::default();
        for &cell in &usable {
            let m = libs.master(cell);
            let library = &libs.libs[libs.lib_of(cell).0].library;
            let at = pin_delays_ps(library, m, gain);
            let next = pin_delays_ps(library, m, gain + 1.0);
            let pins = (0u16..)
                .zip(at.iter().zip(&next))
                .map(|(i, (a, b))| arc_line((*a)?, (*b)?, gain, m.gain_cap_ff(i)))
                .collect();
            out.pins.insert(cell, pins);
            let next = arc_delays_ps(library, m, gain + 1.0);
            for a in arc_delays_ps(library, m, gain) {
                let Some(b) = next.iter().find(|b| (b.from, b.to) == (a.from, a.to)) else {
                    continue;
                };
                if let Some(l) = arc_line(a.ps, b.ps, gain, m.gain_cap_ff(a.from)) {
                    out.arcs.insert((cell, a.from, a.to), l);
                }
            }
            // The largest by area, the rule of the timer's gain mode, among the usable cells.
            if let Some(big) = sizes.largest(cell, |c| usable.contains(&c)) {
                out.largest.insert(cell, big);
            }
        }
        out
    }

    /// The delay of the arc with the line `own` at `load_ff`, `big` the line of the same arc of
    /// the largest cell of the family (`own` without one), `tree` one stage of the reference
    /// buffer when the model has the fanout term.
    fn price(own: ArcLine, big: ArcLine, load_ff: f64, gain: f64, tree: Option<Fs>) -> Option<Fs> {
        // The unit of the family, as the timer's gain mode has it: the larger of the two pins.
        let unit = big.cin_ff.max(own.cin_ff);
        let at_target = own.p_ps + own.g_ps * gain;
        if load_ff <= gain * unit {
            let h = (load_ff / own.cin_ff).max(1.0).min(gain);
            return fs_of_ps(own.p_ps + own.g_ps * h);
        }
        // The family cannot reach the target gain. With the fanout term the judge is the
        // timer's gain mode, which puts the root of an ideal tree at the target gain there and
        // never a driver alone: a price below the tree is a price the judge does not confirm.
        // Without it the largest cell drives the load itself, which costs its effort above the
        // target gain. The price never falls as the load rises.
        if let Some(stage) = tree {
            let n = ideal_tree_stages(load_ff / unit, gain);
            return Some(add(
                fs_of_ps(at_target)?,
                stage.saturating_mul(i64::from(n)),
            ));
        }
        fs_of_ps(at_target + big.g_ps * (load_ff / unit - gain))
    }
}

impl CellLine {
    /// The line of the gain regime of the timer: the cells of `lib` at `timing.gain_target`
    /// with the fanout term, the one the timer prices.
    #[must_use]
    pub fn gain(libs: &LibSet, lib: &MatchLib, timing: &sc_timing::TimingKnobs) -> CellLine {
        CellLine::new(libs, lib, timing.gain_target, true)
    }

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
            identity_incumbent: false,
            gain,
            fanout_term,
            c_ref,
            cells,
            arcs,
            stage,
            load: None,
        }
    }

    /// The model with its cells priced as `how` says: [`CellGain::Target`] is the model as
    /// built, [`CellGain::Load`] reads the load of a node (module documentation). `libs` and
    /// `lib` are those the model was built from. Work: the usable cells times the families of
    /// the sizing, once.
    #[must_use]
    pub fn priced_at(mut self, how: CellGain, libs: &LibSet, lib: &MatchLib) -> CellLine {
        self.load = (how == CellGain::Load).then(|| LoadLines::new(libs, lib, self.gain));
        self
    }

    /// The model that answers `on` to [`MatchDelay::identity_incumbent`], for the test fault of
    /// the delay cover.
    #[must_use]
    pub fn with_identity_incumbent(mut self, on: bool) -> CellLine {
        self.identity_incumbent = on;
        self
    }

    /// The line of an arc of `cell` and of the same arc of the largest cell of its family.
    fn lines(
        &self,
        cell: LibCellId,
        of: impl Fn(&LoadLines, LibCellId) -> Option<ArcLine>,
    ) -> Option<(ArcLine, ArcLine)> {
        let l = self.load.as_ref()?;
        let own = of(l, cell)?;
        let big = l.largest.get(&cell).and_then(|b| of(l, *b)).unwrap_or(own);
        Some((own, big))
    }

    /// One stage of the reference buffer at the target gain.
    #[must_use]
    pub fn stage(&self) -> Fs {
        self.stage
    }
}

impl MatchDelay for CellLine {
    fn identity_incumbent(&self) -> bool {
        self.identity_incumbent
    }

    fn name(&self) -> &'static str {
        "cell_line"
    }

    fn pin_delay(&self, cell: LibCellId, pin: u16, load_ff: f64) -> Option<Fs> {
        // A load of 0 is a load: an output with no sink is held at gain 1.
        if load_ff >= 0.0
            && load_ff.is_finite()
            && let Some((own, big)) = self.lines(cell, |l, c| {
                l.pins.get(&c)?.get(usize::from(pin)).copied().flatten()
            })
        {
            let tree = self.fanout_term.then_some(self.stage);
            return LoadLines::price(own, big, load_ff, self.gain, tree);
        }
        self.cells
            .get(&cell)
            .and_then(|(d, _)| d.get(usize::from(pin)).copied().flatten())
    }

    fn arc_delay(&self, cell: LibCellId, from: u16, to: u16, load_ff: f64) -> Option<Fs> {
        // Only a cell with several outputs has arcs.
        if load_ff >= 0.0
            && load_ff.is_finite()
            && let Some((own, big)) = self.lines(cell, |l, c| l.arcs.get(&(c, from, to)).copied())
        {
            let tree = self.fanout_term.then_some(self.stage);
            return LoadLines::price(own, big, load_ff, self.gain, tree);
        }
        self.arcs.get(&(cell, from, to)).copied()
    }

    fn fanout_delay(&self, load_ff: f64, cell: LibCellId) -> Fs {
        // With the load read by the pin delay, the pin delay carries the tree.
        // A cell with no line keeps the term: its pin delay is the one at the target gain.
        let lined = self.load.as_ref().is_some_and(|l| {
            l.pins
                .get(&cell)
                .is_some_and(|v| v.iter().any(Option::is_some))
        });
        if !self.fanout_term || lined {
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

/// The [`MatchDelay`] of the Liberty tables at the real load: for each input pin, the larger of
/// the rising and falling table of its arcs read at the reference slew of the library and the
/// load the cover gives (an arc with no table takes its fitted line at that load over the input
/// capacitance). It is the delay mode `correlate` of the timer for a lumped net: the effective
/// capacitance of a net of one lumped capacitance is that capacitance, and the slew is the
/// reference slew (a limit: the cover carries no slews). It has no fanout term: the table
/// already carries the whole load, a high-fanout node is slow in it as it is in the netlist
/// timer before any buffering.
#[derive(Clone, Debug)]
pub struct TableLine {
    c_ref: f64,
    /// Per cell: its combinational arcs with their own tables.
    cells: BTreeMap<LibCellId, Vec<TableArc>>,
    /// The libraries of the set, by index.
    libs: Vec<std::sync::Arc<sc_db::library::Library>>,
}

#[derive(Clone, Debug)]
struct TableArc {
    from: u16,
    to: u16,
    gain_cap: f64,
    arc: sc_db::library::TimingArc,
    library: usize,
}

impl TableLine {
    /// The model for the cells of `lib`; `C_ref` as in [`CellLine::new`].
    #[must_use]
    pub fn new(libs: &LibSet, lib: &MatchLib) -> TableLine {
        use sc_db::library::ArcKind;
        let (inv, _) = lib.inverter();
        let mut cells = BTreeMap::new();
        let all = lib
            .comb_cells()
            .chain(std::iter::once(inv))
            .chain(lib.multi_cells().iter().map(|m| m.cell));
        for cell in all {
            let m = libs.master(cell);
            let li = libs.lib_of(cell).0;
            let arcs: Vec<TableArc> = m
                .arcs
                .iter()
                .filter(|a| a.kind == ArcKind::Combinational)
                .map(|a| TableArc {
                    from: a.from,
                    to: a.to,
                    gain_cap: m.gain_cap_ff(a.from),
                    arc: a.clone(),
                    library: li,
                })
                .collect();
            cells.insert(cell, arcs);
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
        TableLine {
            c_ref,
            cells,
            libs: libs.libs.iter().map(|l| l.library.clone()).collect(),
        }
    }

    fn at(&self, cell: LibCellId, keep: impl Fn(&TableArc) -> bool, load_ff: f64) -> Option<Fs> {
        self.cells
            .get(&cell)?
            .iter()
            .filter(|a| keep(a))
            .filter_map(|a| {
                arc_delay_at_load_ps(&self.libs[a.library], &a.arc, a.gain_cap, load_ff)
            })
            .reduce(f64::max)
            .and_then(fs_of_ps)
    }
}

impl MatchDelay for TableLine {
    fn name(&self) -> &'static str {
        "table_line"
    }

    fn pin_delay(&self, cell: LibCellId, pin: u16, load_ff: f64) -> Option<Fs> {
        self.at(cell, |a| a.from == pin, load_ff)
    }

    fn arc_delay(&self, cell: LibCellId, from: u16, to: u16, load_ff: f64) -> Option<Fs> {
        self.at(cell, |a| a.from == from && a.to == to, load_ff)
    }

    fn fanout_delay(&self, _load_ff: f64, _cell: LibCellId) -> Fs {
        0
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

/// The times of the cut points of one module, in femtoseconds, as the timer view gave them,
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
    /// The times of the boundary `b` of a region with leaves `inputs_in` and roots `outputs_in`
    /// (the literals of the entries of `b`, in order), in femtoseconds: a missing arrival is 0 and
    /// counted; an infinite required time is no entry.
    #[must_use]
    pub fn from_boundary(
        inputs_in: &[Lit],
        outputs_in: &[Lit],
        b: &sc_timing::BoundaryTimes,
    ) -> ModuleTimes {
        let mut missing = 0;
        let mut inputs = Vec::with_capacity(inputs_in.len());
        for (i, &l) in inputs_in.iter().enumerate() {
            let a = fs_of_ps(b.arrival[i]);
            if a.is_none() {
                missing += 1;
            }
            inputs.push((l, a.unwrap_or(0)));
        }
        let mut outputs = Vec::with_capacity(outputs_in.len());
        let mut loads = Vec::with_capacity(outputs_in.len());
        for (i, &l) in outputs_in.iter().enumerate() {
            if let Some(r) = fs_of_ps(b.required[i])
                && r != FS_INF
            {
                outputs.push((l, r));
            }
            if b.load_ff[i].is_finite() {
                loads.push((l, b.load_ff[i]));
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
    fn the_load_of_an_output_is_its_largest_over_the_copies_of_its_gate() {
        let (a, b, c) = (Lit::from_raw(10), Lit::from_raw(4), Lit::from_raw(6));
        let boundary = sc_timing::BoundaryTimes {
            arrival: Vec::new(),
            required: vec![1.0; 4],
            load_ff: vec![3.0, 2.0, 5.0, f64::NAN],
        };
        let t = ModuleTimes::from_boundary(&[], &[a, b, a, c], &boundary);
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
}
