//! Electrical import: pins, functions, sequential behaviour and timing arcs from Liberty.
//!
//! The masters come from LEF (geometry, names, pin order). This step refines them with the
//! Liberty values, converted to ps and fF. A missing or unknown value gives a diagnostic or a
//! reported default; nothing is filled in silently.

use std::collections::{HashMap, HashSet};
use std::sync::Arc;

use sc_api::diag::Diagnostic;
use sc_db::library::{
    ArcKind, FnVar, Function, Master, MasterPin, Nldm, PinDirection, PinUse, Sense, SeqKind,
    Sequential, Table, TableVar, TimingArc,
};
use sc_io::liberty::{Cell, Library, Pin, SeqKind as LibSeqKind, TableKind, Timing};
use sc_io::liberty::{Table as LibTable, Template, expr};
use sc_io::num::Num;
use sc_io::{Span, Spanned};

use crate::codes::{
    LB0007, LB0008, LB0010, LB0015, LB0016, LB0017, LB0018, LB0019, LB0020, LB0021, LB0022, LB0023,
    LB0024, LB0025, LB0026, LB0030, LB0039, LB0040, LB0041,
};
use crate::ctx::Ctx;
use crate::function::{self, Unate};
use crate::units::{LibertyUnits, MAX_TABLE_VALUE};

struct Env<'a> {
    lib: &'a Library,
    file: &'a str,
    units: LibertyUnits,
}

/// Fills the electrical fields of `masters` from the cells of `lib`.
///
/// Sets, per master: `area_um2`, `dont_use`, `liberty_footprint`, pin direction, use,
/// capacitances, limits and functions, `seq` and the timing arcs (one [`TimingArc`] per timing group
/// and related pin). `masters` must be sorted by name. A Liberty cell without a master, or a
/// repeated cell, is skipped: the merge step reports both. A pin repeated inside a cell is
/// `LB0041`.
pub(crate) fn apply(
    lib: &Library,
    file: &str,
    units: LibertyUnits,
    masters: &mut [Master],
    ctx: &mut Ctx,
) {
    let env = Env { lib, file, units };
    let mut seen: HashSet<&str> = HashSet::new();
    for cell in &lib.cells {
        if !seen.insert(cell.name.as_str()) {
            continue;
        }
        if let Ok(i) = masters.binary_search_by(|m| m.name.as_str().cmp(&cell.name)) {
            cell_electrical(&env, cell, &mut masters[i], ctx);
        }
    }
}

fn scale(n: &Num, exp: i32, what: &str, env: &Env<'_>, span: Span, ctx: &mut Ctx) -> Option<f64> {
    let v = n.scaled(exp);
    if v.is_finite() {
        Some(v)
    } else {
        ctx.emit(
            LB0007,
            format!("{what} is not finite after unit conversion"),
            Some(span.loc(env.file)),
        );
        None
    }
}

/// Like [`scale`], for a table axis point or value: it must also be within
/// `MAX_TABLE_VALUE`, else `LB0030`.
fn table_number(
    n: &Num,
    exp: i32,
    what: &str,
    env: &Env<'_>,
    span: Span,
    ctx: &mut Ctx,
) -> Option<f64> {
    let v = scale(n, exp, what, env, span, ctx)?;
    if v.abs() > MAX_TABLE_VALUE {
        ctx.emit(
            LB0030,
            format!("{what} {v} is outside the range of +-{MAX_TABLE_VALUE:e}"),
            Some(span.loc(env.file)),
        );
        return None;
    }
    Some(v)
}

fn cell_electrical(env: &Env<'_>, cell: &Cell, m: &mut Master, ctx: &mut Ctx) {
    if let Some(a) = &cell.area {
        m.area_um2 = Some(a.value);
        ctx.fold(
            LB0019,
            "area",
            "Liberty area has no unit; assuming square microns",
            Some(cell.span.loc(env.file)),
        );
    } else {
        // Liberty RM 2-5: without an area statement the default is 0.
        m.area_um2 = Some(0.0);
        ctx.fold(
            LB0020,
            "cell area",
            "cell without area; using 0 (Liberty RM 2-5)",
            Some(cell.span.loc(env.file)),
        );
    }
    m.dont_use = cell.dont_use;
    m.has_liberty = true;
    m.liberty_footprint.clone_from(&cell.footprint);

    let mut names: HashSet<&str> = HashSet::new();
    let mut pins: Vec<&Pin> = Vec::new();
    for p in &cell.pins {
        if names.insert(p.name.as_str()) {
            pins.push(p);
        } else {
            ctx.push(
                Diagnostic::error(
                    LB0041,
                    format!("cell {}: duplicate pin `{}`", cell.name, p.name),
                )
                .at(p.span.loc(env.file)),
            );
        }
    }
    let index: HashMap<String, u16> = m
        .pins
        .iter()
        .enumerate()
        .filter_map(|(i, p)| Some((p.name.clone(), u16::try_from(i).ok()?)))
        .collect();

    for p in &pins {
        if let Some(&i) = index.get(&p.name) {
            pin_fields(env, cell, p, &mut m.pins[usize::from(i)], ctx);
        }
    }
    functions(env, cell, &pins, &index, m, ctx);
    for p in &pins {
        match index.get(&p.name) {
            Some(&to) => {
                for t in &p.timing {
                    arcs(env, cell, &index, to, t, m, ctx);
                }
            }
            None => {
                if let Some(t) = p.timing.first() {
                    ctx.emit(
                        LB0025,
                        format!(
                            "cell {}: pin `{}` has timing but is not a pin of the macro",
                            cell.name, p.name
                        ),
                        Some(t.span.loc(env.file)),
                    );
                }
            }
        }
    }
}

fn direction(env: &Env<'_>, cell: &Cell, p: &Pin, mp: &mut MasterPin, ctx: &mut Ctx) {
    let at = Some(p.span.loc(env.file));
    let Some(d) = p.direction.as_deref() else {
        // Liberty RM 3-12: the default direction is input.
        ctx.fold(
            LB0020,
            "pin direction",
            "pin without direction; using input (Liberty RM 3-12)",
            at,
        );
        mp.direction = PinDirection::Input;
        return;
    };
    let known = [
        ("input", PinDirection::Input),
        ("output", PinDirection::Output),
        ("inout", PinDirection::Inout),
        ("internal", PinDirection::Internal),
    ];
    if let Some((_, dir)) = known.iter().find(|(n, _)| d.eq_ignore_ascii_case(n)) {
        mp.direction = *dir;
    } else {
        ctx.emit(
            LB0016,
            format!(
                "cell {}: pin `{}`: unknown direction `{d}`",
                cell.name, p.name
            ),
            at,
        );
    }
}

fn pin_fields(env: &Env<'_>, cell: &Cell, p: &Pin, mp: &mut MasterPin, ctx: &mut Ctx) {
    direction(env, cell, p, mp, ctx);
    if p.clock && mp.use_ == PinUse::Signal {
        mp.use_ = PinUse::Clock;
    }
    let cap = env.units.cap_exp10;
    let time = env.units.time_exp10;
    let mut get = |n: &Option<Num>, exp: i32, what: &str| {
        n.as_ref()
            .and_then(|n| scale(n, exp, &format!("pin {} {what}", p.name), env, p.span, ctx))
    };
    let c = get(&p.capacitance, cap, "capacitance");
    mp.rise_cap_ff = get(&p.rise_capacitance, cap, "rise_capacitance");
    mp.fall_cap_ff = get(&p.fall_capacitance, cap, "fall_capacitance");
    mp.max_transition_ps = get(&p.max_transition, time, "max_transition");
    mp.max_cap_ff = get(&p.max_capacitance, cap, "max_capacitance");
    let derived = match (mp.rise_cap_ff, mp.fall_cap_ff) {
        (Some(r), Some(f)) => Some(r.max(f)),
        (r, f) => r.or(f),
    };
    if c.is_none() && derived.is_some() {
        ctx.fold(
            LB0039,
            "pin capacitance",
            "pin without capacitance; using the larger of rise_capacitance and fall_capacitance",
            Some(p.span.loc(env.file)),
        );
    }
    mp.cap_ff = c.or(derived).unwrap_or(0.0);
    if matches!(mp.direction, PinDirection::Input | PinDirection::Inout) && mp.cap_ff == 0.0 {
        ctx.fold(
            LB0010,
            "input cap",
            "input pin has no capacitance or zero capacitance",
            Some(p.span.loc(env.file)),
        );
    }
}

/// Parses and lowers one function text. An error is reported and gives `None`.
fn lower_text(
    env: &Env<'_>,
    text: &Spanned<String>,
    vars: &dyn Fn(&str) -> Option<FnVar>,
    ctx: &mut Ctx,
) -> Option<Function> {
    let e = match expr::parse(&text.value, text.span, env.file) {
        Ok(e) => e,
        Err(d) => {
            ctx.push(d);
            return None;
        }
    };
    match function::lower(&e, vars) {
        Ok(f) => Some(f),
        Err(msg) => {
            ctx.emit(
                LB0022,
                format!("function `{}`: {msg}", text.value),
                Some(text.span.loc(env.file)),
            );
            None
        }
    }
}

fn functions(
    env: &Env<'_>,
    cell: &Cell,
    pins: &[&Pin],
    index: &HashMap<String, u16>,
    m: &mut Master,
    ctx: &mut Ctx,
) {
    let mut vars: HashMap<&str, FnVar> = HashMap::new();
    if let Some(s) = &cell.seq {
        vars.insert(s.state.0.as_str(), FnVar::State(0));
        vars.insert(s.state.1.as_str(), FnVar::State(1));
    }
    for (i, mp) in m.pins.iter().enumerate() {
        if matches!(mp.direction, PinDirection::Input | PinDirection::Inout)
            && let Ok(i) = u16::try_from(i)
        {
            vars.insert(mp.name.as_str(), FnVar::Pin(i));
        }
    }
    let resolve = |n: &str| vars.get(n).copied();

    if cell.has_statetable {
        ctx.fold(
            LB0008,
            "statetable",
            "cell has a statetable; it gets no logic function",
            Some(cell.span.loc(env.file)),
        );
    }
    let mut results: Vec<(u16, Option<Function>, Option<Function>)> = Vec::new();
    for p in pins {
        let Some(&i) = index.get(&p.name) else {
            continue;
        };
        let f = match (&p.function, cell.has_statetable) {
            (Some(t), false) => lower_text(env, t, &resolve, ctx),
            _ => None,
        };
        let ts = p
            .three_state
            .as_ref()
            .and_then(|t| lower_text(env, t, &resolve, ctx));
        results.push((i, f, ts));
    }
    let seq = cell
        .seq
        .as_ref()
        .and_then(|s| sequential(env, s, &resolve, ctx));
    for (i, f, ts) in results {
        let mp = &mut m.pins[usize::from(i)];
        mp.function = f;
        mp.three_state = ts;
    }
    m.seq = seq;
}

fn sequential(
    env: &Env<'_>,
    s: &sc_io::liberty::Seq,
    resolve: &dyn Fn(&str) -> Option<FnVar>,
    ctx: &mut Ctx,
) -> Option<Sequential> {
    let (clk_name, next_name) = match s.kind {
        LibSeqKind::Ff => ("clocked_on", "next_state"),
        LibSeqKind::Latch => ("enable", "data_in"),
    };
    let mut need = |v: &Option<Spanned<String>>, name: &str| {
        if v.is_none() {
            ctx.emit(
                LB0018,
                format!("sequential group has no {name}"),
                Some(s.span.loc(env.file)),
            );
        }
        v.as_ref().and_then(|t| lower_text(env, t, resolve, ctx))
    };
    let clocked_on = need(&s.clocked_on, clk_name);
    let next_state = need(&s.next_state, next_name);
    let clear = s
        .clear
        .as_ref()
        .and_then(|t| lower_text(env, t, resolve, ctx));
    let preset = s
        .preset
        .as_ref()
        .and_then(|t| lower_text(env, t, resolve, ctx));
    Some(Sequential {
        kind: match s.kind {
            LibSeqKind::Ff => SeqKind::Flop,
            LibSeqKind::Latch => SeqKind::Latch,
        },
        clocked_on: clocked_on?,
        next_state: next_state?,
        clear,
        preset,
    })
}

/// What to do with a timing group, by its `timing_type`.
enum Kind {
    /// Store arcs of this kind.
    Store(ArcKind),
    /// A valid Liberty timing type that is not stored; reported, the group is skipped.
    Skip,
    /// Not a Liberty timing type; reported as an error.
    Bad,
}

/// The 35 values of `timing_type` (Liberty RM 3-103): combinational, sequential, non-sequential
/// and no-change. A value outside this set is `LB0017`.
#[cfg(test)]
const TIMING_TYPES: [&str; 35] = [
    "combinational",
    "combinational_rise",
    "combinational_fall",
    "three_state_disable",
    "three_state_disable_rise",
    "three_state_disable_fall",
    "three_state_enable",
    "three_state_enable_rise",
    "three_state_enable_fall",
    "rising_edge",
    "falling_edge",
    "preset",
    "clear",
    "hold_rising",
    "hold_falling",
    "setup_rising",
    "setup_falling",
    "recovery_rising",
    "recovery_falling",
    "skew_rising",
    "skew_falling",
    "removal_rising",
    "removal_falling",
    "min_pulse_width",
    "minimum_period",
    "max_clock_tree_path",
    "min_clock_tree_path",
    "non_seq_setup_rising",
    "non_seq_setup_falling",
    "non_seq_hold_rising",
    "non_seq_hold_falling",
    "nochange_high_high",
    "nochange_high_low",
    "nochange_low_high",
    "nochange_low_low",
];

/// Valid Liberty timing types that have no [`ArcKind`].
const NOT_STORED: [&str; 15] = [
    "three_state_enable_rise",
    "three_state_enable_fall",
    "three_state_disable_rise",
    "three_state_disable_fall",
    "non_seq_setup_falling",
    "non_seq_hold_falling",
    "skew_rising",
    "skew_falling",
    "nochange_high_high",
    "nochange_high_low",
    "nochange_low_high",
    "nochange_low_low",
    "min_clock_tree_path",
    "max_clock_tree_path",
    "minimum_period",
];

fn arc_kind(env: &Env<'_>, t: &Timing, ctx: &mut Ctx) -> Kind {
    let Some(name) = t.timing_type.as_deref() else {
        ctx.fold(
            LB0020,
            "timing_type",
            "timing group without timing_type; using combinational (Liberty RM 3-104)",
            Some(t.span.loc(env.file)),
        );
        return Kind::Store(ArcKind::Combinational);
    };
    let kind = match name {
        // The rise and fall forms keep the tables the group has.
        "combinational" | "combinational_rise" | "combinational_fall" => ArcKind::Combinational,
        "rising_edge" => ArcKind::RisingEdge,
        "falling_edge" => ArcKind::FallingEdge,
        "setup_rising" => ArcKind::SetupRising,
        "setup_falling" => ArcKind::SetupFalling,
        "hold_rising" => ArcKind::HoldRising,
        "hold_falling" => ArcKind::HoldFalling,
        "recovery_rising" => ArcKind::RecoveryRising,
        "recovery_falling" => ArcKind::RecoveryFalling,
        "removal_rising" => ArcKind::RemovalRising,
        "removal_falling" => ArcKind::RemovalFalling,
        "non_seq_setup_rising" => ArcKind::NonSeqSetupRising,
        "non_seq_hold_rising" => ArcKind::NonSeqHoldRising,
        "min_pulse_width" => ArcKind::MinPulseWidth,
        "clear" => ArcKind::Clear,
        "preset" => ArcKind::Preset,
        "three_state_enable" => ArcKind::ThreeStateEnable,
        "three_state_disable" => ArcKind::ThreeStateDisable,
        other if NOT_STORED.contains(&other) => {
            ctx.fold(
                LB0021,
                other,
                &format!("timing_type `{other}`: arc kind not stored; the group is skipped"),
                Some(t.span.loc(env.file)),
            );
            return Kind::Skip;
        }
        other => {
            ctx.emit(
                LB0017,
                format!("unknown timing_type `{other}`"),
                Some(t.span.loc(env.file)),
            );
            return Kind::Bad;
        }
    };
    Kind::Store(kind)
}

/// The `timing_sense` of a group: `Ok(None)` when missing, `Err` (reported) when unknown.
fn explicit_sense(env: &Env<'_>, t: &Timing, ctx: &mut Ctx) -> Result<Option<Sense>, ()> {
    match t.timing_sense.as_deref() {
        None => Ok(None),
        Some("positive_unate") => Ok(Some(Sense::Positive)),
        Some("negative_unate") => Ok(Some(Sense::Negative)),
        Some("non_unate") => Ok(Some(Sense::Non)),
        Some(other) => {
            ctx.emit(
                LB0016,
                format!("unknown timing_sense `{other}`"),
                Some(t.span.loc(env.file)),
            );
            Err(())
        }
    }
}

/// The sense of one arc. A missing `timing_sense` of a combinational arc is derived from the
/// output function in the related pin. When it cannot be derived (no function, the function
/// does not use the related pin, or a sequential arc) the sense is `Non`, reported as a note.
fn derived_sense(
    env: &Env<'_>,
    t: &Timing,
    kind: ArcKind,
    function: Option<&Function>,
    from: u16,
    ctx: &mut Ctx,
) -> Sense {
    let derived = function
        .filter(|_| kind == ArcKind::Combinational)
        .and_then(|f| function::unateness(f, FnVar::Pin(from)));
    match derived {
        Some(Unate::Positive) => Sense::Positive,
        Some(Unate::Negative) => Sense::Negative,
        Some(Unate::Non) => Sense::Non,
        None => {
            ctx.fold(
                LB0020,
                "timing_sense",
                "timing_sense missing and not derivable from a function; using non_unate",
                Some(t.span.loc(env.file)),
            );
            Sense::Non
        }
    }
}

fn arcs(
    env: &Env<'_>,
    cell: &Cell,
    index: &HashMap<String, u16>,
    to: u16,
    t: &Timing,
    m: &mut Master,
    ctx: &mut Ctx,
) {
    let kind = match arc_kind(env, t, ctx) {
        Kind::Store(k) => Some(k),
        Kind::Skip => return,
        Kind::Bad => None,
    };
    let explicit = explicit_sense(env, t, ctx);
    let tables = nldm(env, t, ctx).map(Arc::new);
    if t.related_pin.is_empty() {
        ctx.emit(
            LB0018,
            format!("cell {}: timing group has no related_pin", cell.name),
            Some(t.span.loc(env.file)),
        );
    }
    if matches!(kind, Some(ArcKind::Clear | ArcKind::Preset)) && matches!(explicit, Ok(None)) {
        // Liberty RM 3-103: clear and preset arcs require a timing_sense.
        ctx.emit(
            LB0018,
            format!(
                "cell {}: clear or preset timing group has no timing_sense (Liberty RM 3-103)",
                cell.name
            ),
            Some(t.span.loc(env.file)),
        );
        return;
    }
    let function = m.pins[usize::from(to)].function.clone();
    for rel in &t.related_pin {
        let Some(&from) = index.get(rel) else {
            ctx.emit(
                LB0025,
                format!(
                    "cell {}: related_pin `{rel}` is not a pin of the macro",
                    cell.name
                ),
                Some(t.span.loc(env.file)),
            );
            continue;
        };
        let (Some(kind), Ok(explicit), Some(tables)) = (kind, explicit, &tables) else {
            continue;
        };
        let sense =
            explicit.unwrap_or_else(|| derived_sense(env, t, kind, function.as_ref(), from, ctx));
        m.arcs.push(TimingArc {
            from,
            to,
            kind,
            sense,
            when: t.when.clone(),
            tables: tables.clone(),
            fit: None,
        });
    }
}

fn nldm(env: &Env<'_>, t: &Timing, ctx: &mut Ctx) -> Option<Nldm> {
    let mut out = Nldm::default();
    let mut ok = true;
    for (kind, lt) in &t.tables {
        let slot = match kind {
            TableKind::CellRise => &mut out.cell_rise,
            TableKind::CellFall => &mut out.cell_fall,
            TableKind::RiseTransition => &mut out.rise_transition,
            TableKind::FallTransition => &mut out.fall_transition,
            TableKind::RiseConstraint => &mut out.rise_constraint,
            TableKind::FallConstraint => &mut out.fall_constraint,
        };
        if slot.is_some() {
            ctx.emit(
                LB0026,
                format!("timing group has the table {kind:?} twice"),
                Some(lt.span.loc(env.file)),
            );
            ok = false;
            continue;
        }
        match table(env, lt, ctx) {
            Some(tab) => *slot = Some(tab),
            None => ok = false,
        }
    }
    ok.then_some(out)
}

/// A table of the built-in `scalar` template: one value, no axes.
fn is_scalar(env: &Env<'_>, t: &LibTable) -> bool {
    t.template == "scalar" && !env.lib.templates.iter().any(|x| x.name == "scalar")
}

/// A constant table: the one value of a `scalar` table.
fn constant(env: &Env<'_>, t: &LibTable, ctx: &mut Ctx) -> Option<Table> {
    if !t.index.is_empty() || t.values.len() != 1 {
        ctx.emit(
            LB0015,
            "a scalar table needs exactly one value and no index",
            Some(t.span.loc(env.file)),
        );
        return None;
    }
    let value = table_number(
        &t.values[0],
        env.units.time_exp10,
        "table value",
        env,
        t.span,
        ctx,
    )?;
    Some(Table {
        var_1: None,
        index_1: Vec::new(),
        var_2: None,
        index_2: Vec::new(),
        values: vec![value],
    })
}

fn table_var(name: &str, units: LibertyUnits) -> Option<(TableVar, i32)> {
    match name {
        "input_net_transition" => Some((TableVar::InputSlewPs, units.time_exp10)),
        "total_output_net_capacitance" => Some((TableVar::LoadFf, units.cap_exp10)),
        "related_pin_transition" => Some((TableVar::RelatedSlewPs, units.time_exp10)),
        "constrained_pin_transition" => Some((TableVar::ConstrainedSlewPs, units.time_exp10)),
        _ => None,
    }
}

/// The axis `i` of a table: the table's own index, else the template's.
fn axis<'a>(t: &'a LibTable, tpl: &'a Template, i: usize) -> Option<&'a [Num]> {
    t.index
        .get(i)
        .filter(|v| !v.is_empty())
        .or_else(|| tpl.index.get(i).filter(|v| !v.is_empty()))
        .map(Vec::as_slice)
}

/// Converts one Liberty table. Only the template of this table is looked at. An error is
/// reported at the table and gives `None`.
fn table(env: &Env<'_>, t: &LibTable, ctx: &mut Ctx) -> Option<Table> {
    let at = || Some(t.span.loc(env.file));
    if is_scalar(env, t) {
        return constant(env, t, ctx);
    }
    let Some(tpl) = env.lib.templates.iter().find(|x| x.name == t.template) else {
        ctx.emit(
            LB0023,
            format!("unknown table template `{}`", t.template),
            at(),
        );
        return None;
    };
    let n_axes = tpl.variables.len();
    if !(1..=2).contains(&n_axes) {
        ctx.emit(
            LB0024,
            format!(
                "table template `{}` has {n_axes} variables; 1 or 2 are supported",
                tpl.name
            ),
            at(),
        );
        return None;
    }
    if t.index.len() > n_axes {
        ctx.emit(
            LB0015,
            format!(
                "table has {} indexes but its template has {n_axes} variables",
                t.index.len()
            ),
            at(),
        );
        return None;
    }
    let mut vars: Vec<TableVar> = Vec::new();
    let mut axes: Vec<Vec<f64>> = Vec::new();
    for (i, name) in tpl.variables.iter().enumerate() {
        let Some((var, exp)) = table_var(name, env.units) else {
            ctx.emit(LB0040, format!("unsupported table variable `{name}`"), at());
            return None;
        };
        let Some(nums) = axis(t, tpl, i) else {
            ctx.emit(
                LB0018,
                format!("table has no index_{} and its template has none", i + 1),
                at(),
            );
            return None;
        };
        let mut pts = Vec::with_capacity(nums.len());
        for n in nums {
            pts.push(table_number(n, exp, "table index", env, t.span, ctx)?);
        }
        if pts.windows(2).any(|w| w[0] >= w[1]) {
            ctx.emit(
                LB0015,
                format!("table index_{} is not strictly increasing", i + 1),
                at(),
            );
            return None;
        }
        vars.push(var);
        axes.push(pts);
    }
    let want = axes.iter().map(Vec::len).product::<usize>();
    if t.values.len() != want {
        ctx.emit(
            LB0015,
            format!(
                "table has {} values but its indexes need {want}",
                t.values.len()
            ),
            at(),
        );
        return None;
    }
    let mut values = Vec::with_capacity(want);
    for n in &t.values {
        values.push(table_number(
            n,
            env.units.time_exp10,
            "table value",
            env,
            t.span,
            ctx,
        )?);
    }
    let mut axes = axes.into_iter();
    let index_1 = axes.next()?;
    let index_2 = axes.next().unwrap_or_default();
    Some(Table {
        var_1: Some(vars[0]),
        index_1,
        var_2: vars.get(1).copied(),
        index_2,
        values,
    })
}

#[cfg(test)]
pub(crate) mod tests {
    use std::sync::OnceLock;

    use sc_api::diag::{Diagnostic, Severity};
    use sc_db::library::{Function, TableVar};

    use super::*;
    use crate::physical::tests::{TECH, lef};
    use crate::{physical, units};

    const INV_LEF: &str = "MACRO inv\n CLASS CORE ;\n SIZE 1 BY 2 ;\n PIN A\n DIRECTION INPUT ;\n USE SIGNAL ;\n END A\n PIN Y\n DIRECTION OUTPUT ;\n USE SIGNAL ;\n END Y\nEND inv\n";

    const NS_PF: &str = "time_unit : \"1ns\";\ncapacitive_load_unit (1.0, pf);";
    const PS_FF: &str = "time_unit : \"1ps\";\ncapacitive_load_unit (1, ff);";

    const TPL: &str = "lu_table_template (del) { variable_1 : input_net_transition; variable_2 : total_output_net_capacitance; index_1 (\"0.1, 0.2\"); index_2 (\"0.001, 0.002\"); }";
    const TPL_PS: &str = "lu_table_template (del) { variable_1 : input_net_transition; variable_2 : total_output_net_capacitance; index_1 (\"100, 200\"); index_2 (\"1, 2\"); }";

    /// The `inv` cell with its numbers filled in.
    fn inv(cap: &str, max_tr: &str, max_cap: &str, vals: [&str; 4]) -> String {
        format!(
            "cell (inv) {{ pin (A) {{ direction : input; capacitance : {cap}; max_transition : {max_tr}; }} pin (Y) {{ direction : output; function : \"!A\"; max_capacitance : {max_cap}; timing () {{ related_pin : \"A\"; timing_type : combinational; timing_sense : negative_unate; cell_rise (del) {{ values (\"{}, {}\", \"{}, {}\"); }} }} }} }}",
            vals[0], vals[1], vals[2], vals[3]
        )
    }

    fn masters_of(lef_src: &str) -> Vec<Master> {
        let tech_lef = lef(TECH);
        let cells = lef(lef_src);
        let mut ctx = Ctx::new();
        let (dbu, _, layers, sites) = physical::tech(&tech_lef, "t.tlef", &mut ctx).unwrap();
        let m = physical::masters(&[("c.lef", &cells)], dbu, &layers, &sites, &mut ctx);
        assert!(ctx.finish().iter().all(|d| d.severity != Severity::Error));
        m
    }

    /// Reads `body` as a Liberty library with `header` and runs units and the electrical import.
    fn run(header: &str, body: &str, lef_src: &str) -> (Vec<Master>, Vec<Diagnostic>) {
        run_with(header, body, lef_src, |_| {})
    }

    /// Like `run`, with a change to the parsed library before the import. Most fixtures leave
    /// out `area`; the note for that is dropped here and tested with [`run_all`].
    fn run_with(
        header: &str,
        body: &str,
        lef_src: &str,
        change: impl FnOnce(&mut sc_io::liberty::Library),
    ) -> (Vec<Master>, Vec<Diagnostic>) {
        let (masters, mut diags) = run_all(header, body, lef_src, change);
        diags.retain(|d| !d.message.starts_with("cell without area"));
        (masters, diags)
    }

    /// Like `run_with`, with every diagnostic kept.
    fn run_all(
        header: &str,
        body: &str,
        lef_src: &str,
        change: impl FnOnce(&mut sc_io::liberty::Library),
    ) -> (Vec<Master>, Vec<Diagnostic>) {
        let src = format!("library (t) {{\n{header}\n{body}\n}}\n");
        let mut lib = sc_io::liberty::read(src.as_bytes(), "t.lib").unwrap().0;
        change(&mut lib);
        let mut masters = masters_of(lef_src);
        let mut ctx = Ctx::new();
        if let Some(u) = units::from_liberty(&lib, "t.lib", &mut ctx) {
            apply(&lib, "t.lib", u, &mut masters, &mut ctx);
        }
        (masters, ctx.finish())
    }

    fn codes(d: &[Diagnostic]) -> Vec<&str> {
        d.iter().map(|d| d.code.as_str()).collect()
    }

    #[test]
    fn units_are_equivalent() {
        let a = run(
            NS_PF,
            &format!(
                "{TPL}\n{}",
                inv("0.002", "1.5", "0.04", ["0.11", "0.12", "0.13", "0.14"])
            ),
            INV_LEF,
        );
        let b = run(
            PS_FF,
            &format!(
                "{TPL_PS}\n{}",
                inv("2", "1500", "40", ["110", "120", "130", "140"])
            ),
            INV_LEF,
        );
        assert!(a.1.is_empty(), "{:?}", a.1);
        assert!(b.1.is_empty(), "{:?}", b.1);
        assert_eq!(a.0[0].pins, b.0[0].pins);
        assert_eq!(a.0[0].arcs, b.0[0].arcs);
        assert_eq!(a.0[0], b.0[0]);
        // Exact values, not nearly equal ones.
        let pin_a = &a.0[0].pins[0];
        assert_eq!(pin_a.cap_ff.to_bits(), 2.0_f64.to_bits());
        assert_eq!(
            pin_a.max_transition_ps.unwrap().to_bits(),
            1500.0_f64.to_bits()
        );
        assert_eq!(
            a.0[0].pins[1].max_cap_ff.unwrap().to_bits(),
            40.0_f64.to_bits()
        );
        let t = a.0[0].arcs[0].tables.cell_rise.as_ref().unwrap();
        assert_eq!(
            t.values.iter().map(|v| v.to_bits()).collect::<Vec<_>>(),
            [110.0_f64, 120.0, 130.0, 140.0].map(f64::to_bits)
        );
    }

    #[test]
    fn table_uses_template_index() {
        let (m, d) = run(
            NS_PF,
            &format!(
                "{TPL}\n{}",
                inv("0.002", "1.5", "0.04", ["0.11", "0.12", "0.13", "0.14"])
            ),
            INV_LEF,
        );
        assert!(d.is_empty(), "{d:?}");
        let t = m[0].arcs[0].tables.cell_rise.as_ref().unwrap();
        assert_eq!(t.var_1, Some(TableVar::InputSlewPs));
        assert_eq!(t.var_2, Some(TableVar::LoadFf));
        assert_eq!(t.index_1, [100.0, 200.0]);
        assert_eq!(t.index_2, [1.0, 2.0]);
        assert_eq!(m[0].arcs[0].kind, ArcKind::Combinational);
        assert_eq!(m[0].arcs[0].sense, Sense::Negative);
        assert_eq!((m[0].arcs[0].from, m[0].arcs[0].to), (0, 1));
    }

    #[test]
    fn local_index_overrides_template() {
        let cell = "cell (inv) { pin (A) { direction : input; capacitance : 0.002; } pin (Y) { direction : output; timing () { related_pin : \"A\"; timing_type : combinational; timing_sense : negative_unate; cell_rise (del) { index_1 (\"0.3, 0.4\"); index_2 (\"0.005, 0.006\"); values (\"1, 2\", \"3, 4\"); } } } }";
        let (m, d) = run(NS_PF, &format!("{TPL}\n{cell}"), INV_LEF);
        assert!(d.is_empty(), "{d:?}");
        let t = m[0].arcs[0].tables.cell_rise.as_ref().unwrap();
        assert_eq!(t.index_1, [300.0, 400.0]);
        assert_eq!(t.index_2, [5.0, 6.0]);
    }

    const WAVE: &str = "lu_table_template (driver_waveform_template) { variable_1 : input_net_transition; variable_2 : normalized_voltage; index_1 (\"1, 2\"); index_2 (\"0, 1\"); }";

    #[test]
    fn unused_template_variable_is_fine() {
        let (_, d) = run(
            NS_PF,
            &format!(
                "{TPL}\n{WAVE}\n{}",
                inv("0.002", "1.5", "0.04", ["1", "2", "3", "4"])
            ),
            INV_LEF,
        );
        assert!(d.is_empty(), "{d:?}");
        let cell = "cell (inv) { pin (A) { direction : input; capacitance : 0.002; } pin (Y) { direction : output; timing () { related_pin : \"A\"; timing_type : combinational; timing_sense : negative_unate; cell_rise (driver_waveform_template) { values (\"1, 2\", \"3, 4\"); } } } }";
        let (m, d) = run(NS_PF, &format!("{WAVE}\n{cell}"), INV_LEF);
        assert_eq!(codes(&d), ["LB0040"]);
        assert_eq!(m[0].arcs.len(), 0);
    }

    fn one_timing(attrs: &str, table: &str) -> String {
        format!(
            "{TPL}\ncell (inv) {{ pin (A) {{ direction : input; capacitance : 0.002; }} pin (Y) {{ direction : output; timing () {{ related_pin : \"A\"; {attrs} {table} }} }} }}"
        )
    }

    const OK_TABLE: &str = "cell_rise (del) { values (\"1, 2\", \"3, 4\"); }";

    #[test]
    fn unknown_timing_type_is_error() {
        let (m, d) = run(
            NS_PF,
            &one_timing("timing_type : foo; timing_sense : non_unate;", OK_TABLE),
            INV_LEF,
        );
        assert_eq!(codes(&d), ["LB0017"]);
        assert_eq!(m[0].arcs.len(), 0);
    }

    #[test]
    fn missing_type_and_sense_are_reported_defaults() {
        let (m, d) = run(NS_PF, &one_timing("", OK_TABLE), INV_LEF);
        assert_eq!(codes(&d), ["LB0020", "LB0020"]);
        assert!(d.iter().all(|d| d.severity == Severity::Note));
        assert_eq!(m[0].arcs[0].kind, ArcKind::Combinational);
        assert_eq!(m[0].arcs[0].sense, Sense::Non);
    }

    #[test]
    fn all_35_timing_types_are_known() {
        for ty in TIMING_TYPES {
            let sense = "timing_sense : non_unate;";
            let (_, d) = run(
                NS_PF,
                &one_timing(&format!("timing_type : {ty}; {sense}"), OK_TABLE),
                INV_LEF,
            );
            assert!(
                d.iter().all(|d| d.code != LB0017),
                "{ty} is a published timing_type: {d:?}"
            );
        }
        for ty in ["retaining_rise", "retaining_fall", "foo", "Combinational"] {
            let (_, d) = run(
                NS_PF,
                &one_timing(
                    &format!("timing_type : {ty}; timing_sense : non_unate;"),
                    OK_TABLE,
                ),
                INV_LEF,
            );
            assert_eq!(codes(&d), ["LB0017"], "{ty}");
        }
    }

    #[test]
    fn clear_and_preset_need_a_timing_sense() {
        for ty in ["clear", "preset"] {
            let (m, d) = run(
                NS_PF,
                &one_timing(&format!("timing_type : {ty};"), OK_TABLE),
                INV_LEF,
            );
            assert_eq!(codes(&d), ["LB0018"], "{ty}");
            assert!(d[0].message.contains("RM 3-103"));
            assert_eq!(m[0].arcs.len(), 0);
            let (m, d) = run(
                NS_PF,
                &one_timing(
                    &format!("timing_type : {ty}; timing_sense : positive_unate;"),
                    OK_TABLE,
                ),
                INV_LEF,
            );
            assert!(d.is_empty(), "{d:?}");
            assert_eq!(m[0].arcs.len(), 1);
        }
    }

    #[test]
    fn missing_type_note_cites_the_reference() {
        let (_, d) = run(
            NS_PF,
            &one_timing("timing_sense : non_unate;", OK_TABLE),
            INV_LEF,
        );
        assert_eq!(codes(&d), ["LB0020"]);
        assert!(d[0].message.contains("RM 3-104"), "{}", d[0].message);
    }

    #[test]
    fn unknown_sense_is_error() {
        let (_, d) = run(
            NS_PF,
            &one_timing(
                "timing_type : combinational; timing_sense : sideways;",
                OK_TABLE,
            ),
            INV_LEF,
        );
        assert_eq!(codes(&d), ["LB0016"]);
    }

    #[test]
    fn scalar_table_is_a_constant_table() {
        let t = "cell_rise (scalar) { values (\"0.001\"); }";
        let (m, d) = run(
            NS_PF,
            &one_timing("timing_type : combinational; timing_sense : non_unate;", t),
            INV_LEF,
        );
        assert!(d.is_empty(), "{d:?}");
        let tab = m[0].arcs[0].tables.cell_rise.as_ref().unwrap();
        assert_eq!(tab.var_1, None);
        assert_eq!(tab.var_2, None);
        assert_eq!(tab.index_1.len() + tab.index_2.len(), 0);
        assert_eq!(
            tab.values.iter().map(|v| v.to_bits()).collect::<Vec<_>>(),
            [1.0_f64.to_bits()]
        );
    }

    #[test]
    fn scalar_table_with_two_values_is_error() {
        let t = "cell_rise (scalar) { values (\"1, 2\"); }";
        let (m, d) = run(
            NS_PF,
            &one_timing("timing_type : combinational; timing_sense : non_unate;", t),
            INV_LEF,
        );
        assert_eq!(codes(&d), ["LB0015"]);
        assert_eq!(m[0].arcs.len(), 0);
    }

    #[test]
    fn three_variable_template_is_error() {
        let (_, d) = run_with(
            NS_PF,
            &one_timing(
                "timing_type : combinational; timing_sense : non_unate;",
                OK_TABLE,
            ),
            INV_LEF,
            |lib| {
                lib.templates[0]
                    .variables
                    .push("input_net_transition".into());
            },
        );
        assert_eq!(codes(&d), ["LB0024"]);
    }

    #[test]
    fn combinational_rise_keeps_the_tables_present() {
        let t = "cell_rise (del) { values (\"1, 2\", \"3, 4\"); }";
        let (m, d) = run(
            NS_PF,
            &one_timing(
                "timing_type : combinational_rise; timing_sense : non_unate;",
                t,
            ),
            INV_LEF,
        );
        assert!(d.is_empty(), "{d:?}");
        let arc = &m[0].arcs[0];
        assert_eq!(arc.kind, ArcKind::Combinational);
        assert!(arc.tables.cell_rise.is_some() && arc.tables.cell_fall.is_none());
    }

    #[test]
    fn valid_but_unstored_timing_types_are_folded_warnings() {
        let attrs = "timing_type : skew_rising; timing_sense : non_unate;";
        let group = format!("timing () {{ related_pin : \"A\"; {attrs} {OK_TABLE} }}");
        let cell = format!(
            "{TPL}\ncell (inv) {{ pin (A) {{ direction : input; capacitance : 0.002; }} pin (Y) {{ direction : output; {group} {group} }} }}"
        );
        let (m, d) = run(NS_PF, &cell, INV_LEF);
        assert_eq!(codes(&d), ["LB0021"]);
        assert_eq!(d[0].severity, Severity::Warning);
        assert_eq!(d[0].payload["count"], 2);
        assert!(d[0].message.contains("skew_rising"));
        assert_eq!(m[0].arcs.len(), 0);
    }

    #[test]
    fn area_is_reported_as_square_microns() {
        let cell = "cell (inv) { area : 1.5; pin (A) { direction : input; capacitance : 1; } pin (Y) { direction : output; } }";
        let (m, d) = run(NS_PF, cell, INV_LEF);
        assert_eq!(codes(&d), ["LB0019"]);
        assert!(d[0].message.contains("square microns"));
        assert_eq!(m[0].area_um2.unwrap().to_bits(), 1.5_f64.to_bits());
    }

    /// One arc A -> Y whose group has no `timing_sense`; the cell has `function` on Y.
    fn sense_of(function: &str, timing_type: &str) -> (Sense, Vec<String>) {
        let lef2 = "MACRO inv\n CLASS CORE ;\n SIZE 1 BY 2 ;\n PIN A\n DIRECTION INPUT ;\n USE SIGNAL ;\n END A\n PIN B\n DIRECTION INPUT ;\n USE SIGNAL ;\n END B\n PIN Y\n DIRECTION OUTPUT ;\n USE SIGNAL ;\n END Y\nEND inv\n";
        let f = if function.is_empty() {
            String::new()
        } else {
            format!("function : \"{function}\";")
        };
        let cell = format!(
            "{TPL}\ncell (inv) {{ pin (A) {{ direction : input; capacitance : 1; }} pin (B) {{ direction : input; capacitance : 1; }} pin (Y) {{ direction : output; {f} timing () {{ related_pin : \"A\"; timing_type : {timing_type}; {OK_TABLE} }} }} }}"
        );
        let (m, d) = run(NS_PF, &cell, lef2);
        assert_eq!(m[0].arcs.len(), 1);
        (
            m[0].arcs[0].sense,
            d.iter().map(|d| d.code.as_str().to_owned()).collect(),
        )
    }

    #[test]
    fn missing_sense_is_derived_from_the_function() {
        assert_eq!(
            sense_of("A & B", "combinational"),
            (Sense::Positive, vec![])
        );
        assert_eq!(
            sense_of("!(A & B)", "combinational"),
            (Sense::Negative, vec![])
        );
        assert_eq!(sense_of("A ^ B", "combinational"), (Sense::Non, vec![]));
    }

    #[test]
    fn underivable_sense_is_non_with_a_note() {
        let note = (Sense::Non, vec!["LB0020".to_owned()]);
        // No function on the output.
        assert_eq!(sense_of("", "combinational"), note);
        // The function does not use the related pin.
        assert_eq!(sense_of("B", "combinational"), note);
        // A sequential arc.
        assert_eq!(sense_of("A & B", "rising_edge"), note);
    }

    #[test]
    fn explicit_sense_wins_over_the_function() {
        let t = "timing_type : combinational; timing_sense : negative_unate;";
        let cell = one_timing(t, OK_TABLE).replace(
            "direction : output;",
            "direction : output; function : \"A\";",
        );
        let (m, d) = run(NS_PF, &cell, INV_LEF);
        assert!(d.is_empty(), "{d:?}");
        assert_eq!(m[0].arcs[0].sense, Sense::Negative);
    }

    #[test]
    fn unknown_template_is_error() {
        let t = "cell_rise (nope) { values (\"1\"); }";
        let (_, d) = run(
            NS_PF,
            &one_timing("timing_type : combinational; timing_sense : non_unate;", t),
            INV_LEF,
        );
        assert_eq!(codes(&d), ["LB0023"]);
    }

    #[test]
    fn values_count_mismatch_is_error() {
        let t = "cell_rise (del) { values (\"1, 2\", \"3\"); }";
        let (m, d) = run(
            NS_PF,
            &one_timing("timing_type : combinational; timing_sense : non_unate;", t),
            INV_LEF,
        );
        assert_eq!(codes(&d), ["LB0015"]);
        assert_eq!(m[0].arcs.len(), 0);
    }

    #[test]
    fn unsorted_index_is_error() {
        let t = "cell_rise (del) { index_1 (\"2, 1\"); index_2 (\"1, 2\"); values (\"1, 2\", \"3, 4\"); }";
        let (_, d) = run(
            NS_PF,
            &one_timing("timing_type : combinational; timing_sense : non_unate;", t),
            INV_LEF,
        );
        assert_eq!(codes(&d), ["LB0015"]);
    }

    #[test]
    fn one_arc_per_related_pin() {
        let lef2 = "MACRO inv\n CLASS CORE ;\n SIZE 1 BY 2 ;\n PIN A\n DIRECTION INPUT ;\n USE SIGNAL ;\n END A\n PIN B\n DIRECTION INPUT ;\n USE SIGNAL ;\n END B\n PIN Y\n DIRECTION OUTPUT ;\n USE SIGNAL ;\n END Y\nEND inv\n";
        let cell = format!(
            "{TPL}\ncell (inv) {{ pin (A) {{ direction : input; capacitance : 0.002; }} pin (B) {{ direction : input; capacitance : 0.002; }} pin (Y) {{ direction : output; timing () {{ related_pin : \"A B\"; timing_type : combinational; timing_sense : non_unate; when : \"C\"; {OK_TABLE} }} timing () {{ related_pin : \"Z\"; timing_type : combinational; timing_sense : non_unate; {OK_TABLE} }} }} }}"
        );
        let (m, d) = run(NS_PF, &cell, lef2);
        assert_eq!(codes(&d), ["LB0025"]);
        let arcs = &m[0].arcs;
        assert_eq!(arcs.len(), 2);
        assert_eq!((arcs[0].from, arcs[1].from, arcs[0].to), (0, 1, 2));
        assert_eq!(arcs[0].when.as_deref(), Some("C"));
    }

    #[test]
    fn duplicate_pin_in_cell_is_error() {
        let cell = "cell (inv) { pin (A) { direction : input; capacitance : 1; } pin (A) { direction : input; capacitance : 2; } pin (Y) { direction : output; } }";
        let (m, d) = run(NS_PF, cell, INV_LEF);
        assert_eq!(codes(&d), ["LB0041"]);
        // The first definition is kept.
        assert_eq!(m[0].pins[0].cap_ff.to_bits(), 1000.0_f64.to_bits());
    }

    #[test]
    fn pin_values_come_from_liberty() {
        let lef_clk = "MACRO inv\n CLASS CORE ;\n SIZE 1 BY 2 ;\n PIN A\n DIRECTION INPUT ;\n USE SIGNAL ;\n END A\n PIN Y\n DIRECTION INOUT ;\n USE SIGNAL ;\n END Y\nEND inv\n";
        let cell = "cell (inv) { dont_use : true; cell_footprint : \"fp\"; pin (A) { direction : input; clock : true; rise_capacitance : 0.003; fall_capacitance : 0.002; } pin (Y) { direction : output; } }";
        let (m, d) = run(NS_PF, cell, lef_clk);
        // The larger of rise and fall capacitance stands in for `capacitance`.
        assert_eq!(codes(&d), ["LB0039"]);
        assert_eq!(d[0].severity, Severity::Note);
        let m = &m[0];
        assert!(m.dont_use);
        assert_eq!(m.liberty_footprint.as_deref(), Some("fp"));
        assert_eq!(m.pins[0].use_, PinUse::Clock);
        assert_eq!(m.pins[0].cap_ff.to_bits(), 3.0_f64.to_bits());
        assert_eq!(m.pins[0].rise_cap_ff.unwrap().to_bits(), 3.0_f64.to_bits());
        assert_eq!(m.pins[1].direction, PinDirection::Output);
        assert_eq!(m.area_um2, Some(0.0));
    }

    #[test]
    fn missing_direction_is_input_with_a_note() {
        let cell = "cell (inv) { pin (A) { direction : input; } pin (Y) { } }";
        let (m, d) = run(NS_PF, cell, INV_LEF);
        assert_eq!(codes(&d), ["LB0010", "LB0020"]);
        assert_eq!(d[1].severity, Severity::Note);
        assert!(d[1].message.contains("RM 3-12"), "{}", d[1].message);
        assert_eq!(m[0].pins[1].direction, PinDirection::Input);
    }

    #[test]
    fn missing_area_is_zero_with_a_note() {
        let cell = "cell (inv) { pin (A) { direction : input; capacitance : 1; } pin (Y) { direction : output; } }";
        let (m, d) = run_all(NS_PF, cell, INV_LEF, |_| {});
        assert_eq!(codes(&d), ["LB0020"]);
        assert!(d[0].message.contains("RM 2-5"), "{}", d[0].message);
        assert_eq!(m[0].area_um2, Some(0.0));
        let cell = "cell (inv) { area : 2.5; pin (A) { direction : input; capacitance : 1; } pin (Y) { direction : output; } }";
        let (m, d) = run_all(NS_PF, cell, INV_LEF, |_| {});
        assert_eq!(codes(&d), ["LB0019"]);
        assert_eq!(m[0].area_um2, Some(2.5));
    }

    #[test]
    fn capacitance_is_derived_only_when_missing() {
        let pin = |attrs: &str| {
            format!(
                "cell (inv) {{ pin (A) {{ direction : input; {attrs} }} pin (Y) {{ direction : output; }} }}"
            )
        };
        // Explicit capacitance: no note, the edge values stay as they are.
        let (m, d) = run(
            NS_PF,
            &pin("capacitance : 0.001; rise_capacitance : 0.003; fall_capacitance : 0.002;"),
            INV_LEF,
        );
        assert!(d.is_empty(), "{d:?}");
        assert_eq!(m[0].pins[0].cap_ff.to_bits(), 1.0_f64.to_bits());
        // Only the edge values: the larger one, with a note.
        let (m, d) = run(
            NS_PF,
            &pin("rise_capacitance : 0.002; fall_capacitance : 0.003;"),
            INV_LEF,
        );
        assert_eq!(codes(&d), ["LB0039"]);
        assert_eq!(m[0].pins[0].cap_ff.to_bits(), 3.0_f64.to_bits());
        // One edge value.
        let (m, d) = run(NS_PF, &pin("fall_capacitance : 0.002;"), INV_LEF);
        assert_eq!(codes(&d), ["LB0039"]);
        assert_eq!(m[0].pins[0].cap_ff.to_bits(), 2.0_f64.to_bits());
        // None at all: the existing diagnostic, no derived note.
        let (m, d) = run(NS_PF, &pin(""), INV_LEF);
        assert_eq!(codes(&d), ["LB0010"]);
        assert_eq!(m[0].pins[0].cap_ff.to_bits(), 0.0_f64.to_bits());
    }

    #[test]
    fn unknown_function_variable_is_error() {
        let cell = "cell (inv) { pin (A) { direction : input; capacitance : 1; } pin (Y) { direction : output; function : \"!Q\"; } }";
        let (m, d) = run(NS_PF, cell, INV_LEF);
        assert_eq!(codes(&d), ["LB0022"]);
        assert!(m[0].pins[1].function.is_none());
    }

    #[test]
    fn bad_function_is_error() {
        let cell = "cell (inv) { pin (A) { direction : input; capacitance : 1; } pin (Y) { direction : output; function : \"A &\"; } }";
        let (_, d) = run(NS_PF, cell, INV_LEF);
        assert_eq!(codes(&d), ["LIB0008"]);
    }

    #[test]
    fn statetable_cell_gets_no_function() {
        let cell = "cell (inv) { statetable (\"A\", \"M0\") { table : \"H : - : L\"; } pin (A) { direction : input; capacitance : 1; } pin (Y) { direction : output; function : \"A\"; } }";
        let (m, d) = run(NS_PF, cell, INV_LEF);
        assert_eq!(codes(&d), ["LB0008"]);
        assert!(m[0].pins[1].function.is_none());
        assert!(m[0].seq.is_none());
    }

    #[test]
    fn flop_state_variables() {
        let lef_ff = "MACRO inv\n CLASS CORE ;\n SIZE 1 BY 2 ;\n PIN A\n DIRECTION INPUT ;\n USE SIGNAL ;\n END A\n PIN CLK\n DIRECTION INPUT ;\n USE CLOCK ;\n END CLK\n PIN Y\n DIRECTION OUTPUT ;\n USE SIGNAL ;\n END Y\nEND inv\n";
        let cell = "cell (inv) { ff (IQ, IQN) { clocked_on : \"CLK\"; next_state : \"A\"; clear : \"!A\"; } pin (A) { direction : input; capacitance : 1; } pin (CLK) { direction : input; capacitance : 1; clock : true; } pin (Y) { direction : output; function : \"IQ\"; } }";
        let (m, d) = run(NS_PF, cell, lef_ff);
        assert!(d.is_empty(), "{d:?}");
        let s = m[0].seq.as_ref().unwrap();
        assert_eq!(s.kind, SeqKind::Flop);
        assert!(s.clear.is_some() && s.preset.is_none());
        assert_eq!(
            m[0].pins[2].function,
            Some(Function::TruthTable {
                vars: vec![FnVar::State(0)],
                bits: 0b10
            })
        );
        assert_eq!(
            s.clocked_on,
            Function::TruthTable {
                vars: vec![FnVar::Pin(1)],
                bits: 0b10
            }
        );
    }

    #[test]
    fn flop_without_clock_is_error() {
        let cell = "cell (inv) { ff (IQ, IQN) { next_state : \"A\"; } pin (A) { direction : input; capacitance : 1; } pin (Y) { direction : output; } }";
        let (m, d) = run(NS_PF, cell, INV_LEF);
        assert_eq!(codes(&d), ["LB0018"]);
        assert!(m[0].seq.is_none());
    }

    /// Masters and diagnostics of the whole sky130 build, computed once.
    pub(crate) fn sky130() -> &'static (Vec<Master>, Vec<Diagnostic>) {
        static BUILT: OnceLock<(Vec<Master>, Vec<Diagnostic>)> = OnceLock::new();
        BUILT.get_or_init(|| {
            let dir = sc_io::testdata::sky130_hd();
            let read = |p: std::path::PathBuf| std::fs::read(p).unwrap();
            let tech_lef =
                sc_io::lef::read(&read(dir.join("sky130_fd_sc_hd__nom.tlef")), "tech.lef")
                    .unwrap()
                    .0;
            let lib_src = read(dir.join("sky130_fd_sc_hd__tt_025C_1v80.lib"));
            let lib = sc_io::liberty::read(&lib_src, "sky.lib").unwrap().0;
            let mut names: Vec<_> = std::fs::read_dir(dir.join("cells"))
                .unwrap()
                .map(|e| e.unwrap().path())
                .collect();
            names.sort();
            let files: Vec<(String, sc_io::lef::Lef)> = names
                .into_iter()
                .map(|p| {
                    let l = sc_io::lef::read(&read(p.clone()), "cell.lef").unwrap().0;
                    (p.display().to_string(), l)
                })
                .collect();
            let lefs: Vec<(&str, &sc_io::lef::Lef)> =
                files.iter().map(|(n, l)| (n.as_str(), l)).collect();
            let mut ctx = Ctx::new();
            let (dbu, _, layers, sites) = physical::tech(&tech_lef, "tech.lef", &mut ctx).unwrap();
            let mut masters = physical::masters(&lefs, dbu, &layers, &sites, &mut ctx);
            crate::merge::check(("sky.lib", &lib), &lefs, &mut ctx);
            let u = units::from_liberty(&lib, "sky.lib", &mut ctx).unwrap();
            apply(&lib, "sky.lib", u, &mut masters, &mut ctx);
            (masters, ctx.finish())
        })
    }

    fn master<'a>(ms: &'a [Master], name: &str) -> &'a Master {
        ms.iter().find(|m| m.name == name).unwrap()
    }

    #[test]
    fn sky130_has_no_errors() {
        let (_, d) = sky130();
        let errors: Vec<_> = d.iter().filter(|d| d.severity == Severity::Error).collect();
        assert!(errors.is_empty(), "{errors:?}");
    }

    #[test]
    fn sky130_inv_1() {
        let (ms, _) = sky130();
        let m = master(ms, "sky130_fd_sc_hd__inv_1");
        let a = m.pins.iter().position(|p| p.name == "A").unwrap();
        let y = m.pins.iter().find(|p| p.name == "Y").unwrap();
        assert_eq!(m.pins[a].cap_ff.to_bits(), 2.302_f64.to_bits());
        assert_eq!(
            y.function,
            Some(Function::TruthTable {
                vars: vec![FnVar::Pin(u16::try_from(a).unwrap())],
                bits: 0b01
            })
        );
        assert_eq!(m.arcs.len(), 1);
        let arc = &m.arcs[0];
        assert_eq!(arc.kind, ArcKind::Combinational);
        assert_eq!(arc.sense, Sense::Negative);
        assert_eq!(usize::from(arc.from), a);
        let t = &arc.tables;
        for tab in [
            &t.cell_rise,
            &t.cell_fall,
            &t.rise_transition,
            &t.fall_transition,
        ] {
            let tab = tab.as_ref().unwrap();
            assert_eq!(
                (tab.index_1.len(), tab.index_2.len(), tab.values.len()),
                (7, 7, 49)
            );
        }
        assert!(t.rise_constraint.is_none() && t.fall_constraint.is_none());
        assert!(m.area_um2.is_some());
        assert!(m.liberty_footprint.is_some());
    }

    #[test]
    fn sky130_dfxtp_1() {
        let (ms, _) = sky130();
        let m = master(ms, "sky130_fd_sc_hd__dfxtp_1");
        assert_eq!(m.seq.as_ref().unwrap().kind, SeqKind::Flop);
        let q = m.pins.iter().find(|p| p.name == "Q").unwrap();
        let Some(Function::TruthTable { vars, .. }) = &q.function else {
            panic!("Q has no truth table");
        };
        assert_eq!(vars, &[FnVar::State(0)]);
        let clk = m.pins.iter().position(|p| p.name == "CLK").unwrap();
        let qi = m.pins.iter().position(|p| p.name == "Q").unwrap();
        assert!(m.arcs.iter().any(|a| a.kind == ArcKind::RisingEdge
            && usize::from(a.from) == clk
            && usize::from(a.to) == qi));
        assert!(m.arcs.iter().any(|a| a.kind == ArcKind::SetupRising));
    }
}
