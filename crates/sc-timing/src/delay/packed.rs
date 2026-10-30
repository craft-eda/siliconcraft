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
use std::ops::Range;

use crate::build::checkpoint;
use sc_api::diag::Diagnostic;
use sc_core::id::LibCellId;
use sc_db::LibSet;
use sc_db::library::{
    ArcKind, DelayKind, FittedDelay, Line, Master, Nldm, PinThresholds, Sense, SeqKind, Table,
    TableVar, Thresholds, TimingArc,
};
use sc_kernel::Job;

use crate::codes::{
    ARC_KIND_NOT_TIMED, INVARIANT, NO_FIT, TABLE_VAR_NOT_ALLOWED, TRANSITION_MISSING,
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
/// The pin overrides of the input and slew thresholds are applied. The output thresholds and
/// the derate come from the library only.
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
            output: [lib.output_rise_pct, lib.output_fall_pct],
            slew_lower: [
                pin.slew_lower_rise_pct.unwrap_or(lib.slew_lower_rise_pct),
                pin.slew_lower_fall_pct.unwrap_or(lib.slew_lower_fall_pct),
            ],
            slew_upper: [
                pin.slew_upper_rise_pct.unwrap_or(lib.slew_upper_rise_pct),
                pin.slew_upper_fall_pct.unwrap_or(lib.slew_upper_fall_pct),
            ],
            derate: lib.slew_derate,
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
    /// The plain `cap_ff` of the `from` pin: the `C_in` the gain `h = C_load / C_in` of the fit
    /// is defined with.
    pub from_cap_ff: f64,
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

/// The timing data of a [`LibSet`], packed. See the module comment.
#[derive(Clone, Debug, PartialEq, Default)]
pub struct PackedLib {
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
}

/// The six tables of an `Nldm` after packing: `cell_rise`, `cell_fall`, `rise_transition`,
/// `fall_transition`, `rise_constraint`, `fall_constraint`.
type Six = [Option<TableRef>; 6];

/// The kinds that M1a does not time, with the issue that tracks each.
const UNTIMED: [(ArcKind, &str); 7] = [
    (ArcKind::RecoveryRising, "#123"),
    (ArcKind::RecoveryFalling, "#123"),
    (ArcKind::RemovalRising, "#123"),
    (ArcKind::RemovalFalling, "#123"),
    (ArcKind::NonSeqSetupRising, "#124"),
    (ArcKind::NonSeqHoldRising, "#124"),
    (ArcKind::MinPulseWidth, "#124"),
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

impl PackedLib {
    /// Packs the timing data of every cell of `libs`.
    ///
    /// The diagnostics are notes: one `TIM0304` per arc kind that M1a does not time, with the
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
        checkpoint(job, "packed.entry")?;
        let mut p = PackedLib::default();
        let mut tables: HashMap<*const Nldm, Six> = HashMap::new();
        let mut fits: HashMap<*const FittedDelay, u32> = HashMap::new();
        let mut untimed = [0u64; UNTIMED.len()];
        for l in &libs.libs {
            checkpoint(job, "packed.library")?;
            let lib = &*l.library;
            for m in &lib.masters {
                checkpoint(job, "packed.master")?;
                let pin_start = to_u32(p.pins.len())?;
                for pin in &m.pins {
                    checkpoint(job, "packed.pin")?;
                    p.pins.push(PinRec {
                        name: pin.name.clone(),
                        cap_ff: [
                            pin.rise_cap_ff.unwrap_or(pin.cap_ff),
                            pin.fall_cap_ff.unwrap_or(pin.cap_ff),
                        ],
                        thresholds: PinThr::new(&lib.thresholds, &pin.thresholds),
                        tie: is_tie(pin),
                    });
                }
                let arc_start = to_u32(p.arcs.len())?;
                for arc in &m.arcs {
                    checkpoint(job, "packed.arc")?;
                    let rec = p.pack_arc(m, arc, &lib.delay, &mut tables, &mut fits, job)?;
                    if let Some(i) = UNTIMED.iter().position(|(k, _)| *k == arc.kind) {
                        untimed[i] += 1;
                    }
                    p.arcs.push(rec);
                }
                p.cells.push(CellRec {
                    name: m.name.clone(),
                    arcs: arc_start..to_u32(p.arcs.len())?,
                    pins: pin_start..to_u32(p.pins.len())?,
                    latch: m.seq.as_ref().is_some_and(|s| s.kind == SeqKind::Latch),
                    clock_gate: m.seq.as_ref().is_some_and(|s| s.kind == SeqKind::ClockGate),
                });
            }
        }
        let notes = UNTIMED
            .iter()
            .zip(untimed)
            .filter(|(_, n)| *n > 0)
            .map(|((kind, issue), n)| {
                Diagnostic::new(
                    ARC_KIND_NOT_TIMED,
                    format!("{n} arcs of kind {kind:?} are not timed in M1a (tracked in {issue})"),
                )
            })
            .collect();
        checkpoint(job, "packed.done")?;
        Ok((p, notes))
    }

    fn pack_arc(
        &mut self,
        m: &Master,
        arc: &TimingArc,
        delay: &DelayKind,
        tables: &mut HashMap<*const Nldm, Six>,
        fits: &mut HashMap<*const FittedDelay, u32>,
        job: Option<&Job>,
    ) -> Result<ArcRec, Diagnostic> {
        let key = std::sync::Arc::as_ptr(&arc.tables);
        let six = if let Some(s) = tables.get(&key) {
            s.clone()
        } else {
            let s = self.pack_tables(m, arc, job)?;
            tables.insert(key, s.clone());
            s
        };
        let [cr, cf, sr, sf, kr, kf] = six;
        let from_cap_ff = m.pins.get(usize::from(arc.from)).map_or(0.0, |p| p.cap_ff);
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
                    self.fits.push((**f).clone());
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
            from_cap_ff,
            unit_ps: match delay {
                DelayKind::Unit { delay_ps } => Some(*delay_ps),
                DelayKind::Liberty => None,
            },
        })
    }

    fn pack_tables(
        &mut self,
        m: &Master,
        arc: &TimingArc,
        job: Option<&Job>,
    ) -> Result<Six, Diagnostic> {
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
            checkpoint(job, "packed.table")?;
            if let Some(t) = t {
                *slot = Some(self.pack_table(t, m, arc, name, kind, job)?);
            }
        }
        // A delay table comes with the transition table of its edge (Liberty Reference Manual
        // R-2020.09 p329).
        for (d, t, dn, tn) in [
            (&out[0], &out[2], "cell_rise", "rise_transition"),
            (&out[1], &out[3], "cell_fall", "fall_transition"),
        ] {
            if d.is_some() && t.is_none() {
                return Err(Diagnostic::new(
                    TRANSITION_MISSING,
                    format!(
                        "arc {} of cell {} has a {dn} table but no {tn} table",
                        arc_label(m, arc),
                        m.name
                    ),
                ));
            }
        }
        Ok(out)
    }

    fn pack_table(
        &mut self,
        t: &Table,
        m: &Master,
        arc: &TimingArc,
        name: &str,
        kind: Kind,
        job: Option<&Job>,
    ) -> Result<TableRef, Diagnostic> {
        let at = || {
            format!(
                "table {name} of arc {} of cell {}",
                arc_label(m, arc),
                m.name
            )
        };
        let bad = |why: &str| Diagnostic::new(INVARIANT, format!("{} {why}", at()));
        for (axis, what) in [(&t.index_1, "index_1"), (&t.index_2, "index_2")] {
            let mut nonfinite = false;
            for v in axis {
                checkpoint(job, "packed.axis.finite")?;
                if !v.is_finite() {
                    nonfinite = true;
                    break;
                }
            }
            if nonfinite {
                return Err(bad(&format!("has a {what} point that is not finite")));
            }
            let mut unordered = false;
            for w in axis.windows(2) {
                checkpoint(job, "packed.axis.order")?;
                if w[0] >= w[1] {
                    unordered = true;
                    break;
                }
            }
            if unordered {
                return Err(bad(&format!(
                    "has a {what} that is not strictly increasing"
                )));
            }
        }
        for v in &t.values {
            checkpoint(job, "packed.value")?;
            if !v.is_finite() {
                return Err(bad("has a value that is not finite"));
            }
        }
        if t.var_2.is_some() == t.index_2.is_empty() {
            return Err(bad("has a var_2 that disagrees with its index_2"));
        }
        if t.var_1.is_none() != t.index_1.is_empty() || (t.var_1.is_none() && t.var_2.is_some()) {
            return Err(bad("has a var_1 that disagrees with its index_1"));
        }
        let want = if t.var_1.is_none() {
            1
        } else {
            t.index_1
                .len()
                .checked_mul(t.index_2.len().max(1))
                .ok_or_else(|| bad("has a value count that disagrees with its axes"))?
        };
        if t.values.len() != want {
            return Err(bad("has a value count that disagrees with its axes"));
        }
        for v in [t.var_1, t.var_2].into_iter().flatten() {
            if !kind.allows(v) {
                return Err(Diagnostic::new(
                    TABLE_VAR_NOT_ALLOWED,
                    format!(
                        "{} uses the variable {}, which a {} table does not allow (Liberty \
                         Reference Manual R-2020.09 p67)",
                        at(),
                        liberty_name(v),
                        kind.name()
                    ),
                ));
            }
        }
        let s1 = to_u32(self.data.len())?;
        checkpoint(job, "packed.copy.before")?;
        self.data.extend_from_slice(&t.index_1);
        checkpoint(job, "packed.copy.after")?;
        let s2 = to_u32(self.data.len())?;
        self.data.extend_from_slice(&t.index_2);
        checkpoint(job, "packed.copy.after")?;
        let v = to_u32(self.data.len())?;
        self.data.extend_from_slice(&t.values);
        checkpoint(job, "packed.copy.after")?;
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

    /// The `TIM0302` note for estimate mode: the arcs that have a delay table but no usable fit
    /// read their tables instead. `None` when every such arc has a fit. The note gives the
    /// count and names the first three arcs.
    #[must_use]
    pub fn estimate_fallback_note(&self) -> Option<Diagnostic> {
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
                    "{count} arcs have a delay table but no delay fit, so estimate mode reads \
                     their tables (first: {})",
                    first.join(", ")
                ),
            )
        })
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
fn arc_label(m: &Master, arc: &TimingArc) -> String {
    let name = |p: u16| m.pins.get(usize::from(p)).map_or("?", |p| p.name.as_str());
    format!("{} -> {}", name(arc.from), name(arc.to))
}

fn to_u32(n: usize) -> Result<u32, Diagnostic> {
    u32::try_from(n).map_err(|_| {
        Diagnostic::new(
            INVARIANT,
            "the library set has more timing data than 32-bit offsets can address",
        )
    })
}
