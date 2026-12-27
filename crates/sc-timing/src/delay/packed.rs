//! The packed library: the timing data of a [`LibSet`] in flat arrays.
//!
//! Every table axis and table value of the set goes into one `Vec<f64>`. A [`TableRef`] names
//! the ranges. Arcs, pins and cells are plain records in creation order: the cells in
//! `LibCellId` order, the arcs of one cell in `.sclib` order, so an arc position is stable.
//! Cell arcs that share one table record in the library share one packed copy.
//!
//! Each arc reads the fit and the tables of its own library, so a set with several libraries
//! (for example two threshold-voltage variants) mixes them without a global choice.

use std::collections::HashMap;
use std::fmt;
use std::ops::Range;

use sc_api::diag::{Code, Diagnostic};
use sc_core::id::LibCellId;
use sc_db::LibSet;
use sc_db::library::{
    ArcKind, ClockPass, DelayKind, DriverWaves, FittedDelay, Library, Line, Master, Nldm,
    PinThresholds, Sense, SeqKind, Table, TableVar, Thresholds, TimingArc, WaveAbsent,
};
use sc_kernel::Job;

use super::packed_build::{
    Allocation, BuildFailure, Counts, PackedBuildBounds, PackedPlanError, formatted_len,
};
use super::wave::WaveRef;
use crate::codes::{
    ARC_KIND_NOT_TIMED, CORNER_LAYOUT, INVARIANT, NO_FIT, TABLE_VAR_NOT_ALLOWED,
    TRANSITION_MISSING, WAVE_CCS_AXES, WAVE_CCS_RAIL, WAVE_CCS_REFERENCE, WAVE_FIT_NO_SOLUTION,
    WAVE_NO_CCS,
};
use crate::types::Rf;

/// A table in a [`PackedLib`]: where its axes and values are in the data array.
#[derive(Clone, Debug, PartialEq)]
pub struct TableRef {
    /// What the first axis is. `None` for a constant table.
    pub var1: Option<TableVar>,
    /// What the second axis is. `None` for a table with at most one axis.
    pub var2: Option<TableVar>,
    /// The first axis points, as a range of the data array. Empty for a constant table.
    pub i1: Range<u32>,
    /// The second axis points. Empty for a table with at most one axis.
    pub i2: Range<u32>,
    /// The start of the row-major values in the data array.
    pub v: u32,
}

/// The thresholds of one pin in percent of the supply swing, per edge (`Rf` index), with the
/// slew derate of the library.
///
/// The overrides of the pin are applied: the input and slew thresholds of the pin, and the
/// output thresholds and the derate of the Liberty file of a cell that has other ones than the
/// library.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct PinThr {
    /// `input_threshold_pct_rise` and `_fall`.
    pub input: [f64; 2],
    /// `output_threshold_pct_rise` and `_fall`.
    pub output: [f64; 2],
    /// `slew_lower_threshold_pct_rise` and `_fall`.
    pub slew_lower: [f64; 2],
    /// `slew_upper_threshold_pct_rise` and `_fall`.
    pub slew_upper: [f64; 2],
    /// `slew_derate_from_library`.
    pub derate: f64,
}

impl PinThr {
    fn new(lib: &Thresholds, pin: &PinThresholds) -> Self {
        Self {
            input: [
                pin.input_rise_pct.unwrap_or(lib.input_rise_pct),
                pin.input_fall_pct.unwrap_or(lib.input_fall_pct),
            ],
            output: [
                pin.output_rise_pct.unwrap_or(lib.output_rise_pct),
                pin.output_fall_pct.unwrap_or(lib.output_fall_pct),
            ],
            slew_lower: [
                pin.slew_lower_rise_pct.unwrap_or(lib.slew_lower_rise_pct),
                pin.slew_lower_fall_pct.unwrap_or(lib.slew_lower_fall_pct),
            ],
            slew_upper: [
                pin.slew_upper_rise_pct.unwrap_or(lib.slew_upper_rise_pct),
                pin.slew_upper_fall_pct.unwrap_or(lib.slew_upper_fall_pct),
            ],
            derate: pin.slew_derate.unwrap_or(lib.slew_derate),
        }
    }
}

/// A pin of a packed cell.
#[derive(Clone, Debug, PartialEq)]
pub struct PinRec {
    /// The pin name, for messages.
    pub name: String,
    /// The input capacitance in fF for a rising and a falling edge (`Rf` index). A missing edge
    /// capacitance is the plain `cap_ff` of the pin (spec section 4), applied here.
    pub cap_ff: [f64; 2],
    /// The thresholds of the pin.
    pub thresholds: PinThr,
    /// The pin is the output of a tie cell: an output whose function has no variable and
    /// that has no three-state condition, so its net is a constant.
    pub tie: bool,
    /// The logic function of an output pin over pins of the cell only (no state variable, no
    /// three-state condition, at most 6 variables), if the library gives one. A tie output has
    /// it with no variable.
    pub func: Option<PinFunc>,
    /// The design-rule limits of the Liberty file for the pin.
    pub limits: PinLimits,
}

/// The logic function of an output pin: a truth table over at most 6 pins of its cell.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct PinFunc {
    /// The number of variables.
    pub n: u8,
    /// The pin number of variable `i` in its cell, for `i < n`.
    pub vars: [u16; 6],
    /// Bit `r` is the output for row `r`: variable `i` is bit `i` of `r`. Only the low
    /// `2^n` bits are used.
    pub bits: u64,
}

impl PinFunc {
    /// The output for row `r`.
    #[must_use]
    pub fn at(&self, r: u32) -> bool {
        self.bits >> r & 1 == 1
    }
}

/// A limit of the library and where it comes from.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct LibLimit {
    /// The limit: ps, fF or fanout load.
    pub value: f64,
    /// The pin does not set it: the value is the default of the library.
    pub default: bool,
}

/// The design-rule limits the Liberty file gives a pin: its own attribute, else the
/// `default_*` of the library. A transition limit is for every pin; the capacitance and fanout
/// limits for output and inout pins only.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct PinLimits {
    /// `max_transition` in ps.
    pub max_transition: Option<LibLimit>,
    /// `max_capacitance` in fF.
    pub max_cap: Option<LibLimit>,
    /// `max_fanout`.
    pub max_fanout: Option<LibLimit>,
    /// `fanout_load` of an input pin.
    pub fanout_load: Option<LibLimit>,
}

impl PinLimits {
    fn of(pin: &sc_db::library::MasterPin, rules: &sc_db::library::DesignRules) -> PinLimits {
        use sc_db::library::PinDirection;
        let pick = |own: Option<f64>, default: Option<f64>| match (own, default) {
            (Some(value), _) => Some(LibLimit {
                value,
                default: false,
            }),
            (None, Some(value)) => Some(LibLimit {
                value,
                default: true,
            }),
            (None, None) => None,
        };
        let drives = matches!(pin.direction, PinDirection::Output | PinDirection::Inout);
        let loads = matches!(pin.direction, PinDirection::Input | PinDirection::Inout);
        PinLimits {
            max_transition: pick(pin.max_transition_ps, rules.max_transition_ps),
            max_cap: if drives {
                pick(pin.max_cap_ff, rules.max_cap_ff)
            } else {
                None
            },
            max_fanout: if drives {
                pick(pin.max_fanout, rules.max_fanout)
            } else {
                None
            },
            fanout_load: if loads {
                pick(pin.fanout_load, rules.fanout_load)
            } else {
                None
            },
        }
    }
}

/// A cell of a packed library.
#[derive(Clone, Debug, PartialEq)]
pub struct CellRec {
    /// The cell name, for messages.
    pub name: String,
    /// The arcs of the cell in `.sclib` order, as a range of [`PackedLib::arcs`].
    pub arcs: Range<u32>,
    /// The pins of the cell in pin order, as a range of [`PackedLib::pins`].
    pub pins: Range<u32>,
    /// Whether the cell is a latch (`SeqKind::Latch`). The graph cuts the data-to-output arcs of
    /// a latch from its levels.
    pub latch: bool,
    /// Whether the cell is an integrated clock gate (`SeqKind::ClockGate`). Its enable pin is
    /// an endpoint of its own kind.
    pub clock_gate: bool,
    /// Whether the cell is an abstract estimated view (`Master::estimated`). Reports mark paths
    /// through it.
    pub estimated: bool,
}

/// A timing arc of a packed library.
#[derive(Clone, Debug, PartialEq)]
pub struct ArcRec {
    /// The pin index of the related (source) pin in the cell.
    pub from_pin: u16,
    /// The pin index of the constrained (destination) pin.
    pub to_pin: u16,
    /// The kind of arc.
    pub kind: ArcKind,
    /// The unateness.
    pub sense: Sense,
    /// Whether the arc has a `when` condition. All `when` arcs between the same pins apply.
    pub when: bool,
    /// The delay table by output edge: `cell_rise`, `cell_fall`.
    pub delay: [Option<TableRef>; 2],
    /// The output slew table by output edge: `rise_transition`, `fall_transition`.
    pub slew: [Option<TableRef>; 2],
    /// The constraint table by edge of the constrained pin: `rise_constraint`,
    /// `fall_constraint`.
    pub constraint: [Option<TableRef>; 2],
    /// The index of the fit in [`PackedLib::fits`], if the arc has one.
    pub fit: Option<u32>,
    /// The driver waveform by output edge (`rise_wave`, `fall_wave`), see `delay/wave.rs`.
    pub wave: [Option<WaveRef>; 2],
    /// Why the waveform of an output edge is not the first choice (`WaveAbsent`), by edge.
    pub wave_why: [Option<WaveAbsent>; 2],
    /// `Master::gain_cap_ff` of the `from` pin: the `C_in` the gain `h = C_load / C_in` of the
    /// fit is defined with (the pin capacitance, or for an output pin the smallest positive
    /// input capacitance of the cell).
    pub from_cap_ff: f64,
    /// The same gain unit of the same arc of the largest cell of the sizing family of the cell
    /// (`sc_buffer::Sizes`), at least `from_cap_ff`; `from_cap_ff` for a cell without a family.
    /// Gain mode takes the stages of an ideal buffer tree from the load over this one: a net
    /// that sizing alone can still bring to the target gain is no tree.
    pub family_cap_ff: f64,
    /// `Master::clock_pass` of the pins, once per arc.
    pub clock_pass: Option<ClockPass>,
    /// The fixed delay of a [`DelayKind::Unit`] library. Such an arc has slew 0 in both modes.
    pub unit_ps: Option<f64>,
}

impl ArcRec {
    /// Whether the arc gives a delay for output edge `out` in correlate mode.
    #[must_use]
    pub fn has_delay(&self, out: Rf) -> bool {
        self.unit_ps.is_some() || self.delay[out.idx()].is_some()
    }

    /// Whether the arc has a constraint for a data edge `data` on the constrained pin.
    #[must_use]
    pub fn has_constraint(&self, data: Rf) -> bool {
        self.constraint[data.idx()].is_some()
    }
}

/// The identity of a packed library for the per-thread caches of results that depend on its
/// waveforms and on the delay and slew tables of its arcs (`wire::shape_cache`: the solve reads the
/// tables for its anchors): a new one for every `PackedLib::default()`, that is every build, kept by
/// a clone. It is never part of a comparison. A copy that edits the waveform samples or axes, or
/// the delay or slew tables, must take a new one (`LibId::default()`).
#[derive(Clone, Copy, Debug)]
pub struct LibId(pub u64);

impl Default for LibId {
    fn default() -> Self {
        static NEXT: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(1);
        LibId(NEXT.fetch_add(1, std::sync::atomic::Ordering::Relaxed))
    }
}

impl PartialEq for LibId {
    fn eq(&self, _: &Self) -> bool {
        true
    }
}

/// The timing data of a [`LibSet`], packed. See the module comment.
#[derive(Clone, Debug, PartialEq, Default)]
pub struct PackedLib {
    /// The identity of this library for caches, see [`LibId`].
    pub id: LibId,
    /// All table axes and values.
    pub data: Vec<f64>,
    /// The cells in `LibCellId` order.
    pub cells: Vec<CellRec>,
    /// All pins, cell by cell.
    pub pins: Vec<PinRec>,
    /// All arcs, cell by cell.
    pub arcs: Vec<ArcRec>,
    /// The distinct fits. Arcs that share a fit in the library share the entry.
    pub fits: Vec<FittedDelay>,
    /// The target gain and the reference buffer of gain mode; `None` in the other modes.
    /// The timer sets it once, right after the build.
    pub gain: Option<super::gain::GainModel>,
}

/// The six tables of an `Nldm` after packing: `cell_rise`, `cell_fall`, `rise_transition`,
/// `fall_transition`, `rise_constraint`, `fall_constraint`.
pub(super) type Six = [Option<TableRef>; 6];

/// What the packer keeps per distinct `Nldm`: its six tables and its two waveforms.
pub(super) type Packed = (Six, [Option<WaveRef>; 2]);

/// What is wrong with a driver waveform that the lookup cannot take, if anything: the rules of
/// `Library::validate` (finite numbers, strictly increasing axes and levels inside (0, 1), one
/// value per slew, load and level, a positive swing).
fn wave_problem(w: &DriverWaves) -> Option<&'static str> {
    let axes = [&w.slew, &w.load, &w.levels];
    if axes.iter().any(|a| a.is_empty()) {
        return Some("has an empty axis");
    }
    if axes.iter().any(|a| a.iter().any(|v| !v.is_finite())) {
        return Some("has an axis point or level that is not finite");
    }
    if axes.iter().any(|a| a.windows(2).any(|p| p[0] >= p[1])) {
        return Some("has an axis or levels that are not strictly increasing");
    }
    if w.levels.iter().any(|v| *v <= 0.0 || *v >= 1.0) {
        return Some("has a level outside (0, 1)");
    }
    let samples = w
        .slew
        .len()
        .checked_mul(w.load.len())
        .and_then(|n| n.checked_mul(w.levels.len()));
    if samples != Some(w.time.len())
        || samples != Some(w.current.len())
        || w.reference.len() != w.slew.len()
    {
        return Some("has a wrong number of values");
    }
    if [&w.time, &w.current, &w.reference]
        .iter()
        .any(|a| a.iter().any(|v| !v.is_finite()))
    {
        return Some("has a time, current or reference that is not finite");
    }
    if !(w.swing.is_finite() && w.swing > 0.0) {
        return Some("has a swing that is not positive");
    }
    None
}

/// The `when` condition of an arc as a key: no space next to an operator (`&`, `|`, `!`, `*`,
/// `+`, `^`, `'`, parentheses), any other run of spaces one space. A space between two names
/// can be an AND, so it does not match no space.
fn when_key(w: Option<&str>) -> Option<String> {
    const OPS: &[char] = &['&', '|', '!', '*', '+', '^', '\'', '(', ')'];
    let w = w?;
    let mut out = String::with_capacity(w.len());
    let mut space = false;
    for c in w.chars() {
        if c.is_whitespace() {
            space = true;
            continue;
        }
        if space && !out.is_empty() && !out.ends_with(OPS) && !OPS.contains(&c) {
            out.push(' ');
        }
        space = false;
        out.push(c);
    }
    Some(out)
}

/// The master `b` of a cell of a corner in the pin and arc order of the master `a` of the same
/// cell in the base corner. Pins are matched by name, arcs by the names of their pins, kind, sense and `when` condition (equal keys in order; the condition up to spaces, see `when_key`). A master already in that order is borrowed.
///
/// # Errors
/// `"pins"` or `"arcs"` when the two masters do not have the same pins or arcs.
fn aligned<'a>(a: &Master, b: &'a Master) -> Result<std::borrow::Cow<'a, Master>, &'static str> {
    fn name(m: &Master, i: u16) -> Option<&str> {
        m.pins.get(usize::from(i)).map(|p| p.name.as_str())
    }
    use std::borrow::Cow;
    if a.pins.len() != b.pins.len() {
        return Err("pins");
    }
    // `to_b[i]`: the pin of `b` that is pin `i` of `a`.
    let mut to_b: Vec<u16> = Vec::with_capacity(a.pins.len());
    for p in &a.pins {
        let j = b.pins.iter().position(|q| q.name == p.name).ok_or("pins")?;
        to_b.push(u16::try_from(j).map_err(|_| "pins")?);
    }
    if a.arcs.len() != b.arcs.len() {
        return Err("arcs");
    }
    let mut used = vec![false; b.arcs.len()];
    let mut order: Vec<usize> = Vec::with_capacity(a.arcs.len());
    for x in &a.arcs {
        let j = b
            .arcs
            .iter()
            .enumerate()
            .position(|(j, y)| {
                !used[j]
                    && name(a, x.from) == name(b, y.from)
                    && name(a, x.to) == name(b, y.to)
                    && x.kind == y.kind
                    && x.sense == y.sense
                    && when_key(x.when.as_deref()) == when_key(y.when.as_deref())
            })
            .ok_or("arcs")?;
        used[j] = true;
        order.push(j);
    }
    let same_pins = to_b.iter().enumerate().all(|(i, &j)| usize::from(j) == i);
    let same_arcs = order.iter().enumerate().all(|(i, &j)| i == j);
    if same_pins && same_arcs {
        return Ok(Cow::Borrowed(b));
    }
    let mut m = b.clone();
    // `to_a[j]`: the pin of `a` that is pin `j` of `b`.
    let mut to_a = vec![0u16; b.pins.len()];
    for (i, &j) in to_b.iter().enumerate() {
        to_a[usize::from(j)] = u16::try_from(i).map_err(|_| "pins")?;
    }
    m.pins = to_b
        .iter()
        .map(|&j| b.pins[usize::from(j)].clone())
        .collect();
    let remap = |f: &mut Option<sc_db::library::Function>| {
        use sc_db::library::{FnVar, Function};
        let fix = |vars: &mut Vec<FnVar>| {
            for v in vars {
                if let FnVar::Pin(p) = v {
                    *p = to_a[usize::from(*p)];
                }
            }
        };
        match f {
            Some(Function::TruthTable { vars, .. }) => fix(vars),
            Some(Function::Aig(g)) => fix(&mut g.vars),
            None => {}
        }
    };
    for p in &mut m.pins {
        remap(&mut p.function);
        remap(&mut p.three_state);
    }
    for bus in &mut m.buses {
        for p in &mut bus.pins {
            *p = to_a[usize::from(*p)];
        }
    }
    m.arcs = a
        .arcs
        .iter()
        .zip(&order)
        .map(|(x, &j)| {
            let mut y = b.arcs[j].clone();
            (y.from, y.to) = (x.from, x.to);
            y
        })
        .collect();
    Ok(Cow::Owned(m))
}

/// The kinds that the timer does not time.
pub(super) const UNTIMED: [ArcKind; 3] = [
    ArcKind::NonSeqSetupRising,
    ArcKind::NonSeqHoldRising,
    ArcKind::MinPulseWidth,
];

/// Whether `pin` is the output of a tie cell: an output pin whose function has no variable (a
/// constant 0 or 1) and that has no three-state condition.
fn is_tie(pin: &sc_db::library::MasterPin) -> bool {
    use sc_db::library::{Function, PinDirection};
    pin.direction == PinDirection::Output
        && pin.three_state.is_none()
        && match &pin.function {
            Some(Function::TruthTable { vars, .. }) => vars.is_empty(),
            Some(Function::Aig(a)) => a.vars.is_empty(),
            None => false,
        }
}

/// The function of an output pin as a truth table over pins of its cell, when it has no state
/// variable, no three-state condition and at most 6 variables.
fn pin_func(pin: &sc_db::library::MasterPin) -> Option<PinFunc> {
    use sc_db::library::{FnVar, Function, PinDirection};
    if pin.direction != PinDirection::Output || pin.three_state.is_some() {
        return None;
    }
    let pins_of = |vars: &[FnVar]| -> Option<([u16; 6], u8)> {
        if vars.len() > 6 {
            return None;
        }
        let mut out = [0u16; 6];
        for (o, v) in out.iter_mut().zip(vars) {
            match v {
                FnVar::Pin(p) => *o = *p,
                FnVar::State(_) => return None,
            }
        }
        Some((out, u8::try_from(vars.len()).ok()?))
    };
    match pin.function.as_ref()? {
        Function::TruthTable { vars, bits } => {
            let (vars, n) = pins_of(vars)?;
            let mask = if n == 6 {
                u64::MAX
            } else {
                (1u64 << (1u32 << n)) - 1
            };
            Some(PinFunc {
                n,
                vars,
                bits: bits & mask,
            })
        }
        Function::Aig(a) => {
            let (vars, n) = pins_of(&a.vars)?;
            let mut bits = 0u64;
            for r in 0..(1u32 << n) {
                let mut node = vec![false; 1 + a.vars.len() + a.ands.len()];
                for i in 0..usize::from(n) {
                    node[1 + i] = r >> i & 1 == 1;
                }
                let lit = |node: &[bool], l: u32| -> Option<bool> {
                    Some(*node.get((l >> 1) as usize)? ^ (l & 1 == 1))
                };
                for (k, [x, y]) in a.ands.iter().enumerate() {
                    node[1 + a.vars.len() + k] = lit(&node, *x)? && lit(&node, *y)?;
                }
                if lit(&node, a.output)? {
                    bits |= 1 << r;
                }
            }
            Some(PinFunc { n, vars, bits })
        }
    }
}

impl PackedLib {
    /// Packs the timing data of every cell of `libs`.
    ///
    /// The diagnostics are notes: one `TIM0304` per arc kind that the timer does not time, with the
    /// count. Such an arc is still packed, so the arc order of its cell is unchanged.
    ///
    /// # Errors
    /// `TIM0305` for a delay table without the transition table of the same edge, `TIM0306`
    /// for a table variable that its table kind does not allow (both name cell, arc and
    /// table). `TIM0001` for a table that breaks the shape rules (axes not finite and strictly
    /// increasing, `var_2` and `index_2` disagreeing, wrong value count, a value not finite),
    /// which a validated `LibSet` never has, or for a set too large for 32-bit offsets.
    pub fn build(libs: &LibSet) -> Result<(PackedLib, Vec<Diagnostic>), Diagnostic> {
        Self::build_checked(libs, None)
    }

    /// Packs the timing data of `corner` in the cell, pin and arc order of `base` (corner 0),
    /// so that a cell, pin or arc number of corner 0 names the same thing in the result. A
    /// cell that the corner lacks takes the data of `base` (no instance may use it: the timer
    /// refuses one).
    ///
    /// # Errors
    /// As [`Self::build`]; `TIM0804` for a cell whose pins or arcs are in another order in
    /// the corner than in `base`.
    pub fn build_corner(
        base: &LibSet,
        corner: &sc_db::Corner,
        job: &Job,
    ) -> Result<(PackedLib, Vec<Diagnostic>), Diagnostic> {
        use std::borrow::Cow;
        let mut owned: Vec<(&Library, Cow<'_, Master>)> = Vec::new();
        for i in 0..base.cell_count() {
            let id = LibCellId::new(i);
            let a = base.master(id);
            let Some(Some(cid)) = corner.map.get(i as usize) else {
                let (l, _) = base.lib_of(id);
                owned.push((&base.libs[l].library, Cow::Borrowed(a)));
                continue;
            };
            let (l, _) = corner.libs.lib_of(*cid);
            let b = corner.libs.master(*cid);
            let m = aligned(a, b).map_err(|what| {
                Diagnostic::new(
                    CORNER_LAYOUT,
                    format!(
                        "corner {}: cell {} has other {what} than in corner {}",
                        corner.name, a.name, base.corner
                    ),
                )
            })?;
            owned.push((&corner.libs.libs[l].library, m));
        }
        let cells = owned.iter().map(|(l, m)| (*l, &**m));
        Self::pack_cells(cells, Some(job), &Allocation { bounds: None }).map_err(|f| match f {
            BuildFailure::Diagnostic(d) => d,
            BuildFailure::Storage(_) => {
                Diagnostic::new(INVARIANT, "packed library capacity mismatch")
            }
        })
    }

    /// Packs a library with cancellation checks inside validation and packing traversals.
    /// Table copies, hash growth and allocation are checked at their boundaries.
    ///
    /// # Errors
    /// The errors of [`Self::build`], or `KRN0003` when cancelled.
    pub fn build_with_job(
        libs: &LibSet,
        job: &Job,
    ) -> Result<(PackedLib, Vec<Diagnostic>), Diagnostic> {
        Self::build_checked(libs, Some(job))
    }

    fn build_checked(
        libs: &LibSet,
        job: Option<&Job>,
    ) -> Result<(PackedLib, Vec<Diagnostic>), Diagnostic> {
        Self::build_allocated(libs, job, &Allocation { bounds: None }).map_err(|failure| {
            match failure {
                BuildFailure::Diagnostic(d) => d,
                BuildFailure::Storage(_) => {
                    Diagnostic::new(INVARIANT, "packed library capacity mismatch")
                }
            }
        })
    }

    pub(super) fn build_bounded(
        libs: &LibSet,
        job: &Job,
        bounds: PackedBuildBounds,
    ) -> Result<(PackedLib, Vec<Diagnostic>), BuildFailure> {
        Self::build_allocated(
            libs,
            Some(job),
            &Allocation {
                bounds: Some(bounds),
            },
        )
    }

    fn build_allocated(
        libs: &LibSet,
        job: Option<&Job>,
        allocation: &Allocation,
    ) -> Result<(PackedLib, Vec<Diagnostic>), BuildFailure> {
        let cells = libs
            .libs
            .iter()
            .flat_map(|l| l.library.masters.iter().map(|m| (&*l.library, m)));
        Self::pack_cells(cells, job, allocation)
    }

    /// Sets [`ArcRec::family_cap_ff`] of every arc: the gain unit of the same arc of the largest
    /// cell of the sizing family of its cell, the unit `Master::gain_cap_ff` of the `from` pin.
    /// Only gain mode reads it, so only gain mode calls this. The family is the one of
    /// `sc_buffer::Sizes` without a name filter: the cells with a Liberty `dont_use` flag and
    /// the special cells are no root of a tree, a `synth.dont_use` pattern is not known to the
    /// timer. Work: the cells times the groups of the sizing, once.
    pub fn set_family_caps(&mut self, libs: &LibSet) {
        let sizes = sc_buffer::Sizes::new(libs, |_| false);
        for (i, cell) in self.cells.iter().enumerate() {
            let Ok(raw) = u32::try_from(i) else {
                break;
            };
            let Some(largest) = sizes.larger(LibCellId::new(raw)).last() else {
                continue;
            };
            let m = libs.master(largest);
            let range = cell.arcs.start as usize..cell.arcs.end as usize;
            for a in &mut self.arcs[range] {
                a.family_cap_ff = a.from_cap_ff.max(m.gain_cap_ff(a.from_pin));
            }
        }
    }

    /// The gain unit of the tree regime of a net that cell `id` drives: the smallest
    /// [`ArcRec::family_cap_ff`] over its combinational arcs with a unit, the arc that enters
    /// the regime first. Zero when the cell has no such arc.
    #[must_use]
    pub fn tree_unit_ff(&self, id: LibCellId) -> f64 {
        self.arcs_of(id)
            .iter()
            .filter(|a| a.kind == ArcKind::Combinational && a.family_cap_ff > 0.0)
            .map(|a| a.family_cap_ff)
            .fold(0.0, |m: f64, c| if m == 0.0 || c < m { c } else { m })
    }

    /// Packs the cells `cells` (each with the library its tables and thresholds come from) in
    /// the order given.
    fn pack_cells<'a>(
        cells: impl Iterator<Item = (&'a Library, &'a Master)>,
        job: Option<&Job>,
        allocation: &Allocation,
    ) -> Result<(PackedLib, Vec<Diagnostic>), BuildFailure> {
        allocation.checkpoint(job, "packed.entry")?;
        let mut p = PackedLib::default();
        let counts = allocation.bounds.map_or(Counts::default(), |b| b.counts);
        allocation.reserve(&mut p.cells, counts.cells, "cells")?;
        allocation.reserve(&mut p.pins, counts.pins, "pins")?;
        allocation.reserve(&mut p.arcs, counts.arcs, "arcs")?;
        allocation.reserve(&mut p.fits, counts.fits, "fits")?;
        allocation.reserve(&mut p.data, counts.data, "data")?;
        let mut tables: HashMap<*const Nldm, Packed> = HashMap::new();
        let mut fits: HashMap<*const FittedDelay, u32> = HashMap::new();
        allocation.map(&mut tables, counts.arcs, "table_map")?;
        allocation.map(&mut fits, counts.fits, "fit_map")?;
        let mut untimed = [0u64; UNTIMED.len()];
        {
            let mut last: *const Library = std::ptr::null();
            for (lib, m) in cells {
                if !std::ptr::eq(last, lib) {
                    allocation.checkpoint(job, "packed.library")?;
                    last = lib;
                }
                allocation.checkpoint(job, "packed.master")?;
                let pin_start = to_u32(p.pins.len())?;
                for pin in &m.pins {
                    allocation.checkpoint(job, "packed.pin")?;
                    allocation.room(p.pins.len(), 1, counts.pins, "pins")?;
                    p.pins.push(PinRec {
                        name: allocation.name(&pin.name)?,
                        cap_ff: [
                            pin.rise_cap_ff.unwrap_or(pin.cap_ff),
                            pin.fall_cap_ff.unwrap_or(pin.cap_ff),
                        ],
                        thresholds: PinThr::new(&lib.thresholds, &pin.thresholds),
                        tie: is_tie(pin),
                        func: pin_func(pin),
                        limits: PinLimits::of(pin, &lib.design_rules),
                    });
                }
                let arc_start = to_u32(p.arcs.len())?;
                for arc in &m.arcs {
                    allocation.checkpoint(job, "packed.arc")?;
                    let rec =
                        p.pack_arc(m, arc, &lib.delay, &mut tables, &mut fits, job, allocation)?;
                    if let Some(i) = UNTIMED.iter().position(|k| *k == arc.kind) {
                        untimed[i] += 1;
                    }
                    allocation.room(p.arcs.len(), 1, counts.arcs, "arcs")?;
                    p.arcs.push(rec);
                }
                allocation.room(p.cells.len(), 1, counts.cells, "cells")?;
                p.cells.push(CellRec {
                    name: allocation.name(&m.name)?,
                    arcs: arc_start..to_u32(p.arcs.len())?,
                    pins: pin_start..to_u32(p.pins.len())?,
                    latch: m.seq.as_ref().is_some_and(|s| s.kind == SeqKind::Latch),
                    clock_gate: m.seq.as_ref().is_some_and(|s| s.kind == SeqKind::ClockGate),
                    estimated: m.estimated,
                });
            }
        }
        let mut notes = Vec::new();
        allocation.reserve(&mut notes, UNTIMED.len(), "notes")?;
        for (kind, n) in UNTIMED.iter().zip(untimed).filter(|(_, n)| *n > 0) {
            allocation.room(notes.len(), 1, UNTIMED.len(), "notes")?;
            notes.push(allocation.diagnostic(
                ARC_KIND_NOT_TIMED,
                format_args!("{n} arcs of kind {kind:?} are not timed"),
            )?);
        }
        allocation.checkpoint(job, "packed.done")?;
        Ok((p, notes))
    }

    #[allow(
        clippy::too_many_arguments,
        reason = "shared packer receives borrowed input, maps, job and allocation policy"
    )]
    fn pack_arc(
        &mut self,
        m: &Master,
        arc: &TimingArc,
        delay: &DelayKind,
        tables: &mut HashMap<*const Nldm, Packed>,
        fits: &mut HashMap<*const FittedDelay, u32>,
        job: Option<&Job>,
        allocation: &Allocation,
    ) -> Result<ArcRec, BuildFailure> {
        let counts = allocation.bounds.map_or(Counts::default(), |b| b.counts);
        let key = std::sync::Arc::as_ptr(&arc.tables);
        let (six, wave) = if let Some(s) = tables.get(&key) {
            s.clone()
        } else {
            let s = self.pack_tables(m, arc, job, allocation)?;
            let w = self.pack_waves(m, arc, job, allocation)?;
            allocation.room(tables.len(), 1, counts.arcs, "table_map")?;
            tables.insert(key, (s.clone(), w.clone()));
            (s, w)
        };
        let [cr, cf, sr, sf, kr, kf] = six;
        let from_cap_ff = m.gain_cap_ff(arc.from);
        // A fit scales the load by the capacitance of the `from` pin, so it needs one. The
        // library build makes no fit without it; an arc that has one anyway reads its tables.
        let fit = match &arc.fit {
            Some(f)
                if from_cap_ff > 0.0
                    || f.rise
                        .as_ref()
                        .or(f.fall.as_ref())
                        .is_some_and(|e| e.samples == 0) =>
            {
                let key = std::sync::Arc::as_ptr(f);
                if let Some(i) = fits.get(&key) {
                    Some(*i)
                } else {
                    let i = to_u32(self.fits.len())?;
                    allocation.room(self.fits.len(), 1, counts.fits, "fits")?;
                    self.fits.push((**f).clone());
                    allocation.room(fits.len(), 1, counts.fits, "fit_map")?;
                    fits.insert(key, i);
                    Some(i)
                }
            }
            _ => None,
        };
        Ok(ArcRec {
            from_pin: arc.from,
            to_pin: arc.to,
            kind: arc.kind,
            sense: arc.sense,
            when: arc.when.is_some(),
            delay: [cr, cf],
            slew: [sr, sf],
            constraint: [kr, kf],
            fit,
            wave,
            wave_why: [arc.tables.rise_wave_why, arc.tables.fall_wave_why],
            from_cap_ff,
            family_cap_ff: from_cap_ff,
            clock_pass: m.clock_pass(arc.from, arc.to),
            unit_ps: match delay {
                DelayKind::Unit { delay_ps } => Some(*delay_ps),
                DelayKind::Liberty => None,
            },
        })
    }

    /// Gives output edge `out` of arc `arc` the record `w`, appended to the data (the samples of
    /// the old record stay, so a record another arc shares is not touched), and no reason for an
    /// absent waveform. The library takes a new [`LibId`]: its waveforms changed.
    ///
    /// # Errors
    /// The record is not a waveform the lookup can read (shape, order or non-finite values).
    pub fn set_wave(&mut self, arc: usize, out: Rf, w: &DriverWaves) -> Result<(), String> {
        if let Some(why) = wave_problem(w) {
            return Err(format!("the driver waveform {why}"));
        }
        let wave = self.append_wave(w, |this, v| -> Result<Range<u32>, String> {
            let large = |_| "the data array is too large".to_owned();
            let s = to_u32(this.data.len()).map_err(large)?;
            this.data.extend_from_slice(v);
            let e = to_u32(this.data.len()).map_err(large)?;
            Ok(s..e)
        })?;
        let a = &mut self.arcs[arc];
        a.wave[out.idx()] = Some(wave);
        a.wave_why[out.idx()] = None;
        self.id = LibId::default();
        Ok(())
    }

    /// Appends the axes and samples of `w` with `put` (which appends a slice to the data and
    /// says where) and gives their place: the one layout of a record in the data array.
    fn append_wave<E>(
        &mut self,
        w: &DriverWaves,
        mut put: impl FnMut(&mut Self, &[f64]) -> Result<Range<u32>, E>,
    ) -> Result<WaveRef, E> {
        let slew = put(self, &w.slew)?;
        let load = put(self, &w.load)?;
        let levels = put(self, &w.levels)?;
        let reference = put(self, &w.reference)?;
        let t = put(self, &w.time)?.start;
        let i = put(self, &w.current)?.start;
        Ok(WaveRef {
            slew,
            load,
            levels,
            reference,
            t,
            i,
            swing: w.swing,
            source: w.source,
        })
    }

    /// Copies the two driver waveforms of the arc into the data array.
    fn pack_waves(
        &mut self,
        m: &Master,
        arc: &TimingArc,
        job: Option<&Job>,
        allocation: &Allocation,
    ) -> Result<[Option<WaveRef>; 2], BuildFailure> {
        let n = &*arc.tables;
        let mut out = [None, None];
        for (slot, (w, name)) in out
            .iter_mut()
            .zip([(&n.rise_wave, "rise_wave"), (&n.fall_wave, "fall_wave")])
        {
            allocation.checkpoint(job, "packed.wave")?;
            if let Some(w) = w {
                *slot = Some(self.pack_wave(w, m, name, job, allocation)?);
            }
        }
        Ok(out)
    }

    /// Copies one record after the checks of `wave_problem`: a library built in memory skips
    /// `Library::validate`, and the lookup needs the shape, the order and finite values.
    fn pack_wave(
        &mut self,
        w: &DriverWaves,
        m: &Master,
        name: &str,
        job: Option<&Job>,
        allocation: &Allocation,
    ) -> Result<WaveRef, BuildFailure> {
        if let Some(why) = wave_problem(w) {
            return Err(allocation.failure(
                INVARIANT,
                format_args!("cell {}: the driver waveform {name} {why}", m.name),
            ));
        }
        let limit = allocation.bounds.map_or(0, |b| b.counts.data);
        self.append_wave(w, |this, v| {
            let s = to_u32(this.data.len())?;
            allocation.room(this.data.len(), v.len(), limit, "data")?;
            this.data.extend_from_slice(v);
            allocation.checkpoint(job, "packed.copy.after")?;
            Ok(s..to_u32(this.data.len())?)
        })
    }

    fn pack_tables(
        &mut self,
        m: &Master,
        arc: &TimingArc,
        job: Option<&Job>,
        allocation: &Allocation,
    ) -> Result<Six, BuildFailure> {
        let n = &*arc.tables;
        let list: [(&Option<Table>, &str, Kind); 6] = [
            (&n.cell_rise, "cell_rise", Kind::Delay),
            (&n.cell_fall, "cell_fall", Kind::Delay),
            (&n.rise_transition, "rise_transition", Kind::Delay),
            (&n.fall_transition, "fall_transition", Kind::Delay),
            (&n.rise_constraint, "rise_constraint", Kind::Constraint),
            (&n.fall_constraint, "fall_constraint", Kind::Constraint),
        ];
        let mut out: Six = [None, None, None, None, None, None];
        for (slot, (t, name, kind)) in out.iter_mut().zip(list) {
            allocation.checkpoint(job, "packed.table")?;
            if let Some(t) = t {
                *slot = Some(self.pack_table(t, m, arc, name, kind, job, allocation)?);
            }
        }
        // A delay table comes with the transition table of its edge (Liberty Reference Manual
        // R-2020.09 p329).
        for (d, t, dn, tn) in [
            (&out[0], &out[2], "cell_rise", "rise_transition"),
            (&out[1], &out[3], "cell_fall", "fall_transition"),
        ] {
            if d.is_some() && t.is_none() {
                return Err(allocation.failure(
                    TRANSITION_MISSING,
                    format_args!(
                        "{}",
                        MissingTransition {
                            master: m,
                            arc,
                            delay: dn,
                            transition: tn
                        }
                    ),
                ));
            }
        }
        Ok(out)
    }

    #[allow(
        clippy::too_many_arguments,
        reason = "shared table validation retains borrowed diagnostic context and allocation policy"
    )]
    fn pack_table(
        &mut self,
        t: &Table,
        m: &Master,
        arc: &TimingArc,
        name: &str,
        kind: Kind,
        job: Option<&Job>,
        allocation: &Allocation,
    ) -> Result<TableRef, BuildFailure> {
        let at = TableAt {
            master: m,
            arc,
            name,
        };
        let bad = |why| allocation.failure(INVARIANT, format_args!("{}", TableMessage { at, why }));
        for (axis, what) in [(&t.index_1, "index_1"), (&t.index_2, "index_2")] {
            let mut nonfinite = false;
            for v in axis {
                allocation.checkpoint(job, "packed.axis.finite")?;
                if !v.is_finite() {
                    nonfinite = true;
                    break;
                }
            }
            if nonfinite {
                return Err(bad(TableProblem::NonFiniteAxis(what)));
            }
            let mut unordered = false;
            for w in axis.windows(2) {
                allocation.checkpoint(job, "packed.axis.order")?;
                if w[0] >= w[1] {
                    unordered = true;
                    break;
                }
            }
            if unordered {
                return Err(bad(TableProblem::UnorderedAxis(what)));
            }
        }
        for v in &t.values {
            allocation.checkpoint(job, "packed.value")?;
            if !v.is_finite() {
                return Err(bad(TableProblem::NonFiniteValue));
            }
        }
        if t.var_2.is_some() == t.index_2.is_empty() {
            return Err(bad(TableProblem::SecondAxis));
        }
        if t.var_1.is_none() != t.index_1.is_empty() || (t.var_1.is_none() && t.var_2.is_some()) {
            return Err(bad(TableProblem::FirstAxis));
        }
        let want = if t.var_1.is_none() {
            1
        } else {
            t.index_1
                .len()
                .checked_mul(t.index_2.len().max(1))
                .ok_or_else(|| bad(TableProblem::ValueCount))?
        };
        if t.values.len() != want {
            return Err(bad(TableProblem::ValueCount));
        }
        for v in [t.var_1, t.var_2].into_iter().flatten() {
            if !kind.allows(v) {
                return Err(allocation.failure(
                    TABLE_VAR_NOT_ALLOWED,
                    format_args!(
                        "{}",
                        TableMessage {
                            at,
                            why: TableProblem::Variable(v, kind)
                        }
                    ),
                ));
            }
        }
        let s1 = to_u32(self.data.len())?;
        allocation.checkpoint(job, "packed.copy.before")?;
        let limit = allocation.bounds.map_or(0, |b| b.counts.data);
        allocation.room(self.data.len(), t.index_1.len(), limit, "data")?;
        self.data.extend_from_slice(&t.index_1);
        allocation.checkpoint(job, "packed.copy.after")?;
        let s2 = to_u32(self.data.len())?;
        allocation.room(self.data.len(), t.index_2.len(), limit, "data")?;
        self.data.extend_from_slice(&t.index_2);
        allocation.checkpoint(job, "packed.copy.after")?;
        let v = to_u32(self.data.len())?;
        allocation.room(self.data.len(), t.values.len(), limit, "data")?;
        self.data.extend_from_slice(&t.values);
        allocation.checkpoint(job, "packed.copy.after")?;
        to_u32(self.data.len())?;
        Ok(TableRef {
            var1: t.var_1,
            var2: t.var_2,
            i1: s1..s2,
            i2: s2..v,
            v,
        })
    }

    /// The record of cell `id`.
    ///
    /// # Panics
    /// Panics when `id` is not a cell of the set that built this library.
    #[must_use]
    pub fn cell(&self, id: LibCellId) -> &CellRec {
        &self.cells[id.raw() as usize]
    }

    /// The cell that arc `arc` (a position in [`PackedLib::arcs`]) belongs to.
    ///
    /// # Panics
    /// Panics when `arc` is not an arc of the library.
    #[must_use]
    pub fn cell_of_arc(&self, arc: u32) -> &CellRec {
        &self.cells[self.cells.partition_point(|c| c.arcs.end <= arc)]
    }

    /// The arcs of cell `id` in `.sclib` order.
    #[must_use]
    pub fn arcs_of(&self, id: LibCellId) -> &[ArcRec] {
        let r = &self.cell(id).arcs;
        &self.arcs[r.start as usize..r.end as usize]
    }

    /// The pins of cell `id` in pin order.
    #[must_use]
    pub fn pins_of(&self, id: LibCellId) -> &[PinRec] {
        let r = &self.cell(id).pins;
        &self.pins[r.start as usize..r.end as usize]
    }

    /// The input capacitance of pin `pin` of cell `id` for edge `rf`, in fF. The edge
    /// capacitance, or the plain capacitance when the library gives none.
    ///
    /// # Panics
    /// Panics when `pin` is not a pin of the cell.
    #[must_use]
    pub fn pin_cap_ff(&self, id: LibCellId, pin: u16, rf: Rf) -> f64 {
        self.pins_of(id)[usize::from(pin)].cap_ff[rf.idx()]
    }

    /// Whether pin `pin` of cell `id` is the output of a tie cell ([`PinRec::tie`]).
    #[must_use]
    pub fn pin_tie(&self, id: LibCellId, pin: u16) -> bool {
        self.pins_of(id)
            .get(usize::from(pin))
            .is_some_and(|p| p.tie)
    }

    /// The constant a tie output holds, or `None` for another pin.
    #[must_use]
    pub fn pin_tie_value(&self, id: LibCellId, pin: u16) -> Option<bool> {
        let p = self.pins_of(id).get(usize::from(pin))?;
        if !p.tie {
            return None;
        }
        p.func.map(|f| f.at(0))
    }

    /// The logic function of pin `pin` of cell `id`, if it has one ([`PinRec::func`]).
    #[must_use]
    pub fn pin_func(&self, id: LibCellId, pin: u16) -> Option<PinFunc> {
        self.pins_of(id).get(usize::from(pin))?.func
    }

    /// The fit of `a`, if it has one.
    #[must_use]
    pub fn fit_of(&self, a: &ArcRec) -> Option<&FittedDelay> {
        a.fit.map(|i| &self.fits[i as usize])
    }

    /// The line `d = p + g*h` of arc `a` and output edge `out` at input slew `in_slew`, for
    /// sizing loops: the plane of the fit reduced to a fixed slew (`Fit::at_slew`). `None`
    /// when the arc has no fit or no fit for that edge.
    #[must_use]
    pub fn line_at_slew(&self, a: &ArcRec, out: Rf, in_slew: f64) -> Option<Line> {
        let f = self.fit_of(a)?;
        match out {
            Rf::Rise => f.rise.as_ref(),
            Rf::Fall => f.fall.as_ref(),
        }
        .map(|e| e.at_slew(in_slew))
    }

    /// The `TIM0302` note for gain mode: the arcs that have a delay table but no usable fit
    /// read their tables instead. `None` when every such arc has a fit. The note gives the
    /// count and names the first three arcs.
    #[must_use]
    pub fn fit_fallback_note(&self) -> Option<Diagnostic> {
        let mut count = 0u64;
        let mut first = Vec::new();
        for cell in &self.cells {
            let pins = &self.pins[cell.pins.start as usize..cell.pins.end as usize];
            let name = |p: u16| pins.get(usize::from(p)).map_or("?", |p| p.name.as_str());
            for a in &self.arcs[cell.arcs.start as usize..cell.arcs.end as usize] {
                let has_table = a.delay[0].is_some() || a.delay[1].is_some();
                if a.unit_ps.is_some() || !has_table || a.fit.is_some() {
                    continue;
                }
                count += 1;
                if first.len() < 3 {
                    first.push(format!(
                        "{}: {} -> {}",
                        cell.name,
                        name(a.from_pin),
                        name(a.to_pin)
                    ));
                }
            }
        }
        (count > 0).then(|| {
            Diagnostic::new(
                NO_FIT,
                format!(
                    "{count} arcs have a delay table but no delay fit, so gain mode reads \
                     their tables (first: {})",
                    first.join(", ")
                ),
            )
        })
    }
}

impl PackedLib {
    /// The notes of the arcs and output edges that have no CCS waveform, one for each reason
    /// (`TIM0425` to `TIM0429`, in that order) that occurs: the count and the first three as
    /// cell, arc and edge, in library order; `TIM0429` (the fit has no solution) also names the
    /// grid point. An edge with no delay table has no reason.
    #[must_use]
    pub fn wave_notes(&self) -> Vec<Diagnostic> {
        const REASONS: [(WaveAbsent, Code, &str); 4] = [
            (
                WaveAbsent::NoCcs,
                WAVE_NO_CCS,
                "have no CCS current waveform in the library, so a fitted driver is used where the tables allow one",
            ),
            (
                WaveAbsent::CcsRail,
                WAVE_CCS_RAIL,
                "have CCS current vectors that do not reach 95 % of the swing, so a fitted driver is used where the tables allow one",
            ),
            (
                WaveAbsent::CcsReference,
                WAVE_CCS_REFERENCE,
                "have CCS reference times that differ across the loads of one slew or are negative, so a fitted driver is used where the tables allow one",
            ),
            (
                WaveAbsent::CcsAxes,
                WAVE_CCS_AXES,
                "have CCS vectors that are not on the axes of the delay tables, so a fitted driver is used where the tables allow one",
            ),
        ];
        let mut count = [0u64; 5];
        let mut first: [Vec<String>; 5] = Default::default();
        for cell in &self.cells {
            let pins = &self.pins[cell.pins.start as usize..cell.pins.end as usize];
            let name = |p: u16| pins.get(usize::from(p)).map_or("?", |p| p.name.as_str());
            for a in &self.arcs[cell.arcs.start as usize..cell.arcs.end as usize] {
                for (edge, why) in a.wave_why.iter().enumerate() {
                    let (k, point) = match why {
                        Some(WaveAbsent::FitNoSolution { slew, load }) => {
                            (4, self.grid_point(a, edge, *slew, *load))
                        }
                        _ => match REASONS.iter().position(|r| Some(r.0) == *why) {
                            Some(k) => (k, String::new()),
                            None => continue,
                        },
                    };
                    count[k] += 1;
                    if first[k].len() < 3 {
                        first[k].push(format!(
                            "{}: {} -> {} {}{point}",
                            cell.name,
                            name(a.from_pin),
                            name(a.to_pin),
                            ["rise", "fall"][edge]
                        ));
                    }
                }
            }
        }
        let fit_text = "have a fitted driver with no solution at a grid point, so the effective capacitance model is used";
        REASONS
            .iter()
            .map(|(_, code, text)| (code, *text))
            .chain([(&WAVE_FIT_NO_SOLUTION, fit_text)])
            .enumerate()
            .filter(|(k, _)| count[*k] > 0)
            .map(|(k, (code, text))| {
                Diagnostic::new(
                    code.clone(),
                    format!(
                        "{} arcs and output edges {text} (first: {})",
                        count[k],
                        first[k].join(", ")
                    ),
                )
            })
            .collect()
    }

    /// The grid point of a failed fit as text: the input slew and the load of the delay table
    /// of the edge, or the indices when the table has no such axes.
    fn grid_point(&self, a: &ArcRec, edge: usize, slew: u16, load: u16) -> String {
        let axis = |r: &std::ops::Range<u32>, i: u16| {
            self.data
                .get(r.start as usize..r.end as usize)
                .and_then(|s| s.get(usize::from(i)))
        };
        match a.delay[edge].as_ref() {
            Some(t) => match (axis(&t.i1, slew), axis(&t.i2, load)) {
                (Some(s), Some(l)) => format!(" at input slew {s} ps and load {l} fF"),
                _ => format!(" at slew index {slew} and load index {load}"),
            },
            None => format!(" at slew index {slew} and load index {load}"),
        }
    }
}

/// The kind of a table, which decides the variables its axes may have.
#[derive(Clone, Copy)]
enum Kind {
    /// A delay or transition table.
    Delay,
    /// A constraint table.
    Constraint,
}

impl Kind {
    /// The variables Liberty allows in the templates of this kind of table (Liberty Reference
    /// Manual R-2020.09 p67), limited to those that `TableVar` can hold.
    fn allows(self, v: TableVar) -> bool {
        match self {
            Kind::Delay => matches!(v, TableVar::InputSlewPs | TableVar::LoadFf),
            Kind::Constraint => {
                matches!(v, TableVar::RelatedSlewPs | TableVar::ConstrainedSlewPs)
            }
        }
    }

    fn name(self) -> &'static str {
        match self {
            Kind::Delay => "delay or transition",
            Kind::Constraint => "constraint",
        }
    }
}

/// The Liberty name of a table variable.
fn liberty_name(v: TableVar) -> &'static str {
    match v {
        TableVar::InputSlewPs => "input_net_transition",
        TableVar::LoadFf => "total_output_net_capacitance",
        TableVar::RelatedSlewPs => "related_pin_transition",
        TableVar::ConstrainedSlewPs => "constrained_pin_transition",
    }
}

/// `from -> to` by pin name, for messages.
fn arc_label<'a>(m: &'a Master, arc: &'a TimingArc) -> impl fmt::Display + 'a {
    struct Label<'a>(&'a Master, &'a TimingArc);
    impl fmt::Display for Label<'_> {
        fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
            let name = |p: u16| {
                self.0
                    .pins
                    .get(usize::from(p))
                    .map_or("?", |p| p.name.as_str())
            };
            write!(f, "{} -> {}", name(self.1.from), name(self.1.to))
        }
    }
    Label(m, arc)
}

#[derive(Clone, Copy)]
struct TableAt<'a> {
    master: &'a Master,
    arc: &'a TimingArc,
    name: &'a str,
}
impl fmt::Display for TableAt<'_> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(
            f,
            "table {} of arc {} of cell {}",
            self.name,
            arc_label(self.master, self.arc),
            self.master.name
        )
    }
}

#[derive(Clone, Copy)]
enum TableProblem {
    NonFiniteAxis(&'static str),
    UnorderedAxis(&'static str),
    NonFiniteValue,
    SecondAxis,
    FirstAxis,
    ValueCount,
    Variable(TableVar, Kind),
}
struct TableMessage<'a> {
    at: TableAt<'a>,
    why: TableProblem,
}
impl fmt::Display for TableMessage<'_> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{} ", self.at)?;
        match self.why {
            TableProblem::NonFiniteAxis(axis) => write!(f, "has a {axis} point that is not finite"),
            TableProblem::UnorderedAxis(axis) => {
                write!(f, "has a {axis} that is not strictly increasing")
            }
            TableProblem::NonFiniteValue => f.write_str("has a value that is not finite"),
            TableProblem::SecondAxis => f.write_str("has a var_2 that disagrees with its index_2"),
            TableProblem::FirstAxis => f.write_str("has a var_1 that disagrees with its index_1"),
            TableProblem::ValueCount => {
                f.write_str("has a value count that disagrees with its axes")
            }
            TableProblem::Variable(variable, kind) => write!(
                f,
                "uses the variable {}, which a {} table does not allow (Liberty \
                 Reference Manual R-2020.09 p67)",
                liberty_name(variable),
                kind.name()
            ),
        }
    }
}
struct MissingTransition<'a> {
    master: &'a Master,
    arc: &'a TimingArc,
    delay: &'static str,
    transition: &'static str,
}
impl fmt::Display for MissingTransition<'_> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(
            f,
            "arc {} of cell {} has a {} table but no {} table",
            arc_label(self.master, self.arc),
            self.master.name,
            self.delay,
            self.transition
        )
    }
}

pub(super) fn error_text_bound(m: &Master, arc: &TimingArc) -> Result<usize, PackedPlanError> {
    let mut maximum = 0;
    for name in [
        "cell_rise",
        "cell_fall",
        "rise_transition",
        "fall_transition",
        "rise_constraint",
        "fall_constraint",
    ] {
        let at = TableAt {
            master: m,
            arc,
            name,
        };
        for why in [
            TableProblem::NonFiniteAxis("index_1"),
            TableProblem::NonFiniteAxis("index_2"),
            TableProblem::UnorderedAxis("index_1"),
            TableProblem::UnorderedAxis("index_2"),
            TableProblem::NonFiniteValue,
            TableProblem::SecondAxis,
            TableProblem::FirstAxis,
            TableProblem::ValueCount,
        ] {
            maximum = maximum.max(formatted_len(format_args!("{}", TableMessage { at, why }))?);
        }
        for variable in [
            TableVar::InputSlewPs,
            TableVar::LoadFf,
            TableVar::RelatedSlewPs,
            TableVar::ConstrainedSlewPs,
        ] {
            for kind in [Kind::Delay, Kind::Constraint] {
                maximum = maximum.max(formatted_len(format_args!(
                    "{}",
                    TableMessage {
                        at,
                        why: TableProblem::Variable(variable, kind)
                    }
                ))?);
            }
        }
    }
    for (dn, tn) in [
        ("cell_rise", "rise_transition"),
        ("cell_fall", "fall_transition"),
    ] {
        maximum = maximum.max(formatted_len(format_args!(
            "{}",
            MissingTransition {
                master: m,
                arc,
                delay: dn,
                transition: tn
            }
        ))?);
    }
    Ok(maximum)
}

fn to_u32(n: usize) -> Result<u32, Diagnostic> {
    u32::try_from(n).map_err(|_| {
        Diagnostic::new(
            INVARIANT,
            "the library set has more timing data than 32-bit offsets can address",
        )
    })
}
