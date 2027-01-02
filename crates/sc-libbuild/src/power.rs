//! Power import: leakage and internal power from Liberty, in nW and fJ.
//!
//! The units are converted on read. Leakage takes the `leakage_power_unit`; the energy of an
//! internal power table is the unit of switching energy, the capacitive load unit (with its
//! multiplier) times the square of the voltage unit (Liberty User Guide Volume 1, R-2020.09,
//! pp331-332: the internal power units must match the derived units of switching power, `C V^2`,
//! from the capacitance unit and the voltage unit). A missing value is `None`, never zero.

use std::collections::{HashMap, HashSet};

use craft_api::diag::Code;
use craft_db::library::{FnVar, Function, InternalPowerArc, LeakageState, Master, Table, TableVar};
use craft_format::Span;
use craft_liberty::{Cell, Library, Pin, Table as LibTable, Template, expr};
use craft_text::num::Num;

use crate::codes::{
    LB0007, LB0030, LB0094, LB0108, LB0109, LB0110, LB0112, LB0113, LB0114, LB0115, LB0116, LB0117,
    LB0118, LB0119, LB0120, LB0121, LB0122, LB0123, LB0124, LB0125, LB0126,
};
use crate::ctx::Ctx;
use crate::function;
use crate::units::{LibertyUnits, MAX_TABLE_VALUE};

/// The power units of one Liberty file, as decimal exponents.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) struct PowerUnits {
    /// nW = Liberty leakage * 10^`leakage_exp10`. `None` when the file gives no usable
    /// `leakage_power_unit`; leakage values are then not stored.
    leakage_exp10: Option<i32>,
    /// fJ = Liberty internal energy * 10^`energy_exp10`. `None` when the file gives internal
    /// power and a `voltage_unit` that is not supported (`LB0094`); internal power is then not
    /// stored.
    energy_exp10: Option<i32>,
    /// The supply voltage of the file in volts, if it gives `nom_voltage`.
    pub(crate) nom_voltage_v: Option<f64>,
}

/// `m` when the number is exactly `10^m`, for a small range of `m`.
fn power_of_ten(n: &Num) -> Option<i32> {
    (-6..=6).find(|&m| n.scaled(-m).to_bits() == 1.0_f64.to_bits())
}

/// The decimal exponent of one `voltage_unit` unit in volts. A missing attribute is the
/// published default 1V (Liberty RM R-2020.09 p33), reported as a note. `None` after `LB0094`.
fn voltage_exp10(lib: &Library, file: &str, ctx: &mut Ctx) -> Option<i32> {
    let Some(u) = &lib.voltage_unit else {
        ctx.emit(
            LB0110,
            format!(
                "{file}: power data without voltage_unit; 1V applies, the published default (Liberty RM R-2020.09, p33)"
            ),
            Some(lib.span.loc(file)),
        );
        return Some(0);
    };
    match u.value.trim().to_ascii_lowercase().as_str() {
        "1mv" => Some(-3),
        "10mv" => Some(-2),
        "100mv" => Some(-1),
        "1v" => Some(0),
        _ => {
            ctx.emit(
                LB0094,
                format!(
                    "{file}: voltage_unit `{}` is not 1mV, 10mV, 100mV or 1V",
                    u.value
                ),
                Some(u.span.loc(file)),
            );
            None
        }
    }
}

/// The exponent that turns the power value of `leakage_power_unit` into nW. `None` after
/// `LB0109`.
fn leakage_exp10(lib: &Library, file: &str, ctx: &mut Ctx) -> Option<i32> {
    let Some(u) = &lib.leakage_power_unit else {
        ctx.emit(
            LB0108,
            format!(
                "{file}: leakage values without leakage_power_unit; the reference gives no default (Liberty RM R-2020.09, p27), so they are not stored"
            ),
            Some(lib.span.loc(file)),
        );
        return None;
    };
    let (n, name) = &u.value;
    let unit = match name.to_ascii_lowercase().as_str() {
        "pw" => Some(-3),
        "nw" => Some(0),
        "uw" => Some(3),
        "mw" => Some(6),
        "w" => Some(9),
        _ => None,
    };
    let Some((m, unit)) = power_of_ten(n).zip(unit) else {
        ctx.emit(
            LB0109,
            format!(
                "{file}: leakage_power_unit `{}{name}` is not a power of ten times pW, nW, uW, mW or W",
                n.text
            ),
            Some(u.span.loc(file)),
        );
        return None;
    };
    Some(m + unit)
}

/// The power units of a file. Notes and warnings only come for data the file has. A unit that
/// is not usable is reported and leaves its own data out: leakage does not depend on the voltage
/// unit, and the voltage unit does not depend on the leakage unit.
pub(crate) fn units(lib: &Library, file: &str, lu: LibertyUnits, ctx: &mut Ctx) -> PowerUnits {
    let has_leakage = lib.default_cell_leakage_power.is_some()
        || lib
            .cells
            .iter()
            .any(|c| c.cell_leakage_power.is_some() || !c.leakage.is_empty());
    let has_internal = lib
        .cells
        .iter()
        .any(|c| c.pins.iter().any(|p| !p.internal_power.is_empty()));
    let leakage_exp10 = if has_leakage {
        leakage_exp10(lib, file, ctx)
    } else {
        None
    };
    let mut nom_voltage_v = None;
    let mut energy_exp10 = None;
    let voltage = if has_internal || lib.nom_voltage.is_some() {
        voltage_exp10(lib, file, ctx)
    } else {
        None
    };
    if let Some(v) = voltage {
        if let Some(n) = &lib.nom_voltage {
            let x = n.value.scaled(v);
            if x.is_finite() {
                nom_voltage_v = Some(x);
            } else {
                ctx.emit(
                    LB0007,
                    format!("{file}: nom_voltage is not finite after unit conversion"),
                    Some(n.span.loc(file)),
                );
            }
        }
        // The capacitance unit with its multiplier (`lu.cap_exp10`, in fF) times V^2.
        energy_exp10 = Some(lu.cap_exp10 + 2 * v);
    }
    PowerUnits {
        leakage_exp10,
        energy_exp10,
        nom_voltage_v,
    }
}

/// A library voltage that two files give differently is `LB0117`; the first one stays.
pub(crate) fn merge_voltage(
    own: &mut Option<f64>,
    file: &str,
    first: &str,
    v: Option<f64>,
    span: Span,
    ctx: &mut Ctx,
) {
    match (*own, v) {
        (None, Some(_)) => *own = v,
        (Some(a), Some(b)) if a.to_bits() != b.to_bits() => ctx.emit(
            LB0117,
            format!(
                "{file}: nom_voltage {b} V differs from {a} V of {first}; the library keeps {a} V"
            ),
            Some(span.loc(file)),
        ),
        _ => {}
    }
}

struct Env<'a> {
    lib: &'a Library,
    file: &'a str,
    lu: LibertyUnits,
    pu: PowerUnits,
    /// The `default_cell_leakage_power` of the file in nW, if it gives one and a leakage unit.
    default_leak_nw: Option<f64>,
}

/// The power data of one file into `masters`, and its voltage into the library's.
pub(crate) fn file(
    lib: &Library,
    path: &str,
    first: &str,
    lu: LibertyUnits,
    volts: &mut Option<f64>,
    masters: &mut [Master],
    ctx: &mut Ctx,
) {
    let pu = units(lib, path, lu, ctx);
    merge_voltage(volts, path, first, pu.nom_voltage_v, lib.span, ctx);
    apply(lib, path, lu, pu, masters, ctx);
}

/// Leakage and internal power of every cell of `lib` into `masters`.
pub(crate) fn apply(
    lib: &Library,
    file: &str,
    lu: LibertyUnits,
    pu: PowerUnits,
    masters: &mut [Master],
    ctx: &mut Ctx,
) {
    let mut env = Env {
        lib,
        file,
        lu,
        pu,
        default_leak_nw: None,
    };
    if let (Some(exp), Some(d)) = (pu.leakage_exp10, &lib.default_cell_leakage_power) {
        env.default_leak_nw = finite(
            &d.value,
            exp,
            "default_cell_leakage_power",
            &env,
            d.span,
            ctx,
        );
    }
    let mut seen: HashSet<&str> = HashSet::new();
    for cell in &lib.cells {
        if !seen.insert(cell.name.as_str()) {
            continue;
        }
        if let Ok(i) = masters.binary_search_by(|m| m.name.as_str().cmp(&cell.name)) {
            cell_power(&env, cell, &mut masters[i], ctx);
        }
    }
}

fn finite(n: &Num, exp: i32, what: &str, env: &Env<'_>, span: Span, ctx: &mut Ctx) -> Option<f64> {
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

/// Lowers a `when` condition over the pins of the master. An error is reported and gives
/// `None`: `LB0116` for a name that is not a pin, `LB0121` for another reason the condition does
/// not lower, the reader's code for a bad expression.
fn when(
    env: &Env<'_>,
    text: &str,
    span: Span,
    what: &str,
    index: &HashMap<&str, u16>,
    ctx: &mut Ctx,
) -> Option<Function> {
    let e = match expr::parse(text, span, env.file) {
        Ok(e) => e,
        Err(d) => {
            ctx.push(d);
            return None;
        }
    };
    let unknown: std::cell::RefCell<Option<String>> = std::cell::RefCell::new(None);
    let resolve = |n: &str| {
        let v = index.get(n).map(|&i| FnVar::Pin(i));
        if v.is_none() {
            unknown.borrow_mut().get_or_insert_with(|| n.to_owned());
        }
        v
    };
    match function::lower(&e, &resolve) {
        Ok(f) => Some(f),
        Err(msg) => {
            let (code, why) = when_failure(unknown.take(), msg);
            ctx.emit(
                code,
                format!("{what}: `when : \"{text}\"`: {why}"),
                Some(span.loc(env.file)),
            );
            None
        }
    }
}

/// The code and the reason of a `when` condition that does not lower: `unknown` is the first
/// name that is not a pin, if any, and `msg` the message of the lowering otherwise.
fn when_failure(unknown: Option<String>, msg: String) -> (Code, String) {
    match unknown {
        Some(name) => (LB0116, format!("`{name}` is not a pin of the cell")),
        None => (LB0121, msg),
    }
}

/// The index of the supply pin a group names in `related_pg_pin`: `None` when it names none.
/// A name that is not a pin of the macro (a LEF without supply pins) is `LB0125` and also gives
/// `None`: the group is kept under an unknown rail, power data is never dropped for it.
fn pg_pin(
    env: &Env<'_>,
    what: &str,
    name: Option<&str>,
    span: Span,
    index: &HashMap<&str, u16>,
    ctx: &mut Ctx,
) -> Option<u16> {
    let name = name?;
    let found = index.get(name).copied();
    if found.is_none() {
        ctx.emit(
            LB0125,
            format!(
                "{what}: related_pg_pin `{name}` is not a pin of the macro; the group is kept under an unknown rail"
            ),
            Some(span.loc(env.file)),
        );
    }
    found
}

/// `LB0124` for a cell with two `leakage_power` groups on one supply pin that hold in a common
/// state (User Guide Volume 1, R-2020.09, p306 requires exclusive conditions). Groups without
/// `when` are the rest of the states and never overlap. One diagnostic per cell, for the first
/// pair, with the number of pairs. Rails are compared by name, so two unknown rails of different
/// names are different rails.
fn overlap(
    env: &Env<'_>,
    cell: &Cell,
    states: &[LeakageState],
    texts: &[Option<&str>],
    rails: &[Option<&str>],
    ctx: &mut Ctx,
) {
    let mut first: Option<(usize, usize)> = None;
    let mut pairs = 0_usize;
    for i in 0..states.len() {
        for j in i + 1..states.len() {
            if texts[i].is_none() || texts[j].is_none() || rails[i] != rails[j] {
                continue;
            }
            let mut vars = fn_vars(&states[i].when);
            for v in fn_vars(&states[j].when) {
                if !vars.contains(&v) {
                    vars.push(v);
                }
            }
            let (Some(a), Some(b)) = (
                states[i].when.table_words(&vars),
                states[j].when.table_words(&vars),
            ) else {
                continue;
            };
            if a.iter().zip(&b).any(|(x, y)| x & y != 0) {
                pairs += 1;
                first.get_or_insert((i, j));
            }
        }
    }
    if let Some((i, j)) = first {
        ctx.emit(
            LB0124,
            format!(
                "cell {}: the leakage_power groups `when : \"{}\"` and `when : \"{}\"` hold in a common state ({pairs} overlapping pairs); the first group that holds is used",
                cell.name,
                texts[i].unwrap_or(""),
                texts[j].unwrap_or("")
            ),
            Some(cell.span.loc(env.file)),
        );
    }
}

/// The variables of a function.
fn fn_vars(f: &Function) -> Vec<FnVar> {
    match f {
        Function::TruthTable { vars, .. } => vars.clone(),
        Function::Aig(a) => a.vars.clone(),
    }
}

/// The cell leakage in nW and the stored `leakage_power` groups of a cell, with `exp` the
/// exponent of ten of the leakage unit.
fn cell_leakage(
    env: &Env<'_>,
    cell: &Cell,
    exp: i32,
    index: &HashMap<&str, u16>,
    ctx: &mut Ctx,
) -> (Option<f64>, Vec<LeakageState>) {
    let mut states: Vec<LeakageState> = Vec::new();
    // The `when` text of each stored group, for the overlap check.
    let mut texts: Vec<Option<&str>> = Vec::new();
    // The supply pin name of each stored group, as the file gives it.
    let mut rails: Vec<Option<&str>> = Vec::new();
    let at = |what: &str| format!("cell {}: {what}", cell.name);
    // A missing or negative cell value is the default of the library (User Guide Volume 1,
    // R-2020.09, p304 and p307).
    let mut leakage_nw = cell
        .cell_leakage_power
        .as_ref()
        .and_then(|n| finite(n, exp, &at("cell_leakage_power"), env, cell.span, ctx))
        .filter(|v| *v >= 0.0);
    if leakage_nw.is_none()
        && let Some(d) = env.default_leak_nw
    {
        leakage_nw = Some(d);
        // One note per file; the count is the number of cells that took the default.
        ctx.fold(
            LB0126,
            env.file,
            &format!(
                "cell {}: no cell_leakage_power, the default_cell_leakage_power of the library is used",
                cell.name
            ),
            Some(cell.span.loc(env.file)),
        );
    }
    for g in &cell.leakage {
        if g.has_mode {
            ctx.fold(
                LB0122,
                &cell.name,
                &format!(
                    "cell {}: a leakage_power group has a mode and is not used",
                    cell.name
                ),
                Some(cell.span.loc(env.file)),
            );
            continue;
        }
        let Some(v) = finite(
            &g.value,
            exp,
            &at("leakage_power value"),
            env,
            cell.span,
            ctx,
        ) else {
            continue;
        };
        let group = match &g.when {
            Some(w) => at(&format!("leakage_power `when : \"{w}\"`")),
            None => at("leakage_power"),
        };
        let pg_pin = pg_pin(
            env,
            &group,
            g.related_pg_pin.as_deref(),
            cell.span,
            index,
            ctx,
        );
        let f = match &g.when {
            // A group without `when` holds in every state.
            None => Function::TruthTable {
                vars: Vec::new(),
                bits: 1,
            },
            Some(w) => match when(env, w, cell.span, &at("leakage_power"), index, ctx) {
                Some(f) => f,
                None => continue,
            },
        };
        states.push(LeakageState {
            when: f,
            value_nw: v,
            pg_pin,
        });
        texts.push(g.when.as_deref());
        rails.push(g.related_pg_pin.as_deref());
    }
    overlap(env, cell, &states, &texts, &rails, ctx);

    (leakage_nw, states)
}

fn cell_power(env: &Env<'_>, cell: &Cell, m: &mut Master, ctx: &mut Ctx) {
    let index: HashMap<&str, u16> = m
        .pins
        .iter()
        .enumerate()
        .filter_map(|(i, p)| Some((p.name.as_str(), u16::try_from(i).ok()?)))
        .collect();
    let (leakage_nw, states) = match env.pu.leakage_exp10 {
        Some(exp) => cell_leakage(env, cell, exp, &index, ctx),
        None => (None, Vec::new()),
    };
    m.leakage_nw = leakage_nw;
    m.leakage_states = states;
    let mut internal: Vec<(usize, Vec<InternalPowerArc>)> = Vec::new();
    for p in &cell.pins {
        // No energy unit: the voltage unit was reported (`LB0094`) and no table can convert.
        if p.internal_power.is_empty() || env.pu.energy_exp10.is_none() {
            continue;
        }
        let Some(&i) = index.get(p.name.as_str()) else {
            ctx.emit(
                LB0115,
                format!(
                    "cell {}: pin `{}` has internal power but is not a pin of the macro",
                    cell.name, p.name
                ),
                Some(p.internal_power[0].span.loc(env.file)),
            );
            continue;
        };
        let arcs = pin_internal(env, cell, p, &index, ctx);
        internal.push((usize::from(i), arcs));
    }
    for mp in &mut m.pins {
        mp.internal.clear();
    }
    for (i, arcs) in internal {
        m.pins[i].internal = arcs;
    }
}

/// A table that may be absent: `Ok(None)` when it is, `Err` after a reported failure.
fn optional_table(
    env: &Env<'_>,
    what: &str,
    t: Option<&LibTable>,
    ctx: &mut Ctx,
) -> Result<Option<Table>, ()> {
    match t {
        Some(t) => power_table(env, what, t, ctx).map(Some).ok_or(()),
        None => Ok(None),
    }
}

fn pin_internal(
    env: &Env<'_>,
    cell: &Cell,
    p: &Pin,
    index: &HashMap<&str, u16>,
    ctx: &mut Ctx,
) -> Vec<InternalPowerArc> {
    let mut out = Vec::new();
    for ip in &p.internal_power {
        let what = format!("cell {}, pin {}: internal_power", cell.name, p.name);
        if ip.power.is_some() && (ip.rise.is_some() || ip.fall.is_some()) {
            ctx.emit(
                LB0114,
                format!("{what} has `power` together with `rise_power` or `fall_power`"),
                Some(ip.span.loc(env.file)),
            );
            continue;
        }
        if ip.rise.is_none() && ip.fall.is_none() && ip.power.is_none() {
            // A group without a table carries no power.
            continue;
        }
        let cond = match &ip.when {
            Some(w) => match when(env, w, ip.span, &what, index, ctx) {
                Some(f) => Some(f),
                None => continue,
            },
            None => None,
        };
        // The first table that fails is reported and drops the group: one diagnostic per group.
        let Ok(rise) = optional_table(env, &what, ip.rise.as_ref(), ctx) else {
            continue;
        };
        let Ok(fall) = optional_table(env, &what, ip.fall.as_ref(), ctx) else {
            continue;
        };
        let Ok(both) = optional_table(env, &what, ip.power.as_ref(), ctx) else {
            continue;
        };
        let (rise, fall) = match both {
            Some(t) => (Some(t.clone()), Some(t)),
            None => (rise, fall),
        };
        // The reference requires both edges (Reference Manual R-2020.09, p306; User Guide
        // Volume 1, p330 and p333). The group is kept with the missing edge empty.
        if let Some(missing) = match (&rise, &fall) {
            (Some(_), None) => Some("fall_power"),
            (None, Some(_)) => Some("rise_power"),
            _ => None,
        } {
            ctx.emit(
                LB0123,
                format!("{what} has no {missing} next to its other edge table; the energy of the missing edge is taken as 0"),
                Some(ip.span.loc(env.file)),
            );
        }
        let pg_pin = pg_pin(
            env,
            &what,
            ip.related_pg_pin.as_deref(),
            ip.span,
            index,
            ctx,
        );
        // A group counts once per output transition, whatever number of related pins it has.
        let mut related: Vec<u16> = Vec::new();
        for r in &ip.related_pin {
            match index.get(r.as_str()) {
                Some(&i) if !related.contains(&i) => related.push(i),
                Some(_) => {}
                None => ctx.emit(
                    LB0115,
                    format!("{what}: related_pin `{r}` is not a pin of the macro"),
                    Some(ip.span.loc(env.file)),
                ),
            }
        }
        if related.is_empty() && !ip.related_pin.is_empty() {
            // Every related pin is unknown: the group is not tied to an input any more, so it
            // is not stored rather than stored as one that never was.
            continue;
        }
        out.push(InternalPowerArc {
            related,
            when: cond,
            pg_pin,
            rise,
            fall,
        });
    }
    out
}

/// The `power_lut_template` of this name; a `lu_table_template` never serves a power table.
fn power_template<'a>(env: &Env<'a>, name: &str) -> Option<&'a Template> {
    env.lib.templates.iter().find(|x| x.power && x.name == name)
}

/// The power table variables the compiled library has an axis for.
fn axis_var(name: &str, lu: LibertyUnits) -> Option<(TableVar, i32)> {
    match name {
        "input_transition_time" => Some((TableVar::InputSlewPs, lu.time_exp10)),
        "total_output_net_capacitance" => Some((TableVar::LoadFf, lu.cap_exp10)),
        _ => None,
    }
}

fn number(n: &Num, exp: i32, what: &str, env: &Env<'_>, span: Span, ctx: &mut Ctx) -> Option<f64> {
    let v = finite(n, exp, what, env, span, ctx)?;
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

/// The axes of a table: the variable and the points in ps or fF of each. A failure is reported
/// and gives `None`.
fn axes(
    env: &Env<'_>,
    what: &str,
    t: &LibTable,
    tpl: &Template,
    ctx: &mut Ctx,
) -> Option<(Vec<TableVar>, Vec<Vec<f64>>)> {
    let at = || Some(t.span.loc(env.file));
    let mut vars = Vec::new();
    let mut axes: Vec<Vec<f64>> = Vec::new();
    for (i, name) in tpl.variables.iter().enumerate() {
        let Some((var, vexp)) = axis_var(name, env.lu) else {
            ctx.emit(
                LB0113,
                format!(
                    "{what}: power_lut_template `{}` uses the variable `{name}`; the compiled library has axes for input_transition_time and total_output_net_capacitance, the group is dropped",
                    tpl.name
                ),
                at(),
            );
            return None;
        };
        let nums = t
            .index
            .get(i)
            .filter(|v| !v.is_empty())
            .or_else(|| tpl.index.get(i).filter(|v| !v.is_empty()));
        let Some(nums) = nums else {
            ctx.emit(
                LB0119,
                format!(
                    "{what}: table has no index_{} and its template has none",
                    i + 1
                ),
                at(),
            );
            return None;
        };
        let mut pts = Vec::with_capacity(nums.len());
        for n in nums {
            pts.push(number(n, vexp, "power table index", env, t.span, ctx)?);
        }
        if pts.windows(2).any(|w| w[0] >= w[1]) {
            ctx.emit(
                LB0119,
                format!("{what}: table index_{} is not strictly increasing", i + 1),
                at(),
            );
            return None;
        }
        vars.push(var);
        axes.push(pts);
    }
    Some((vars, axes))
}

/// Converts one power table to fJ over ps and fF. The rule for the axes: a template of one or two
/// variables, each the input transition or the total output capacitance, is compiled. A template
/// of three variables is not compiled yet (`LB0112`, the arc is dropped; a dimension is never
/// dropped from a table), and so is a variable that is neither (`LB0113`). A table that names no
/// usable template is `LB0118`, indexes that do not fit it `LB0119`, a wrong number of values
/// `LB0120`. A failure is reported and gives `None`.
fn power_table(env: &Env<'_>, what: &str, t: &LibTable, ctx: &mut Ctx) -> Option<Table> {
    let at = || Some(t.span.loc(env.file));
    let bad = |ctx: &mut Ctx, code: Code, why: String| {
        ctx.emit(code, format!("{what}: {why}"), at());
        None::<Table>
    };
    // `cell_power` stores no internal power without an energy unit, so this is always set.
    let exp = env.pu.energy_exp10?;
    if t.template == "scalar" && power_template(env, "scalar").is_none() {
        if !t.index.is_empty() || t.values.len() != 1 {
            return bad(
                ctx,
                LB0120,
                format!(
                    "a scalar table needs exactly one value and no index, it has {} values and {} indexes",
                    t.values.len(),
                    t.index.len()
                ),
            );
        }
        let v = number(&t.values[0], exp, "power table value", env, t.span, ctx)?;
        return Some(Table {
            var_1: None,
            index_1: Vec::new(),
            var_2: None,
            index_2: Vec::new(),
            values: vec![v],
        });
    }
    let Some(tpl) = power_template(env, &t.template) else {
        return bad(
            ctx,
            LB0118,
            format!("unknown power_lut_template `{}`", t.template),
        );
    };
    let n_axes = tpl.variables.len();
    if n_axes == 0 {
        return bad(
            ctx,
            LB0118,
            format!("power_lut_template `{}` has no variable", tpl.name),
        );
    }
    if t.index.len() > n_axes {
        return bad(
            ctx,
            LB0119,
            format!(
                "table has {} indexes but power_lut_template `{}` has {n_axes} variables",
                t.index.len(),
                tpl.name
            ),
        );
    }
    if n_axes > 2 {
        ctx.emit(
            LB0112,
            format!(
                "{what}: power_lut_template `{}` has {n_axes} variables; tables with more than two axes are not compiled, the group is dropped",
                tpl.name
            ),
            at(),
        );
        return None;
    }
    let (vars, axes) = axes(env, what, t, tpl, ctx)?;
    let want = axes.iter().map(Vec::len).product::<usize>();
    if t.values.len() != want {
        return bad(
            ctx,
            LB0120,
            format!(
                "table has {} values but its indexes need {want}",
                t.values.len()
            ),
        );
    }
    let mut values = Vec::with_capacity(want);
    for n in &t.values {
        values.push(number(n, exp, "power table value", env, t.span, ctx)?);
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
mod tests {
    use craft_api::diag::{Diagnostic, Severity};
    use craft_db::library::Master;

    use super::*;
    use crate::physical::tests::{TECH, lef};
    use crate::{electrical, physical, units};

    const LEF: &str = "MACRO inv\n CLASS CORE ;\n SIZE 1 BY 2 ;\n PIN A\n DIRECTION INPUT ;\n USE SIGNAL ;\n END A\n PIN Y\n DIRECTION OUTPUT ;\n USE SIGNAL ;\n END Y\nEND inv\n";
    const HEAD: &str = "time_unit : \"1ns\"; capacitive_load_unit (1, pf); voltage_unit : \"1V\"; leakage_power_unit : \"1nW\"; nom_voltage : 1.8;";
    const TPL: &str = "power_lut_template (pw) { variable_1 : input_transition_time; variable_2 : total_output_net_capacitance; index_1 (\"0.1, 0.2\"); index_2 (\"0.001, 0.002\"); }\npower_lut_template (pin_pw) { variable_1 : input_transition_time; index_1 (\"0.1, 0.2, 0.3\"); }";

    fn cell(body: &str) -> String {
        format!(
            "cell (inv) {{ {body} pin (A) {{ direction : input; capacitance : 0.002; }} pin (Y) {{ direction : output; function : \"!A\"; }} }}"
        )
    }

    /// The master `inv` after units, electrical and power import, with the voltage the build
    /// would take, and all diagnostics.
    fn run(header: &str, body: &str) -> (Master, Option<f64>, Vec<Diagnostic>) {
        run_lef(LEF, header, body)
    }

    fn run_lef(lef_text: &str, header: &str, body: &str) -> (Master, Option<f64>, Vec<Diagnostic>) {
        let src = format!("library (t) {{\n{header}\n{body}\n}}\n");
        let lib = craft_liberty::read(src.as_bytes(), "t.lib").unwrap().0;
        let tech = lef(TECH);
        let cells = lef(lef_text);
        let mut ctx = Ctx::new();
        let (dbu, _, layers, sites) = physical::tech(&tech, "t.tlef", &mut ctx).unwrap();
        let mut masters = physical::masters(&[("c.lef", &cells)], dbu, &layers, &sites, &mut ctx);
        let lu = units::from_liberty(&lib, "t.lib", &mut ctx).unwrap();
        let t = units::thresholds(&lib, "t.lib", &mut Ctx::new()).unwrap_or_default();
        electrical::apply(&lib, "t.lib", lu, &t, &mut masters, &mut ctx);
        let pu = units(&lib, "t.lib", lu, &mut ctx);
        let volts = pu.nom_voltage_v;
        apply(&lib, "t.lib", lu, pu, &mut masters, &mut ctx);
        // The fixture cells have no area and no thresholds: those notes are of the fixture. They
        // are told apart by code and checked not to be about power, so that no power diagnostic
        // hides among them.
        let (noise, diags): (Vec<_>, Vec<_>) = ctx
            .finish()
            .into_iter()
            .partition(|d| matches!(d.code().as_str(), "LB0010" | "LB0019" | "LB0020"));
        for d in &noise {
            let m = d.message.to_ascii_lowercase();
            assert!(
                !["power", "leakage", "voltage", "energy"]
                    .iter()
                    .any(|w| m.contains(w)),
                "{d:?}"
            );
        }
        (masters.remove(0), volts, diags)
    }

    fn codes(d: &[Diagnostic]) -> Vec<&str> {
        d.iter().map(|d| d.code().as_str()).collect()
    }

    const Y_POWER: &str = "internal_power () { related_pin : \"A\"; rise_power (pw) { values (\"1, 2\", \"3, 4\"); } fall_power (pw) { values (\"5, 6\", \"7, 8\"); } }";

    #[test]
    fn leakage_and_internal_power_are_converted_to_nw_and_fj() {
        let body = format!(
            "{TPL}\ncell (inv) {{ cell_leakage_power : 0.5; leakage_power () {{ when : \"A\"; value : 2; }} leakage_power () {{ when : \"!A & !Y\"; value : 1; }} pin (A) {{ direction : input; capacitance : 0.002; }} pin (Y) {{ direction : output; function : \"!A\"; {Y_POWER} }} }}"
        );
        let (m, volts, d) = run(HEAD, &body);
        assert!(d.is_empty(), "{d:?}");
        assert_eq!(volts, Some(1.8));
        assert_eq!(m.leakage_nw, Some(0.5));
        let [s0, s1] = &m.leakage_states[..] else {
            panic!("{:?}", m.leakage_states);
        };
        let (f0, v0, f1, v1) = (&s0.when, &s0.value_nw, &s1.when, &s1.value_nw);
        assert_eq!((s0.pg_pin, s1.pg_pin), (None, None));
        assert_eq!(
            *f0,
            Function::TruthTable {
                vars: vec![FnVar::Pin(0)],
                bits: 0b10
            }
        );
        assert_eq!((*v0, *v1), (2.0, 1.0));
        // `!A & !Y` over the pins A (0) and Y (1): only the row with both low holds.
        assert_eq!(
            *f1,
            Function::TruthTable {
                vars: vec![FnVar::Pin(0), FnVar::Pin(1)],
                bits: 0b0001
            }
        );
        let [arc] = &m.pins[1].internal[..] else {
            panic!("{:?}", m.pins[1].internal);
        };
        assert_eq!(arc.related, [0]);
        assert_eq!(arc.when, None);
        let (rise, fall) = (arc.rise.as_ref().unwrap(), arc.fall.as_ref().unwrap());
        assert_eq!(rise.var_1, Some(TableVar::InputSlewPs));
        assert_eq!(rise.var_2, Some(TableVar::LoadFf));
        assert_eq!(rise.index_1, [100.0, 200.0]);
        assert_eq!(rise.index_2, [1.0, 2.0]);
        // 1 pJ (1 pF at 1 V squared) is 1000 fJ.
        assert_eq!(rise.values, [1000.0, 2000.0, 3000.0, 4000.0]);
        assert_eq!(fall.values, [5000.0, 6000.0, 7000.0, 8000.0]);
    }

    #[test]
    fn the_units_of_the_file_decide_the_conversion() {
        // 100pW is 0.1 nW; 100mV squared is 0.01 V^2; ff is the capacitance unit.
        let head = "time_unit : \"1ps\"; capacitive_load_unit (1, ff); voltage_unit : \"100mV\"; leakage_power_unit : \"100pW\"; nom_voltage : 18;";
        let tpl = "power_lut_template (pw) { variable_1 : input_transition_time; variable_2 : total_output_net_capacitance; index_1 (\"10, 20\"); index_2 (\"1, 2\"); }";
        let body = format!(
            "{tpl}\ncell (inv) {{ cell_leakage_power : 5; pin (A) {{ direction : input; capacitance : 2; }} pin (Y) {{ direction : output; internal_power () {{ related_pin : \"A\"; rise_power (pw) {{ values (\"100, 200\", \"300, 400\"); }} fall_power (pw) {{ values (\"100, 200\", \"300, 400\"); }} }} }} }}"
        );
        let (m, volts, d) = run(head, &body);
        assert!(d.is_empty(), "{d:?}");
        assert_eq!(volts, Some(1.8));
        assert_eq!(m.leakage_nw, Some(0.5));
        let t = m.pins[1].internal[0].rise.as_ref().unwrap();
        assert_eq!(t.index_1, [10.0, 20.0]);
        assert_eq!(t.values, [1.0, 2.0, 3.0, 4.0]);
    }

    #[test]
    fn missing_power_data_is_none_not_zero() {
        let body = cell("");
        let (m, volts, d) = run("time_unit : \"1ns\"; capacitive_load_unit (1, pf);", &body);
        assert!(d.is_empty(), "{d:?}");
        assert_eq!(volts, None);
        assert_eq!(m.leakage_nw, None);
        assert_eq!(m.leakage_states, []);
        assert!(m.pins.iter().all(|p| p.internal.is_empty()));
        // Leakage groups without the cell attribute leave the cell value empty, not zero.
        let body = cell("leakage_power () { when : \"A\"; value : 2; }");
        let (m, _, d) = run(HEAD, &body);
        assert!(d.is_empty(), "{d:?}");
        assert_eq!(m.leakage_nw, None);
        assert_eq!(m.leakage_states.len(), 1);
    }

    #[test]
    fn internal_power_without_related_pin_is_kept() {
        // An input pin with a one-axis table and an output pin whose power is not tied to an
        // input; `power` serves both edges.
        let body = format!(
            "{TPL}\ncell (inv) {{ pin (A) {{ direction : input; capacitance : 0.002; internal_power () {{ power (pin_pw) {{ values (\"1, 2, 3\"); }} }} }} pin (Y) {{ direction : output; function : \"!A\"; internal_power () {{ when : \"A\"; rise_power (pw) {{ values (\"1, 2\", \"3, 4\"); }} fall_power (pw) {{ values (\"1, 2\", \"3, 4\"); }} }} }} }}"
        );
        let (m, _, d) = run(HEAD, &body);
        assert!(d.is_empty(), "{d:?}");
        let [input_arc] = &m.pins[0].internal[..] else {
            panic!("{:?}", m.pins[0].internal);
        };
        assert_eq!(input_arc.related, Vec::<u16>::new());
        let (rise, fall) = (
            input_arc.rise.as_ref().unwrap(),
            input_arc.fall.as_ref().unwrap(),
        );
        assert_eq!(rise, fall);
        assert_eq!(
            (rise.var_1, rise.var_2),
            (Some(TableVar::InputSlewPs), None)
        );
        assert_eq!(rise.index_1, [100.0, 200.0, 300.0]);
        assert_eq!(rise.values, [1000.0, 2000.0, 3000.0]);
        let [out_arc] = &m.pins[1].internal[..] else {
            panic!("{:?}", m.pins[1].internal);
        };
        assert_eq!(out_arc.related, Vec::<u16>::new());
        assert!(out_arc.when.is_some());
    }

    #[test]
    fn a_power_template_is_not_a_timing_template_of_the_same_name() {
        let body = format!(
            "lu_table_template (pw) {{ variable_1 : input_net_transition; index_1 (\"9\"); }}\n{TPL}\ncell (inv) {{ pin (A) {{ direction : input; capacitance : 0.002; }} pin (Y) {{ direction : output; function : \"!A\"; {Y_POWER} }} }}"
        );
        let (m, _, d) = run(HEAD, &body);
        assert!(d.is_empty(), "{d:?}");
        assert_eq!(
            m.pins[1].internal[0].rise.as_ref().unwrap().index_1,
            [100.0, 200.0]
        );
    }

    #[test]
    fn a_three_axis_table_gets_its_own_warning_and_the_group_is_dropped() {
        let tpl3 = "power_lut_template (pw3) { variable_1 : input_transition_time; variable_2 : total_output_net_capacitance; variable_3 : equal_or_opposite_output_net_capacitance; index_1 (\"0.1, 0.2\"); index_2 (\"0.001, 0.002\"); index_3 (\"0.001, 0.002\"); }";
        let vals = "\"1, 2\", \"3, 4\", \"5, 6\", \"7, 8\"";
        let body = format!(
            "{TPL}\n{tpl3}\ncell (inv) {{ pin (A) {{ direction : input; capacitance : 0.002; }} pin (Y) {{ direction : output; function : \"!A\"; internal_power () {{ related_pin : \"A\"; rise_power (pw3) {{ values ({vals}); }} fall_power (pw3) {{ values ({vals}); }} }} {Y_POWER} }} }}"
        );
        let (m, _, d) = run(HEAD, &body);
        // One diagnostic for the group, not one for each of its two tables.
        assert_eq!(codes(&d), ["LB0112"]);
        assert!(
            d.iter().all(|d| d.severity() == Severity::Warning
                && d.message.contains("cell inv, pin Y")
                && d.message.contains("pw3")
                && d.message.contains("3 variables")),
            "{d:?}"
        );
        // The 3-D group is dropped as a whole; the 2-D group stays.
        let [arc] = &m.pins[1].internal[..] else {
            panic!("{:?}", m.pins[1].internal);
        };
        assert_eq!(arc.rise.as_ref().unwrap().values.len(), 4);
    }

    #[test]
    fn a_variable_without_an_axis_is_lb0113() {
        let tpl = "power_lut_template (pwx) { variable_1 : equal_or_opposite_output_net_capacitance; index_1 (\"0.1, 0.2\"); }";
        let body = format!(
            "{tpl}\ncell (inv) {{ pin (A) {{ direction : input; capacitance : 0.002; }} pin (Y) {{ direction : output; function : \"!A\"; internal_power () {{ related_pin : \"A\"; power (pwx) {{ values (\"1, 2\"); }} }} }} }}"
        );
        let (m, _, d) = run(HEAD, &body);
        assert_eq!(codes(&d), ["LB0113"]);
        assert!(
            d[0].message
                .contains("equal_or_opposite_output_net_capacitance")
        );
        assert_eq!(m.pins[1].internal, []);
    }

    /// A leakage group with a `mode` holds for one mode of the cell: it is not used, and a note
    /// counts the groups of the cell.
    #[test]
    fn leakage_groups_with_a_mode_are_not_used_and_counted() {
        let body = cell(
            "cell_leakage_power : 0.5; leakage_power () { when : \"A\"; value : 9; mode : \"low\"; } \
             leakage_power () { when : \"!A\"; value : 3; mode (m, v); } \
             leakage_power () { when : \"A\"; value : 2; }",
        );
        let (m, _, d) = run(HEAD, &body);
        assert_eq!(codes(&d), ["LB0122"]);
        assert_eq!(d[0].severity(), Severity::Note);
        assert!(d[0].message.contains("cell inv"), "{}", d[0].message);
        assert!(d[0].message.contains("2 occurrences"), "{}", d[0].message);
        // Only the group without a mode is stored.
        let [s] = &m.leakage_states[..] else {
            panic!("{:?}", m.leakage_states);
        };
        assert!((s.value_nw - 2.0).abs() < 1e-12, "{}", s.value_nw);
        assert_eq!(m.leakage_nw, Some(0.5));
    }

    #[test]
    fn leakage_without_a_unit_is_not_stored() {
        let body = cell("cell_leakage_power : 0.5;");
        let (m, _, d) = run("time_unit : \"1ns\"; capacitive_load_unit (1, pf);", &body);
        assert_eq!(codes(&d), ["LB0108"]);
        assert_eq!(d[0].severity(), Severity::Warning);
        assert_eq!(m.leakage_nw, None);
        let head =
            "time_unit : \"1ns\"; capacitive_load_unit (1, pf); leakage_power_unit : \"3nW\";";
        let (m, _, d) = run(head, &cell("cell_leakage_power : 0.5;"));
        assert_eq!(codes(&d), ["LB0109"]);
        assert!(d[0].message.contains("3nW"));
        assert_eq!(m.leakage_nw, None);
    }

    #[test]
    fn no_voltage_unit_is_a_note_and_one_volt() {
        let head = "time_unit : \"1ns\"; capacitive_load_unit (1, pf); nom_voltage : 1.2;";
        let body = format!(
            "{TPL}\ncell (inv) {{ pin (A) {{ direction : input; capacitance : 0.002; }} pin (Y) {{ direction : output; function : \"!A\"; {Y_POWER} }} }}"
        );
        let (m, volts, d) = run(head, &body);
        assert_eq!(codes(&d), ["LB0110"]);
        assert_eq!(d[0].severity(), Severity::Note);
        assert_eq!(volts, Some(1.2));
        assert_eq!(
            m.pins[1].internal[0].rise.as_ref().unwrap().values[0],
            1000.0
        );
        let head = "time_unit : \"1ns\"; capacitive_load_unit (1, pf); voltage_unit : \"2V\";";
        let (_, _, d) = run(head, &body);
        assert_eq!(codes(&d), ["LB0094"]);
    }

    #[test]
    fn the_capacitance_multiplier_is_part_of_the_energy_unit() {
        // 10 fF at 1 V squared is 10 fJ: the table value 1 is 10 fJ, not 1 fJ.
        let head = "time_unit : \"1ns\"; capacitive_load_unit (10, ff); voltage_unit : \"1V\";";
        let body = format!(
            "{TPL}\ncell (inv) {{ pin (A) {{ direction : input; capacitance : 0.002; }} pin (Y) {{ direction : output; function : \"!A\"; {Y_POWER} }} }}"
        );
        let (m, _, d) = run(head, &body);
        assert!(d.is_empty(), "{d:?}");
        let t = m.pins[1].internal[0].rise.as_ref().unwrap();
        assert_eq!(t.values, [10.0, 20.0, 30.0, 40.0]);
        // The capacitance axis of the same file uses the multiplier too: 0.001 is 0.01 fF.
        assert_eq!(t.index_2, [0.01, 0.02]);
    }

    #[test]
    fn a_group_with_two_related_pins_is_one_arc_with_one_table() {
        let group = "internal_power () { related_pin : \"A B\"; power (pw) { values (\"1, 2\", \"3, 4\"); } }";
        let body = format!(
            "{TPL}\ncell (inv) {{ pin (A) {{ direction : input; capacitance : 0.002; }} pin (B) {{ direction : input; capacitance : 0.002; }} pin (Y) {{ direction : output; function : \"!(A & B)\"; {group} }} }}"
        );
        let lef = LEF.replace(
            "END inv",
            " PIN B\n DIRECTION INPUT ;\n USE SIGNAL ;\n END B\nEND inv",
        );
        let (m, _, d) = run_lef(&lef, HEAD, &body);
        assert!(d.is_empty(), "{d:?}");
        let y = m.pins.iter().find(|p| p.name == "Y").unwrap();
        let [arc] = &y.internal[..] else {
            panic!("{:?}", y.internal);
        };
        let pos =
            |n: &str| u16::try_from(m.pins.iter().position(|p| p.name == n).unwrap()).unwrap();
        assert_eq!(arc.related, [pos("A"), pos("B")]);
        assert_eq!(arc.rise, arc.fall);
        assert_eq!(
            arc.rise.as_ref().unwrap().values,
            [1000.0, 2000.0, 3000.0, 4000.0]
        );
    }

    #[test]
    fn a_group_whose_related_pins_are_all_unknown_is_not_stored() {
        let group = "internal_power () { related_pin : \"Z W\"; power (pw) { values (\"1, 2\", \"3, 4\"); } }";
        let body = format!(
            "{TPL}\ncell (inv) {{ pin (A) {{ direction : input; capacitance : 0.002; }} pin (Y) {{ direction : output; function : \"!A\"; {group} }} }}"
        );
        let (m, _, d) = run(HEAD, &body);
        assert_eq!(codes(&d), ["LB0115", "LB0115"]);
        assert!(d[0].message.contains("related_pin `Z`"));
        assert!(d[1].message.contains("related_pin `W`"));
        assert_eq!(m.pins[1].internal, []);
    }

    #[test]
    fn a_pin_with_a_group_that_is_not_a_macro_pin_is_lb0115() {
        let body = format!(
            "{TPL}\ncell (inv) {{ pin (A) {{ direction : input; capacitance : 0.002; }} pin (Y) {{ direction : output; function : \"!A\"; }} pin (Q) {{ direction : output; internal_power () {{ related_pin : \"A\"; power (pw) {{ values (\"1, 2\", \"3, 4\"); }} }} }} }}"
        );
        let (m, _, d) = run(HEAD, &body);
        assert_eq!(codes(&d), ["LB0115"]);
        assert_eq!(d[0].severity(), Severity::Warning);
        assert!(d[0].message.contains("pin `Q`") && d[0].message.contains("cell inv"));
        assert!(m.pins.iter().all(|p| p.internal.is_empty()));
    }

    #[test]
    fn a_bad_voltage_unit_keeps_the_leakage_and_drops_the_internal_power() {
        let head = "time_unit : \"1ns\"; capacitive_load_unit (1, pf); voltage_unit : \"2V\"; leakage_power_unit : \"1nW\"; nom_voltage : 1.2;";
        let body = format!(
            "{TPL}\ncell (inv) {{ cell_leakage_power : 0.5; pin (A) {{ direction : input; capacitance : 0.002; }} pin (Y) {{ direction : output; function : \"!A\"; {Y_POWER} }} }}"
        );
        let (m, volts, d) = run(head, &body);
        assert_eq!(codes(&d), ["LB0094"]);
        assert!(d[0].message.contains("2V"));
        assert_eq!(m.leakage_nw, Some(0.5));
        assert_eq!(volts, None);
        assert_eq!(m.pins[1].internal, []);
    }

    /// One power group of pin Y, with the extra templates, and the diagnostics of the build.
    fn bad_group(templates: &str, group: &str) -> (Master, Vec<Diagnostic>) {
        let body = format!(
            "{TPL}\n{templates}\ncell (inv) {{ pin (A) {{ direction : input; capacitance : 0.002; }} pin (Y) {{ direction : output; function : \"!A\"; {group} }} }}"
        );
        let (m, _, d) = run(HEAD, &body);
        (m, d)
    }

    #[test]
    fn power_with_rise_power_is_lb0114() {
        let both = "internal_power () { related_pin : \"A\"; power (pw) { values (\"1, 2\", \"3, 4\"); } rise_power (pw) { values (\"1, 2\", \"3, 4\"); } }";
        let (m, d) = bad_group("", both);
        assert_eq!(codes(&d), ["LB0114"]);
        assert_eq!(d[0].severity(), Severity::Error);
        assert!(
            d[0].message.contains("cell inv, pin Y")
                && d[0].message.contains("`power` together with"),
            "{:?}",
            d[0]
        );
        assert_eq!(m.pins[1].internal, []);
    }

    #[test]
    fn a_table_without_a_usable_template_is_lb0118() {
        let unknown =
            "internal_power () { related_pin : \"A\"; power (nope) { values (\"1, 2\"); } }";
        let (m, d) = bad_group("", unknown);
        assert_eq!(codes(&d), ["LB0118"]);
        assert_eq!(d[0].severity(), Severity::Error);
        assert!(
            d[0].message.contains("unknown power_lut_template `nope`"),
            "{:?}",
            d[0]
        );
        assert_eq!(m.pins[1].internal, []);
        // A template without a variable.
        let empty = "power_lut_template (pw0) { index_1 (\"0.1\"); }";
        let group = "internal_power () { related_pin : \"A\"; power (pw0) { values (\"1\"); } }";
        let (m, d) = bad_group(empty, group);
        assert_eq!(codes(&d), ["LB0118"]);
        assert!(d[0].message.contains("`pw0` has no variable"), "{:?}", d[0]);
        assert_eq!(m.pins[1].internal, []);
    }

    #[test]
    fn indexes_that_do_not_fit_the_template_are_lb0119() {
        // Three indexes under a template of two variables: not an LB0112 table.
        let three = "internal_power () { related_pin : \"A\"; power (pw) { index_1 (\"0.1, 0.2\"); index_2 (\"0.001, 0.002\"); index_3 (\"1, 2\"); values (\"1, 2\", \"3, 4\", \"5, 6\", \"7, 8\"); } }";
        let (m, d) = bad_group("", three);
        assert_eq!(codes(&d), ["LB0119"]);
        assert_eq!(d[0].severity(), Severity::Error);
        assert!(
            d[0].message
                .contains("table has 3 indexes but power_lut_template `pw` has 2 variables"),
            "{:?}",
            d[0]
        );
        assert_eq!(m.pins[1].internal, []);
        // Neither the table nor the template gives the index.
        let tpl = "power_lut_template (pwn) { variable_1 : input_transition_time; }";
        let none = "internal_power () { related_pin : \"A\"; power (pwn) { values (\"1\"); } }";
        let (_, d) = bad_group(tpl, none);
        assert_eq!(codes(&d), ["LB0119"]);
        assert!(d[0].message.contains("no index_1"), "{:?}", d[0]);
        // An index that does not increase.
        let flat = "internal_power () { related_pin : \"A\"; power (pw) { index_1 (\"0.2, 0.1\"); index_2 (\"0.001, 0.002\"); values (\"1, 2\", \"3, 4\"); } }";
        let (m, d) = bad_group("", flat);
        assert_eq!(codes(&d), ["LB0119"]);
        assert!(
            d[0].message.contains("index_1 is not strictly increasing"),
            "{:?}",
            d[0]
        );
        assert_eq!(m.pins[1].internal, []);
    }

    #[test]
    fn a_wrong_number_of_values_is_lb0120() {
        let few = "internal_power () { related_pin : \"A\"; power (pw) { values (\"1, 2\"); } }";
        let (m, d) = bad_group("", few);
        assert_eq!(codes(&d), ["LB0120"]);
        assert_eq!(d[0].severity(), Severity::Error);
        assert!(
            d[0].message
                .contains("table has 2 values but its indexes need 4"),
            "{:?}",
            d[0]
        );
        assert_eq!(m.pins[1].internal, []);
        let scalar =
            "internal_power () { related_pin : \"A\"; power (scalar) { values (\"1, 2\"); } }";
        let (_, d) = bad_group("", scalar);
        assert_eq!(codes(&d), ["LB0120"]);
        assert!(
            d[0].message.contains("it has 2 values and 0 indexes"),
            "{:?}",
            d[0]
        );
    }

    #[test]
    fn a_when_that_does_not_lower_is_lb0116_for_a_name_and_lb0121_otherwise() {
        let (code, why) = when_failure(Some("Q".into()), "unknown variable `Q`".into());
        assert_eq!(code.as_str(), "LB0116");
        assert_eq!(why, "`Q` is not a pin of the cell");
        let (code, why) = when_failure(None, "function is too large".into());
        assert_eq!(code.as_str(), "LB0121");
        assert_eq!(why, "function is too large");
    }

    #[test]
    fn unknown_pins_and_conditions_are_reported_and_the_group_is_not_stored() {
        let body = format!(
            "{TPL}\ncell (inv) {{ leakage_power () {{ when : \"Q\"; value : 1; }} pin (A) {{ direction : input; capacitance : 0.002; }} pin (Y) {{ direction : output; function : \"!A\"; internal_power () {{ related_pin : \"Z\"; rise_power (pw) {{ values (\"1, 2\", \"3, 4\"); }} fall_power (pw) {{ values (\"1, 2\", \"3, 4\"); }} }} internal_power () {{ related_pin : \"A\"; when : \"Q\"; power (pw) {{ values (\"1, 2\", \"3, 4\"); }} }} }} }}"
        );
        let (m, _, d) = run(HEAD, &body);
        assert_eq!(codes(&d), ["LB0116", "LB0115", "LB0116"]);
        assert!(d.iter().all(|d| d.severity() == Severity::Warning));
        assert!(
            d[0].message.contains("leakage_power") && d[0].message.contains("`Q` is not a pin")
        );
        assert!(d[1].message.contains("related_pin `Z`"));
        assert_eq!(m.leakage_states, []);
        assert_eq!(m.pins[1].internal, []);
    }

    #[test]
    fn a_leakage_group_without_when_holds_in_every_state() {
        let (m, _, d) = run(HEAD, &cell("leakage_power () { value : 3; }"));
        assert!(d.is_empty(), "{d:?}");
        assert_eq!(
            m.leakage_states,
            [LeakageState {
                when: Function::TruthTable {
                    vars: Vec::new(),
                    bits: 1
                },
                value_nw: 3.0,
                pg_pin: None,
            }]
        );
    }

    const LEF_PG: &str = "MACRO inv\n CLASS CORE ;\n SIZE 1 BY 2 ;\n PIN A\n DIRECTION INPUT ;\n USE SIGNAL ;\n END A\n PIN Y\n DIRECTION OUTPUT ;\n USE SIGNAL ;\n END Y\n PIN VDD\n DIRECTION INOUT ;\n USE POWER ;\n END VDD\n PIN VSS\n DIRECTION INOUT ;\n USE GROUND ;\n END VSS\nEND inv\n";

    /// `related_pg_pin` of leakage and internal power groups is stored as the index of the pin of
    /// the master (the pins are sorted by name: A, VDD, VSS, Y).
    #[test]
    fn related_pg_pin_is_stored_as_a_pin_index() {
        let y_power = "internal_power () { related_pin : \"A\"; related_pg_pin : VSS; rise_power (pw) { values (\"1, 2\", \"3, 4\"); } fall_power (pw) { values (\"5, 6\", \"7, 8\"); } } \
                       internal_power () { related_pin : \"A\"; rise_power (pw) { values (\"1, 2\", \"3, 4\"); } fall_power (pw) { values (\"5, 6\", \"7, 8\"); } }";
        let body = format!(
            "{TPL}\ncell (inv) {{ cell_leakage_power : 0.5; leakage_power () {{ when : \"A\"; value : 2; related_pg_pin : VDD; }} leakage_power () {{ when : \"A\"; value : 1; related_pg_pin : VSS; }} leakage_power () {{ when : \"!A\"; value : 4; }} pin (A) {{ direction : input; capacitance : 0.002; }} pin (Y) {{ direction : output; function : \"!A\"; {y_power} }} pg_pin (VDD) {{ pg_type : primary_power; }} pg_pin (VSS) {{ pg_type : primary_ground; }} }}"
        );
        let (m, _, d) = run_lef(LEF_PG, HEAD, &body);
        assert!(d.is_empty(), "{d:?}");
        let pg: Vec<Option<u16>> = m.leakage_states.iter().map(|s| s.pg_pin).collect();
        assert_eq!(pg, [Some(1), Some(2), None]);
        let y = m.pins.iter().find(|p| p.name == "Y").unwrap();
        let pg: Vec<Option<u16>> = y.internal.iter().map(|a| a.pg_pin).collect();
        assert_eq!(pg, [Some(2), None]);
    }

    /// A `related_pg_pin` that is not a pin of the macro (a LEF without supply pins) is `LB0125`
    /// naming the cell, the group and the pg pin. The group is stored under an unknown rail:
    /// power data is never dropped for a missing supply pin.
    #[test]
    fn an_unknown_related_pg_pin_is_lb0125_and_the_group_is_kept_without_a_rail() {
        let ip = "internal_power () { related_pin : \"A\"; related_pg_pin : VDDX; rise_power (pw) { values (\"1, 2\", \"3, 4\"); } fall_power (pw) { values (\"5, 6\", \"7, 8\"); } }";
        let body = format!(
            "{TPL}\ncell (inv) {{ leakage_power () {{ when : \"A\"; value : 2; related_pg_pin : VDD; }} leakage_power () {{ when : \"!A\"; value : 3; }} pin (A) {{ direction : input; capacitance : 0.002; }} pin (Y) {{ direction : output; function : \"!A\"; {ip} }} }}"
        );
        let (m, _, d) = run(HEAD, &body);
        assert_eq!(codes(&d), ["LB0125", "LB0125"], "{d:?}");
        assert_eq!(d[0].severity(), Severity::Warning);
        let msg = &d[0].message;
        assert!(
            msg.contains("cell inv") && msg.contains("leakage_power"),
            "{msg}"
        );
        assert!(
            msg.contains("when : \"A\"") && msg.contains("`VDD`"),
            "{msg}"
        );
        let msg = &d[1].message;
        assert!(msg.contains("cell inv") && msg.contains("pin Y"), "{msg}");
        assert!(
            msg.contains("internal_power") && msg.contains("`VDDX`"),
            "{msg}"
        );
        // Both groups are stored, with no supply pin.
        let v: Vec<(f64, Option<u16>)> = m
            .leakage_states
            .iter()
            .map(|s| (s.value_nw, s.pg_pin))
            .collect();
        assert_eq!(v, [(2.0, None), (3.0, None)]);
        let [arc] = &m.pins[1].internal[..] else {
            panic!("{:?}", m.pins[1].internal);
        };
        assert_eq!(arc.pg_pin, None);
        assert!(arc.rise.is_some() && arc.fall.is_some());
    }

    /// Two unknown rails with different names are different rails: no `LB0124` between them.
    #[test]
    fn groups_of_two_unknown_rails_do_not_overlap() {
        let body = cell(
            "leakage_power () { when : \"A\"; value : 2; related_pg_pin : VDD; } leakage_power () { when : \"A\"; value : 1; related_pg_pin : VSS; }",
        );
        let (m, _, d) = run(HEAD, &body);
        assert_eq!(codes(&d), ["LB0125", "LB0125"], "{d:?}");
        assert_eq!(m.leakage_states.len(), 2);
    }

    /// A group with `rise_power` only (or `fall_power` only) is stored with the other edge empty
    /// and gets `LB0123` naming the cell, the pin and the missing table.
    #[test]
    fn a_group_with_one_edge_is_lb0123_and_keeps_the_missing_edge_empty() {
        let rise = "internal_power () { related_pin : \"A\"; rise_power (pw) { values (\"1, 2\", \"3, 4\"); } }";
        let fall = "internal_power () { related_pin : \"A\"; fall_power (pw) { values (\"1, 2\", \"3, 4\"); } }";
        for (group, missing, kept) in [(rise, "fall_power", true), (fall, "rise_power", false)] {
            let body = format!(
                "{TPL}\ncell (inv) {{ pin (A) {{ direction : input; capacitance : 0.002; }} pin (Y) {{ direction : output; function : \"!A\"; {group} }} }}"
            );
            let (m, _, d) = run(HEAD, &body);
            assert_eq!(codes(&d), ["LB0123"], "{d:?}");
            assert_eq!(d[0].severity(), Severity::Warning);
            let msg = &d[0].message;
            assert!(msg.contains("cell inv") && msg.contains("pin Y"), "{msg}");
            assert!(msg.contains(&format!("no {missing}")), "{msg}");
            let [arc] = &m.pins[1].internal[..] else {
                panic!("{:?}", m.pins[1].internal);
            };
            assert_eq!((arc.rise.is_some(), arc.fall.is_some()), (kept, !kept));
        }
        // A `power` table holds for both edges and is not reported.
        let body = format!(
            "{TPL}\ncell (inv) {{ pin (A) {{ direction : input; capacitance : 0.002; }} pin (Y) {{ direction : output; function : \"!A\"; internal_power () {{ related_pin : \"A\"; power (pw) {{ values (\"1, 2\", \"3, 4\"); }} }} }} }}"
        );
        let (_, _, d) = run(HEAD, &body);
        assert!(d.is_empty(), "{d:?}");
    }

    /// Overlapping conditions of one supply pin are `LB0124`; the same condition on two supply
    /// pins is not an overlap.
    #[test]
    fn overlapping_leakage_conditions_are_lb0124_per_supply_pin() {
        let pins = "pin (A) { direction : input; capacitance : 0.002; } pin (Y) { direction : output; function : \"!A\"; }";
        let cell_with = |groups: &str| {
            format!(
                "cell (inv) {{ {groups} {pins} pg_pin (VDD) {{ pg_type : primary_power; }} pg_pin (VSS) {{ pg_type : primary_ground; }} }}"
            )
        };
        // `A` and `A & Y` hold together when A and Y are 1.
        let body = cell_with(
            "leakage_power () { when : \"A\"; value : 7; } leakage_power () { when : \"A & Y\"; value : 100; }",
        );
        let (m, _, d) = run_lef(LEF_PG, HEAD, &body);
        assert_eq!(codes(&d), ["LB0124"], "{d:?}");
        assert_eq!(d[0].severity(), Severity::Warning);
        let msg = &d[0].message;
        assert!(msg.contains("cell inv"), "{msg}");
        assert!(
            msg.contains("`when : \"A\"`") && msg.contains("`when : \"A & Y\"`"),
            "{msg}"
        );
        assert!(msg.contains("1 overlapping pairs"), "{msg}");
        // Both groups are stored as they are.
        assert_eq!(m.leakage_states.len(), 2);
        // The same condition on VDD and on VSS is two rails, not an overlap.
        let body = cell_with(
            "leakage_power () { when : \"A\"; value : 7; related_pg_pin : VDD; } leakage_power () { when : \"A\"; value : 1; related_pg_pin : VSS; }",
        );
        let (_, _, d) = run_lef(LEF_PG, HEAD, &body);
        assert!(d.is_empty(), "{d:?}");
        // Exclusive conditions, and a group without `when`, do not overlap.
        let body = cell_with(
            "leakage_power () { when : \"A\"; value : 7; } leakage_power () { when : \"!A\"; value : 1; } leakage_power () { value : 3; }",
        );
        let (_, _, d) = run_lef(LEF_PG, HEAD, &body);
        assert!(d.is_empty(), "{d:?}");
    }

    /// The `default_cell_leakage_power` of the file is the cell value of a cell that gives none or a
    /// negative one (User Guide p304, p307); a cell value of zero or more stays.
    #[test]
    fn default_cell_leakage_power_serves_a_missing_or_negative_cell_value() {
        let head = format!("{HEAD} default_cell_leakage_power : 0.75;");
        let (m, _, d) = run(&head, &cell(""));
        assert_eq!(codes(&d), ["LB0126"], "{d:?}");
        assert_eq!(d[0].severity(), Severity::Note);
        assert!(d[0].message.contains("cell inv"), "{}", d[0].message);
        assert_eq!(m.leakage_nw, Some(0.75));
        let (m, _, d) = run(&head, &cell("cell_leakage_power : -1;"));
        assert_eq!(codes(&d), ["LB0126"], "{d:?}");
        assert_eq!(m.leakage_nw, Some(0.75));
        // A cell with its own value takes no default and gives no note.
        let (m, _, d) = run(&head, &cell("cell_leakage_power : 0;"));
        assert!(d.is_empty(), "{d:?}");
        assert_eq!(m.leakage_nw, Some(0.0));
        let (m, _, d) = run(&head, &cell("cell_leakage_power : 0.25;"));
        assert!(d.is_empty(), "{d:?}");
        assert_eq!(m.leakage_nw, Some(0.25));
        // No default and a negative value: nothing is stored, not the negative value.
        let (m, _, _) = run(HEAD, &cell("cell_leakage_power : -1;"));
        assert_eq!(m.leakage_nw, None);
        // The default is in the leakage unit of the file: 100 pW is 0.1 nW.
        let head = "time_unit : \"1ns\"; capacitive_load_unit (1, pf); leakage_power_unit : \"100pW\"; default_cell_leakage_power : 5;";
        let (m, _, _) = run(head, &cell(""));
        assert_eq!(m.leakage_nw, Some(0.5));
    }

    #[test]
    fn a_second_file_with_another_voltage_is_lb0117_and_the_first_stays() {
        let mut ctx = Ctx::new();
        let mut v = None;
        let at = Span { start: 0, end: 0 };
        merge_voltage(&mut v, "a.lib", "a.lib", Some(1.8), at, &mut ctx);
        merge_voltage(&mut v, "b.lib", "a.lib", Some(1.8), at, &mut ctx);
        merge_voltage(&mut v, "c.lib", "a.lib", None, at, &mut ctx);
        assert_eq!(v, Some(1.8));
        assert_eq!(ctx.finish().len(), 0);
        let mut ctx = Ctx::new();
        merge_voltage(&mut v, "d.lib", "a.lib", Some(1.2), at, &mut ctx);
        let d = ctx.finish();
        assert_eq!(codes(&d), ["LB0117"]);
        assert_eq!(v, Some(1.8));
        assert!(d[0].message.contains("d.lib") && d[0].message.contains("1.2"));
    }

    #[test]
    fn build_multi_keeps_the_voltage_of_the_first_file_and_reports_the_second() {
        use crate::{FitKnobs, LibInputs, SourceFile, build_multi};
        let file = |path: &str, text: String| SourceFile {
            path: path.into(),
            bytes: text.into_bytes(),
        };
        let first = format!(
            "library (a) {{\ndelay_model : table_lookup;\n{HEAD}\n{}\n}}\n",
            cell("cell_leakage_power : 0.5;")
        );
        let second = "library (b) {\ndelay_model : table_lookup;\ntime_unit : \"1ns\"; capacitive_load_unit (1, pf); voltage_unit : \"1V\"; nom_voltage : 1.2;\n}\n";
        let inputs = LibInputs {
            liberty: file("a.lib", first),
            tech_lef: file("t.tlef", TECH.into()),
            cell_lefs: vec![file("c.lef", LEF.into())],
        };
        let more = [file("b.lib", second.into())];
        let b = build_multi(&inputs, &more, &FitKnobs::default(), "test").unwrap();
        assert_eq!(b.library.nom_voltage_v, Some(1.8));
        assert_eq!(b.library.masters[0].leakage_nw, Some(0.5));
        let d: Vec<_> = b
            .diags
            .iter()
            .filter(|d| d.code().as_str() == "LB0117")
            .collect();
        let [d] = &d[..] else {
            panic!("{:?}", b.diags);
        };
        assert!(
            d.message.contains("b.lib")
                && d.message.contains("1.2 V")
                && d.message.contains("1.8 V of a.lib"),
            "{}",
            d.message
        );
    }
}
