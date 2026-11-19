//! Power import: leakage and internal power from Liberty, in nW and fJ.
//!
//! The units are converted on read. Leakage takes the `leakage_power_unit`; the energy of an
//! internal power table is the unit of switching energy, the capacitance unit times the square of
//! the voltage unit (Liberty User Guide Volume 1, R-2020.09, pp331-332: the internal power units
//! must match the derived units of switching power, `C V^2`, from the capacitance unit and the
//! voltage unit). A missing value is `None`, never zero.

use std::collections::{HashMap, HashSet};

use sc_db::library::{FnVar, Function, InternalPowerArc, Master, Table, TableVar};
use sc_io::Span;
use sc_io::liberty::{Cell, Library, Pin, Table as LibTable, Template, expr};
use sc_text::num::Num;

use crate::codes::{
    LB0007, LB0030, LB0094, LB0108, LB0109, LB0110, LB0111, LB0112, LB0113, LB0114, LB0115, LB0116,
    LB0117,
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
    /// fJ = Liberty internal energy * 10^`energy_exp10`.
    energy_exp10: i32,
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

/// The power units of a file. Notes and warnings only come for data the file has.
pub(crate) fn units(lib: &Library, file: &str, ctx: &mut Ctx) -> Option<PowerUnits> {
    let has_leakage = lib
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
    let mut energy_exp10 = 0;
    if has_internal || lib.nom_voltage.is_some() {
        let v = voltage_exp10(lib, file, ctx)?;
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
        if has_internal {
            // The capacitance unit of the energy is its name only: the multiplier is discarded
            // (User Guide Volume 1 p332).
            let (mult, name) = lib.capacitive_load_unit.as_ref().map(|u| &u.value)?;
            let name_exp = if name.eq_ignore_ascii_case("pf") {
                3
            } else {
                0
            };
            if power_of_ten(mult) != Some(0) {
                ctx.emit(
                    LB0111,
                    format!(
                        "{file}: capacitive_load_unit multiplier {} is ignored for the unit of internal power (Liberty UG1 R-2020.09, p332)",
                        mult.text
                    ),
                    lib.capacitive_load_unit
                        .as_ref()
                        .map(|u| u.span.loc(file)),
                );
            }
            energy_exp10 = name_exp + 2 * v;
        }
    }
    Some(PowerUnits {
        leakage_exp10,
        energy_exp10,
        nom_voltage_v,
    })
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
    if let Some(pu) = units(lib, path, ctx) {
        merge_voltage(volts, path, first, pu.nom_voltage_v, lib.span, ctx);
        apply(lib, path, lu, pu, masters, ctx);
    }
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
    let env = Env { lib, file, lu, pu };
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
/// `None`: `LB0116` for a name that is not a pin, the reader's code for a bad expression.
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
    let resolve = |n: &str| index.get(n).map(|&i| FnVar::Pin(i));
    match function::lower(&e, &resolve) {
        Ok(f) => Some(f),
        Err(msg) => {
            ctx.emit(
                LB0116,
                format!("{what}: `when : \"{text}\"`: {msg}"),
                Some(span.loc(env.file)),
            );
            None
        }
    }
}

fn cell_power(env: &Env<'_>, cell: &Cell, m: &mut Master, ctx: &mut Ctx) {
    let index: HashMap<&str, u16> = m
        .pins
        .iter()
        .enumerate()
        .filter_map(|(i, p)| Some((p.name.as_str(), u16::try_from(i).ok()?)))
        .collect();
    let mut leakage_nw = None;
    let mut states = Vec::new();
    if let Some(exp) = env.pu.leakage_exp10 {
        let at = |what: &str| format!("cell {}: {what}", cell.name);
        leakage_nw = cell
            .cell_leakage_power
            .as_ref()
            .and_then(|n| finite(n, exp, &at("cell_leakage_power"), env, cell.span, ctx));
        for g in &cell.leakage {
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
            let f = match &g.when {
                // A group without `when` holds in every state.
                None => Function::TruthTable {
                    vars: Vec::new(),
                    bits: 1,
                },
                Some(w) => match when(env, w, cell.span, &at("leakage_power"), &index, ctx) {
                    Some(f) => f,
                    None => continue,
                },
            };
            states.push((f, v));
        }
    }
    m.leakage_nw = leakage_nw;
    m.leakage_states = states;
    let mut internal: Vec<(usize, Vec<InternalPowerArc>)> = Vec::new();
    for p in &cell.pins {
        if p.internal_power.is_empty() {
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
        let mut convert = |t: &Option<LibTable>| -> Result<Option<Table>, ()> {
            match t {
                Some(t) => power_table(env, &what, t, ctx).map(Some).ok_or(()),
                None => Ok(None),
            }
        };
        let (Ok(rise), Ok(fall), Ok(both)) =
            (convert(&ip.rise), convert(&ip.fall), convert(&ip.power))
        else {
            continue;
        };
        let (rise, fall) = match both {
            Some(t) => (Some(t.clone()), Some(t)),
            None => (rise, fall),
        };
        let mut relateds: Vec<Option<u16>> = Vec::new();
        if ip.related_pin.is_empty() {
            relateds.push(None);
        }
        for r in &ip.related_pin {
            match index.get(r.as_str()) {
                Some(&i) => relateds.push(Some(i)),
                None => ctx.emit(
                    LB0115,
                    format!("{what}: related_pin `{r}` is not a pin of the macro"),
                    Some(ip.span.loc(env.file)),
                ),
            }
        }
        for related in relateds {
            out.push(InternalPowerArc {
                related,
                when: cond.clone(),
                rise: rise.clone(),
                fall: fall.clone(),
            });
        }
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
                LB0114,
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
                LB0114,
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
/// dropped from a table), and so is a variable that is neither (`LB0113`). Anything else that is
/// wrong with the table is `LB0114`. A failure is reported and gives `None`.
fn power_table(env: &Env<'_>, what: &str, t: &LibTable, ctx: &mut Ctx) -> Option<Table> {
    let at = || Some(t.span.loc(env.file));
    let bad = |ctx: &mut Ctx, why: String| {
        ctx.emit(LB0114, format!("{what}: {why}"), at());
        None::<Table>
    };
    let exp = env.pu.energy_exp10;
    if t.template == "scalar" && power_template(env, "scalar").is_none() {
        if !t.index.is_empty() || t.values.len() != 1 {
            return bad(
                ctx,
                "a scalar table needs exactly one value and no index".into(),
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
        return bad(ctx, format!("unknown power_lut_template `{}`", t.template));
    };
    let n_axes = tpl.variables.len();
    if n_axes > 2 || t.index.len() > 2 {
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
    if n_axes == 0 {
        return bad(
            ctx,
            format!("power_lut_template `{}` has no variable", tpl.name),
        );
    }
    if t.index.len() > n_axes {
        return bad(
            ctx,
            format!(
                "table has {} indexes but its template has {n_axes} variables",
                t.index.len()
            ),
        );
    }
    let (vars, axes) = axes(env, what, t, tpl, ctx)?;
    let want = axes.iter().map(Vec::len).product::<usize>();
    if t.values.len() != want {
        return bad(
            ctx,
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
    use sc_api::diag::{Diagnostic, Severity};
    use sc_db::library::Master;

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
        let src = format!("library (t) {{\n{header}\n{body}\n}}\n");
        let lib = sc_io::liberty::read(src.as_bytes(), "t.lib").unwrap().0;
        let tech = lef(TECH);
        let cells = lef(LEF);
        let mut ctx = Ctx::new();
        let (dbu, _, layers, sites) = physical::tech(&tech, "t.tlef", &mut ctx).unwrap();
        let mut masters = physical::masters(&[("c.lef", &cells)], dbu, &layers, &sites, &mut ctx);
        let lu = units::from_liberty(&lib, "t.lib", &mut ctx).unwrap();
        let t = units::thresholds(&lib, "t.lib", &mut Ctx::new()).unwrap_or_default();
        electrical::apply(&lib, "t.lib", lu, &t, &mut masters, &mut ctx);
        let mut volts = None;
        if let Some(pu) = units(&lib, "t.lib", &mut ctx) {
            volts = pu.nom_voltage_v;
            apply(&lib, "t.lib", lu, pu, &mut masters, &mut ctx);
        }
        let diags = ctx
            .finish()
            .into_iter()
            .filter(|d| !matches!(d.code().as_str(), "LB0020" | "LB0010" | "LB0019"))
            .collect();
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
        let [(f0, v0), (f1, v1)] = &m.leakage_states[..] else {
            panic!("{:?}", m.leakage_states);
        };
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
        assert_eq!(arc.related, Some(0));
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
        assert_eq!(input_arc.related, None);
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
        assert_eq!(out_arc.related, None);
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
        assert_eq!(codes(&d), ["LB0112", "LB0112"]);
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
    fn the_capacitance_multiplier_is_ignored_in_the_energy_unit_with_a_note() {
        let head = "time_unit : \"1ns\"; capacitive_load_unit (10, ff); voltage_unit : \"1V\";";
        let body = format!(
            "{TPL}\ncell (inv) {{ pin (A) {{ direction : input; capacitance : 0.002; }} pin (Y) {{ direction : output; function : \"!A\"; {Y_POWER} }} }}"
        );
        let (m, _, d) = run(head, &body);
        assert_eq!(codes(&d), ["LB0111"]);
        assert_eq!(d[0].severity(), Severity::Note);
        // The unit is 1 fF times V^2, not 10 fF.
        assert_eq!(m.pins[1].internal[0].rise.as_ref().unwrap().values[0], 1.0);
    }

    #[test]
    fn a_malformed_power_group_is_lb0114() {
        let both = "internal_power () { related_pin : \"A\"; power (pw) { values (\"1, 2\", \"3, 4\"); } rise_power (pw) { values (\"1, 2\", \"3, 4\"); } }";
        let unknown =
            "internal_power () { related_pin : \"A\"; power (nope) { values (\"1, 2\"); } }";
        for (group, what) in [
            (both, "`power` together with"),
            (unknown, "unknown power_lut_template `nope`"),
        ] {
            let body = format!(
                "{TPL}\ncell (inv) {{ pin (A) {{ direction : input; capacitance : 0.002; }} pin (Y) {{ direction : output; function : \"!A\"; {group} }} }}"
            );
            let (m, _, d) = run(HEAD, &body);
            assert_eq!(codes(&d), ["LB0114"], "{what}");
            assert_eq!(d[0].severity(), Severity::Error);
            assert!(d[0].message.contains(what), "{:?}", d[0]);
            assert_eq!(m.pins[1].internal, []);
        }
    }

    #[test]
    fn unknown_pins_and_conditions_are_reported_and_the_group_is_not_stored() {
        let body = format!(
            "{TPL}\ncell (inv) {{ leakage_power () {{ when : \"Q\"; value : 1; }} pin (A) {{ direction : input; capacitance : 0.002; }} pin (Y) {{ direction : output; function : \"!A\"; internal_power () {{ related_pin : \"Z\"; rise_power (pw) {{ values (\"1, 2\", \"3, 4\"); }} fall_power (pw) {{ values (\"1, 2\", \"3, 4\"); }} }} internal_power () {{ related_pin : \"A\"; when : \"Q\"; power (pw) {{ values (\"1, 2\", \"3, 4\"); }} }} }} }}"
        );
        let (m, _, d) = run(HEAD, &body);
        assert_eq!(codes(&d), ["LB0116", "LB0115", "LB0116"]);
        assert!(d.iter().all(|d| d.severity() == Severity::Warning));
        assert!(d[0].message.contains("leakage_power"));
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
            [(
                Function::TruthTable {
                    vars: Vec::new(),
                    bits: 1
                },
                3.0
            )]
        );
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
}
