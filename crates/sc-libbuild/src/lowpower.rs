//! The low-power data of the Liberty files: the supply pins of every cell, the supplies each
//! pin names, the pin roles of isolation, level shifter, retention and power gating cells, the
//! voltage ranges and levels, the cell class flags and the operating conditions (Liberty
//! Reference Manual R-2020.09 and User Guide Volume 1, R-2020.09; the pages are on the fields of
//! `craft_db::library`).
//!
//! One path for every cell: the data goes to [`Master::pins`] (`supply`, `related`,
//! `power_down`, `low_power`) and [`Master::low_power`]. The cell-level role list
//! [`Master::special`] stays as `electrical.rs` builds it. A related pin that names no supply
//! pin of the right `pg_type` is an error, never a quiet `None`.

use std::collections::HashMap;

use craft_db::library::{
    FnVar, Function, Master, MasterClass, MasterLowPower, OperatingCondition, PgType, PinDirection,
    PinLowPower, PinRole, PinSupply, RelatedPins, RetentionCondition,
};
use craft_format::{Span, Spanned};
use craft_liberty::{Cell, Library, Pin, expr};
use craft_text::num::Num;

use crate::codes::{
    LB0016, LB0022, LB0132, LB0133, LB0134, LB0135, LB0136, LB0137, LB0138, LB0139, LB0140, LB0141,
    LB0142, LB0143, LB0144, LB0145, LB0146,
};
use crate::ctx::Ctx;
use crate::pads::{self, Scale, SupplyVoltage};

/// What the cells of one Liberty file need: the file name, the voltage unit and the
/// `voltage_map` of the file. `scale` is `None` after a bad `voltage_unit`, which `pads::apply`
/// reports as `LB0094` and fails the build for.
struct Env<'a> {
    lib: &'a Library,
    file: &'a str,
    scale: Option<Scale>,
    supplies: &'a [SupplyVoltage],
}

impl Env<'_> {
    /// A voltage of the file in volts. A file without `voltage_unit` takes the published
    /// default 1V, reported once per file as `LB0143`.
    fn volts(&self, n: &Num, ctx: &mut Ctx) -> Option<f64> {
        let s = self.scale?;
        if self.lib.voltage_unit.is_none() {
            ctx.fold(
                LB0143,
                self.file,
                &format!(
                    "{}: low-power voltage data without voltage_unit; 1V applies, the published default (Liberty RM R-2020.09, p33)",
                    self.file
                ),
                Some(self.lib.span.loc(self.file)),
            );
        }
        Some(s.apply(n))
    }

    fn range(&self, r: Option<&(Num, Num)>, ctx: &mut Ctx) -> Option<(f64, f64)> {
        let (a, b) = r?;
        Some((self.volts(a, ctx)?, self.volts(b, ctx)?))
    }
}

fn text(s: Option<&Spanned<String>>) -> Option<String> {
    s.map(|s| s.value.clone())
}

/// Parses and lowers one expression over the pins of the master. An error is reported and
/// gives `None`.
fn lower(
    env: &Env<'_>,
    t: &Spanned<String>,
    resolve: &dyn Fn(&str) -> Option<FnVar>,
    ctx: &mut Ctx,
) -> Option<Function> {
    let e = match expr::parse(&t.value, t.span, env.file) {
        Ok(e) => e,
        Err(d) => {
            ctx.push(d);
            return None;
        }
    };
    match crate::function::lower(&e, resolve) {
        Ok(f) => Some(f),
        Err(msg) => {
            ctx.emit(
                LB0022,
                format!("function `{}`: {msg}", t.value),
                Some(t.span.loc(env.file)),
            );
            None
        }
    }
}

/// Which supply pin a related attribute wants.
#[derive(Clone, Copy)]
enum Want {
    Power,
    Ground,
    Bias,
}

impl Want {
    fn attr(self) -> &'static str {
        match self {
            Want::Power => "related_power_pin",
            Want::Ground => "related_ground_pin",
            Want::Bias => "related_bias_pin",
        }
    }

    fn accepts(self, t: PgType) -> bool {
        match self {
            Want::Power => t.is_power(),
            Want::Ground => t.is_ground(),
            Want::Bias => t.is_bias(),
        }
    }

    fn kind(self) -> &'static str {
        match self {
            Want::Power => "power",
            Want::Ground => "ground",
            Want::Bias => "well",
        }
    }
}

/// The cell facts a related pin is checked against.
struct Cellular<'a> {
    cell: &'a Cell,
    index: &'a HashMap<String, u16>,
    /// The `pg_type` of each `pg_pin` that gives a known one.
    types: &'a HashMap<&'a str, PgType>,
}

impl Cellular<'_> {
    /// The pin index of the supply pin `name`, which `owner` (a pin or supply pin) names by
    /// `want`. An error (`LB0132`) when `name` is no pin of the master, no `pg_pin` of the
    /// cell, has no usable `pg_type` or has one of the wrong kind.
    fn related(
        &self,
        env: &Env<'_>,
        owner: &str,
        want: Want,
        name: &str,
        span: Span,
        ctx: &mut Ctx,
    ) -> Option<u16> {
        // A name that is no supply pin of the master is `LB0145` (a warning: real files relate
        // pins to names the cell does not have); a supply pin of the wrong kind is `LB0132`.
        let idx = self.index.get(name).copied();
        let missing = if !self.cell.pg_pins.iter().any(|g| g.name == name) {
            Some("is not a pg_pin of the cell")
        } else if idx.is_none() {
            Some("is not a pin of the macro")
        } else {
            None
        };
        let wrong = match self.types.get(name) {
            Some(t) if !want.accepts(*t) => Some(format!(
                "has pg_type {}, which is not a {} supply",
                t.liberty(),
                want.kind()
            )),
            None if missing.is_none() => Some("has no usable pg_type".to_owned()),
            _ => None,
        };
        let at = Some(span.loc(env.file));
        if let Some(why) = missing {
            ctx.emit(
                LB0145,
                format!(
                    "cell `{}`: `{owner}` has {} `{name}`, which {why}; no related pin is stored",
                    self.cell.name,
                    want.attr()
                ),
                at,
            );
            return None;
        }
        if let Some(why) = wrong {
            ctx.emit(
                LB0132,
                format!(
                    "cell `{}`: `{owner}` has {} `{name}`, which {why}",
                    self.cell.name,
                    want.attr()
                ),
                at,
            );
            return None;
        }
        idx
    }
}

fn direction_of(v: &str) -> Option<PinDirection> {
    [
        ("input", PinDirection::Input),
        ("output", PinDirection::Output),
        ("inout", PinDirection::Inout),
        ("internal", PinDirection::Internal),
    ]
    .iter()
    .find(|(n, _)| v.eq_ignore_ascii_case(n))
    .map(|(_, d)| *d)
}

/// The supply pins of a cell into `m.pins[..].supply`.
fn supplies(
    env: &Env<'_>,
    c: &Cellular<'_>,
    resolve: &dyn Fn(&str) -> Option<FnVar>,
    m: &mut Master,
    ctx: &mut Ctx,
) {
    for g in &c.cell.pg_pins {
        let Some(&i) = c.index.get(&g.name) else {
            continue;
        };
        let at = Some(g.span.loc(env.file));
        let Some(&pg_type) = c.types.get(g.name.as_str()) else {
            if g.pg_type.is_empty() {
                ctx.emit(
                    LB0138,
                    format!(
                        "cell `{}`: pg_pin `{}` has no pg_type, and the reference gives no default; its supply data is not stored",
                        c.cell.name, g.name
                    ),
                    at,
                );
            } else {
                ctx.emit(
                    LB0139,
                    format!(
                        "cell `{}`: pg_pin `{}` has pg_type `{}`, which the reference does not list",
                        c.cell.name, g.name, g.pg_type
                    ),
                    at,
                );
            }
            continue;
        };
        let volts = g.voltage_name.as_deref().and_then(|n| {
            if let Some(s) = env.supplies.iter().find(|s| s.name == n) {
                Some(s.volts)
            } else {
                // A file whose `voltage_unit` is bad fails in `pads::apply`; no name check then.
                if env.scale.is_some() {
                    ctx.emit(
                        LB0135,
                        format!(
                            "cell `{}`: pg_pin `{}` has voltage_name `{n}`, which the voltage_map of {} does not list",
                            c.cell.name, g.name, env.file
                        ),
                        at.clone(),
                    );
                }
                None
            }
        });
        let direction = g.direction.as_ref().and_then(|d| {
            direction_of(&d.value).or_else(|| {
                ctx.emit(
                    LB0016,
                    format!(
                        "cell `{}`: pg_pin `{}`: unknown direction `{}`",
                        c.cell.name, g.name, d.value
                    ),
                    Some(d.span.loc(env.file)),
                );
                None
            })
        });
        let related_bias = g
            .related_bias_pin
            .as_ref()
            .and_then(|r| c.related(env, &g.name, Want::Bias, &r.value, r.span, ctx));
        let pg_function = g
            .pg_function
            .as_ref()
            .and_then(|t| lower(env, t, resolve, ctx));
        let switch_function = g
            .switch_function
            .as_ref()
            .and_then(|t| lower(env, t, resolve, ctx));
        m.pins[usize::from(i)].supply = Some(PinSupply {
            pg_type,
            voltage_name: g.voltage_name.clone(),
            volts,
            pg_function,
            switch_function,
            related_bias,
            std_cell_main_rail: g.std_cell_main_rail.unwrap_or(false),
            direction,
            permit_power_down: g.permit_power_down,
        });
    }
}

/// The roles a pin declares. More than one is `LB0140`; the first is kept.
fn role(env: &Env<'_>, cell: &str, p: &Pin, ctx: &mut Ctx) -> Option<PinRole> {
    let mut roles: Vec<(&str, PinRole)> = Vec::new();
    for (name, on, r) in [
        (
            "isolation_cell_enable_pin",
            p.isolation_cell_enable_pin,
            PinRole::IsolationEnable,
        ),
        (
            "isolation_cell_data_pin",
            p.isolation_cell_data_pin,
            PinRole::IsolationData,
        ),
        (
            "level_shifter_enable_pin",
            p.level_shifter_enable_pin,
            PinRole::LevelShifterEnable,
        ),
        (
            "level_shifter_data_pin",
            p.level_shifter_data_pin,
            PinRole::LevelShifterData,
        ),
    ] {
        if on == Some(true) {
            roles.push((name, r));
        }
    }
    if let Some((class, dv)) = &p.retention_pin {
        roles.push((
            "retention_pin",
            PinRole::Retention {
                class: class.value.clone(),
                disable_value: dv.value.clone(),
            },
        ));
    }
    if let Some((class, level)) = &p.power_gating_pin {
        roles.push((
            "power_gating_pin",
            PinRole::PowerGating {
                class: class.value.clone(),
                default_level: level.value.clone(),
            },
        ));
    }
    if roles.len() > 1 {
        ctx.emit(
            LB0140,
            format!(
                "cell `{cell}`: pin `{}` has more than one low-power role: {}",
                p.name,
                roles.iter().map(|(n, _)| *n).collect::<Vec<_>>().join(", ")
            ),
            Some(p.span.loc(env.file)),
        );
    }
    roles.into_iter().next().map(|(_, r)| r)
}

/// The data of the signal pins of a cell.
/// The range of the input and of the output of a cell.
type CellRanges = (Option<(f64, f64)>, Option<(f64, f64)>);

#[allow(
    clippy::too_many_lines,
    reason = "one pass over the low-power attributes of a pin"
)]
fn pins(
    env: &Env<'_>,
    c: &Cellular<'_>,
    resolve: &dyn Fn(&str) -> Option<FnVar>,
    cell_ranges: CellRanges,
    m: &mut Master,
    ctx: &mut Ctx,
) {
    let (cell_in, cell_out) = cell_ranges;
    let mut seen: std::collections::HashSet<&str> = std::collections::HashSet::new();
    for p in &c.cell.pins {
        if !seen.insert(p.name.as_str()) {
            continue;
        }
        let Some(&i) = c.index.get(&p.name) else {
            continue;
        };
        let at = p.span;
        let related = RelatedPins {
            power: p
                .related_power_pin
                .as_deref()
                .and_then(|n| c.related(env, &p.name, Want::Power, n, at, ctx)),
            ground: p
                .related_ground_pin
                .as_deref()
                .and_then(|n| c.related(env, &p.name, Want::Ground, n, at, ctx)),
            bias: p
                .related_bias_pin
                .as_ref()
                .and_then(|r| c.related(env, &p.name, Want::Bias, &r.value, r.span, ctx)),
        };
        let power_down = p
            .power_down_function
            .as_ref()
            .and_then(|t| lower(env, t, resolve, ctx));
        let input_range_v = env.range(p.input_voltage_range.as_ref(), ctx);
        let output_range_v = env.range(p.output_voltage_range.as_ref(), ctx);
        for (what, pin_r, cell_r) in [
            ("input_voltage_range", input_range_v, cell_in),
            ("output_voltage_range", output_range_v, cell_out),
        ] {
            if let (Some(a), Some(b)) = (pin_r, cell_r)
                && a != b
            {
                ctx.emit(
                    LB0136,
                    format!(
                        "cell `{}`: pin `{}` has {what} {a:?} V and the cell has {b:?} V; the pin range is used (Liberty RM R-2020.09, p122; UG1 p410)",
                        c.cell.name, p.name
                    ),
                    Some(p.span.loc(env.file)),
                );
            }
        }
        let low = PinLowPower {
            role: role(env, &c.cell.name, p, ctx),
            always_on: p.always_on.unwrap_or(false),
            input_range_v,
            output_range_v,
            input_signal_level: text(p.input_signal_level.as_ref()),
            output_signal_level: text(p.output_signal_level.as_ref()),
            isolation_enable_condition: p
                .isolation_enable_condition
                .as_ref()
                .and_then(|t| lower(env, t, resolve, ctx)),
            save: text(p.save_action.as_ref()),
            restore: text(p.restore_action.as_ref()),
            pg_function: p
                .pg_function
                .as_ref()
                .and_then(|t| lower(env, t, resolve, ctx)),
            switch_function: p
                .switch_function
                .as_ref()
                .and_then(|t| lower(env, t, resolve, ctx)),
            std_cell_main_rail: p.std_cell_main_rail.unwrap_or(false),
            antenna_diode_type: text(p.antenna_diode_type.as_ref()),
            permit_power_down: p.permit_power_down,
            alive_during_power_up: p.alive_during_power_up,
            alive_during_partial_power_down: p.alive_during_partial_power_down,
        };
        let mp = &mut m.pins[usize::from(i)];
        mp.related = related;
        mp.power_down = power_down;
        mp.low_power = low;
    }
}

/// An isolation cell has exactly one enable pin and at least one data pin; a level shifter has
/// a data pin.
fn role_checks(env: &Env<'_>, cell: &Cell, m: &Master, ctx: &mut Ctx) {
    let count = |want: &PinRole| {
        m.pins
            .iter()
            .filter(|p| p.low_power.role.as_ref() == Some(want))
            .count()
    };
    if cell.is_isolation_cell {
        let (en, data) = (
            count(&PinRole::IsolationEnable),
            count(&PinRole::IsolationData),
        );
        if en != 1 || data == 0 {
            ctx.emit(
                LB0133,
                format!(
                    "cell `{}` is an isolation cell with {en} isolation_cell_enable_pin and {data} isolation_cell_data_pin",
                    cell.name
                ),
                Some(cell.span.loc(env.file)),
            );
        }
    }
    if cell.is_level_shifter && count(&PinRole::LevelShifterData) == 0 {
        ctx.emit(
            LB0134,
            format!(
                "cell `{}` is a level shifter with no level_shifter_data_pin",
                cell.name
            ),
            Some(cell.span.loc(env.file)),
        );
    }
}

/// A Liberty class flag that disagrees with the LEF class: the LEF class stays the class of the
/// master. A tap cell is a `CORE WELLTAP`, an antenna diode a `CORE ANTENNACELL`, a decap a
/// `CORE` or `CORE SPACER` cell, and a macro cell is not a row cell (a `CORE` cell of any kind
/// or an `ENDCAP`).
fn class_flags(env: &Env<'_>, cell: &Cell, m: &Master, ctx: &mut Ctx) {
    use MasterClass::{
        Core, CoreAntenna, CoreFeedthru, CoreSpacer, CoreTieHigh, CoreTieLow, CoreWelltap, Endcap,
    };
    let row = matches!(
        m.class,
        Core | CoreSpacer
            | CoreWelltap
            | CoreAntenna
            | CoreTieHigh
            | CoreTieLow
            | CoreFeedthru
            | Endcap
    );
    let tests = [
        (
            "is_tap_cell",
            cell.is_tap_cell.map(|v| v == (m.class == CoreWelltap)),
        ),
        (
            "antenna_diode_type",
            cell.antenna_diode_type
                .as_ref()
                .map(|_| m.class == CoreAntenna),
        ),
        (
            "is_decap_cell",
            cell.is_decap_cell
                .map(|v| v == matches!(m.class, Core | CoreSpacer) || !v),
        ),
        (
            "is_macro_cell",
            cell.is_macro_cell.map(|v| {
                if v {
                    !row
                } else {
                    m.class != MasterClass::Block
                }
            }),
        ),
    ];
    for (attr, agrees) in tests {
        if agrees == Some(false) {
            ctx.emit(
                LB0137,
                format!(
                    "cell `{}`: Liberty {attr} disagrees with the LEF class {:?}; the LEF class stays the class of the master",
                    cell.name, m.class
                ),
                Some(cell.span.loc(env.file)),
            );
        }
    }
}

fn cell_data(
    env: &Env<'_>,
    cell: &Cell,
    resolve: &dyn Fn(&str) -> Option<FnVar>,
    cell_ranges: CellRanges,
    m: &mut Master,
    ctx: &mut Ctx,
) {
    m.low_power = MasterLowPower {
        input_range_v: cell_ranges.0,
        output_range_v: cell_ranges.1,
        retention_condition: cell
            .retention_condition
            .as_ref()
            .map(|r| RetentionCondition {
                power_down_function: r
                    .power_down_function
                    .as_ref()
                    .and_then(|t| lower(env, t, resolve, ctx)),
                required_condition: r
                    .required_condition
                    .as_ref()
                    .and_then(|t| lower(env, t, resolve, ctx)),
            }),
        power_cell_type: text(cell.power_cell_type.as_ref()),
        power_gating_cell: text(cell.power_gating_cell.as_ref()),
        is_macro: cell.is_macro_cell,
        is_decap: cell.is_decap_cell,
        is_tap: cell.is_tap_cell,
        antenna_diode_type: text(cell.antenna_diode_type.as_ref()),
    };
    for _ in &cell.dc_current {
        not_stored(env, "dc_current", cell.span, ctx);
    }
}

/// Counts a low-power group that is read and not stored in the compiled library (`LB0141`).
fn not_stored(env: &Env<'_>, what: &str, span: Span, ctx: &mut Ctx) {
    ctx.fold(
        LB0141,
        what,
        &format!("{what} groups are read and not stored in the compiled library"),
        Some(span.loc(env.file)),
    );
}

fn cell_low_power(env: &Env<'_>, cell: &Cell, m: &mut Master, ctx: &mut Ctx) {
    let index: HashMap<String, u16> = m
        .pins
        .iter()
        .enumerate()
        .filter_map(|(i, p)| Some((p.name.clone(), u16::try_from(i).ok()?)))
        .collect();
    let mut types: HashMap<&str, PgType> = HashMap::new();
    for g in &cell.pg_pins {
        if let Some(t) = PgType::from_liberty(&g.pg_type) {
            types.entry(g.name.as_str()).or_insert(t);
        }
    }
    let c = Cellular {
        cell,
        index: &index,
        types: &types,
    };
    let resolve = |n: &str| index.get(n).map(|&i| FnVar::Pin(i));
    supplies(env, &c, &resolve, m, ctx);
    let ranges = (
        env.range(cell.input_voltage_range.as_ref(), ctx),
        env.range(cell.output_voltage_range.as_ref(), ctx),
    );
    pins(env, &c, &resolve, ranges, m, ctx);
    cell_data(env, cell, &resolve, ranges, m, ctx);
    role_checks(env, cell, m, ctx);
    class_flags(env, cell, m, ctx);
}

/// The low-power data of every cell of `lib` into `masters` (sorted by name).
pub(crate) fn apply(lib: &Library, file: &str, masters: &mut [Master], ctx: &mut Ctx) {
    // A bad `voltage_unit` is `LB0094` in `pads::apply`, which fails the build: no second
    // report here.
    let mut quiet = Ctx::new();
    let scale = pads::voltage_scale(lib, file, &mut quiet);
    let voltages = scale.and_then(|_| pads::voltages(lib, file, &mut quiet));
    let env = Env {
        lib,
        file,
        scale,
        supplies: voltages.as_ref().map_or(&[], |v| v.supplies.as_slice()),
    };
    let mut seen: std::collections::HashSet<&str> = std::collections::HashSet::new();
    for cell in &lib.cells {
        if !seen.insert(cell.name.as_str()) {
            continue;
        }
        if let Ok(i) = masters.binary_search_by(|m| m.name.as_str().cmp(&cell.name)) {
            cell_low_power(&env, cell, &mut masters[i], ctx);
        }
    }
}

/// The operating conditions of the files, in file order, and the default name of the first file
/// that gives one. A name two files give with other values is `LB0142`; the first is kept.
pub(crate) fn library(
    libs: &[(&str, &Library)],
    ctx: &mut Ctx,
) -> (Vec<OperatingCondition>, Option<String>) {
    let mut out: Vec<OperatingCondition> = Vec::new();
    let mut default: Option<(String, &str, Span)> = None;
    for &(file, lib) in libs {
        let mut quiet = Ctx::new();
        let scale = pads::voltage_scale(lib, file, &mut quiet);
        let env = Env {
            lib,
            file,
            scale,
            supplies: &[],
        };
        for oc in &lib.operating_conditions {
            let new = OperatingCondition {
                name: oc.name.clone(),
                process: oc.process.as_ref().map(|n| n.value + 0.0),
                temperature_c: oc.temperature.as_ref().map(|n| n.value + 0.0),
                voltage_v: oc.voltage.as_ref().and_then(|n| env.volts(n, ctx)),
                tree_type: text(oc.tree_type.as_ref()),
                process_label: text(oc.process_label.as_ref()),
                calc_mode: text(oc.calc_mode.as_ref()),
            };
            match out.iter().find(|o| o.name == new.name) {
                None => out.push(new),
                Some(old) if *old == new => {}
                Some(_) => ctx.emit(
                    LB0142,
                    format!(
                        "{file}: operating_conditions `{}` has other values than in an earlier file",
                        new.name
                    ),
                    Some(oc.span.loc(file)),
                ),
            }
        }
        if let Some(d) = &lib.default_operating_conditions {
            match &default {
                None => default = Some((d.value.clone(), file, d.span)),
                Some((v, _, _)) if *v == d.value => {}
                Some((v, first, _)) => ctx.fold(
                    LB0144,
                    first,
                    &format!(
                        "{file}: default_operating_conditions is `{}`; `{v}` of {first} is kept",
                        d.value
                    ),
                    Some(d.span.loc(file)),
                ),
            }
        }
        if lib.power_supply.is_some() {
            not_stored(&env, "power_supply", lib.span, ctx);
        }
        for g in &lib.voltage_state_range_lists {
            not_stored(&env, "voltage_state_range_list", g.span, ctx);
        }
        for g in &lib.pg_current_templates {
            not_stored(&env, "pg_current_template", g.span, ctx);
        }
    }
    // The name must be a group of some file: the conditions of the files are joined.
    let default = match default {
        Some((v, file, span)) if !out.iter().any(|o| o.name == v) => {
            ctx.emit(
                LB0146,
                format!(
                    "{file}: default_operating_conditions is `{v}`, which names no operating_conditions group; no default is stored"
                ),
                Some(span.loc(file)),
            );
            None
        }
        other => other.map(|(v, _, _)| v),
    };
    (out, default)
}

#[cfg(test)]
mod tests {
    use craft_api::diag::{Diagnostic, Severity};

    use super::*;
    use crate::physical;
    use crate::physical::tests::{TECH, lef};

    const PINS: &str = " PIN A\n DIRECTION INPUT ;\n USE SIGNAL ;\n END A\n PIN Y\n DIRECTION OUTPUT ;\n USE SIGNAL ;\n END Y\n PIN VPWR\n DIRECTION INOUT ;\n USE POWER ;\n END VPWR\n PIN VGND\n DIRECTION INOUT ;\n USE GROUND ;\n END VGND\n PIN VPB\n DIRECTION INOUT ;\n USE POWER ;\n END VPB\n";

    const HEAD: &str = "voltage_unit : \"1V\"; voltage_map (VPWR, 1.8); voltage_map (VGND, 0); voltage_map (VPB, 1.8);";

    const PG: &str = "pg_pin (VPWR) { pg_type : primary_power; voltage_name : VPWR; related_bias_pin : VPB; } pg_pin (VGND) { pg_type : primary_ground; voltage_name : VGND; } pg_pin (VPB) { pg_type : nwell; voltage_name : VPB; }";

    /// Runs `apply` on one cell `c` (LEF class `class`).
    fn run(header: &str, cell: &str, class: &str) -> (Vec<Master>, Vec<Diagnostic>) {
        let src = format!("library (t) {{\n{header}\n{cell}\n}}\n");
        let lib = craft_liberty::read(src.as_bytes(), "t.lib").unwrap().0;
        let tech_lef = lef(TECH);
        let cells = lef(&format!(
            "MACRO c\n CLASS {class} ;\n SIZE 1 BY 2 ;\n SITE unit ;\n{PINS}END c\n"
        ));
        let mut ctx = Ctx::new();
        let (dbu, _, layers, sites) = physical::tech(&tech_lef, "t.tlef", &mut ctx).unwrap();
        let mut masters = physical::masters(&[("c.lef", &cells)], dbu, &layers, &sites, &mut ctx);
        assert!(ctx.finish().iter().all(|d| d.severity() != Severity::Error));
        let mut ctx = Ctx::new();
        apply(&lib, "t.lib", &mut masters, &mut ctx);
        (masters, ctx.finish())
    }

    fn pin<'a>(m: &'a Master, n: &str) -> &'a craft_db::library::MasterPin {
        m.pins.iter().find(|p| p.name == n).unwrap()
    }

    fn at(m: &Master, n: &str) -> u16 {
        u16::try_from(m.pins.iter().position(|p| p.name == n).unwrap()).unwrap()
    }

    fn codes(d: &[Diagnostic]) -> Vec<&str> {
        d.iter().map(|d| d.code().as_str()).collect()
    }

    fn cell(body: &str) -> String {
        format!(
            "cell (c) {{ {PG} pin (A) {{ direction : input; {body} }} pin (Y) {{ direction : output; related_power_pin : VPWR; related_ground_pin : VGND; }} }}"
        )
    }

    #[test]
    fn supply_pins_keep_their_type_voltage_and_bias_pin() {
        let (m, d) = run(HEAD, &cell(""), "CORE");
        assert!(d.is_empty(), "{d:?}");
        let m = &m[0];
        let vpwr = pin(m, "VPWR").supply.as_ref().unwrap();
        assert_eq!(vpwr.pg_type, PgType::PrimaryPower);
        assert_eq!(vpwr.voltage_name.as_deref(), Some("VPWR"));
        assert_eq!(vpwr.volts, Some(1.8));
        assert_eq!(vpwr.related_bias, Some(at(m, "VPB")));
        let vpb = pin(m, "VPB").supply.as_ref().unwrap();
        assert_eq!(vpb.pg_type, PgType::Nwell);
        assert!(pin(m, "A").supply.is_none());
        let y = &pin(m, "Y").related;
        assert_eq!(y.power, Some(at(m, "VPWR")));
        assert_eq!(y.ground, Some(at(m, "VGND")));
        assert_eq!(y.bias, None);
    }

    #[test]
    fn a_pin_range_overrides_the_cell_range() {
        let c = format!(
            "cell (c) {{ input_voltage_range (1.0, 2.0); {PG} pin (A) {{ direction : input; input_voltage_range (1.2, 1.8); }} pin (Y) {{ direction : output; }} }}"
        );
        let (m, d) = run(HEAD, &c, "CORE");
        let m = &m[0];
        assert_eq!(m.low_power.input_range_v, Some((1.0, 2.0)));
        assert_eq!(pin(m, "A").low_power.input_range_v, Some((1.2, 1.8)));
        assert_eq!(pin(m, "Y").low_power.input_range_v, None);
        assert_eq!(codes(&d), ["LB0136"]);
        assert_eq!(d[0].severity(), Severity::Note);
        assert!(d[0].message.contains("pin `A`"), "{}", d[0].message);
        assert!(
            d[0].message.contains("(1.2, 1.8)") && d[0].message.contains("the pin range is used"),
            "{}",
            d[0].message
        );
    }

    #[test]
    fn a_related_pin_that_is_no_supply_pin_is_an_error() {
        let (m, d) = run(
            HEAD,
            &cell("related_power_pin : VGND; related_ground_pin : X; related_bias_pin : VPWR;"),
            "CORE",
        );
        assert_eq!(codes(&d), ["LB0132", "LB0145", "LB0132"]);
        assert_eq!(
            d.iter().map(Diagnostic::severity).collect::<Vec<_>>(),
            [Severity::Error, Severity::Warning, Severity::Error]
        );
        let msg: Vec<&str> = d.iter().map(|d| d.message.as_str()).collect();
        assert!(
            msg[0].contains("cell `c`")
                && msg[0].contains("`A`")
                && msg[0].contains("related_power_pin `VGND`")
                && msg[0].contains("has pg_type primary_ground, which is not a power supply"),
            "{}",
            msg[0]
        );
        assert!(
            msg[1].contains("related_ground_pin `X`")
                && msg[1].contains("is not a pg_pin of the cell; no related pin is stored"),
            "{}",
            msg[1]
        );
        assert!(
            msg[2].contains("related_bias_pin `VPWR`")
                && msg[2].contains("has pg_type primary_power, which is not a well supply"),
            "{}",
            msg[2]
        );
        let a = &pin(&m[0], "A").related;
        assert_eq!((a.power, a.ground, a.bias), (None, None, None));
    }

    #[test]
    fn a_pg_pin_without_a_type_or_with_an_unknown_one_is_reported() {
        let c = "cell (c) { pg_pin (VPWR) { voltage_name : VPWR; } pg_pin (VGND) { pg_type : sideways; } pin (A) { direction : input; } pin (Y) { direction : output; } }";
        let (m, d) = run(HEAD, c, "CORE");
        assert_eq!(codes(&d), ["LB0138", "LB0139"]);
        assert_eq!(d[0].severity(), Severity::Error);
        assert_eq!(d[1].severity(), Severity::Error);
        assert!(d[1].message.contains("`sideways`"), "{}", d[1].message);
        assert!(pin(&m[0], "VPWR").supply.is_none() && pin(&m[0], "VGND").supply.is_none());
    }

    /// The value of `f` with the pins in `high` at 1 and all others at 0.
    fn eval(f: &Function, high: &[u16]) -> bool {
        let Function::TruthTable { vars, bits } = f else {
            panic!("not a truth table");
        };
        let row: usize = vars
            .iter()
            .enumerate()
            .map(|(i, v)| match v {
                FnVar::Pin(p) => usize::from(high.contains(p)) << i,
                FnVar::State(_) => panic!("state"),
            })
            .sum();
        bits >> row & 1 == 1
    }

    #[test]
    fn power_down_function_names_supply_pins_of_the_master() {
        let c = format!(
            "cell (c) {{ {PG} pin (A) {{ direction : input; }} pin (Y) {{ direction : output; power_down_function : \"!VPWR + VGND\"; }} }}"
        );
        let (m, d) = run(HEAD, &c, "CORE");
        assert!(d.is_empty(), "{d:?}");
        let m = &m[0];
        let f = pin(m, "Y").power_down.as_ref().unwrap();
        let (vpwr, vgnd) = (at(m, "VPWR"), at(m, "VGND"));
        let Function::TruthTable { vars, .. } = f else {
            panic!()
        };
        assert_eq!(vars.len(), 2);
        assert!(vars.contains(&FnVar::Pin(vpwr)) && vars.contains(&FnVar::Pin(vgnd)));
        // Off when the power is off or the ground is on.
        assert!(eval(f, &[]));
        assert!(!eval(f, &[vpwr]));
        assert!(eval(f, &[vpwr, vgnd]));
        assert!(eval(f, &[vgnd]));
    }

    #[test]
    fn isolation_cells_get_their_pin_roles() {
        let c = format!(
            "cell (c) {{ is_isolation_cell : true; {PG} pin (A) {{ direction : input; isolation_cell_data_pin : true; }} pin (Y) {{ direction : output; isolation_cell_enable_pin : true; isolation_enable_condition : \"A\"; }} }}"
        );
        let (m, d) = run(HEAD, &c, "CORE");
        assert!(d.is_empty(), "{d:?}");
        assert_eq!(pin(&m[0], "A").low_power.role, Some(PinRole::IsolationData));
        assert_eq!(
            pin(&m[0], "Y").low_power.role,
            Some(PinRole::IsolationEnable)
        );
        assert!(
            pin(&m[0], "Y")
                .low_power
                .isolation_enable_condition
                .is_some()
        );
    }

    #[test]
    fn an_isolation_cell_without_an_enable_pin_is_an_error() {
        let c = format!(
            "cell (c) {{ is_isolation_cell : true; {PG} pin (A) {{ direction : input; isolation_cell_data_pin : true; }} pin (Y) {{ direction : output; }} }}"
        );
        let (_, d) = run(HEAD, &c, "CORE");
        assert_eq!(codes(&d), ["LB0133"]);
        assert_eq!(d[0].severity(), Severity::Error);
        assert!(
            d[0].message
                .contains("0 isolation_cell_enable_pin and 1 isolation_cell_data_pin"),
            "{}",
            d[0].message
        );
    }

    #[test]
    fn a_level_shifter_without_a_data_pin_is_an_error() {
        let c = format!(
            "cell (c) {{ is_level_shifter : true; {PG} pin (A) {{ direction : input; }} pin (Y) {{ direction : output; }} }}"
        );
        let (_, d) = run(HEAD, &c, "CORE");
        assert_eq!(codes(&d), ["LB0134"]);
        assert!(d[0].message.contains("no level_shifter_data_pin"));
    }

    #[test]
    fn a_pin_with_two_roles_is_an_error() {
        let (m, d) = run(
            HEAD,
            &cell("isolation_cell_enable_pin : true; level_shifter_data_pin : true;"),
            "CORE",
        );
        assert_eq!(codes(&d), ["LB0140"]);
        assert!(
            d[0].message
                .contains("isolation_cell_enable_pin, level_shifter_data_pin"),
            "{}",
            d[0].message
        );
        assert_eq!(
            pin(&m[0], "A").low_power.role,
            Some(PinRole::IsolationEnable)
        );
    }

    #[test]
    fn retention_and_power_gating_pins_keep_their_class_and_value() {
        let (m, d) = run(
            HEAD,
            &cell(
                "retention_pin (save, 0); save_action : L; restore_action : H; always_on : true;",
            ),
            "CORE",
        );
        assert!(d.is_empty(), "{d:?}");
        let l = &pin(&m[0], "A").low_power;
        assert_eq!(
            l.role,
            Some(PinRole::Retention {
                class: "save".to_owned(),
                disable_value: "0".to_owned()
            })
        );
        assert_eq!(
            (l.save.as_deref(), l.restore.as_deref()),
            (Some("L"), Some("H"))
        );
        assert!(l.always_on);
    }

    #[test]
    fn a_voltage_name_not_in_the_map_is_an_error() {
        let c = "cell (c) { pg_pin (VPWR) { pg_type : primary_power; voltage_name : VDDX; } pin (A) { direction : input; } pin (Y) { direction : output; } }";
        let (m, d) = run(HEAD, c, "CORE");
        assert_eq!(codes(&d), ["LB0135"]);
        assert_eq!(d[0].severity(), Severity::Error);
        assert!(
            d[0].message.contains("pg_pin `VPWR`")
                && d[0].message.contains("voltage_name `VDDX`")
                && d[0].message.contains("voltage_map of t.lib"),
            "{}",
            d[0].message
        );
        let s = pin(&m[0], "VPWR").supply.as_ref().unwrap();
        assert_eq!((s.voltage_name.as_deref(), s.volts), (Some("VDDX"), None));
    }

    #[test]
    fn a_class_flag_that_disagrees_with_lef_is_a_warning() {
        let c = format!(
            "cell (c) {{ is_tap_cell : true; {PG} pin (A) {{ direction : input; }} pin (Y) {{ direction : output; }} }}"
        );
        let (m, d) = run(HEAD, &c, "CORE");
        assert_eq!(codes(&d), ["LB0137"]);
        assert_eq!(d[0].severity(), Severity::Warning);
        // A flag that says `false` on a pad is no disagreement.
        let pad = format!(
            "cell (c) {{ is_macro_cell : false; {PG} pin (A) {{ direction : input; }} pin (Y) {{ direction : output; }} }}"
        );
        let (_, dp) = run(HEAD, &pad, "PAD");
        assert!(dp.is_empty(), "{dp:?}");
        assert!(
            d[0].message.contains("is_tap_cell") && d[0].message.contains("Core"),
            "{}",
            d[0].message
        );
        assert_eq!(m[0].class, MasterClass::Core);
        assert_eq!(m[0].low_power.is_tap, Some(true));
        // A tap cell on a `CORE WELLTAP` macro agrees.
        let (_, d) = run(HEAD, &c, "CORE WELLTAP");
        assert!(d.is_empty(), "{d:?}");
    }

    #[test]
    fn voltage_data_without_a_unit_takes_one_volt_and_says_so_once() {
        let c = "cell (c) { input_voltage_range (1.0, 2.0); pin (A) { direction : input; output_voltage_range (0.5, 1.5); } pin (Y) { direction : output; } }";
        let (m, d) = run("", c, "CORE");
        assert_eq!(codes(&d), ["LB0143"]);
        assert_eq!(d[0].payload["count"], 4);
        assert_eq!(m[0].low_power.input_range_v, Some((1.0, 2.0)));
    }

    #[test]
    fn a_related_pin_that_names_no_supply_pin_is_exactly_lb0145() {
        // `X` is no pg_pin of the cell.
        let (m, d) = run(HEAD, &cell("related_ground_pin : X;"), "CORE");
        assert_eq!(codes(&d), ["LB0145"]);
        assert_eq!(d[0].severity(), Severity::Warning);
        assert_eq!(
            d[0].message,
            "cell `c`: `A` has related_ground_pin `X`, which is not a pg_pin of the cell; no related pin is stored"
        );
        assert!(matches!(
            &d[0].locations[..],
            [craft_api::diag::Location::Span { file, .. }] if file == "t.lib"
        ));
        assert_eq!(pin(&m[0], "A").related.ground, None);
        // `VX` is a pg_pin of the cell and no pin of the macro.
        let c = cell("related_power_pin : VX;").replace(
            "pg_pin (VGND)",
            "pg_pin (VX) { pg_type : primary_power; voltage_name : VPWR; } pg_pin (VGND)",
        );
        let (_, d) = run(HEAD, &c, "CORE");
        let w: Vec<_> = d.iter().filter(|d| d.code().as_str() == "LB0145").collect();
        assert_eq!(w.len(), 1, "{d:?}");
        assert_eq!(
            w[0].message,
            "cell `c`: `A` has related_power_pin `VX`, which is not a pin of the macro; no related pin is stored"
        );
    }

    #[test]
    fn default_operating_conditions_must_name_a_group() {
        let read = |s: &str| craft_liberty::read(s.as_bytes(), "t.lib").unwrap().0;
        let a = read(
            "library (a) {\n voltage_unit : \"1V\";\n default_operating_conditions : zz;\n operating_conditions (tt) { voltage : 1.8; } }",
        );
        let mut ctx = Ctx::new();
        let (oc, def) = library(&[("a.lib", &a)], &mut ctx);
        let d = ctx.finish();
        assert_eq!(codes(&d), ["LB0146"]);
        assert_eq!(d[0].severity(), Severity::Warning);
        assert_eq!(
            d[0].message,
            "a.lib: default_operating_conditions is `zz`, which names no operating_conditions group; no default is stored"
        );
        assert!(matches!(
            &d[0].locations[..],
            [craft_api::diag::Location::Span { file, .. }] if file == "a.lib"
        ));
        assert_eq!((oc.len(), def), (1, None));
        // A group of another file of the build counts: the conditions of the files are joined.
        let b = read(
            "library (b) { voltage_unit : \"1V\"; operating_conditions (zz) { voltage : 1.8; } }",
        );
        let mut ctx = Ctx::new();
        let (_, def) = library(&[("a.lib", &a), ("b.lib", &b)], &mut ctx);
        assert_eq!(ctx.finish(), [] as [craft_api::diag::Diagnostic; 0]);
        assert_eq!(def.as_deref(), Some("zz"));
    }

    #[test]
    fn operating_conditions_of_files_are_joined_and_conflicts_are_lb0142() {
        let read = |s: &str| craft_liberty::read(s.as_bytes(), "t.lib").unwrap().0;
        let a = read(
            "library (a) { voltage_unit : \"1V\"; default_operating_conditions : tt; operating_conditions (tt) { process : 1; temperature : 25; voltage : 1.8; tree_type : balanced_tree; } }",
        );
        let b = read(
            "library (b) { voltage_unit : \"1mV\"; default_operating_conditions : tt; operating_conditions (tt) { process : 1; temperature : 25; voltage : 1800; tree_type : balanced_tree; } operating_conditions (ff) { voltage : 1980; } }",
        );
        let c = read(
            "library (c) { operating_conditions (tt) { voltage : 1.7; } default_operating_conditions : ss; }",
        );
        let mut ctx = Ctx::new();
        let (oc, def) = library(&[("a.lib", &a), ("b.lib", &b)], &mut ctx);
        assert_eq!(ctx.finish(), [] as [craft_api::diag::Diagnostic; 0]);
        assert_eq!(def.as_deref(), Some("tt"));
        assert_eq!(oc.len(), 2);
        assert_eq!(oc[0].voltage_v, Some(1.8));
        assert_eq!(oc[0].temperature_c, Some(25.0));
        assert_eq!(oc[0].tree_type.as_deref(), Some("balanced_tree"));
        assert_eq!((oc[1].name.as_str(), oc[1].voltage_v), ("ff", Some(1.98)));
        let mut ctx = Ctx::new();
        let (_, def) = library(&[("a.lib", &a), ("c.lib", &c)], &mut ctx);
        let d = ctx.finish();
        // The condition `tt` has other values; the other default is a note and the first stays.
        // `c.lib` has no voltage_unit: its voltage is read as volts (LB0143).
        assert_eq!(codes(&d), ["LB0142", "LB0143", "LB0144"]);
        assert_eq!(d[0].severity(), Severity::Error);
        assert!(
            d[0].message.contains("operating_conditions `tt`"),
            "{}",
            d[0].message
        );
        assert_eq!(d[2].severity(), Severity::Note);
        assert!(
            d[2].message.contains("`tt` of a.lib is kept"),
            "{}",
            d[2].message
        );
        assert_eq!(def.as_deref(), Some("tt"));
    }
}
