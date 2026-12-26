//! Electrical import: pins, functions, sequential behaviour and timing arcs from Liberty.
//!
//! The masters come from LEF (geometry, names, pin order). This step refines them with the
//! Liberty values, converted to ps and fF. A missing or unknown value gives a diagnostic or a
//! reported default; nothing is filled in silently.

use std::collections::{HashMap, HashSet};
use std::sync::Arc;

use sc_api::diag::{Code, Diagnostic};
use sc_db::library::{
    ArcKind, ClearPresetValue, ClockGate, DesignRules, FnVar, Function, GateEdge, GateTest, Master,
    MasterPin, MinPeriod, MinPulseWidth, Nldm, PinDirection, PinThresholds, PinUse, ScanSource,
    SdfCond, SdfEdges, Sense, SeqKind, Sequential, SpecialRole, Table, TableVar, Thresholds,
    TimingArc, WireLoad, WireLoadRange, WireLoadSelection, WireLoads,
};
use sc_format::{Span, Spanned};
use sc_liberty::{
    Cell, Library, Pin, SdfEdges as LibSdfEdges, SeqKind as LibSeqKind, TableKind, Timing,
};
use sc_liberty::{Table as LibTable, Template, expr};
use sc_text::num::Num;

use crate::codes::{
    LB0007, LB0008, LB0010, LB0015, LB0016, LB0017, LB0018, LB0019, LB0020, LB0021, LB0022, LB0023,
    LB0024, LB0025, LB0026, LB0030, LB0039, LB0040, LB0041, LB0044, LB0045, LB0046, LB0047, LB0048,
    LB0049, LB0051, LB0052, LB0053, LB0080, LB0081, LB0082, LB0086, LB0087, LB0127, LB0128, LB0130,
    LB0147, LB0167, LB0168, LB0169,
};
use crate::ctx::Ctx;
use crate::function::{self, Unate};
use crate::units::{LibertyUnits, MAX_TABLE_VALUE};

struct Env<'a> {
    lib: &'a Library,
    file: &'a str,
    units: LibertyUnits,
    thresholds: &'a Thresholds,
    /// The conversions of the CCS data of the file, made when the first group is met.
    ccs: crate::ccs::Lazy,
}

/// A design-rule limit must not be negative: `LB0080`, and the limit is dropped.
fn limit(v: Option<f64>, what: &str, env: &Env<'_>, span: Span, ctx: &mut Ctx) -> Option<f64> {
    let v = v?;
    if v < 0.0 {
        ctx.emit(
            LB0080,
            format!("{what} is {v} after unit conversion; a limit is not negative"),
            Some(span.loc(env.file)),
        );
        return None;
    }
    Some(v)
}

/// Gives the pins of the cells of a further Liberty file, `lib`, the defaults of that file when
/// they differ from those of the library (`library`, the first file): a pin that sets no limit
/// of its own takes the value of its own file as its own. A default the file lacks stays the
/// library's. Returns whether the defaults differ.
pub(crate) fn file_defaults(
    lib: &Library,
    file_rules: &DesignRules,
    library: &DesignRules,
    masters: &mut [Master],
) -> bool {
    if file_rules == library {
        return false;
    }
    for cell in &lib.cells {
        let Ok(i) = masters.binary_search_by(|m| m.name.as_str().cmp(&cell.name)) else {
            continue;
        };
        for p in &mut masters[i].pins {
            let drives = matches!(p.direction, PinDirection::Output | PinDirection::Inout);
            let loads = matches!(p.direction, PinDirection::Input | PinDirection::Inout);
            let fill = |own: &mut Option<f64>, file: Option<f64>, lib: Option<f64>, on: bool| {
                if on && own.is_none() && file.is_some() && file != lib {
                    *own = file;
                }
            };
            fill(
                &mut p.max_transition_ps,
                file_rules.max_transition_ps,
                library.max_transition_ps,
                true,
            );
            fill(
                &mut p.max_cap_ff,
                file_rules.max_cap_ff,
                library.max_cap_ff,
                drives,
            );
            fill(
                &mut p.max_fanout,
                file_rules.max_fanout,
                library.max_fanout,
                drives,
            );
            fill(
                &mut p.fanout_load,
                file_rules.fanout_load,
                library.fanout_load,
                loads,
            );
        }
    }
    true
}

/// A design-rule limit of pin `p`, converted, and dropped with `LB0080` when negative.
fn pin_limit(
    n: Option<&Num>,
    exp: i32,
    what: &str,
    p: &Pin,
    env: &Env<'_>,
    ctx: &mut Ctx,
) -> Option<f64> {
    let v = n.and_then(|n| scale(n, exp, &format!("pin {} {what}", p.name), env, p.span, ctx));
    limit(v, &format!("pin {} {what}", p.name), env, p.span, ctx)
}

/// The default design-rule limits of `lib` in ps and fF. A limit the library does not give is
/// `None`: the check then has no library limit for it (no value is filled in).
pub(crate) fn design_rules(
    lib: &Library,
    file: &str,
    units: LibertyUnits,
    thresholds: &Thresholds,
    ctx: &mut Ctx,
) -> DesignRules {
    let env = Env {
        lib,
        file,
        units,
        thresholds,
        ccs: crate::ccs::Lazy::new(),
    };
    let mut get = |g: &Option<Spanned<Num>>, exp: i32, what: &str| {
        g.as_ref().and_then(|g| {
            limit(
                scale(&g.value, exp, what, &env, g.span, ctx),
                what,
                &env,
                g.span,
                ctx,
            )
        })
    };
    DesignRules {
        max_transition_ps: get(
            &lib.default_max_transition,
            units.time_exp10,
            "default_max_transition",
        ),
        max_cap_ff: get(
            &lib.default_max_capacitance,
            units.cap_exp10,
            "default_max_capacitance",
        ),
        max_fanout: get(&lib.default_max_fanout, 0, "default_max_fanout"),
        fanout_load: get(&lib.default_fanout_load, 0, "default_fanout_load"),
    }
}

/// The wire-load models of `lib`: the `wire_load` groups with the capacitance in fF, the default
/// model, its mode and the selection groups. A `default_wire_load` that names no group is
/// `LB0086` and gives no default.
pub(crate) fn wire_loads(
    lib: &Library,
    file: &str,
    units: LibertyUnits,
    ctx: &mut Ctx,
) -> WireLoads {
    let models = lib
        .wire_loads
        .iter()
        .map(|w| WireLoad {
            name: w.name.clone(),
            area: w.area.as_ref().map(|n| n.value),
            capacitance_ff: w.capacitance.as_ref().map(|n| n.scaled(units.cap_exp10)),
            resistance: w.resistance.as_ref().map(|n| n.value),
            slope: w.slope.as_ref().map(|n| n.value),
            fanout_length: w.fanout_length.iter().map(|(f, l)| (*f, l.value)).collect(),
        })
        .collect::<Vec<_>>();
    let default = lib.default_wire_load.as_ref().and_then(|d| {
        if models.iter().any(|m| m.name == d.value) {
            Some(d.value.clone())
        } else {
            ctx.emit(
                LB0086,
                format!(
                    "{file}: `default_wire_load` names `{}`, which the file does not define",
                    d.value
                ),
                Some(d.span.loc(file)),
            );
            None
        }
    });
    let resistance_unit_ohm = lib.pulling_resistance_unit.as_ref().and_then(|u| {
        let ohm = match u.value.as_str() {
            "1ohm" => Some(1.0),
            "10ohm" => Some(10.0),
            "100ohm" => Some(100.0),
            "1kohm" => Some(1000.0),
            _ => None,
        };
        if ohm.is_none() {
            ctx.emit(
                LB0087,
                format!(
                    "{file}: `pulling_resistance_unit` is `{}`, not `1ohm`, `10ohm`, `100ohm` or `1kohm`",
                    u.value
                ),
                Some(u.span.loc(file)),
            );
        }
        ohm
    });
    WireLoads {
        models,
        resistance_unit_ohm,
        default,
        default_mode: lib.default_wire_load_mode.as_ref().map(|m| m.value.clone()),
        selections: lib
            .wire_load_selections
            .iter()
            .map(|s| WireLoadSelection {
                name: s.name.clone(),
                ranges: s
                    .ranges
                    .iter()
                    .map(|r| WireLoadRange {
                        min: r.min.value,
                        max: r.max.value,
                        model: r.model.clone(),
                    })
                    .collect(),
            })
            .collect(),
    }
}

/// The wire-load models of the Liberty files of a build, joined in file order. `loads` is the
/// result; the other fields name the file each part comes from, for the messages.
pub(crate) struct JoinedWireLoads<'a> {
    pub(crate) loads: WireLoads,
    models: Vec<&'a str>,
    selections: Vec<&'a str>,
    default: &'a str,
    default_mode: &'a str,
}

impl<'a> JoinedWireLoads<'a> {
    /// The wire-load models of the first file.
    pub(crate) fn new(lib: &Library, file: &'a str, units: LibertyUnits, ctx: &mut Ctx) -> Self {
        let loads = wire_loads(lib, file, units, ctx);
        Self {
            models: vec![file; loads.models.len()],
            selections: vec![file; loads.selections.len()],
            default: file,
            default_mode: file,
            loads,
        }
    }

    /// Adds the wire-load models of a further file. A group whose name an earlier file gives
    /// with other values is `LB0167`, another default is `LB0168`; the first is kept. The
    /// resistances are converted to the unit of the first file that gives resistances, and left
    /// out with `LB0169` when only one of the two units is known.
    pub(crate) fn add(&mut self, lib: &Library, file: &'a str, units: LibertyUnits, ctx: &mut Ctx) {
        let mut new = wire_loads(lib, file, units, ctx);
        let gives = |l: &WireLoads| l.models.iter().any(|m| m.resistance.is_some());
        let (have, unit) = (self.loads.resistance_unit_ohm, new.resistance_unit_ohm);
        if !gives(&self.loads) && (gives(&new) || have.is_none()) {
            self.loads.resistance_unit_ohm = unit;
        } else if gives(&new) && have != unit {
            for (m, w) in new.models.iter_mut().zip(&lib.wire_loads) {
                let Some(r) = m.resistance else { continue };
                m.resistance = match (have, unit) {
                    (Some(h), Some(u)) if u > h => Some(r * (u / h)),
                    (Some(h), Some(u)) => Some(r / (h / u)),
                    _ => None,
                };
                if m.resistance.is_none() {
                    ctx.emit(
                        LB0169,
                        format!(
                            "{file}: the resistance of wire_load `{}` is left out: `pulling_resistance_unit` is known for only one of this file and the files before it",
                            m.name
                        ),
                        Some(w.span.loc(file)),
                    );
                }
            }
        }
        let differs = |kind: &str, name: &str, first: &str, span: Span, ctx: &mut Ctx| {
            ctx.emit(
                LB0167,
                format!("{file}: {kind} `{name}` has other values than in {first}"),
                Some(span.loc(file)),
            );
        };
        for (m, w) in new.models.into_iter().zip(&lib.wire_loads) {
            match self.loads.models.iter().position(|o| o.name == m.name) {
                None => {
                    self.loads.models.push(m);
                    self.models.push(file);
                }
                Some(i) if self.loads.models[i] == m => {}
                Some(i) => differs("wire_load", &m.name, self.models[i], w.span, ctx),
            }
        }
        for (s, w) in new.selections.into_iter().zip(&lib.wire_load_selections) {
            match self.loads.selections.iter().position(|o| o.name == s.name) {
                None => {
                    self.loads.selections.push(s);
                    self.selections.push(file);
                }
                Some(i) if self.loads.selections[i] == s => {}
                Some(i) => differs(
                    "wire_load_selection",
                    &s.name,
                    self.selections[i],
                    w.span,
                    ctx,
                ),
            }
        }
        for (what, kept, from, value, at) in [
            (
                "default_wire_load",
                &mut self.loads.default,
                &mut self.default,
                new.default,
                lib.default_wire_load.as_ref().map(|d| d.span),
            ),
            (
                "default_wire_load_mode",
                &mut self.loads.default_mode,
                &mut self.default_mode,
                new.default_mode,
                lib.default_wire_load_mode.as_ref().map(|d| d.span),
            ),
        ] {
            let Some(v) = value else { continue };
            match kept {
                None => {
                    *kept = Some(v);
                    *from = file;
                }
                Some(k) if *k == v => {}
                Some(k) => ctx.emit(
                    LB0168,
                    format!("{file}: {what} is `{v}`; `{k}` of {from} is kept"),
                    at.map(|s| s.loc(file)),
                ),
            }
        }
    }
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
    thresholds: &Thresholds,
    masters: &mut [Master],
    ctx: &mut Ctx,
) {
    let env = Env {
        lib,
        file,
        units,
        thresholds,
        ccs: crate::ccs::Lazy::new(),
    };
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
    m.special = special_roles(cell);
    m.has_liberty = true;
    m.liberty_footprint.clone_from(&cell.footprint);

    let mut names: HashSet<&str> = HashSet::new();
    let mut pins: Vec<&Pin> = Vec::new();
    for p in &cell.pins {
        if names.insert(p.name.as_str()) {
            pins.push(p);
        } else {
            ctx.push(
                Diagnostic::new(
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
    mp.max_transition_ps = pin_limit(
        p.max_transition.as_ref(),
        time,
        "max_transition",
        p,
        env,
        ctx,
    );
    mp.max_cap_ff = pin_limit(
        p.max_capacitance.as_ref(),
        cap,
        "max_capacitance",
        p,
        env,
        ctx,
    );
    mp.max_fanout = pin_limit(p.max_fanout.as_ref(), 0, "max_fanout", p, env, ctx);
    mp.fanout_load = pin_limit(p.fanout_load.as_ref(), 0, "fanout_load", p, env, ctx);
    mp.thresholds = pin_thresholds(env, p, ctx);
    pulse_groups(env, p, mp, ctx);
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

/// The thresholds a pin sets. Each must be strictly between 0 and 100 percent, and the lower and
/// upper slew thresholds of an edge, with the library value for the one the pin does not set,
/// must be ordered; else `LB0051` and the pin keeps no override. A value the pin does not set
/// stays `None`: the library value applies.
fn pin_thresholds(env: &Env<'_>, p: &Pin, ctx: &mut Ctx) -> PinThresholds {
    let t = &p.thresholds;
    let mut ok = true;
    let mut get = |g: &Option<Spanned<Num>>, name: &str| -> Option<f64> {
        let g = g.as_ref()?;
        let v = g.value.value;
        if v > 0.0 && v < 100.0 {
            Some(v)
        } else {
            ctx.emit(
                LB0051,
                format!("pin {} {name} is {v}, outside (0, 100)", p.name),
                Some(g.span.loc(env.file)),
            );
            ok = false;
            None
        }
    };
    let out = PinThresholds {
        input_rise_pct: get(&t.input_rise, "input_threshold_pct_rise"),
        input_fall_pct: get(&t.input_fall, "input_threshold_pct_fall"),
        slew_lower_rise_pct: get(&t.slew_lower_rise, "slew_lower_threshold_pct_rise"),
        slew_lower_fall_pct: get(&t.slew_lower_fall, "slew_lower_threshold_pct_fall"),
        slew_upper_rise_pct: get(&t.slew_upper_rise, "slew_upper_threshold_pct_rise"),
        slew_upper_fall_pct: get(&t.slew_upper_fall, "slew_upper_threshold_pct_fall"),
        ..PinThresholds::default()
    };
    if !ok {
        return PinThresholds::default();
    }
    let lib = env.thresholds;
    for (lo, hi, edge) in [
        (
            out.slew_lower_rise_pct.unwrap_or(lib.slew_lower_rise_pct),
            out.slew_upper_rise_pct.unwrap_or(lib.slew_upper_rise_pct),
            "rise",
        ),
        (
            out.slew_lower_fall_pct.unwrap_or(lib.slew_lower_fall_pct),
            out.slew_upper_fall_pct.unwrap_or(lib.slew_upper_fall_pct),
            "fall",
        ),
    ] {
        if lo >= hi {
            ctx.emit(
                LB0052,
                format!(
                    "pin {}: slew_lower_threshold_pct_{edge} {lo} is not below slew_upper_threshold_pct_{edge} {hi}",
                    p.name
                ),
                Some(p.span.loc(env.file)),
            );
            return PinThresholds::default();
        }
    }
    out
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
    clock_gate(env, cell, pins, index, m, ctx);
    scan_step(env, cell, m, ctx);
}

/// Stores the scan roles of a flop (`scan.rs`).
fn scan_step(env: &Env<'_>, cell: &Cell, m: &mut Master, ctx: &mut Ctx) {
    let Some(seq) = m.seq.as_ref() else { return };
    match crate::scan::scan_roles(env.file, cell, m, seq) {
        Ok(Some(roles)) => {
            if roles.source == ScanSource::Function {
                ctx.fold(
                    LB0130,
                    env.file,
                    &format!(
                        "cell {}: scan roles found by function, the cell has no scan role on its pins",
                        cell.name
                    ),
                    Some(cell.span.loc(env.file)),
                );
            }
            if let Some(s) = m.seq.as_mut() {
                s.scan = Some(roles);
            }
        }
        Ok(None) => {}
        Err(d) => ctx.push(d),
    }
}

/// The special purposes a cell declares: its Liberty attributes for isolation, level shifting,
/// always-on supply, retention and power switching (Liberty RM R-2020.09 p100, p113 to p115,
/// p118, p120), and a `pg_pin` of a supply other than the primary one (`pg_type`, p210).
fn special_roles(cell: &Cell) -> Vec<SpecialRole> {
    let mut v = Vec::new();
    if cell.is_isolation_cell {
        v.push(SpecialRole::Isolation);
    }
    if cell.is_clock_isolation_cell {
        v.push(SpecialRole::ClockIsolation);
    }
    if cell.is_level_shifter {
        v.push(SpecialRole::LevelShifter(cell.level_shifter_type.clone()));
    }
    if cell.always_on {
        v.push(SpecialRole::AlwaysOn);
    }
    if cell.retention_cell.is_some() {
        v.push(SpecialRole::Retention(cell.retention_cell.clone()));
    }
    if let Some(t) = &cell.switch_cell_type {
        v.push(SpecialRole::Switch(t.clone()));
    }
    if cell.pg_pins.iter().any(|p| {
        matches!(
            p.pg_type.as_str(),
            "backup_power" | "backup_ground" | "internal_power" | "internal_ground"
        )
    }) {
        v.push(SpecialRole::BackupSupply);
    }
    v
}

/// The parts of a `clock_gating_integrated_cell` value (Liberty RM R-2020.09 p103): latch-based,
/// the edge, the place of the test control logic and observability logic.
fn parse_gate(v: &str) -> Result<(bool, GateEdge, GateTest, bool), String> {
    let parts: Vec<&str> = v.split('_').collect();
    let latch = match parts[0] {
        "latch" => true,
        "none" => false,
        o => return Err(format!("`{o}` is not `latch` or `none`")),
    };
    let edge = match parts.get(1).copied() {
        Some("posedge") => GateEdge::Rising,
        Some("negedge") => GateEdge::Falling,
        Some(o) => return Err(format!("`{o}` is not `posedge` or `negedge`")),
        None => return Err("the edge string is missing".to_owned()),
    };
    let test = match (parts.get(2).copied(), latch) {
        (None, _) => GateTest::Absent,
        (Some("precontrol"), true) => GateTest::BeforeLatch,
        (Some("postcontrol"), true) => GateTest::AfterLatch,
        (Some("control"), false) => GateTest::Control,
        (Some(o), true) => return Err(format!("`{o}` is not `precontrol` or `postcontrol`")),
        (Some(o), false) => return Err(format!("`{o}` is not `control`")),
    };
    let obs = match parts.get(3).copied() {
        None => false,
        Some("obs") if test != GateTest::Absent => true,
        Some(o) => return Err(format!("`{o}` is not `obs` after a test control string")),
    };
    if parts.len() > 4 {
        return Err("more than four strings".to_owned());
    }
    Ok((latch, edge, test, obs))
}

/// Reads one role flag of a pin.
type RoleFlag = fn(&Pin) -> Option<bool>;

/// The five role attributes of an integrated clock-gating pin (Liberty RM R-2020.09 p234 to
/// p235), in the order of [`ClockGate`]: clock, enable, out, test, observability.
const GATE_ROLES: [(&str, RoleFlag); 5] = [
    ("clock_gate_clock_pin", |p| p.clock_gate_clock_pin),
    ("clock_gate_enable_pin", |p| p.clock_gate_enable_pin),
    ("clock_gate_out_pin", |p| p.clock_gate_out_pin),
    ("clock_gate_test_pin", |p| p.clock_gate_test_pin),
    ("clock_gate_obs_pin", |p| p.clock_gate_obs_pin),
];

/// The pins of an integrated clock-gating cell.
struct GatePins {
    clock: u16,
    enable: u16,
    out: u16,
    test: Option<u16>,
    obs: Option<u16>,
}

/// The pin index of each role of an integrated clock-gating cell, or the errors found.
///
/// `named` holds the pins that carry each role. Clock, enable and out are required (Liberty RM
/// R-2020.09 p105, p234); a role is on one pin only; clock, enable and test are inputs and out
/// and observability are outputs (p234 to p235). A role pin that the LEF macro lacks is
/// `LB0004`; it gives no error here and no clock gate (an empty list).
fn gate_pins(
    named: &[Vec<&Pin>],
    index: &HashMap<String, u16>,
    m: &Master,
) -> Result<GatePins, Vec<(Code, String)>> {
    let mut bad: Vec<(Code, String)> = Vec::new();
    let mut found: [Option<u16>; 5] = [None; 5];
    let mut unresolved = false;
    let dirs = [
        PinDirection::Input,
        PinDirection::Input,
        PinDirection::Output,
        PinDirection::Input,
        PinDirection::Output,
    ];
    for (k, (name, _)) in GATE_ROLES.iter().enumerate() {
        match named[k].as_slice() {
            [] if k < 3 => bad.push((LB0045, format!("no pin has {name}"))),
            [] => {}
            [p] => match index.get(&p.name) {
                Some(&i) if m.pins[usize::from(i)].direction == dirs[k] => found[k] = Some(i),
                Some(_) => bad.push((
                    LB0049,
                    format!("{name} is on pin `{}` of the wrong direction", p.name),
                )),
                None => unresolved = true,
            },
            more => bad.push((LB0045, format!("{name} is on {} pins", more.len()))),
        }
    }
    let used: Vec<u16> = found.iter().flatten().copied().collect();
    if used.iter().enumerate().any(|(a, x)| used[..a].contains(x)) {
        bad.push((LB0045, "a pin has two roles".to_owned()));
    }
    let (Some(clock), Some(enable), Some(out)) = (found[0], found[1], found[2]) else {
        return Err(bad);
    };
    if !bad.is_empty() || unresolved {
        return Err(bad);
    }
    let (test, obs) = (found[3], found[4]);
    Ok(GatePins {
        clock,
        enable,
        out,
        test,
        obs,
    })
}

/// Reads the integrated clock-gating declaration of a cell into `m.seq`.
///
/// The roles come from the `clock_gate_*_pin` attributes (Liberty RM R-2020.09 p105, p234 to
/// p235). A cell with an `ff` or `latch` group keeps that group's functions; one without has
/// none. A cell whose declaration is not stored as a clock gate (`LB0044`, `LB0045`, `LB0046`,
/// `LB0049`) gets no `Sequential`, not the flop or latch of its group.
#[allow(
    clippy::too_many_lines,
    reason = "one pass over the roles of the cell, then the Sequential"
)]
fn clock_gate(
    env: &Env<'_>,
    cell: &Cell,
    pins: &[&Pin],
    index: &HashMap<String, u16>,
    m: &mut Master,
    ctx: &mut Ctx,
) {
    let named: Vec<Vec<&Pin>> = GATE_ROLES
        .iter()
        .map(|(_, f)| {
            pins.iter()
                .copied()
                .filter(|p| f(p) == Some(true))
                .collect()
        })
        .collect();
    let Some(attr) = &cell.clock_gating_integrated_cell else {
        if cell.is_clock_gating_cell == Some(true) || named.iter().any(|v| !v.is_empty()) {
            ctx.fold(
                LB0047,
                "non-integrated clock gate",
                "clock-gating attributes without clock_gating_integrated_cell; the cell is stored as ordinary logic",
                Some(cell.span.loc(env.file)),
            );
        }
        return;
    };
    let value = attr.value.trim();
    let loc = Some(attr.span.loc(env.file));
    // From here the cell is a declared clock gate: it is stored as one or not at all.
    let group = m.seq.take();
    if value == "generic" {
        ctx.fold(
            LB0046,
            "generic clock gate",
            "clock_gating_integrated_cell is generic; the cell is not stored as a clock gate",
            loc,
        );
        return;
    }
    let (latch_based, edge, test, observability) = match parse_gate(value) {
        Ok(v) => v,
        Err(why) => {
            ctx.emit(
                LB0044,
                format!(
                    "cell {}: clock_gating_integrated_cell `{value}`: {why}",
                    cell.name
                ),
                loc,
            );
            return;
        }
    };
    let pins = match gate_pins(&named, index, m) {
        Ok(f) => f,
        Err(bad) => {
            for (code, why) in bad {
                ctx.emit(code, format!("cell {}: {why}", cell.name), loc.clone());
            }
            return;
        }
    };
    // A group that failed to read leaves no clock gate (its error is already reported).
    if cell.seq.is_some() && group.is_none() {
        return;
    }
    for (name, tagged, named_by_value) in [
        ("clock_gate_test_pin", pins.test, test != GateTest::Absent),
        ("clock_gate_obs_pin", pins.obs, observability),
    ] {
        if tagged.is_some() != named_by_value {
            ctx.fold(
                LB0048,
                name,
                &format!(
                    "{name} and the clock_gating_integrated_cell value disagree; the pin tags are stored"
                ),
                loc.clone(),
            );
        }
    }
    let (clocked_on, next_state, clear, preset, clocked_on_also, var1, var2) =
        group.map_or((None, None, None, None, None, None, None), |g| {
            (
                g.clocked_on,
                g.next_state,
                g.clear,
                g.preset,
                g.clocked_on_also,
                g.clear_preset_var1,
                g.clear_preset_var2,
            )
        });
    m.seq = Some(Sequential {
        kind: SeqKind::ClockGate,
        clocked_on,
        next_state,
        clear,
        preset,
        clocked_on_also,
        clear_preset_var1: var1,
        clear_preset_var2: var2,
        clock_gate: Some(ClockGate {
            latch_based,
            edge,
            test,
            observability,
            clock: pins.clock,
            enable: pins.enable,
            out: pins.out,
            test_pin: pins.test,
            obs_pin: pins.obs,
        }),
        scan: None,
    });
}

fn sequential(
    env: &Env<'_>,
    s: &sc_liberty::Seq,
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
    let clocked_on_also = s
        .clocked_on_also
        .as_ref()
        .and_then(|t| lower_text(env, t, resolve, ctx));
    let clear_preset_var1 =
        clear_preset_value(env, "clear_preset_var1", s.clear_preset_var1.as_ref(), ctx);
    let clear_preset_var2 =
        clear_preset_value(env, "clear_preset_var2", s.clear_preset_var2.as_ref(), ctx);
    if (s.clear_preset_var1.is_some() && clear_preset_var1.is_none())
        || (s.clear_preset_var2.is_some() && clear_preset_var2.is_none())
    {
        return None;
    }
    // Liberty RM R-2020.09 p161 (ff) and p184 (latch): both controls need a value, and a value
    // needs both controls.
    let both = s.clear.is_some() && s.preset.is_some();
    let value = s.clear_preset_var1.is_some() || s.clear_preset_var2.is_some();
    if both != value {
        let group = match s.kind {
            LibSeqKind::Ff => "ff",
            LibSeqKind::Latch => "latch",
        };
        let what = if both {
            "has clear and preset and neither clear_preset_var1 nor clear_preset_var2"
        } else {
            "has clear_preset_var1 or clear_preset_var2 and not both clear and preset"
        };
        ctx.emit(
            LB0128,
            format!("{group} group {what}; the group is stored as given"),
            Some(s.span.loc(env.file)),
        );
    }
    Some(Sequential {
        kind: match s.kind {
            LibSeqKind::Ff => SeqKind::Flop,
            LibSeqKind::Latch => SeqKind::Latch,
        },
        clocked_on: Some(clocked_on?),
        next_state: Some(next_state?),
        clear,
        preset,
        clocked_on_also,
        clear_preset_var1,
        clear_preset_var2,
        clock_gate: None,
        scan: None,
    })
}

/// The value of a `clear_preset_var1` or `clear_preset_var2` attribute: `L`, `H`, `N`, `T` or
/// `X` (Liberty RM R-2020.09 p158, Table 10 for an `ff` group, p184, Table 14 for a `latch`). `None` when the group has none, or `LB0127` when
/// the value is another word (the caller then drops the group).
fn clear_preset_value(
    env: &Env<'_>,
    name: &str,
    v: Option<&Spanned<String>>,
    ctx: &mut Ctx,
) -> Option<ClearPresetValue> {
    let t = v?;
    let value = match t.value.as_str() {
        "L" => ClearPresetValue::Low,
        "H" => ClearPresetValue::High,
        "N" => ClearPresetValue::NoChange,
        "T" => ClearPresetValue::Toggle,
        "X" => ClearPresetValue::Unknown,
        other => {
            ctx.emit(
                LB0127,
                format!("{name} is `{other}`, not L, H, N, T or X"),
                Some(t.span.loc(env.file)),
            );
            return None;
        }
    };
    Some(value)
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
    let arc_label = format!(
        "{} -> {} ({})",
        t.related_pin.join(" "),
        m.pins[usize::from(to)].name,
        t.timing_type.as_deref().unwrap_or("combinational")
    );
    let tables = nldm(env, &cell.name, &arc_label, t, ctx).map(Arc::new);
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
    let sdf = sdf_cond(t);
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
        let from_output = m.pins[usize::from(from)].direction == PinDirection::Output;
        if from_output {
            let arc = format!("{} -> {}", rel, m.pins[usize::from(to)].name);
            ctx.fold(
                LB0081,
                "",
                &format!(
                    "cell {}: timing group {arc} has an output pin as related_pin (implied by Liberty RM R-2020.09 p330); it is read as an arc from the output pin",
                    cell.name
                ),
                Some(t.span.loc(env.file)),
            );
            if explicit.is_none() {
                ctx.fold(
                    LB0082,
                    "",
                    &format!(
                        "cell {}: timing group {arc} has an output related_pin and no timing_sense, which the manual requires (Liberty RM R-2020.09 p330); using non_unate",
                        cell.name
                    ),
                    Some(t.span.loc(env.file)),
                );
            }
        }
        let sense = match explicit {
            Some(s) => s,
            None if from_output => Sense::Non,
            None => derived_sense(env, t, kind, function.as_ref(), from, ctx),
        };
        m.arcs.push(TimingArc {
            from,
            to,
            kind,
            sense,
            when: t.when.clone(),
            tables: tables.clone(),
            fit: None,
            sdf: sdf.clone(),
        });
    }
}

/// The SDF attributes of a timing group as one value; `None` when the group gives none.
fn sdf_cond(t: &Timing) -> Option<SdfCond> {
    if t.sdf_cond.is_none()
        && t.sdf_cond_start.is_none()
        && t.sdf_cond_end.is_none()
        && t.sdf_edges.is_none()
    {
        return None;
    }
    let text = |c: &Option<Spanned<String>>| c.as_ref().map(|c| c.value.clone());
    Some(SdfCond {
        cond: text(&t.sdf_cond),
        cond_start: text(&t.sdf_cond_start),
        cond_end: text(&t.sdf_cond_end),
        edges: t.sdf_edges.as_ref().map(|e| match e.value {
            LibSdfEdges::NoEdge => SdfEdges::NoEdge,
            LibSdfEdges::StartEdge => SdfEdges::StartEdge,
            LibSdfEdges::EndEdge => SdfEdges::EndEdge,
            LibSdfEdges::BothEdges => SdfEdges::BothEdges,
        }),
    })
}

/// A time of a `min_pulse_width` or `minimum_period` group in ps; a negative value is left out
/// with `LB0147`.
fn pulse_time(
    n: Option<&Num>,
    what: &str,
    p: &Pin,
    env: &Env<'_>,
    span: Span,
    ctx: &mut Ctx,
) -> Option<f64> {
    let what = format!("pin {} {what}", p.name);
    let v = scale(n?, env.units.time_exp10, &what, env, span, ctx)?;
    if v < 0.0 {
        ctx.emit(
            LB0147,
            format!("{what} is negative after unit conversion; it is left out"),
            Some(span.loc(env.file)),
        );
        return None;
    }
    Some(v)
}

/// The `min_pulse_width` and `minimum_period` groups of a pin, in file order.
fn pulse_groups(env: &Env<'_>, p: &Pin, mp: &mut MasterPin, ctx: &mut Ctx) {
    let text = |c: &Option<Spanned<String>>| c.as_ref().map(|c| c.value.clone());
    for g in &p.min_pulse_width {
        mp.pulse.min_pulse_width.push(MinPulseWidth {
            high_ps: pulse_time(
                g.constraint_high.as_ref(),
                "min_pulse_width constraint_high",
                p,
                env,
                g.span,
                ctx,
            ),
            low_ps: pulse_time(
                g.constraint_low.as_ref(),
                "min_pulse_width constraint_low",
                p,
                env,
                g.span,
                ctx,
            ),
            when: text(&g.when),
            sdf_cond: text(&g.sdf_cond),
        });
    }
    for g in &p.minimum_period {
        mp.pulse.minimum_period.push(MinPeriod {
            period_ps: pulse_time(
                g.constraint.as_ref(),
                "minimum_period constraint",
                p,
                env,
                g.span,
                ctx,
            ),
            when: text(&g.when),
            sdf_cond: text(&g.sdf_cond),
        });
    }
}

fn nldm(env: &Env<'_>, cell: &str, arc: &str, t: &Timing, ctx: &mut Ctx) -> Option<Nldm> {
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
        if !table_vars_allowed(env, cell, arc, *kind, lt, ctx) {
            ok = false;
            continue;
        }
        match table(env, lt, ctx) {
            Some(tab) => *slot = Some(tab),
            None => ok = false,
        }
    }
    if ok {
        let src = crate::ccs::Source {
            lib: env.lib,
            file: env.file,
            units: env.units,
            thresholds: env.thresholds,
            lazy: &env.ccs,
        };
        crate::ccs::attach(&src, t, &mut out, ctx);
    }
    ok.then_some(out)
}

/// The variables the Liberty RM allows in a table of this kind: Liberty RM R-2020.09 p67,
/// "In Timing Delay Tables" for the delay and transition tables, "In Constraint Tables" for the
/// constraint tables. Only the variables this build supports are listed; the others of the RM
/// sets are reported as unsupported (`LB0040`) by `table`.
fn allowed_vars(kind: TableKind) -> (&'static str, &'static [&'static str]) {
    match kind {
        TableKind::CellRise | TableKind::CellFall => (
            "delay",
            &["input_net_transition", "total_output_net_capacitance"],
        ),
        TableKind::RiseTransition | TableKind::FallTransition => (
            "transition",
            &["input_net_transition", "total_output_net_capacitance"],
        ),
        TableKind::RiseConstraint | TableKind::FallConstraint => (
            "constraint",
            &["related_pin_transition", "constrained_pin_transition"],
        ),
    }
}

/// Checks the template variables of a table against the set the Liberty RM allows for its kind
/// (R-2020.09 p67). A variable this build knows but the RM does not allow in this kind is
/// `LB0053`. Variables the build does not know are left to `table` (`LB0040`).
fn table_vars_allowed(
    env: &Env<'_>,
    cell: &str,
    arc: &str,
    kind: TableKind,
    t: &LibTable,
    ctx: &mut Ctx,
) -> bool {
    let Some(tpl) = timing_template(env, &t.template) else {
        return true;
    };
    let (class, allowed) = allowed_vars(kind);
    let mut ok = true;
    for name in &tpl.variables {
        if table_var(name, env.units).is_some() && !allowed.contains(&name.as_str()) {
            ctx.emit(
                LB0053,
                format!(
                    "cell {cell}, arc {arc}: table {kind:?} (template `{}`) uses the variable `{name}`, which a {class} table may not use (Liberty RM R-2020.09 p67)",
                    tpl.name
                ),
                Some(t.span.loc(env.file)),
            );
            ok = false;
        }
    }
    ok
}

/// The `lu_table_template` of this name. A `power_lut_template` is a separate namespace in
/// Liberty and never serves a timing table.
fn timing_template<'a>(env: &Env<'a>, name: &str) -> Option<&'a sc_liberty::Template> {
    env.lib
        .templates
        .iter()
        .find(|x| !x.power && x.name == name)
}

/// A table of the built-in `scalar` template: one value, no axes.
fn is_scalar(env: &Env<'_>, t: &LibTable) -> bool {
    t.template == "scalar" && timing_template(env, "scalar").is_none()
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
    let Some(tpl) = timing_template(env, &t.template) else {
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
    use sc_db::library::{ClearPresetValue, Function, TableVar};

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
        assert!(ctx.finish().iter().all(|d| d.severity() != Severity::Error));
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
        change: impl FnOnce(&mut sc_liberty::Library),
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
        change: impl FnOnce(&mut sc_liberty::Library),
    ) -> (Vec<Master>, Vec<Diagnostic>) {
        let src = format!("library (t) {{\n{header}\n{body}\n}}\n");
        let mut lib = sc_liberty::read(src.as_bytes(), "t.lib").unwrap().0;
        change(&mut lib);
        let mut masters = masters_of(lef_src);
        let mut ctx = Ctx::new();
        if let Some(u) = units::from_liberty(&lib, "t.lib", &mut ctx) {
            let t = library_thresholds(&lib, "t.lib", &mut ctx);
            apply(&lib, "t.lib", u, &t, &mut masters, &mut ctx);
        }
        (masters, ctx.finish())
    }

    /// The library thresholds, without the notes for the defaults (the fixtures leave them out).
    fn library_thresholds(lib: &sc_liberty::Library, file: &str, ctx: &mut Ctx) -> Thresholds {
        let mut scratch = Ctx::new();
        let t = units::thresholds(lib, file, &mut scratch);
        for d in scratch.finish() {
            if d.code().as_str() != "LB0050" {
                ctx.push(d);
            }
        }
        t.unwrap_or_default()
    }

    fn codes(d: &[Diagnostic]) -> Vec<&str> {
        d.iter().map(|d| d.code().as_str()).collect()
    }

    fn wire_loads_of(extra: &str) -> (WireLoads, Vec<Diagnostic>) {
        let src = format!("library (t) {{\n{NS_PF}\n{extra}\n}}\n");
        let lib = sc_liberty::read(src.as_bytes(), "t.lib").unwrap().0;
        let mut ctx = Ctx::new();
        let un = units::from_liberty(&lib, "t.lib", &mut ctx).unwrap();
        let w = wire_loads(&lib, "t.lib", un, &mut ctx);
        (w, ctx.finish())
    }

    #[test]
    fn wire_loads_keep_the_published_values_and_convert_the_capacitance_to_ff() {
        let (w, diags) = wire_loads_of(
            "wire_load (Small) { capacitance : 1.42e-05; resistance : 0.0745; slope : 8.3631;\n\
             fanout_length (1, 23.2746); fanout_length (5, 86.2649); fanout_length (6, 84.2649); }\n\
             wire_load_selection (s) { wire_load_from_area (0, 10, Small); }\n\
             default_wire_load : \"Small\"; default_wire_load_mode : top;",
        );
        assert!(diags.is_empty(), "{diags:?}");
        let m = w.default_model().unwrap();
        assert_eq!(m.name, "Small");
        // 1.42e-05 pF is 0.0142 fF.
        assert_eq!(m.capacitance_ff, Some(0.0142));
        assert_eq!(
            (m.resistance, m.slope, m.area),
            (Some(0.0745), Some(8.3631), None)
        );
        assert_eq!(m.fanout_length, [(1, 23.2746), (5, 86.2649), (6, 84.2649)]);
        assert_eq!(w.default_mode.as_deref(), Some("top"));
        assert_eq!(w.selections[0].ranges[0].model, "Small");
    }

    #[test]
    fn the_pulling_resistance_unit_reaches_the_wire_loads() {
        for (unit, ohm) in [
            ("1ohm", 1.0),
            ("10ohm", 10.0),
            ("100ohm", 100.0),
            ("1kohm", 1000.0),
        ] {
            let (w, diags) = wire_loads_of(&format!("pulling_resistance_unit : \"{unit}\";"));
            assert!(diags.is_empty(), "{diags:?}");
            assert_eq!(w.resistance_unit_ohm, Some(ohm), "{unit}");
        }
        let (w, diags) = wire_loads_of("");
        assert!(diags.is_empty(), "{diags:?}");
        assert_eq!(w.resistance_unit_ohm, None);
        let (w, diags) = wire_loads_of("pulling_resistance_unit : \"2ohm\";");
        assert_eq!(codes(&diags), ["LB0087"]);
        assert!(
            diags[0].message.contains(
                "`pulling_resistance_unit` is `2ohm`, not `1ohm`, `10ohm`, `100ohm` or `1kohm`"
            ),
            "{:?}",
            diags[0]
        );
        assert_eq!(w.resistance_unit_ohm, None);
    }

    #[test]
    fn a_default_wire_load_without_a_group_is_lb0086_and_no_default() {
        let (w, diags) =
            wire_loads_of("wire_load (a) { capacitance : 1; }\ndefault_wire_load : \"b\";");
        assert_eq!(codes(&diags), ["LB0086"]);
        assert!(
            diags[0]
                .message
                .contains("`default_wire_load` names `b`, which the file does not define"),
            "{:?}",
            diags[0]
        );
        assert_eq!(w.default, None);
        assert_eq!(w.models.len(), 1);
    }

    #[test]
    fn design_rule_limits_are_converted_to_ps_ff_and_counts() {
        let src = format!(
            "library (t) {{\n{NS_PF}\ndefault_max_transition : 1.5;\ndefault_max_capacitance : 0.25;\n\
             default_max_fanout : 8;\ndefault_fanout_load : 1.5;\n{TPL}\n\
             cell (c) {{ pin (A) {{ direction : input; capacitance : 0.002; fanout_load : 2; }} \
             pin (Y) {{ direction : output; function : \"!A\"; max_fanout : 4; }} }} }}\n"
        );
        let lib = sc_liberty::read(src.as_bytes(), "t.lib").unwrap().0;
        let mut ctx = Ctx::new();
        let un = units::from_liberty(&lib, "t.lib", &mut ctx).unwrap();
        let th = library_thresholds(&lib, "t.lib", &mut ctx);
        let rules = design_rules(&lib, "t.lib", un, &th, &mut ctx);
        assert_eq!(rules.max_transition_ps, Some(1500.0));
        assert_eq!(rules.max_cap_ff, Some(250.0));
        assert_eq!(rules.max_fanout, Some(8.0));
        assert_eq!(rules.fanout_load, Some(1.5));
        // The pin attributes reach the master pins.
        let (masters, diags) = run(
            NS_PF,
            &format!(
                "{TPL}\ncell (inv) {{ pin (A) {{ direction : input; capacitance : 0.002; fanout_load : 2; }} pin (Y) {{ direction : output; function : \"!A\"; max_fanout : 4; }} }}"
            ),
            INV_LEF,
        );
        assert!(diags.is_empty(), "{diags:?}");
        assert_eq!(
            (
                masters[0].pins[0].fanout_load,
                masters[0].pins[0].max_fanout
            ),
            (Some(2.0), None)
        );
        assert_eq!(
            (
                masters[0].pins[1].fanout_load,
                masters[0].pins[1].max_fanout
            ),
            (None, Some(4.0))
        );
    }

    #[test]
    fn a_further_file_with_other_defaults_gives_its_pins_its_own_values() {
        let cell = "cell (inv) { pin (A) { direction : input; capacitance : 0.002; max_transition : 0.1; } pin (Y) { direction : output; function : \"!A\"; } }";
        let (mut masters, _) = run(NS_PF, &format!("{TPL}\n{cell}"), INV_LEF);
        let src = format!("library (t) {{\n{NS_PF}\n{TPL}\n{cell}\n}}\n");
        let lib = sc_liberty::read(src.as_bytes(), "t.lib").unwrap().0;
        let first = DesignRules {
            max_transition_ps: Some(1500.0),
            max_cap_ff: Some(50.0),
            ..DesignRules::default()
        };
        // The file gives other values for two limits and none for the capacitance.
        let file = DesignRules {
            max_transition_ps: Some(4000.0),
            max_cap_ff: None,
            fanout_load: Some(2.0),
            ..DesignRules::default()
        };
        assert!(file_defaults(&lib, &file, &first, &mut masters));
        let (a, y) = (&masters[0].pins[0], &masters[0].pins[1]);
        // A pin that sets a limit keeps it; a pin that sets none takes the file's value.
        assert_eq!(a.max_transition_ps, Some(100.0));
        assert_eq!(y.max_transition_ps, Some(4000.0));
        // The input pin takes the fanout load; the output pins take no input attribute.
        assert_eq!((a.fanout_load, y.fanout_load), (Some(2.0), None));
        // A default the file lacks stays the first file's: no value is written for it.
        assert_eq!((a.max_cap_ff, y.max_cap_ff), (None, None));
        // Equal defaults change nothing.
        assert!(!file_defaults(&lib, &first, &first, &mut masters));
    }

    #[test]
    fn a_negative_design_rule_limit_is_lb0080_and_left_out() {
        let (masters, diags) = run(
            NS_PF,
            &format!(
                "{TPL}\ncell (inv) {{ pin (A) {{ direction : input; capacitance : 0.002; max_transition : -1; fanout_load : 2; }} pin (Y) {{ direction : output; function : \"!A\"; max_fanout : -4; }} }}"
            ),
            INV_LEF,
        );
        let hits: Vec<_> = diags
            .iter()
            .filter(|d| d.code().as_str() == "LB0080")
            .collect();
        assert_eq!(hits.len(), 2, "{diags:?}");
        assert!(
            hits[0].message.contains("pin A max_transition"),
            "{}",
            hits[0].message
        );
        assert!(
            hits[1].message.contains("pin Y max_fanout"),
            "{}",
            hits[1].message
        );
        assert_eq!(masters[0].pins[0].max_transition_ps, None);
        assert_eq!(masters[0].pins[0].fanout_load, Some(2.0));
        assert_eq!(masters[0].pins[1].max_fanout, None);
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
        assert!(d.iter().all(|d| d.severity() == Severity::Note));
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
                d.iter().all(|d| d.code() != LB0017),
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

    const CONSTRAINT_TPL: &str = "lu_table_template (con) { variable_1 : related_pin_transition; variable_2 : constrained_pin_transition; index_1 (\"0.1, 0.2\"); index_2 (\"0.1, 0.2\"); }";
    const BAD_DELAY_TPL: &str = "lu_table_template (bad) { variable_1 : related_pin_transition; variable_2 : total_output_net_capacitance; index_1 (\"0.1, 0.2\"); index_2 (\"0.1, 0.2\"); }";
    const BAD_CON_TPL: &str = "lu_table_template (badc) { variable_1 : input_net_transition; variable_2 : constrained_pin_transition; index_1 (\"0.1, 0.2\"); index_2 (\"0.1, 0.2\"); }";

    fn table_var_case(tpl: &str, attrs: &str, table: &str) -> (Vec<Master>, Vec<Diagnostic>) {
        run(
            NS_PF,
            &format!(
                "{TPL}\n{CONSTRAINT_TPL}\n{tpl}\ncell (inv) {{ pin (A) {{ direction : input; capacitance : 0.002; }} pin (Y) {{ direction : output; timing () {{ related_pin : \"A\"; {attrs} {table} }} }} }}"
            ),
            INV_LEF,
        )
    }

    fn assert_lb0053(d: &[Diagnostic], table: &str, var: &str) {
        assert_eq!(codes(d)[0], "LB0053", "{d:?}");
        let m = &d[0].message;
        for want in ["cell inv", "A -> Y", table, var, "R-2020.09 p67"] {
            assert!(m.contains(want), "{want} not in {m}");
        }
    }

    #[test]
    fn delay_table_with_related_pin_transition_is_error() {
        let (m, d) = table_var_case(
            BAD_DELAY_TPL,
            "timing_type : combinational; timing_sense : non_unate;",
            "cell_rise (bad) { values (\"1, 2\", \"3, 4\"); }",
        );
        assert_eq!(codes(&d), ["LB0053"]);
        assert_lb0053(&d, "CellRise", "related_pin_transition");
        assert_eq!(m[0].arcs.len(), 0);
    }

    #[test]
    fn transition_table_with_constrained_pin_transition_is_error() {
        let (_, d) = table_var_case(
            CONSTRAINT_TPL,
            "timing_type : combinational; timing_sense : non_unate;",
            "rise_transition (con) { values (\"1, 2\", \"3, 4\"); }",
        );
        assert_eq!(codes(&d), ["LB0053", "LB0053"]);
        assert_lb0053(&d, "RiseTransition", "related_pin_transition");
    }

    #[test]
    fn constraint_table_with_input_net_transition_is_error() {
        for ty in [
            "setup_rising",
            "hold_rising",
            "recovery_rising",
            "removal_rising",
        ] {
            let (m, d) = table_var_case(
                BAD_CON_TPL,
                &format!("timing_type : {ty};"),
                "rise_constraint (badc) { values (\"1, 2\", \"3, 4\"); }",
            );
            assert_eq!(codes(&d), ["LB0053"]);
            assert_lb0053(&d, "RiseConstraint", "input_net_transition");
            assert!(d[0].message.contains(ty), "{}", d[0].message);
            assert_eq!(m[0].arcs.len(), 0);
        }
    }

    #[test]
    fn constraint_table_with_constraint_variables_is_fine() {
        let (m, d) = table_var_case(
            CONSTRAINT_TPL,
            "timing_type : setup_rising; timing_sense : non_unate;",
            "rise_constraint (con) { values (\"1, 2\", \"3, 4\"); }",
        );
        assert!(d.is_empty(), "{d:?}");
        assert_eq!(m[0].arcs.len(), 1);
    }

    #[test]
    fn a_power_template_of_the_same_name_is_not_a_timing_template() {
        let power = "power_lut_template (del) { variable_1 : input_transition_time; index_1 (\"1, 2, 3\"); }";
        let body = format!(
            "{power}\n{}",
            one_timing(
                "timing_type : combinational; timing_sense : non_unate;",
                OK_TABLE
            )
        );
        let (m, d) = run(NS_PF, &body, INV_LEF);
        assert!(d.is_empty(), "{d:?}");
        assert!(m[0].arcs[0].tables.cell_rise.is_some());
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
        assert_eq!(d[0].severity(), Severity::Warning);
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
            d.iter().map(|d| d.code().as_str().to_owned()).collect(),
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

    const OUT_LEF: &str = "MACRO fa\n CLASS CORE ;\n SIZE 1 BY 2 ;\n PIN A\n DIRECTION INPUT ;\n USE SIGNAL ;\n END A\n PIN CON\n DIRECTION OUTPUT ;\n USE SIGNAL ;\n END CON\n PIN SN\n DIRECTION OUTPUT ;\n USE SIGNAL ;\n END SN\nEND fa\n";

    /// A cell `fa` whose output `SN` has a timing group from the output `CON` (Liberty RM
    /// R-2020.09 p330) with `attrs`.
    fn output_related(attrs: &str) -> String {
        format!(
            "{TPL}\ncell (fa) {{ pin (A) {{ direction : input; capacitance : 0.002; }} pin (CON) {{ direction : output; function : \"!A\"; }} pin (SN) {{ direction : output; timing () {{ related_pin : \"CON\"; timing_type : combinational; {attrs} {OK_TABLE} }} }} }}"
        )
    }

    #[test]
    fn output_related_pin_is_an_arc_with_a_note() {
        let (m, d) = run(
            NS_PF,
            &output_related("timing_sense : negative_unate;"),
            OUT_LEF,
        );
        assert_eq!(codes(&d), ["LB0081"]);
        assert!(
            d[0].message.contains("cell fa") && d[0].message.contains("CON -> SN"),
            "{}",
            d[0].message
        );
        let arcs = &m[0].arcs;
        assert_eq!(arcs.len(), 1);
        assert_eq!((arcs[0].from, arcs[0].to), (1, 2));
        assert_eq!(arcs[0].sense, Sense::Negative);
    }

    #[test]
    fn output_related_pin_without_timing_sense_is_a_warning() {
        let (m, d) = run(NS_PF, &output_related(""), OUT_LEF);
        assert_eq!(codes(&d), ["LB0081", "LB0082"]);
        assert!(d[1].message.contains("CON -> SN"), "{}", d[1].message);
        assert_eq!(d[1].severity(), Severity::Warning);
        assert_eq!(m[0].arcs[0].sense, Sense::Non);
    }

    #[test]
    fn duplicate_pin_in_cell_is_error() {
        let cell = "cell (inv) { pin (A) { direction : input; capacitance : 1; } pin (A) { direction : input; capacitance : 2; } pin (Y) { direction : output; } }";
        let (m, d) = run(NS_PF, cell, INV_LEF);
        assert_eq!(codes(&d), ["LB0041"]);
        // The first definition is kept.
        assert_eq!(m[0].pins[0].cap_ff.to_bits(), 1000.0_f64.to_bits());
    }

    const RAM_LEF: &str = "MACRO ram\n CLASS BLOCK ;\n SIZE 1 BY 2 ;\n PIN d[0]\n DIRECTION INPUT ;\n USE SIGNAL ;\n END d[0]\n PIN d[1]\n DIRECTION INPUT ;\n USE SIGNAL ;\n END d[1]\nEND ram\n";

    /// A two-bit `ram` cell with the bus `d` of a type with `type_attrs` and the `extra` pins,
    /// through the bus expansion and the electrical import. The bus orders are attached.
    fn run_ram(type_attrs: &str, extra: &str) -> (Vec<Master>, Vec<Diagnostic>) {
        let src = format!(
            "library (t) {{\n{NS_PF}\ntype (ty) {{ {type_attrs} }}\ncell (ram) {{ {extra} bus (d) {{ bus_type : ty; direction : input; capacitance : 1; }} }}\n}}\n"
        );
        let lib = sc_liberty::read(src.as_bytes(), "t.lib").unwrap().0;
        let mut masters = masters_of(RAM_LEF);
        let mut ctx = Ctx::new();
        let (expanded, orders) = crate::bus::expand(&lib, "t.lib", &mut ctx);
        if let Some(u) = units::from_liberty(&expanded, "t.lib", &mut ctx) {
            let t = library_thresholds(&expanded, "t.lib", &mut ctx);
            apply(&expanded, "t.lib", u, &t, &mut masters, &mut ctx);
        }
        crate::bus::attach(&orders, &mut masters);
        // The fixtures leave out the cell area.
        let mut d = ctx.finish();
        d.retain(|d| d.code().as_str() != "LB0020");
        (masters, d)
    }

    #[test]
    fn the_bus_order_of_the_type_is_kept_in_the_master() {
        use sc_db::library::MasterBus;
        // Pins are sorted by name: d[0] is pin 0, d[1] is pin 1.
        let (m, d) = run_ram("bit_width : 2; bit_from : 1; bit_to : 0;", "");
        assert!(d.is_empty(), "{d:?}");
        assert_eq!(
            m[0].buses,
            [MasterBus {
                name: "d".to_owned(),
                pins: vec![1, 0]
            }]
        );
        // RM Example 11: an ascending type makes d[0] the most significant bit.
        let (m, d) = run_ram("bit_width : 2; bit_from : 0; bit_to : 1;", "");
        assert!(d.is_empty(), "{d:?}");
        assert_eq!(m[0].buses[0].pins, [0, 1]);
    }

    #[test]
    fn a_bus_member_and_a_scalar_pin_with_one_name_clash() {
        let (_, d) = run_ram(
            "bit_width : 2; bit_from : 1; bit_to : 0;",
            "pin (\"d[1]\") { direction : input; capacitance : 2; }",
        );
        assert_eq!(codes(&d), ["LB0041"]);
        assert!(
            d[0].message.contains("duplicate pin `d[1]`"),
            "{}",
            d[0].message
        );
    }

    #[test]
    fn pin_values_come_from_liberty() {
        let lef_clk = "MACRO inv\n CLASS CORE ;\n SIZE 1 BY 2 ;\n PIN A\n DIRECTION INPUT ;\n USE SIGNAL ;\n END A\n PIN Y\n DIRECTION INOUT ;\n USE SIGNAL ;\n END Y\nEND inv\n";
        let cell = "cell (inv) { dont_use : true; cell_footprint : \"fp\"; pin (A) { direction : input; clock : true; rise_capacitance : 0.003; fall_capacitance : 0.002; } pin (Y) { direction : output; } }";
        let (m, d) = run(NS_PF, cell, lef_clk);
        // The larger of rise and fall capacitance stands in for `capacitance`.
        assert_eq!(codes(&d), ["LB0039"]);
        assert_eq!(d[0].severity(), Severity::Note);
        let m = &m[0];
        assert!(m.dont_use);
        assert_eq!(m.liberty_footprint.as_deref(), Some("fp"));
        assert_eq!(m.pins[0].use_, PinUse::Clock);
        assert_eq!(m.pins[0].cap_ff.to_bits(), 3.0_f64.to_bits());
        assert_eq!(m.pins[0].rise_cap_ff.unwrap().to_bits(), 3.0_f64.to_bits());
        assert_eq!(m.pins[1].direction, PinDirection::Output);
        assert_eq!(m.area_um2, Some(0.0));
    }

    const THRESHOLDS: &str = "slew_lower_threshold_pct_rise : 20; slew_lower_threshold_pct_fall : 20; slew_upper_threshold_pct_rise : 80; slew_upper_threshold_pct_fall : 80;";

    fn header_with_thresholds() -> String {
        format!("{NS_PF}\n{THRESHOLDS}")
    }

    #[test]
    fn pin_threshold_overrides_library() {
        let cell = "cell (inv) { pin (A) { direction : input; capacitance : 1; input_threshold_pct_rise : 40; slew_upper_threshold_pct_fall : 70; } pin (Y) { direction : output; } }";
        let (m, d) = run(&header_with_thresholds(), cell, INV_LEF);
        assert!(codes(&d).is_empty(), "{d:?}");
        let t = m[0].pins[0].thresholds;
        assert_eq!(t.input_rise_pct, Some(40.0));
        assert_eq!(t.slew_upper_fall_pct, Some(70.0));
        // Only the attributes the pin sets are overrides; the library supplies the rest.
        assert_eq!(t.input_fall_pct, None);
        assert_eq!(t.slew_lower_rise_pct, None);
        assert_eq!(t.slew_lower_fall_pct, None);
        assert_eq!(t.slew_upper_rise_pct, None);
        assert_eq!(m[0].pins[1].thresholds, PinThresholds::default());
    }

    #[test]
    fn pin_threshold_out_of_range_is_lb0051() {
        let cell = "cell (inv) { pin (A) { direction : input; capacitance : 1; input_threshold_pct_fall : 100; } pin (Y) { direction : output; } }";
        let (m, d) = run(&header_with_thresholds(), cell, INV_LEF);
        assert_eq!(codes(&d), ["LB0051"]);
        assert_eq!(d[0].severity(), Severity::Error);
        assert_eq!(
            d[0].message,
            "pin A input_threshold_pct_fall is 100, outside (0, 100)"
        );
        assert_eq!(m[0].pins[0].thresholds, PinThresholds::default());
    }

    #[test]
    fn pin_slew_thresholds_equal_to_the_library_value_are_lb0052() {
        // The pin sets only the lower threshold, equal to the library upper threshold (80).
        let eq = "cell (inv) { pin (A) { direction : input; capacitance : 1; slew_lower_threshold_pct_fall : 80; } pin (Y) { direction : output; } }";
        let (m, d) = run(&header_with_thresholds(), eq, INV_LEF);
        assert_eq!(codes(&d), ["LB0052"]);
        assert_eq!(
            d[0].message,
            "pin A: slew_lower_threshold_pct_fall 80 is not below slew_upper_threshold_pct_fall 80"
        );
        assert_eq!(m[0].pins[0].thresholds, PinThresholds::default());
        // The pin sets only the upper threshold, equal to the library lower threshold (20).
        let eq = "cell (inv) { pin (A) { direction : input; capacitance : 1; slew_upper_threshold_pct_rise : 20; } pin (Y) { direction : output; } }";
        let (_, d) = run(&header_with_thresholds(), eq, INV_LEF);
        assert_eq!(codes(&d), ["LB0052"]);
    }

    #[test]
    fn pin_slew_thresholds_are_ordered_against_the_library_value() {
        // The pin sets only the lower threshold; the library upper threshold is 80.
        let bad = "cell (inv) { pin (A) { direction : input; capacitance : 1; slew_lower_threshold_pct_rise : 85; } pin (Y) { direction : output; } }";
        let (_, d) = run(&header_with_thresholds(), bad, INV_LEF);
        assert_eq!(codes(&d), ["LB0052"]);
        assert_eq!(
            d[0].message,
            "pin A: slew_lower_threshold_pct_rise 85 is not below slew_upper_threshold_pct_rise 80"
        );
        // With its own upper threshold the same lower value is fine.
        let ok = "cell (inv) { pin (A) { direction : input; capacitance : 1; slew_lower_threshold_pct_rise : 85; slew_upper_threshold_pct_rise : 95; } pin (Y) { direction : output; } }";
        let (m, d) = run(&header_with_thresholds(), ok, INV_LEF);
        assert!(codes(&d).is_empty(), "{d:?}");
        assert_eq!(m[0].pins[0].thresholds.slew_lower_rise_pct, Some(85.0));
        assert_eq!(m[0].pins[0].thresholds.slew_upper_rise_pct, Some(95.0));
    }

    #[test]
    fn missing_direction_is_input_with_a_note() {
        let cell = "cell (inv) { pin (A) { direction : input; } pin (Y) { } }";
        let (m, d) = run(NS_PF, cell, INV_LEF);
        assert_eq!(codes(&d), ["LB0010", "LB0020"]);
        assert_eq!(d[1].severity(), Severity::Note);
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
    fn special_purposes_come_from_liberty() {
        let lef = "MACRO inv\n CLASS CORE ;\n SIZE 1 BY 2 ;\n PIN A\n DIRECTION INPUT ;\n USE SIGNAL ;\n END A\n PIN Y\n DIRECTION OUTPUT ;\n USE SIGNAL ;\n END Y\nEND inv\n";
        let pins = "pin (A) { direction : input; capacitance : 1; } pin (Y) { direction : output; function : \"!A\"; }";
        let build = |attrs: &str, pg: &str| {
            let cell = format!("cell (inv) {{ {attrs} {pg} {pins} }}");
            let (m, d) = run(NS_PF, &cell, lef);
            assert!(d.is_empty(), "{d:?}");
            m[0].special.clone()
        };
        assert_eq!(build("", "").len(), 0);
        assert_eq!(
            build("is_isolation_cell : false; always_on : false;", "").len(),
            0
        );
        assert_eq!(
            build("is_isolation_cell : true;", ""),
            [SpecialRole::Isolation]
        );
        assert_eq!(
            build("is_clock_isolation_cell : true;", ""),
            [SpecialRole::ClockIsolation]
        );
        assert_eq!(
            build("is_level_shifter : true; level_shifter_type : HL_LH;", ""),
            [SpecialRole::LevelShifter(Some("HL_LH".to_owned()))]
        );
        assert_eq!(
            build("is_level_shifter : true;", ""),
            [SpecialRole::LevelShifter(None)]
        );
        assert_eq!(build("always_on : true;", ""), [SpecialRole::AlwaysOn]);
        assert_eq!(
            build("retention_cell : \"style\";", ""),
            [SpecialRole::Retention(Some("style".to_owned()))]
        );
        assert_eq!(
            build("switch_cell_type : coarse_grain;", ""),
            [SpecialRole::Switch("coarse_grain".to_owned())]
        );
        // A supply other than the primary one.
        for t in [
            "backup_power",
            "backup_ground",
            "internal_power",
            "internal_ground",
        ] {
            let pg = format!("pg_pin (P) {{ pg_type : {t}; }}");
            assert_eq!(build("", &pg), [SpecialRole::BackupSupply], "{t}");
        }
        for t in ["primary_power", "primary_ground", "pwell", "nwell"] {
            let pg = format!("pg_pin (P) {{ pg_type : {t}; }}");
            assert!(build("", &pg).is_empty(), "{t}");
        }
        // Several purposes keep the order of the enum.
        assert_eq!(
            build(
                "always_on : true; is_isolation_cell : true;",
                "pg_pin (P) { pg_type : backup_power; }"
            ),
            [
                SpecialRole::Isolation,
                SpecialRole::AlwaysOn,
                SpecialRole::BackupSupply
            ]
        );
    }

    #[test]
    fn second_clock_of_a_flop_is_kept() {
        let lef_ff = "MACRO inv\n CLASS CORE ;\n SIZE 1 BY 2 ;\n PIN A\n DIRECTION INPUT ;\n USE SIGNAL ;\n END A\n PIN CLK\n DIRECTION INPUT ;\n USE CLOCK ;\n END CLK\n PIN Y\n DIRECTION OUTPUT ;\n USE SIGNAL ;\n END Y\nEND inv\n";
        let cell = "cell (inv) { ff (IQ, IQN) { clocked_on : \"CLK\"; clocked_on_also : \"!CLK\"; next_state : \"A\"; } pin (A) { direction : input; capacitance : 1; } pin (CLK) { direction : input; capacitance : 1; clock : true; } pin (Y) { direction : output; function : \"IQ\"; } }";
        let (m, d) = run(NS_PF, cell, lef_ff);
        assert!(d.is_empty(), "{d:?}");
        let s = m[0].seq.as_ref().unwrap();
        assert_eq!(
            s.clocked_on_also,
            Some(Function::TruthTable {
                vars: vec![FnVar::Pin(1)],
                bits: 0b01
            })
        );
        // A flop without it has none.
        let cell = cell.replace("clocked_on_also : \"!CLK\";", "");
        let (m, _) = run(NS_PF, &cell, lef_ff);
        assert_eq!(m[0].seq.as_ref().unwrap().clocked_on_also, None);
    }

    #[test]
    fn clear_preset_values_of_a_flop_are_kept() {
        let lef_ff = "MACRO inv\n CLASS CORE ;\n SIZE 1 BY 2 ;\n PIN A\n DIRECTION INPUT ;\n USE SIGNAL ;\n END A\n PIN CLK\n DIRECTION INPUT ;\n USE CLOCK ;\n END CLK\n PIN Y\n DIRECTION OUTPUT ;\n USE SIGNAL ;\n END Y\nEND inv\n";
        let cell = |v1: &str, v2: &str| {
            format!(
                "cell (inv) {{ ff (IQ, IQN) {{ clocked_on : \"CLK\"; next_state : \"A\"; clear : \"!A\"; preset : \"A\"; {v1} {v2} }} pin (A) {{ direction : input; capacitance : 1; }} pin (CLK) {{ direction : input; capacitance : 1; clock : true; }} pin (Y) {{ direction : output; function : \"IQ\"; }} }}"
            )
        };
        let (m, d) = run(
            NS_PF,
            &cell("clear_preset_var1 : H;", "clear_preset_var2 : \"L\";"),
            lef_ff,
        );
        assert!(d.is_empty(), "{d:?}");
        let s = m[0].seq.as_ref().unwrap();
        assert_eq!(s.clear_preset_var1, Some(ClearPresetValue::High));
        assert_eq!(s.clear_preset_var2, Some(ClearPresetValue::Low));
        for (w, want) in [
            ("N", ClearPresetValue::NoChange),
            ("T", ClearPresetValue::Toggle),
            ("X", ClearPresetValue::Unknown),
        ] {
            let (m, d) = run(
                NS_PF,
                &cell(&format!("clear_preset_var1 : {w};"), ""),
                lef_ff,
            );
            assert!(d.is_empty(), "{d:?}");
            let s = m[0].seq.as_ref().unwrap();
            assert_eq!(s.clear_preset_var1, Some(want));
            assert_eq!(s.clear_preset_var2, None);
        }
        // A group without them stores none: no silent default.
        let (m, _) = run(NS_PF, &cell("", ""), lef_ff);
        let s = m[0].seq.as_ref().unwrap();
        assert_eq!((s.clear_preset_var1, s.clear_preset_var2), (None, None));
        // Another word is LB0127 naming the attribute and the value; the group is not stored.
        let (m, d) = run(NS_PF, &cell("clear_preset_var2 : Q;", ""), lef_ff);
        let bad: Vec<_> = d.iter().filter(|x| x.code().as_str() == "LB0127").collect();
        assert_eq!(bad.len(), 1, "{d:?}");
        assert!(
            bad[0]
                .message
                .contains("clear_preset_var2 is `Q`, not L, H, N, T or X"),
            "{}",
            bad[0].message
        );
        assert!(m[0].seq.is_none());
    }

    #[test]
    fn clear_preset_values_and_the_controls_must_go_together() {
        // Liberty RM R-2020.09 p161 (ff) and p184 (latch).
        let lef = "MACRO inv\n CLASS CORE ;\n SIZE 1 BY 2 ;\n PIN A\n DIRECTION INPUT ;\n USE SIGNAL ;\n END A\n PIN CLK\n DIRECTION INPUT ;\n USE CLOCK ;\n END CLK\n PIN Y\n DIRECTION OUTPUT ;\n USE SIGNAL ;\n END Y\nEND inv\n";
        let cell = |group: &str, body: &str| {
            let (k, n) = if group == "ff" {
                ("clocked_on", "next_state")
            } else {
                ("enable", "data_in")
            };
            format!(
                "cell (inv) {{ {group} (IQ, IQN) {{ {k} : \"CLK\"; {n} : \"A\"; {body} }} pin (A) {{ direction : input; capacitance : 1; }} pin (CLK) {{ direction : input; capacitance : 1; clock : true; }} pin (Y) {{ direction : output; function : \"IQ\"; }} }}"
            )
        };
        let warnings = |group: &str, body: &str| -> Vec<String> {
            let (m, d) = run(NS_PF, &cell(group, body), lef);
            // The group is stored as given.
            assert!(m[0].seq.is_some(), "{group} {body}");
            d.iter()
                .filter(|x| x.code().as_str() == "LB0128")
                .map(|x| x.message.clone())
                .collect()
        };
        let both = "clear : \"!A\"; preset : \"A\";";
        for group in ["ff", "latch"] {
            // Both controls and no value.
            let w = warnings(group, both);
            assert_eq!(w.len(), 1, "{group}: {w:?}");
            assert!(
                w[0].contains(&format!("{group} group has clear and preset and neither")),
                "{}",
                w[0]
            );
            // A value and one control, or none.
            for body in [
                "clear : \"!A\"; clear_preset_var1 : L;",
                "preset : \"A\"; clear_preset_var2 : H;",
                "clear_preset_var1 : L;",
            ] {
                let w = warnings(group, body);
                assert_eq!(w.len(), 1, "{group} {body}: {w:?}");
                assert!(
                    w[0].contains("has clear_preset_var1 or clear_preset_var2 and not both"),
                    "{}",
                    w[0]
                );
            }
            // Either value with both controls, and neither with at most one control: fine.
            for body in [
                format!("{both} clear_preset_var1 : L;"),
                format!("{both} clear_preset_var2 : H;"),
                format!("{both} clear_preset_var1 : L; clear_preset_var2 : H;"),
                "clear : \"!A\";".to_owned(),
                String::new(),
            ] {
                assert!(warnings(group, &body).is_empty(), "{group} {body}");
            }
        }
        // The code is a warning.
        let (_, d) = run(NS_PF, &cell("ff", both), lef);
        let w: Vec<_> = d.iter().filter(|x| x.code().as_str() == "LB0128").collect();
        assert_eq!(w[0].severity(), Severity::Warning);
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
            Some(Function::TruthTable {
                vars: vec![FnVar::Pin(1)],
                bits: 0b10
            })
        );
    }

    const SDF_LEF: &str = "MACRO SDF\n CLASS CORE ;\n SIZE 1 BY 2 ;\n PIN D\n DIRECTION INPUT ;\n USE SIGNAL ;\n END D\n PIN SI\n DIRECTION INPUT ;\n USE SIGNAL ;\n END SI\n PIN SE\n DIRECTION INPUT ;\n USE SIGNAL ;\n END SE\n PIN CLK\n DIRECTION INPUT ;\n USE CLOCK ;\n END CLK\n PIN Q\n DIRECTION OUTPUT ;\n USE SIGNAL ;\n END Q\nEND SDF\n";

    /// A flop with a mux in front of `D` and a `test_cell` whose `next_state` is `test_next`.
    fn scan_cell(next: &str, test_next: &str) -> (Vec<Master>, Vec<Diagnostic>) {
        let pins = "pin (D) { direction : input; capacitance : 1; } pin (SI) { direction : input; capacitance : 1; } pin (SE) { direction : input; capacitance : 1; } pin (CLK) { direction : input; capacitance : 1; clock : true; } pin (Q) { direction : output; function : \"IQ\"; }";
        let roles = "pin (D) { direction : input; } pin (SI) { direction : input; signal_type : \"test_scan_in\"; } pin (SE) { direction : input; signal_type : \"test_scan_enable\"; } pin (Q) { direction : output; function : \"IQ\"; signal_type : \"test_scan_out\"; }";
        let cell = format!(
            "cell (SDF) {{ ff (IQ, IQN) {{ clocked_on : \"CLK\"; next_state : \"{next}\"; }} {pins} test_cell () {{ ff (IQ, IQN) {{ clocked_on : \"CLK\"; next_state : \"{test_next}\"; }} {roles} }} }}"
        );
        run(NS_PF, &cell, SDF_LEF)
    }

    #[test]
    fn a_test_cell_that_disagrees_with_the_function_is_an_error() {
        let (m, d) = scan_cell("(D&!SE)|(SI&SE)", "!D");
        let e = d.iter().find(|d| d.code().as_str() == "LB0131").unwrap();
        assert_eq!(e.severity(), Severity::Error);
        assert!(e.message.contains("cell SDF"), "{}", e.message);
        assert!(e.message.contains("`SE`"), "{}", e.message);
        assert!(e.message.contains("test_cell"), "{}", e.message);
        assert!(m[0].seq.as_ref().unwrap().scan.is_none());
        let (m, d) = scan_cell("(D&!SE)|(SI&SE)", "D");
        assert!(d.iter().all(|d| d.code().as_str() != "LB0131"), "{d:?}");
        let r = m[0].seq.as_ref().unwrap().scan.as_ref().unwrap();
        assert_eq!((r.scan_in, r.scan_enable, r.scan_out), (4, 3, 2));
        let (_, d) = scan_cell("D&SI", "D");
        let e = d.iter().find(|d| d.code().as_str() == "LB0131").unwrap();
        assert!(e.message.contains("`SI`"), "{}", e.message);
    }

    #[test]
    fn flop_without_clock_is_error() {
        let cell = "cell (inv) { ff (IQ, IQN) { next_state : \"A\"; } pin (A) { direction : input; capacitance : 1; } pin (Y) { direction : output; } }";
        let (m, d) = run(NS_PF, cell, INV_LEF);
        assert_eq!(codes(&d), ["LB0018"]);
        assert!(m[0].seq.is_none());
    }

    const ICG_LEF: &str = "MACRO icg\n CLASS CORE ;\n SIZE 1 BY 2 ;\n PIN CLK\n DIRECTION INPUT ;\n USE CLOCK ;\n END CLK\n PIN EN\n DIRECTION INPUT ;\n USE SIGNAL ;\n END EN\n PIN GCLK\n DIRECTION OUTPUT ;\n USE CLOCK ;\n END GCLK\n PIN OBS\n DIRECTION OUTPUT ;\n USE SIGNAL ;\n END OBS\n PIN TE\n DIRECTION INPUT ;\n USE SIGNAL ;\n END TE\nEND icg\n";

    /// Role flags written on `CLK`, `EN`, `GCLK`, `TE` and `OBS`, in that order. An empty string
    /// writes no flag.
    type Roles = [&'static str; 5];

    const PLAIN_ROLES: Roles = ["true", "true", "true", "", ""];

    /// An integrated clock-gating cell on the pins of `ICG_LEF`. `cell_attrs` goes in the cell.
    fn icg(cell_attrs: &str, roles: Roles) -> String {
        let pin = |name: &str, dir: &str, role: &str, role_attr: &str| {
            let flag = if role.is_empty() {
                String::new()
            } else {
                format!("{role_attr} : {role}; ")
            };
            format!("pin ({name}) {{ direction : {dir}; capacitance : 1; {flag}}} ")
        };
        format!(
            "cell (icg) {{ {cell_attrs} statetable (\"CLK EN\", \"M0\") {{ table : \"H H : - : H\"; }} {}{}{}{}{}}}",
            pin("CLK", "input", roles[0], "clock_gate_clock_pin"),
            pin("EN", "input", roles[1], "clock_gate_enable_pin"),
            pin("GCLK", "output", roles[2], "clock_gate_out_pin"),
            pin("OBS", "output", roles[4], "clock_gate_obs_pin"),
            pin("TE", "input", roles[3], "clock_gate_test_pin"),
        )
    }

    #[test]
    fn clock_gate_is_stored() {
        let cell = icg(
            "clock_gating_integrated_cell : \"latch_posedge\";",
            PLAIN_ROLES,
        );
        let (m, d) = run(NS_PF, &cell, ICG_LEF);
        // Only the statetable warning: every role is classified.
        assert_eq!(codes(&d), ["LB0008"]);
        let s = m[0].seq.as_ref().unwrap();
        assert_eq!(s.kind, SeqKind::ClockGate);
        // Pins sort by name: CLK 0, EN 1, GCLK 2, OBS 3, TE 4.
        assert_eq!(
            s.clock_gate,
            Some(ClockGate {
                latch_based: true,
                edge: GateEdge::Rising,
                test: GateTest::Absent,
                observability: false,
                clock: 0,
                enable: 1,
                out: 2,
                test_pin: None,
                obs_pin: None,
            })
        );
        // No group, so no functions.
        assert!(s.clocked_on.is_none() && s.next_state.is_none());
        assert!(s.clear.is_none() && s.preset.is_none());
    }

    #[test]
    fn clock_gate_with_test_and_observability() {
        let all: Roles = ["true"; 5];
        let cell = icg(
            "clock_gating_integrated_cell : \"latch_negedge_precontrol_obs\"; is_clock_gating_cell : true;",
            all,
        );
        let (m, d) = run(NS_PF, &cell, ICG_LEF);
        assert_eq!(codes(&d), ["LB0008"]);
        let g = m[0].seq.as_ref().unwrap().clock_gate.unwrap();
        assert!(g.latch_based && g.observability);
        assert_eq!(g.edge, GateEdge::Falling);
        assert_eq!(g.test, GateTest::BeforeLatch);
        assert_eq!((g.test_pin, g.obs_pin), (Some(4), Some(3)));
        // A latch-free cell with test control and observability.
        let cell = icg(
            "clock_gating_integrated_cell : \"none_posedge_control_obs\";",
            all,
        );
        let (m, _) = run(NS_PF, &cell, ICG_LEF);
        let g = m[0].seq.as_ref().unwrap().clock_gate.unwrap();
        assert!(!g.latch_based && g.observability);
        assert_eq!(g.test, GateTest::Control);
    }

    #[test]
    fn false_roles_are_no_role() {
        let cell = icg(
            "clock_gating_integrated_cell : \"latch_posedge\";",
            ["true", "true", "true", "false", "false"],
        );
        let (m, d) = run(NS_PF, &cell, ICG_LEF);
        assert_eq!(codes(&d), ["LB0008"]);
        let g = m[0].seq.as_ref().unwrap().clock_gate.unwrap();
        assert_eq!((g.test_pin, g.obs_pin), (None, None));
    }

    #[test]
    fn gate_value_grammar() {
        let ok = |v: &str| parse_gate(v).unwrap();
        assert_eq!(
            ok("latch_posedge_postcontrol"),
            (true, GateEdge::Rising, GateTest::AfterLatch, false)
        );
        assert_eq!(
            ok("none_negedge"),
            (false, GateEdge::Falling, GateTest::Absent, false)
        );
        assert_eq!(
            ok("latch_posedge_precontrol_obs"),
            (true, GateEdge::Rising, GateTest::BeforeLatch, true)
        );
        for (v, why) in [
            ("flop_posedge", "`flop` is not `latch` or `none`"),
            ("latch", "the edge string is missing"),
            ("latch_rising", "`rising` is not `posedge` or `negedge`"),
            (
                "latch_posedge_control",
                "`control` is not `precontrol` or `postcontrol`",
            ),
            ("none_posedge_precontrol", "`precontrol` is not `control`"),
            (
                "latch_posedge_obs",
                "`obs` is not `precontrol` or `postcontrol`",
            ),
            ("none_posedge_obs", "`obs` is not `control`"),
            (
                "latch_posedge_precontrol_xyz",
                "`xyz` is not `obs` after a test control string",
            ),
            ("latch_posedge_precontrol_obs_x", "more than four strings"),
            ("", "`` is not `latch` or `none`"),
        ] {
            let e = parse_gate(v).unwrap_err();
            assert_eq!(e, why, "{v}");
        }
    }

    #[test]
    fn unknown_gate_value_is_error() {
        let cell = icg(
            "clock_gating_integrated_cell : \"latch_rising\";",
            PLAIN_ROLES,
        );
        let (m, d) = run(NS_PF, &cell, ICG_LEF);
        assert_eq!(codes(&d), ["LB0044", "LB0008"]);
        assert_eq!(
            d[0].message,
            "cell icg: clock_gating_integrated_cell `latch_rising`: `rising` is not `posedge` or `negedge`"
        );
        assert!(m[0].seq.is_none());
    }

    /// The diagnostics of `code` for the cell, as `(severity, message)`.
    fn of_code(d: &[Diagnostic], code: &str) -> Vec<(Severity, String)> {
        d.iter()
            .filter(|d| d.code().as_str() == code)
            .map(|d| (d.severity(), d.message.clone()))
            .collect()
    }

    #[test]
    fn missing_required_roles_are_errors() {
        let attr = "clock_gating_integrated_cell : \"latch_posedge\";";
        for (roles, why) in [
            (
                ["", "true", "true", "", ""],
                "no pin has clock_gate_clock_pin",
            ),
            (
                ["true", "", "true", "", ""],
                "no pin has clock_gate_enable_pin",
            ),
            (
                ["true", "true", "", "", ""],
                "no pin has clock_gate_out_pin",
            ),
        ] {
            let (m, d) = run(NS_PF, &icg(attr, roles), ICG_LEF);
            assert_eq!(
                of_code(&d, "LB0045"),
                [(Severity::Error, format!("cell icg: {why}"))]
            );
            assert!(m[0].seq.is_none());
        }
    }

    #[test]
    fn repeated_roles_are_errors() {
        let attr = "clock_gating_integrated_cell : \"latch_posedge\";";
        // A second pin with the clock role.
        let cell = icg(attr, PLAIN_ROLES).replace(
            "pin (EN) { direction : input; capacitance : 1; clock_gate_enable_pin : true; }",
            "pin (EN) { direction : input; capacitance : 1; clock_gate_enable_pin : true; clock_gate_clock_pin : true; }",
        );
        let (m, d) = run(NS_PF, &cell, ICG_LEF);
        assert_eq!(
            of_code(&d, "LB0045"),
            [(
                Severity::Error,
                "cell icg: clock_gate_clock_pin is on 2 pins".to_owned()
            )]
        );
        assert!(m[0].seq.is_none());
        // One pin with two roles.
        let cell = icg(attr, ["true", "", "true", "", ""]).replace(
            "pin (CLK) { direction : input; capacitance : 1; clock_gate_clock_pin : true; }",
            "pin (CLK) { direction : input; capacitance : 1; clock_gate_clock_pin : true; clock_gate_enable_pin : true; }",
        );
        let (m, d) = run(NS_PF, &cell, ICG_LEF);
        assert_eq!(
            of_code(&d, "LB0045"),
            [(Severity::Error, "cell icg: a pin has two roles".to_owned())]
        );
        assert!(m[0].seq.is_none());
    }

    #[test]
    fn role_on_a_pin_of_the_wrong_direction_is_error() {
        let attr = "clock_gating_integrated_cell : \"latch_posedge\";";
        for (roles, from, to, why) in [
            (
                ["", "true", "true", "", ""],
                "clock_gate_out_pin : true; }",
                "clock_gate_out_pin : true; clock_gate_clock_pin : true; }",
                "clock_gate_clock_pin is on pin `GCLK` of the wrong direction",
            ),
            (
                ["true", "true", "", "", ""],
                "pin (CLK) { direction : input; capacitance : 1; clock_gate_clock_pin : true; }",
                "pin (CLK) { direction : input; capacitance : 1; clock_gate_clock_pin : true; clock_gate_out_pin : true; }",
                "clock_gate_out_pin is on pin `CLK` of the wrong direction",
            ),
        ] {
            let cell = icg(attr, roles).replacen(from, to, 1);
            let (m, d) = run(NS_PF, &cell, ICG_LEF);
            assert_eq!(
                of_code(&d, "LB0049"),
                [(Severity::Error, format!("cell icg: {why}"))]
            );
            assert!(m[0].seq.is_none());
        }
    }

    #[test]
    fn test_and_observability_tags_disagreeing_with_the_value_are_warnings() {
        let attr = "clock_gating_integrated_cell : \"latch_posedge\";";
        let pre = "clock_gating_integrated_cell : \"latch_posedge_precontrol\";";
        let pre_obs = "clock_gating_integrated_cell : \"latch_posedge_precontrol_obs\";";
        let msg = |name: &str| {
            format!(
                "{name} and the clock_gating_integrated_cell value disagree; the pin tags are stored"
            )
        };
        for (cell_attrs, roles, name, tags) in [
            (
                attr,
                ["true", "true", "true", "true", ""],
                "clock_gate_test_pin",
                (Some(4), None),
            ),
            (
                attr,
                ["true", "true", "true", "", "true"],
                "clock_gate_obs_pin",
                (None, Some(3)),
            ),
            (pre, PLAIN_ROLES, "clock_gate_test_pin", (None, None)),
            (
                pre_obs,
                ["true", "true", "true", "true", ""],
                "clock_gate_obs_pin",
                (Some(4), None),
            ),
        ] {
            let (m, d) = run(NS_PF, &icg(cell_attrs, roles), ICG_LEF);
            assert_eq!(of_code(&d, "LB0048"), [(Severity::Warning, msg(name))]);
            let g = m[0].seq.as_ref().unwrap().clock_gate.unwrap();
            assert_eq!((g.test_pin, g.obs_pin), tags, "{name}");
        }
    }

    #[test]
    fn is_clock_gating_cell_false_on_an_integrated_cell_is_no_error() {
        let cell = icg(
            "clock_gating_integrated_cell : \"latch_posedge\"; is_clock_gating_cell : false;",
            PLAIN_ROLES,
        );
        let (m, d) = run(NS_PF, &cell, ICG_LEF);
        assert_eq!(codes(&d), ["LB0008"]);
        assert_eq!(m[0].seq.as_ref().unwrap().kind, SeqKind::ClockGate);
    }

    #[test]
    fn role_on_a_pin_missing_from_the_macro_gives_no_clock_gate() {
        let cell = icg(
            "clock_gating_integrated_cell : \"latch_posedge\";",
            ["true", "", "true", "", ""],
        );
        let cell = cell.replacen(
            "pin (EN) { direction : input; capacitance : 1; }",
            "pin (ZZ) { direction : input; capacitance : 1; clock_gate_enable_pin : true; }",
            1,
        );
        let (m, d) = run(NS_PF, &cell, ICG_LEF);
        // The merge step reports the pin (LB0004); this step adds nothing.
        assert_eq!(codes(&d), ["LB0008"]);
        assert!(m[0].seq.is_none());
    }

    #[test]
    fn a_failed_clock_gate_has_no_flop_or_latch() {
        let group = "latch (IQ, IQN) { enable : \"!CLK\"; data_in : \"EN\"; }";
        let no_statetable = |c: String| {
            c.replace(
                "statetable (\"CLK EN\", \"M0\") { table : \"H H : - : H\"; } ",
                "",
            )
        };
        for (attr, code) in [
            ("clock_gating_integrated_cell : \"latch_rising\";", "LB0044"),
            ("clock_gating_integrated_cell : generic;", "LB0046"),
        ] {
            let cell = no_statetable(icg(&format!("{attr} {group}"), PLAIN_ROLES));
            let (m, d) = run(NS_PF, &cell, ICG_LEF);
            assert_eq!(of_code(&d, code).len(), 1, "{code}");
            assert!(m[0].seq.is_none(), "{code}");
        }
        // Missing roles.
        let cell = no_statetable(icg(
            &format!("clock_gating_integrated_cell : \"latch_posedge\"; {group}"),
            ["", "true", "true", "", ""],
        ));
        let (m, d) = run(NS_PF, &cell, ICG_LEF);
        assert_eq!(of_code(&d, "LB0045").len(), 1);
        assert!(m[0].seq.is_none());
        // A group that did not read is no clock gate either.
        let cell = no_statetable(icg(
            "clock_gating_integrated_cell : \"latch_posedge\"; latch (IQ, IQN) { data_in : \"EN\"; }",
            PLAIN_ROLES,
        ));
        let (m, d) = run(NS_PF, &cell, ICG_LEF);
        assert_eq!(codes(&d), ["LB0018"]);
        assert!(m[0].seq.is_none());
    }

    #[test]
    fn generic_gate_is_a_warning_and_not_stored() {
        let cell = icg("clock_gating_integrated_cell : generic;", PLAIN_ROLES);
        let (m, d) = run(NS_PF, &cell, ICG_LEF);
        assert_eq!(codes(&d), ["LB0008", "LB0046"]);
        assert_eq!(d[1].severity(), Severity::Warning);
        assert!(m[0].seq.is_none());
    }

    #[test]
    fn non_integrated_gate_is_a_note_and_not_stored() {
        for (cell_attrs, roles) in [
            ("is_clock_gating_cell : true;", ["", "", "", "", ""]),
            ("", PLAIN_ROLES),
        ] {
            let (m, d) = run(NS_PF, &icg(cell_attrs, roles), ICG_LEF);
            assert_eq!(codes(&d), ["LB0008", "LB0047"], "{cell_attrs}");
            assert_eq!(d[1].severity(), Severity::Note);
            assert!(m[0].seq.is_none());
        }
        // Roles set to false and no attribute: nothing to report.
        let (_, d) = run(NS_PF, &icg("", ["false"; 5]), ICG_LEF);
        assert_eq!(codes(&d), ["LB0008"]);
    }

    #[test]
    fn clock_gate_keeps_the_functions_of_its_group() {
        let cell = icg(
            "clock_gating_integrated_cell : \"latch_posedge\"; latch (IQ, IQN) { enable : \"!CLK\"; data_in : \"EN\"; }",
            PLAIN_ROLES,
        )
        .replace(
            "statetable (\"CLK EN\", \"M0\") { table : \"H H : - : H\"; } ",
            "",
        );
        let (m, d) = run(NS_PF, &cell, ICG_LEF);
        assert!(d.is_empty(), "{d:?}");
        let s = m[0].seq.as_ref().unwrap();
        assert_eq!(s.kind, SeqKind::ClockGate);
        // `!CLK`, not the bare clock pin.
        assert_eq!(
            s.clocked_on,
            Some(Function::TruthTable {
                vars: vec![FnVar::Pin(0)],
                bits: 0b01
            })
        );
    }

    #[test]
    fn sky130_clock_gates() {
        let (ms, _) = sky130();
        let pin = |m: &Master, n: &str| {
            u16::try_from(m.pins.iter().position(|p| p.name == n).unwrap()).unwrap()
        };
        let m = master(ms, "sky130_fd_sc_hd__dlclkp_1");
        let s = m.seq.as_ref().unwrap();
        assert_eq!(s.kind, SeqKind::ClockGate);
        assert_eq!(
            s.clock_gate,
            Some(ClockGate {
                latch_based: true,
                edge: GateEdge::Rising,
                test: GateTest::Absent,
                observability: false,
                clock: pin(m, "CLK"),
                enable: pin(m, "GATE"),
                out: pin(m, "GCLK"),
                test_pin: None,
                obs_pin: None,
            })
        );
        let m = master(ms, "sky130_fd_sc_hd__sdlclkp_4");
        let g = m.seq.as_ref().unwrap().clock_gate.unwrap();
        assert!(g.latch_based);
        assert_eq!(g.test, GateTest::BeforeLatch);
        assert_eq!(g.test_pin, Some(pin(m, "SCE")));
        let n = ms
            .iter()
            .filter(|m| m.seq.as_ref().is_some_and(|s| s.kind == SeqKind::ClockGate))
            .count();
        assert_eq!(n, 6);
    }

    /// Masters and diagnostics of the whole sky130 build, computed once.
    pub(crate) fn sky130() -> &'static (Vec<Master>, Vec<Diagnostic>) {
        static BUILT: OnceLock<(Vec<Master>, Vec<Diagnostic>)> = OnceLock::new();
        BUILT.get_or_init(|| {
            let dir = sc_testdata::sky130_hd();
            let read = |p: std::path::PathBuf| std::fs::read(p).unwrap();
            let tech_lef = sc_lef::read(&read(dir.join("sky130_fd_sc_hd__nom.tlef")), "tech.lef")
                .unwrap()
                .0;
            let lib_src = read(dir.join("sky130_fd_sc_hd__tt_025C_1v80.lib"));
            let lib = sc_liberty::read(&lib_src, "sky.lib").unwrap().0;
            let mut names: Vec<_> = std::fs::read_dir(dir.join("cells"))
                .unwrap()
                .map(|e| e.unwrap().path())
                .collect();
            names.sort();
            let files: Vec<(String, sc_lef::Lef)> = names
                .into_iter()
                .map(|p| {
                    let l = sc_lef::read(&read(p.clone()), "cell.lef").unwrap().0;
                    (p.display().to_string(), l)
                })
                .collect();
            let lefs: Vec<(&str, &sc_lef::Lef)> =
                files.iter().map(|(n, l)| (n.as_str(), l)).collect();
            let mut ctx = Ctx::new();
            let (dbu, _, layers, sites) = physical::tech(&tech_lef, "tech.lef", &mut ctx).unwrap();
            let mut masters = physical::masters(&lefs, dbu, &layers, &sites, &mut ctx);
            crate::merge::check(&[("sky.lib", &lib)], &lefs, &mut ctx);
            let u = units::from_liberty(&lib, "sky.lib", &mut ctx).unwrap();
            let t = library_thresholds(&lib, "sky.lib", &mut ctx);
            apply(&lib, "sky.lib", u, &t, &mut masters, &mut ctx);
            (masters, ctx.finish())
        })
    }

    fn master<'a>(ms: &'a [Master], name: &str) -> &'a Master {
        ms.iter().find(|m| m.name == name).unwrap()
    }

    #[test]
    fn sky130_has_no_errors() {
        let (_, d) = sky130();
        let errors: Vec<_> = d
            .iter()
            .filter(|d| d.severity() == Severity::Error)
            .collect();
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

    const AB_LEF: &str = "MACRO g\n CLASS CORE ;\n SIZE 1 BY 2 ;\n PIN A\n DIRECTION INPUT ;\n USE SIGNAL ;\n END A\n PIN B\n DIRECTION INPUT ;\n USE SIGNAL ;\n END B\n PIN Y\n DIRECTION OUTPUT ;\n USE SIGNAL ;\n END Y\nEND g\n";

    fn two_input(timing: &str, extra: &str) -> String {
        format!(
            "{TPL}\ncell (g) {{ pin (A) {{ direction : input; capacitance : 0.002; {extra} }} pin (B) {{ direction : input; capacitance : 0.002; }} pin (Y) {{ direction : output; {timing} }} }}"
        )
    }

    #[test]
    fn sdf_attributes_reach_the_compiled_arcs() {
        let timing = format!(
            "timing () {{ related_pin : \"A B\"; timing_type : combinational; timing_sense : non_unate; when : \"C\"; sdf_cond : \"C == 1'b1\"; sdf_cond_start : \"S == 1'b0\"; sdf_edges : both_edges; {OK_TABLE} }} \
             timing () {{ related_pin : \"A\"; timing_type : combinational; timing_sense : non_unate; {OK_TABLE} }}"
        );
        let (m, d) = run(NS_PF, &two_input(&timing, ""), AB_LEF);
        assert!(codes(&d).iter().all(|c| *c != "LB0147"), "{d:?}");
        let a = &m[0].arcs;
        assert_eq!(a.len(), 3);
        let want = SdfCond {
            cond: Some("C == 1'b1".into()),
            cond_start: Some("S == 1'b0".into()),
            cond_end: None,
            edges: Some(SdfEdges::BothEdges),
        };
        // Both related pins of the first group carry the value; `when` stays its own field.
        assert_eq!(
            (a[0].sdf.as_ref(), a[0].when.as_deref()),
            (Some(&want), Some("C"))
        );
        assert_eq!(
            (a[1].sdf.as_ref(), a[1].when.as_deref()),
            (Some(&want), Some("C"))
        );
        // The second group has none, and does not take the value of the first.
        assert_eq!(a[2].sdf, None);
    }

    #[test]
    fn each_sdf_edges_word_maps_to_its_value() {
        for (w, v) in [
            ("noedge", SdfEdges::NoEdge),
            ("start_edge", SdfEdges::StartEdge),
            ("end_edge", SdfEdges::EndEdge),
            ("both_edges", SdfEdges::BothEdges),
        ] {
            let timing = format!(
                "timing () {{ related_pin : \"A\"; timing_type : combinational; timing_sense : non_unate; sdf_edges : {w}; sdf_cond_end : \"E\"; {OK_TABLE} }}"
            );
            let (m, _) = run(NS_PF, &two_input(&timing, ""), AB_LEF);
            let s = m[0].arcs[0].sdf.as_ref().unwrap();
            assert_eq!(
                (s.edges, s.cond_end.as_deref()),
                (Some(v), Some("E")),
                "{w}"
            );
        }
    }

    #[test]
    #[allow(
        clippy::many_single_char_names,
        reason = "short names of one table walk"
    )]
    fn pulse_and_period_groups_are_compiled_in_ps() {
        let extra = "min_pulse_width () { constraint_high : 0.2; constraint_low : 0.3; when : \"SE\"; sdf_cond : \"SE == 1'b1\"; } minimum_period () { constraint : 0.8; sdf_cond : \"SE == 1'b0\"; }";
        let (m, d) = run(NS_PF, &two_input("", extra), AB_LEF);
        assert!(codes(&d).iter().all(|c| *c != "LB0147"), "{d:?}");
        let p = &m[0].pins[0].pulse;
        let w = &p.min_pulse_width[0];
        assert_eq!((w.high_ps, w.low_ps), (Some(200.0), Some(300.0)));
        assert_eq!(w.when.as_deref(), Some("SE"));
        assert_eq!(w.sdf_cond.as_deref(), Some("SE == 1'b1"));
        let q = &p.minimum_period[0];
        assert_eq!(q.period_ps, Some(800.0));
        assert_eq!(
            (q.when.as_deref(), q.sdf_cond.as_deref()),
            (None, Some("SE == 1'b0"))
        );
        assert_eq!(m[0].pins[1].pulse, sc_db::library::PinPulse::default());
    }

    #[test]
    fn a_negative_pulse_width_is_left_out_with_lb0147() {
        let extra = "min_pulse_width () { constraint_high : -0.2; constraint_low : 0.3; sdf_cond : \"x\"; }";
        let (m, d) = run(NS_PF, &two_input("", extra), AB_LEF);
        assert_eq!(codes(&d), ["LB0147"]);
        assert!(
            d[0].message
                .contains("pin A min_pulse_width constraint_high"),
            "{}",
            d[0].message
        );
        let w = &m[0].pins[0].pulse.min_pulse_width[0];
        assert_eq!((w.high_ps, w.low_ps), (None, Some(300.0)));
        assert_eq!(w.sdf_cond.as_deref(), Some("x"));
    }
}
