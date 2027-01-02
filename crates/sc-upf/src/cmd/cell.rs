//! The power-management cell definitions of Clause 7: `define_always_on_cell` (7.2),
//! `define_diode_clamp` (7.3), `define_isolation_cell` (7.4), `define_level_shifter_cell`
//! (7.5), `define_power_switch_cell` (7.6) and `define_retention_cell` (7.7).
//!
//! The commands only say what a library cell is. The cells and pins are not checked against the
//! library (the design view has no cell lists); the rules of the standard that need only the
//! command are checked, and a second definition of a cell by the same command has to say the
//! same (7.1).

use std::collections::{BTreeMap, BTreeSet};

use craft_tclcore::{Exception, MoltResult, Value};

use crate::cmd::state::parse_expr;
use crate::cmd::strategy::{cell_names, choice, expr, items, names, pairs, real, trigger};
use crate::cmd::supply::{bad_value, words};
use crate::cmd::{Args, Opt, Spec, parse};
use crate::codes::{UPF0101, UPF0106, UPF0114, UPF0115, UPF0116, UPF0117};
use crate::expr::Expr;
use crate::interp::{Host, I, host};
use crate::model::{
    AlwaysOnCell, CellDef, ClampType, CommandKind, DiodeClamp, IsolationCell, IsolationLocation,
    Level, LevelShifterCell, NoEnable, PinGroup, PowerSwitchCell, Range, RetentionCell,
    ShiftDirection, ShifterLocation, SwitchType,
};

/// What the cell commands defined so far, by command and cell.
#[derive(Default)]
pub(crate) struct CellIndex {
    defined: BTreeMap<(&'static str, String), CellDef>,
    /// The level-shifter definitions by cell, stage (`-multi_stage`) and part (false for the
    /// power part, true for the ground part).
    shifters: BTreeMap<(String, Option<u32>, bool), CellDef>,
}

fn text(args: &Args, opt: &str) -> Option<String> {
    args.value(opt).map(|v| v.as_str().to_owned())
}

/// A required option.
fn need<'a>(h: &mut Host, cmd: &str, args: &'a Args, opt: &str) -> Result<&'a Value, Exception> {
    if let Some(v) = args.value(opt) {
        Ok(v)
    } else {
        let msg = format!("`{cmd}` needs `{opt}`");
        Err(h.raise(UPF0114, &msg))
    }
}

/// A required option that is a list of names.
fn required_names(
    h: &mut Host,
    cmd: &str,
    args: &Args,
    opt: &str,
) -> Result<Vec<String>, Exception> {
    let v = need(h, cmd, args, opt)?;
    cell_names(h, cmd, opt, v)
}

fn pin_list(
    h: &mut Host,
    cmd: &str,
    args: &Args,
    opt: &str,
) -> Result<Option<Vec<String>>, Exception> {
    match args.value(opt) {
        Some(v) => Ok(Some(names(h, cmd, opt, v)?)),
        None => Ok(None),
    }
}

fn pin_groups(h: &mut Host, cmd: &str, args: &Args) -> Result<Option<Vec<PinGroup>>, Exception> {
    let Some(v) = args.value("-pin_groups") else {
        return Ok(None);
    };
    let list = pairs(h, cmd, "-pin_groups", v, 2..=3)?;
    if list.is_empty() {
        let msg = format!("`{cmd}`: `-pin_groups` has no group (7.4, 7.5)");
        return Err(bad_value(h, &msg));
    }
    let mut seen: BTreeSet<&str> = BTreeSet::new();
    for g in &list {
        for pin in &g[..2] {
            if !seen.insert(pin.as_str()) {
                let msg = format!(
                    "`{cmd}`: the pin `{pin}` is in more than one group of `-pin_groups` (7.4, 7.5)"
                );
                return Err(h.raise(UPF0106, &msg));
            }
        }
    }
    Ok(Some(
        list.into_iter()
            .map(|mut g| {
                let enable = if g.len() == 3 { g.pop() } else { None };
                let output = g.pop().unwrap_or_default();
                PinGroup {
                    input: g.pop().unwrap_or_default(),
                    output,
                    enable,
                }
            })
            .collect(),
    ))
}

/// Records `def`, after it agrees with the earlier definitions of its cells by the same
/// command.
fn record(h: &mut Host, def: CellDef) -> MoltResult {
    let command = def.command();
    // A level-shifter cell has several definitions (a stage, the power part and the ground
    // part): two are compared when they are for the same stage and part (7.5).
    if let CellDef::LevelShifter(l) = &def {
        let parts = [
            (false, l.input_voltage_range.is_some()),
            (true, l.ground_input_voltage_range.is_some()),
        ];
        for cell in def.cells() {
            let mine = def.for_cell(cell);
            for (ground, _) in parts.iter().filter(|(_, on)| *on) {
                let key = (cell.clone(), l.multi_stage, *ground);
                if let Some(prior) = h.cells.shifters.get(&key)
                    && *prior != mine
                {
                    let msg = format!(
                        "`{command}`: the cell `{cell}` has a {} definition for {} that differs from an earlier one (7.5)",
                        if *ground { "ground" } else { "power" },
                        l.multi_stage
                            .map_or("its only stage".to_owned(), |n| format!("stage {n}"))
                    );
                    return Err(h.raise(UPF0117, &msg));
                }
            }
        }
        for cell in def.cells() {
            for (ground, _) in parts.iter().filter(|(_, on)| *on) {
                h.cells
                    .shifters
                    .insert((cell.clone(), l.multi_stage, *ground), def.for_cell(cell));
            }
        }
    } else {
        for cell in def.cells() {
            let mine = def.for_cell(cell);
            if let Some(prior) = h.cells.defined.get(&(command, cell.clone()))
                && *prior != mine
            {
                let msg = format!(
                    "`{command}`: the cell `{cell}` is defined by an earlier `{command}` with other options (7.1)"
                );
                return Err(h.raise(UPF0106, &msg));
            }
        }
    }
    for cell in def.cells() {
        h.cells
            .defined
            .insert((command, cell.clone()), def.for_cell(cell));
    }
    h.record(CommandKind::DefineCell(def));
    Ok(Value::empty())
}

// ---- 7.2 ---------------------------------------------------------------------------------------

const DEFINE_ALWAYS_ON_CELL: Spec = Spec {
    name: "define_always_on_cell",
    usage: "define_always_on_cell -cells cell_list -power power_pin -ground ground_pin [-power_switchable pin] [-ground_switchable pin] [-isolated_pins list_of_pin_lists [-enable expression_list]]",
    positional: (0, 0),
    opts: &[
        Opt::value("-cells"),
        Opt::value("-power"),
        Opt::value("-ground"),
        Opt::value("-power_switchable"),
        Opt::value("-ground_switchable"),
        Opt::value("-isolated_pins"),
        Opt::value("-enable"),
    ],
};

/// `define_always_on_cell` (7.2).
pub(super) fn define_always_on_cell(interp: &mut I, argv: &[Value]) -> MoltResult {
    let args = parse(interp, argv, &DEFINE_ALWAYS_ON_CELL)?;
    let h = host(interp);
    let cmd = DEFINE_ALWAYS_ON_CELL.name;
    let cells = required_names(h, cmd, &args, "-cells")?;
    let power = need(h, cmd, &args, "-power")?.as_str().to_owned();
    let ground = need(h, cmd, &args, "-ground")?.as_str().to_owned();
    if !args.has("-power_switchable") && !args.has("-ground_switchable") {
        let msg = format!("`{cmd}` needs `-power_switchable` or `-ground_switchable` (7.2)");
        return Err(h.raise(UPF0114, &msg));
    }
    let isolated_pins = match args.value("-isolated_pins") {
        Some(v) => {
            let mut l = Vec::new();
            for item in items(h, cmd, "`-isolated_pins`", v)? {
                l.push(words(h, cmd, "a pin list of `-isolated_pins`", &item)?);
            }
            Some(l)
        }
        None => None,
    };
    let enable = match args.value("-enable") {
        Some(v) => {
            let Some(pins) = &isolated_pins else {
                let msg = format!("`{cmd}`: `-enable` needs `-isolated_pins` (7.2)");
                return Err(h.raise(UPF0114, &msg));
            };
            let list = names(h, cmd, "-enable", v)?;
            if list.len() != pins.len() {
                let msg = format!(
                    "`{cmd}`: `-enable` has {} expressions and `-isolated_pins` has {} pin lists (7.2)",
                    list.len(),
                    pins.len()
                );
                return Err(h.raise(UPF0101, &msg));
            }
            Some(
                list.iter()
                    .map(|t| {
                        (!t.is_empty())
                            .then(|| parse_expr(h, cmd, "-enable", t))
                            .transpose()
                    })
                    .collect::<Result<Vec<_>, _>>()?,
            )
        }
        None => None,
    };
    let def = CellDef::AlwaysOn(AlwaysOnCell {
        cells,
        power,
        ground,
        power_switchable: text(&args, "-power_switchable"),
        ground_switchable: text(&args, "-ground_switchable"),
        isolated_pins,
        enable,
    });
    record(h, def)
}

// ---- 7.3 ---------------------------------------------------------------------------------------

const DEFINE_DIODE_CLAMP: Spec = Spec {
    name: "define_diode_clamp",
    usage: "define_diode_clamp -cells cell_list -data_pins pin_list [-type <power | ground | both>] [-power pin] [-ground pin]",
    positional: (0, 0),
    opts: &[
        Opt::value("-cells"),
        Opt::value("-data_pins"),
        Opt::value("-type"),
        Opt::value("-power"),
        Opt::value("-ground"),
    ],
};

/// `define_diode_clamp` (7.3).
pub(super) fn define_diode_clamp(interp: &mut I, argv: &[Value]) -> MoltResult {
    let args = parse(interp, argv, &DEFINE_DIODE_CLAMP)?;
    let h = host(interp);
    let cmd = DEFINE_DIODE_CLAMP.name;
    let cells = required_names(h, cmd, &args, "-cells")?;
    let data_pins = required_names(h, cmd, &args, "-data_pins")?;
    let clamp_type = match args.value("-type") {
        Some(v) => Some(choice(
            h,
            cmd,
            "-type",
            v.as_str(),
            &[
                ("power", ClampType::Power),
                ("ground", ClampType::Ground),
                ("both", ClampType::Both),
            ],
        )?),
        None => None,
    };
    let d = DiodeClamp {
        cells,
        data_pins,
        clamp_type,
        power: text(&args, "-power"),
        ground: text(&args, "-ground"),
    };
    if d.power.is_none() && d.ground.is_none() {
        let msg = format!("`{cmd}` needs `-power` or `-ground` (7.3)");
        return Err(h.raise(UPF0114, &msg));
    }
    let (need_power, need_ground) = match d.clamp_type() {
        ClampType::Power => (true, false),
        ClampType::Ground => (false, true),
        ClampType::Both => (true, true),
    };
    for (needed, have, opt) in [
        (need_power, d.power.is_some(), "-power"),
        (need_ground, d.ground.is_some(), "-ground"),
    ] {
        if needed && !have {
            let msg = format!("`{cmd}`: the type of the clamp needs `{opt}` (7.3)");
            return Err(h.raise(UPF0114, &msg));
        }
    }
    record(h, CellDef::DiodeClamp(d))
}

// ---- 7.4 ---------------------------------------------------------------------------------------

const DEFINE_ISOLATION_CELL: Spec = Spec {
    name: "define_isolation_cell",
    usage: "define_isolation_cell -cells cell_list [-power power_pin] [-ground ground_pin] {-enable pin [-clamp_cell <high | low>] | -pin_groups {{input_pin output_pin [enable_pin]}*} | -no_enable <high | low | hold>} [-always_on_pins pin_list] [-aux_enables ordered_pin_list] [-power_switchable power_pin] [-ground_switchable ground_pin] [-valid_location <source | sink | on | off | any>] [-non_dedicated]",
    positional: (0, 0),
    opts: &[
        Opt::value("-cells"),
        Opt::value("-power"),
        Opt::value("-ground"),
        Opt::value("-enable"),
        Opt::value("-clamp_cell"),
        Opt::value("-pin_groups"),
        Opt::value("-no_enable"),
        Opt::value("-always_on_pins"),
        Opt::value("-aux_enables"),
        Opt::value("-power_switchable"),
        Opt::value("-ground_switchable"),
        Opt::value("-valid_location"),
        Opt::flag("-non_dedicated"),
    ],
};

/// `define_isolation_cell` (7.4).
pub(super) fn define_isolation_cell(interp: &mut I, argv: &[Value]) -> MoltResult {
    let args = parse(interp, argv, &DEFINE_ISOLATION_CELL)?;
    let h = host(interp);
    let cmd = DEFINE_ISOLATION_CELL.name;
    let cells = required_names(h, cmd, &args, "-cells")?;
    let given: Vec<&str> = ["-enable", "-pin_groups", "-no_enable"]
        .into_iter()
        .filter(|o| args.has(o))
        .collect();
    match given.len() {
        0 => {
            let msg =
                format!("`{cmd}` needs one of `-enable`, `-pin_groups` and `-no_enable` (7.4)");
            return Err(h.raise(UPF0114, &msg));
        }
        1 => {}
        _ => {
            let msg = format!("`{cmd}`: {} exclude each other (7.4)", given.join(", "));
            return Err(h.raise(UPF0115, &msg));
        }
    }
    let level = |h: &mut Host, v: &Value| {
        choice(
            h,
            cmd,
            "-clamp_cell",
            v.as_str(),
            &[("high", Level::High), ("low", Level::Low)],
        )
    };
    let clamp_cell = match args.value("-clamp_cell") {
        Some(v) => Some(level(h, v)?),
        None => None,
    };
    if clamp_cell.is_some() && !args.has("-enable") {
        let msg = format!("`{cmd}`: `-clamp_cell` needs `-enable` (7.4)");
        return Err(h.raise(UPF0114, &msg));
    }
    // A clamp cell has a single supply pin: power for high, ground for low (7.4).
    let (stray, kept) = match clamp_cell {
        Some(Level::High) => ("-ground", "-power"),
        Some(Level::Low) => ("-power", "-ground"),
        None => ("", ""),
    };
    let stray_switch = match clamp_cell {
        Some(_) => ["-power_switchable", "-ground_switchable"]
            .into_iter()
            .find(|o| args.has(o)),
        None => None,
    };
    if let Some(o) = stray_switch {
        let msg = format!("`{cmd}`: a clamp cell takes `{kept}` only, not `{o}` (7.4)");
        return Err(h.raise(UPF0115, &msg));
    }
    if !stray.is_empty() && args.has(stray) {
        let msg = format!("`{cmd}`: a clamp cell takes `{kept}` only, not `{stray}` (7.4)");
        return Err(h.raise(UPF0115, &msg));
    }
    // For all other isolation cells both pins are given (7.4).
    if clamp_cell.is_none() {
        for o in ["-power", "-ground"] {
            if !args.has(o) {
                let msg = format!(
                    "`{cmd}`: an isolation cell that is no clamp cell needs both `-power` and `-ground`, `{o}` is missing (7.4)"
                );
                return Err(h.raise(UPF0116, &msg));
            }
        }
    }
    let no_enable = match args.value("-no_enable") {
        Some(v) => Some(choice(
            h,
            cmd,
            "-no_enable",
            v.as_str(),
            &[
                ("high", NoEnable::High),
                ("low", NoEnable::Low),
                ("hold", NoEnable::Hold),
            ],
        )?),
        None => None,
    };
    let valid_location = match args.value("-valid_location") {
        Some(v) => Some(choice(
            h,
            cmd,
            "-valid_location",
            v.as_str(),
            &[
                ("source", IsolationLocation::Source),
                ("sink", IsolationLocation::Sink),
                ("on", IsolationLocation::On),
                ("off", IsolationLocation::Off),
                ("any", IsolationLocation::Any),
            ],
        )?),
        None => None,
    };
    let c = IsolationCell {
        cells,
        power: text(&args, "-power"),
        ground: text(&args, "-ground"),
        enable: text(&args, "-enable"),
        clamp_cell,
        pin_groups: pin_groups(h, cmd, &args)?,
        no_enable,
        always_on_pins: pin_list(h, cmd, &args, "-always_on_pins")?,
        aux_enables: pin_list(h, cmd, &args, "-aux_enables")?,
        power_switchable: text(&args, "-power_switchable"),
        ground_switchable: text(&args, "-ground_switchable"),
        valid_location,
        non_dedicated: args.has("-non_dedicated"),
    };
    record(h, CellDef::Isolation(c))
}

// ---- 7.5 ---------------------------------------------------------------------------------------

const DEFINE_LEVEL_SHIFTER_CELL: Spec = Spec {
    name: "define_level_shifter_cell",
    usage: "define_level_shifter_cell -cells cell_list [-input_voltage_range {{lower_bound upper_bound}*}] [-output_voltage_range {{lower_bound upper_bound}*}] [-ground_input_voltage_range {{lower_bound upper_bound}*}] [-ground_output_voltage_range {{lower_bound upper_bound}*}] [-direction <low_to_high | high_to_low | both>] [-input_power_pin power_pin] [-output_power_pin power_pin] [-input_ground_pin ground_pin] [-output_ground_pin ground_pin] [-ground ground_pin] [-power power_pin] [-enable pin | -pin_groups {{input_pin output_pin [enable_pin]}*}] [-valid_location <source | sink | either | any>] [-bypass_enable expression] [-multi_stage integer]",
    positional: (0, 0),
    opts: &[
        Opt::value("-cells"),
        Opt::value("-input_voltage_range"),
        Opt::value("-output_voltage_range"),
        Opt::value("-ground_input_voltage_range"),
        Opt::value("-ground_output_voltage_range"),
        Opt::value("-direction"),
        Opt::value("-input_power_pin"),
        Opt::value("-output_power_pin"),
        Opt::value("-input_ground_pin"),
        Opt::value("-output_ground_pin"),
        Opt::value("-ground"),
        Opt::value("-power"),
        Opt::value("-enable"),
        Opt::value("-pin_groups"),
        Opt::value("-valid_location"),
        Opt::value("-bypass_enable"),
        Opt::value("-multi_stage"),
    ],
};

fn ranges(
    h: &mut Host,
    cmd: &str,
    args: &Args,
    opt: &str,
) -> Result<Option<Vec<Range>>, Exception> {
    let Some(v) = args.value(opt) else {
        return Ok(None);
    };
    let mut out = Vec::new();
    for w in pairs(h, cmd, opt, v, 2..=2)? {
        let lo = real(h, cmd, opt, &w[0])?;
        let hi = real(h, cmd, opt, &w[1])?;
        if lo.get() > hi.get() {
            let msg = format!(
                "`{cmd}`: the range `{{{} {}}}` of `{opt}` has a lower bound above the upper bound",
                w[0], w[1]
            );
            return Err(bad_value(h, &msg));
        }
        out.push((lo, hi));
    }
    if out.is_empty() {
        let msg = format!("`{cmd}`: `{opt}` has no range (7.5)");
        return Err(bad_value(h, &msg));
    }
    Ok(Some(out))
}

/// `define_level_shifter_cell` (7.5).
pub(super) fn define_level_shifter_cell(interp: &mut I, argv: &[Value]) -> MoltResult {
    let args = parse(interp, argv, &DEFINE_LEVEL_SHIFTER_CELL)?;
    let h = host(interp);
    let cmd = DEFINE_LEVEL_SHIFTER_CELL.name;
    let cells = required_names(h, cmd, &args, "-cells")?;
    let input = ranges(h, cmd, &args, "-input_voltage_range")?;
    let output = ranges(h, cmd, &args, "-output_voltage_range")?;
    let g_input = ranges(h, cmd, &args, "-ground_input_voltage_range")?;
    let g_output = ranges(h, cmd, &args, "-ground_output_voltage_range")?;
    if input.is_none() && g_input.is_none() {
        let msg =
            format!("`{cmd}` needs `-input_voltage_range` or `-ground_input_voltage_range` (7.5)");
        return Err(h.raise(UPF0114, &msg));
    }
    for (a, an, b, bn) in [
        (
            &input,
            "-input_voltage_range",
            &output,
            "-output_voltage_range",
        ),
        (
            &g_input,
            "-ground_input_voltage_range",
            &g_output,
            "-ground_output_voltage_range",
        ),
    ] {
        match (a, b) {
            (Some(x), Some(y)) if x.len() != y.len() => {
                let msg = format!(
                    "`{cmd}`: `{an}` has {} ranges and `{bn}` has {} (7.5)",
                    x.len(),
                    y.len()
                );
                return Err(h.raise(UPF0101, &msg));
            }
            (Some(_), None) => {
                let msg = format!("`{cmd}`: `{an}` needs `{bn}` (7.5)");
                return Err(h.raise(UPF0114, &msg));
            }
            (None, Some(_)) => {
                let msg = format!("`{cmd}`: `{bn}` needs `{an}` (7.5)");
                return Err(h.raise(UPF0114, &msg));
            }
            _ => {}
        }
    }
    for (single, pair) in [
        ("-ground", ["-input_ground_pin", "-output_ground_pin"]),
        ("-power", ["-input_power_pin", "-output_power_pin"]),
    ] {
        if args.has(single)
            && let Some(p) = pair.iter().find(|p| args.has(p))
        {
            let msg = format!("`{cmd}`: `{single}` excludes `{p}` (7.5)");
            return Err(h.raise(UPF0115, &msg));
        }
    }
    if args.has("-enable") && args.has("-pin_groups") {
        let msg = format!("`{cmd}`: `-enable` and `-pin_groups` exclude each other (7.5)");
        return Err(h.raise(UPF0115, &msg));
    }
    let direction = match args.value("-direction") {
        Some(v) => Some(choice(
            h,
            cmd,
            "-direction",
            v.as_str(),
            &[
                ("low_to_high", ShiftDirection::LowToHigh),
                ("high_to_low", ShiftDirection::HighToLow),
                ("both", ShiftDirection::Both),
            ],
        )?),
        None => None,
    };
    let valid_location = match args.value("-valid_location") {
        Some(v) => Some(choice(
            h,
            cmd,
            "-valid_location",
            v.as_str(),
            &[
                ("source", ShifterLocation::Source),
                ("sink", ShifterLocation::Sink),
                ("either", ShifterLocation::Either),
                ("any", ShifterLocation::Any),
            ],
        )?),
        None => None,
    };
    let multi_stage = match args.value("-multi_stage") {
        Some(v) => match v.as_str().trim().parse::<u32>() {
            Ok(n) if n >= 1 => Some(n),
            _ => {
                let msg = format!(
                    "`{cmd}`: `-multi_stage {}` is not an integer from 1 (7.5)",
                    v.as_str()
                );
                return Err(bad_value(h, &msg));
            }
        },
        None => None,
    };
    let bypass_enable = match args.value("-bypass_enable") {
        Some(v) => Some(expr(h, cmd, "-bypass_enable", v.as_str())?),
        None => None,
    };
    let c = LevelShifterCell {
        cells,
        input_voltage_range: input,
        output_voltage_range: output,
        ground_input_voltage_range: g_input,
        ground_output_voltage_range: g_output,
        direction,
        input_power_pin: text(&args, "-input_power_pin"),
        output_power_pin: text(&args, "-output_power_pin"),
        input_ground_pin: text(&args, "-input_ground_pin"),
        output_ground_pin: text(&args, "-output_ground_pin"),
        ground: text(&args, "-ground"),
        power: text(&args, "-power"),
        enable: text(&args, "-enable"),
        pin_groups: pin_groups(h, cmd, &args)?,
        valid_location,
        bypass_enable,
        multi_stage,
    };
    record(h, CellDef::LevelShifter(c))
}

// ---- 7.6 ---------------------------------------------------------------------------------------

const DEFINE_POWER_SWITCH_CELL: Spec = Spec {
    name: "define_power_switch_cell",
    usage: "define_power_switch_cell -cells cell_list -type <footer | header> -stage_1_enable expression [-stage_1_output expression] {-power_switchable power_pin -power power_pin | -ground_switchable ground_pin -ground ground_pin} [-stage_2_enable expression [-stage_2_output expression]] [-always_on_pins ordered_pin_list] [-gate_bias_pin power_pin]",
    positional: (0, 0),
    opts: &[
        Opt::value("-cells"),
        Opt::value("-type"),
        Opt::value("-stage_1_enable"),
        Opt::value("-stage_1_output"),
        Opt::value("-power_switchable"),
        Opt::value("-ground_switchable"),
        Opt::value("-stage_2_enable"),
        Opt::value("-stage_2_output"),
        Opt::value("-always_on_pins"),
        Opt::value("-gate_bias_pin"),
        Opt::value("-power"),
        Opt::value("-ground"),
    ],
};

fn opt_expr(h: &mut Host, cmd: &str, args: &Args, opt: &str) -> Result<Option<Expr>, Exception> {
    match args.value(opt) {
        Some(v) => Ok(Some(expr(h, cmd, opt, v.as_str())?)),
        None => Ok(None),
    }
}

/// `define_power_switch_cell` (7.6). A header has the power pair, a footer the ground pair.
pub(super) fn define_power_switch_cell(interp: &mut I, argv: &[Value]) -> MoltResult {
    let args = parse(interp, argv, &DEFINE_POWER_SWITCH_CELL)?;
    let h = host(interp);
    let cmd = DEFINE_POWER_SWITCH_CELL.name;
    let cells = required_names(h, cmd, &args, "-cells")?;
    let tv = need(h, cmd, &args, "-type")?;
    let switch_type = choice(
        h,
        cmd,
        "-type",
        tv.as_str(),
        &[
            ("footer", SwitchType::Footer),
            ("header", SwitchType::Header),
        ],
    )?;
    let ev = need(h, cmd, &args, "-stage_1_enable")?;
    let stage_1_enable = expr(h, cmd, "-stage_1_enable", ev.as_str())?;
    let (own, other) = match switch_type {
        SwitchType::Header => (
            ["-power_switchable", "-power"],
            ["-ground_switchable", "-ground"],
        ),
        SwitchType::Footer => (
            ["-ground_switchable", "-ground"],
            ["-power_switchable", "-power"],
        ),
    };
    for o in own {
        if !args.has(o) {
            let msg = format!("`{cmd}`: a {} needs `{o}` (7.6)", tv.as_str());
            return Err(h.raise(UPF0114, &msg));
        }
    }
    for o in other {
        if args.has(o) {
            let msg = format!("`{cmd}`: a {} takes no `{o}` (7.6)", tv.as_str());
            return Err(h.raise(UPF0115, &msg));
        }
    }
    if args.has("-stage_2_output") && !args.has("-stage_2_enable") {
        let msg = format!("`{cmd}`: `-stage_2_output` needs `-stage_2_enable` (7.6)");
        return Err(h.raise(UPF0114, &msg));
    }
    let c = PowerSwitchCell {
        cells,
        switch_type,
        stage_1_enable,
        stage_1_output: opt_expr(h, cmd, &args, "-stage_1_output")?,
        power_switchable: text(&args, "-power_switchable"),
        power: text(&args, "-power"),
        ground_switchable: text(&args, "-ground_switchable"),
        ground: text(&args, "-ground"),
        stage_2_enable: opt_expr(h, cmd, &args, "-stage_2_enable")?,
        stage_2_output: opt_expr(h, cmd, &args, "-stage_2_output")?,
        always_on_pins: pin_list(h, cmd, &args, "-always_on_pins")?,
        gate_bias_pin: text(&args, "-gate_bias_pin"),
    };
    record(h, CellDef::PowerSwitch(c))
}

// ---- 7.7 ---------------------------------------------------------------------------------------

const DEFINE_RETENTION_CELL: Spec = Spec {
    name: "define_retention_cell",
    usage: "define_retention_cell -cells cell_list -power power_pin -ground ground_pin [-cell_type string] [-always_on_pins pin_list] [-restore_function {pin <high | low | posedge | negedge>}] [-save_function {pin <high | low | posedge | negedge>}] [-restore_check expression] [-save_check expression] [-retention_check expression] [-hold_check pin_list] [-always_on_components component_list] [-power_switchable power_pin] [-ground_switchable ground_pin]",
    positional: (0, 0),
    opts: &[
        Opt::value("-cells"),
        Opt::value("-power"),
        Opt::value("-ground"),
        Opt::value("-cell_type"),
        Opt::value("-always_on_pins"),
        Opt::value("-restore_function"),
        Opt::value("-save_function"),
        Opt::value("-restore_check"),
        Opt::value("-save_check"),
        Opt::value("-retention_check"),
        Opt::value("-hold_check"),
        Opt::value("-always_on_components"),
        Opt::value("-power_switchable"),
        Opt::value("-ground_switchable"),
    ],
};

fn function(
    h: &mut Host,
    cmd: &str,
    args: &Args,
    opt: &str,
) -> Result<Option<(String, crate::model::Trigger)>, Exception> {
    let Some(v) = args.value(opt) else {
        return Ok(None);
    };
    let mut w = names(h, cmd, opt, v)?;
    // The syntax box writes `{{pin level}}`: accept the inner list too.
    if w.len() == 1 && w[0].contains(char::is_whitespace) {
        w = words(h, cmd, opt, &Value::from(w[0].as_str()))?;
    }
    let [pin, level] = w.as_slice() else {
        let msg = format!(
            "`{cmd}`: `{opt} {}` is not `{{pin <high | low | posedge | negedge>}}`",
            v.as_str()
        );
        return Err(bad_value(h, &msg));
    };
    let t = trigger(h, cmd, opt, level)?;
    Ok(Some((pin.clone(), t)))
}

/// `define_retention_cell` (7.7).
pub(super) fn define_retention_cell(interp: &mut I, argv: &[Value]) -> MoltResult {
    let args = parse(interp, argv, &DEFINE_RETENTION_CELL)?;
    let h = host(interp);
    let cmd = DEFINE_RETENTION_CELL.name;
    let cells = required_names(h, cmd, &args, "-cells")?;
    let power = need(h, cmd, &args, "-power")?.as_str().to_owned();
    let ground = need(h, cmd, &args, "-ground")?.as_str().to_owned();
    let restore_function = function(h, cmd, &args, "-restore_function")?;
    let save_function = function(h, cmd, &args, "-save_function")?;
    if let (Some(r), Some(s)) = (&restore_function, &save_function)
        && r == s
    {
        let msg = format!(
            "`{cmd}`: `-restore_function` and `-save_function` name the pin `{}` with the same level or edge (7.7)",
            r.0
        );
        return Err(h.raise(UPF0106, &msg));
    }
    let c = RetentionCell {
        cells,
        power,
        ground,
        cell_type: text(&args, "-cell_type"),
        always_on_pins: pin_list(h, cmd, &args, "-always_on_pins")?,
        restore_function,
        save_function,
        restore_check: opt_expr(h, cmd, &args, "-restore_check")?,
        save_check: opt_expr(h, cmd, &args, "-save_check")?,
        retention_check: opt_expr(h, cmd, &args, "-retention_check")?,
        hold_check: pin_list(h, cmd, &args, "-hold_check")?,
        always_on_components: pin_list(h, cmd, &args, "-always_on_components")?,
        power_switchable: text(&args, "-power_switchable"),
        ground_switchable: text(&args, "-ground_switchable"),
    };
    record(h, CellDef::Retention(c))
}
