//! The I/O cell data of the Liberty files: the pad flags of the cells, the pad data of their
//! pins and the voltages (Liberty Reference Manual R-2020.09: `pad_cell` p116, `is_pad` p111
//! and p255, `drive_current` p238, `current_unit` p22, `voltage_unit` p33, `voltage_map` p39,
//! `input_voltage` p61 and `output_voltage` p75; User Guide Volume 1, p112 and p743).
//!
//! Where LEF and Liberty both say what a cell is, they must agree, else the build fails with
//! both values.

use std::collections::{BTreeSet, HashSet};

use sc_api::diag::Diagnostic;
use sc_db::library::{
    ClassSub, InputLevels, Master, MasterClass, MasterIo, OutputLevels, PinPad, PinUse,
};
use sc_io::liberty::{Cell, Library};
use sc_text::num::Num;

use crate::codes::{
    LB0090, LB0091, LB0092, LB0093, LB0094, LB0095, LB0096, LB0097, LB0098, LB0099, LB0101, LB0102,
    LB0103, LB0104,
};
use crate::ctx::Ctx;

/// A supply voltage of a `voltage_map`.
#[derive(PartialEq)]
struct SupplyVoltage {
    name: String,
    volts: f64,
}

/// A unit of the file as a fraction: value * num / den in the base unit (V or mA). The
/// division is the only rounding, so a value like 3300 mV is exactly 3.3 V.
#[derive(Clone, Copy)]
struct Scale {
    num: f64,
    den: f64,
}

impl Scale {
    fn apply(self, n: &Num) -> f64 {
        let v = n.value * self.num / self.den;
        // `-0.0` is stored as `0.0`.
        if v == 0.0 { 0.0 } else { v }
    }
}

/// The volts of one `voltage_unit` unit: 1mV, 10mV, 100mV or 1V; 1V when the attribute is
/// absent (Reference Manual R-2020.09, p33).
fn voltage_scale(lib: &Library, file: &str, ctx: &mut Ctx) -> Option<Scale> {
    let Some(u) = &lib.voltage_unit else {
        return Some(Scale { num: 1.0, den: 1.0 });
    };
    let s = match u.value.trim().to_ascii_lowercase().as_str() {
        "1mv" => Scale {
            num: 1.0,
            den: 1000.0,
        },
        "10mv" => Scale {
            num: 10.0,
            den: 1000.0,
        },
        "100mv" => Scale {
            num: 100.0,
            den: 1000.0,
        },
        "1v" => Scale { num: 1.0, den: 1.0 },
        _ => {
            ctx.emit(
                LB0094,
                format!(
                    "{file}: voltage_unit `{}` is not 1mV, 10mV, 100mV or 1V",
                    u.value
                ),
                Some(u.span.loc(file)),
            );
            return None;
        }
    };
    Some(s)
}

/// The milliamperes of one `current_unit` unit. `Some(None)` when the library has none: the
/// reference gives no default (p22), and it is an error only where a pin needs it.
#[allow(
    clippy::option_option,
    reason = "an absent unit is not an error until a pin needs it, a bad unit is"
)]
fn current_scale(lib: &Library, file: &str, ctx: &mut Ctx) -> Option<Option<Scale>> {
    let Some(u) = &lib.current_unit else {
        return Some(None);
    };
    let s = match u.value.trim().to_ascii_lowercase().as_str() {
        "1ua" => Scale {
            num: 1.0,
            den: 1000.0,
        },
        "10ua" => Scale {
            num: 10.0,
            den: 1000.0,
        },
        "100ua" => Scale {
            num: 100.0,
            den: 1000.0,
        },
        "1ma" => Scale { num: 1.0, den: 1.0 },
        "10ma" => Scale {
            num: 10.0,
            den: 1.0,
        },
        "100ma" => Scale {
            num: 100.0,
            den: 1.0,
        },
        "1a" => Scale {
            num: 1000.0,
            den: 1.0,
        },
        _ => {
            ctx.emit(
                LB0094,
                format!(
                    "{file}: current_unit `{}` is not 1uA, 10uA, 100uA, 1mA, 10mA, 100mA or 1A",
                    u.value
                ),
                Some(u.span.loc(file)),
            );
            return None;
        }
    };
    Some(Some(s))
}

/// The voltages of one Liberty file, in volts: its `voltage_map` and its `input_voltage` and
/// `output_voltage` groups. A pin takes its values from the file of its own cell, since another
/// file of the same build may give a supply name another voltage.
#[derive(Default)]
struct FileVoltages {
    supplies: Vec<SupplyVoltage>,
    inputs: Vec<InputLevels>,
    outputs: Vec<OutputLevels>,
}

/// Adds `new` to `into` by name; a name that is there with other values is `LB0096`.
fn join<T: PartialEq>(
    into: &mut Vec<T>,
    name_of: impl Fn(&T) -> &str,
    new: T,
    what: &str,
    show: impl Fn(&T) -> String,
    at: sc_api::diag::Location,
    ctx: &mut Ctx,
) {
    match into.iter().find(|x| name_of(x) == name_of(&new)) {
        None => into.push(new),
        Some(old) if *old == new => {}
        Some(old) => ctx.emit(
            LB0096,
            format!(
                "{what} `{}` has two values: {} and {}",
                name_of(&new),
                show(old),
                show(&new)
            ),
            Some(at),
        ),
    }
}

/// The voltages of a file. `None` after `LB0094` for a bad `voltage_unit`.
fn voltages(lib: &Library, file: &str, ctx: &mut Ctx) -> Option<FileVoltages> {
    let s = voltage_scale(lib, file, ctx)?;
    let opt = |n: &Option<Num>| n.as_ref().map(|n| s.apply(n));
    let mut out = FileVoltages::default();
    for m in &lib.voltage_maps {
        join(
            &mut out.supplies,
            |x| x.name.as_str(),
            SupplyVoltage {
                name: m.name.clone(),
                volts: s.apply(&m.value),
            },
            "voltage_map supply",
            |x| format!("{} V", x.volts),
            m.span.loc(file),
            ctx,
        );
    }
    for g in &lib.input_voltages {
        join(
            &mut out.inputs,
            |x| x.name.as_str(),
            InputLevels {
                name: g.name.clone(),
                vil: opt(&g.vil),
                vih: opt(&g.vih),
                vimin: opt(&g.vimin),
                vimax: opt(&g.vimax),
            },
            "input_voltage group",
            |x| format!("{:?}", (x.vil, x.vih, x.vimin, x.vimax)),
            g.span.loc(file),
            ctx,
        );
    }
    for g in &lib.output_voltages {
        join(
            &mut out.outputs,
            |x| x.name.as_str(),
            OutputLevels {
                name: g.name.clone(),
                vol: opt(&g.vol),
                voh: opt(&g.voh),
                vomin: opt(&g.vomin),
                vomax: opt(&g.vomax),
            },
            "output_voltage group",
            |x| format!("{:?}", (x.vol, x.voh, x.vomin, x.vomax)),
            g.span.loc(file),
            ctx,
        );
    }
    Some(out)
}

/// The LEF class words of a master, for messages.
fn lef_class(m: &Master) -> String {
    match m.io.as_ref().and_then(|i| i.sub) {
        Some(s) => s.lef_words().to_owned(),
        None => format!("{:?}", m.class),
    }
}

/// The pins and `pg_pin`s of a cell with `is_pad`: name and span.
fn pad_pin_names(cell: &Cell) -> impl Iterator<Item = (&str, sc_format::Span)> {
    cell.pins
        .iter()
        .filter(|p| p.is_pad)
        .map(|p| (p.name.as_str(), p.span))
        .chain(
            cell.pg_pins
                .iter()
                .filter(|p| p.is_pad)
                .map(|p| (p.name.as_str(), p.span)),
        )
}

/// Checks that Liberty and LEF agree on what the cell is. Reports `LB0090`, `LB0091`, `LB0092`
/// and `LB0093`.
#[allow(
    clippy::too_many_lines,
    reason = "one check after another, each with its own message"
)]
fn agree(cell: &Cell, file: &str, m: &Master, ctx: &mut Ctx) {
    let sub = m.io.as_ref().and_then(|i| i.sub);
    let signal = matches!(
        sub,
        Some(ClassSub::PadInput | ClassSub::PadOutput | ClassSub::PadInout)
    );
    let decided = signal || matches!(sub, Some(ClassSub::PadPower | ClassSub::PadAreaIo));
    let at = cell.span.loc(file);
    if cell.pad_cell && m.class != MasterClass::Pad {
        ctx.emit(
            LB0090,
            format!(
                "cell `{}`: Liberty has pad_cell true but LEF CLASS is {}",
                cell.name,
                lef_class(m)
            ),
            Some(at.clone()),
        );
    } else if decided && !cell.pad_cell {
        ctx.emit(
            LB0090,
            format!(
                "cell `{}`: LEF CLASS is {} but Liberty has no pad_cell true",
                cell.name,
                lef_class(m)
            ),
            Some(at.clone()),
        );
    }
    if cell.pad_cell && pad_pin_names(cell).next().is_none() {
        ctx.emit(
            LB0093,
            format!("cell `{}` is a pad cell and has no is_pad pin", cell.name),
            Some(at.clone()),
        );
    }
    if cell.is_filler_cell && decided {
        ctx.emit(
            LB0102,
            format!(
                "cell `{}`: LEF CLASS is {} but Liberty has is_filler_cell true",
                cell.name,
                lef_class(m)
            ),
            Some(at.clone()),
        );
    }
    let no_pad = matches!(
        sub,
        Some(
            ClassSub::PadSpacer
                | ClassSub::EndcapTopLeft
                | ClassSub::EndcapTopRight
                | ClassSub::EndcapBottomLeft
                | ClassSub::EndcapBottomRight
        )
    );
    if no_pad {
        for (name, span) in pad_pin_names(cell) {
            ctx.emit(
                LB0103,
                format!(
                    "cell `{}`: LEF CLASS is {} but `{name}` has is_pad true",
                    cell.name,
                    lef_class(m)
                ),
                Some(span.loc(file)),
            );
        }
    }
    // A `pg_pin` marked as the pad must be a LEF power or ground pin. A spacer or a corner has
    // `LB0103` for it already.
    for g in cell.pg_pins.iter().filter(|g| g.is_pad && !no_pad) {
        let lef_signal = m
            .pins
            .iter()
            .any(|q| q.name == g.name && !matches!(q.use_, PinUse::Power | PinUse::Ground));
        if lef_signal {
            ctx.emit(
                LB0104,
                format!(
                    "cell `{}`: pg_pin `{}` has is_pad true but the LEF pin is a signal pin",
                    cell.name, g.name
                ),
                Some(g.span.loc(file)),
            );
        }
    }
    let want_dir = match sub {
        Some(ClassSub::PadInput) => Some("input"),
        Some(ClassSub::PadOutput) => Some("output"),
        Some(ClassSub::PadInout) => Some("inout"),
        _ => None,
    };
    for p in cell.pins.iter().filter(|p| p.is_pad) {
        let lef_pin = m.pins.iter().find(|q| q.name == p.name);
        let supply_pin = lef_pin.is_some_and(|q| matches!(q.use_, PinUse::Power | PinUse::Ground));
        let pin_at = p.span.loc(file);
        if signal && supply_pin {
            ctx.emit(
                LB0092,
                format!(
                    "cell `{}`: LEF CLASS is {} but is_pad pin `{}` is a LEF power or ground pin",
                    cell.name,
                    lef_class(m),
                    p.name
                ),
                Some(pin_at.clone()),
            );
        } else if sub == Some(ClassSub::PadPower) && lef_pin.is_some() && !supply_pin {
            ctx.emit(
                LB0092,
                format!(
                    "cell `{}`: LEF CLASS is PAD POWER but is_pad pin `{}` is a LEF signal pin",
                    cell.name, p.name
                ),
                Some(pin_at.clone()),
            );
        }
        if let Some(want) = want_dir {
            // A missing Liberty direction is input (Liberty RM 3-12).
            let have = p.direction.as_deref().unwrap_or("input");
            if !supply_pin && !have.eq_ignore_ascii_case(want) {
                ctx.emit(
                    LB0091,
                    format!(
                        "cell `{}`: LEF CLASS is {} but is_pad pin `{}` has Liberty direction {have}",
                        cell.name,
                        lef_class(m),
                        p.name
                    ),
                    Some(pin_at),
                );
            }
        }
    }
    if signal {
        for g in cell.pg_pins.iter().filter(|g| {
            // A `pg_pin` on a LEF signal pin is `LB0104`.
            g.is_pad
                && m.pins
                    .iter()
                    .all(|q| q.name != g.name || matches!(q.use_, PinUse::Power | PinUse::Ground))
        }) {
            ctx.emit(
                LB0092,
                format!(
                    "cell `{}`: LEF CLASS is {} but pg_pin `{}` is the pad",
                    cell.name,
                    lef_class(m),
                    g.name
                ),
                Some(g.span.loc(file)),
            );
        }
    }
}

/// What the cells of one Liberty file need besides their own attributes: the current unit, the
/// voltages of the file and the index of the file in the build.
struct FileData {
    cur: Option<Scale>,
    volts: FileVoltages,
    source: u32,
}

/// The Liberty data that only I/O cells use and that a cell which is not an I/O cell has: it is
/// not stored, and `LB0099` says so once per build.
#[derive(Default)]
struct Dropped {
    names: BTreeSet<&'static str>,
    count: u64,
}

impl Dropped {
    fn one(&mut self, name: &'static str, n: u64) {
        if n > 0 {
            self.names.insert(name);
            self.count += n;
        }
    }

    fn add(&mut self, cell: &Cell) {
        self.one("dont_touch", u64::from(cell.dont_touch));
        self.one("is_filler_cell", u64::from(cell.is_filler_cell));
        self.one("define_cell_area resource", cell.pad_slots.len() as u64);
        for p in &cell.pins {
            self.one("is_pad", u64::from(p.is_pad));
            self.one("drive_current", u64::from(p.drive_current.is_some()));
            self.one(
                "related_power_pin",
                u64::from(p.related_power_pin.is_some()),
            );
            self.one(
                "related_ground_pin",
                u64::from(p.related_ground_pin.is_some()),
            );
            self.one("input_voltage", u64::from(p.input_voltage.is_some()));
            self.one("output_voltage", u64::from(p.output_voltage.is_some()));
        }
        for g in &cell.pg_pins {
            self.one("is_pad", u64::from(g.is_pad));
            self.one("voltage_name", u64::from(g.voltage_name.is_some()));
        }
    }

    /// The library-level data of a file none of whose cells is an I/O cell.
    fn library(&mut self, lib: &Library) {
        self.one("voltage_unit", u64::from(lib.voltage_unit.is_some()));
        self.one("current_unit", u64::from(lib.current_unit.is_some()));
        self.one("define_cell_area", lib.cell_areas.len() as u64);
        self.one("voltage_map", lib.voltage_maps.len() as u64);
        self.one("input_voltage group", lib.input_voltages.len() as u64);
        self.one("output_voltage group", lib.output_voltages.len() as u64);
    }
}

/// Stores the pad flags of `cell` in its master and the pad data of its pins.
#[allow(
    clippy::too_many_lines,
    reason = "one pass over the flags, the pins and the pg_pins of a cell"
)]
fn store(
    cell: &Cell,
    file: &str,
    file_data: &FileData,
    dropped: &mut Dropped,
    m: &mut Master,
    ctx: &mut Ctx,
) -> bool {
    let (cur, volts, source) = (file_data.cur, &file_data.volts, file_data.source);
    // The cells `Library::io_cells` counts: class `PAD`, class `COVER`, an `ENDCAP` with a
    // corner subclass, and any pad cell.
    let io_cell = cell.pad_cell
        || matches!(m.class, MasterClass::Pad | MasterClass::Cover)
        || (m.class == MasterClass::Endcap && m.io.as_ref().is_some_and(|i| i.sub.is_some()));
    if !io_cell {
        dropped.add(cell);
        return false;
    }
    // The bond pads are the `pad_slots` resources of the cell (Reference Manual R-2020.09,
    // p35): the sum of the attributes that `define_cell_area` types as `pad_slots`.
    let mut bond: Option<u32> = None;
    for b in &cell.pad_slots {
        let v = b.value.value;
        if v >= 0.0 && v.fract() == 0.0 && v <= f64::from(u32::MAX) {
            #[allow(
                clippy::cast_possible_truncation,
                clippy::cast_sign_loss,
                reason = "checked"
            )]
            let n = v as u32;
            match bond.unwrap_or(0).checked_add(n) {
                Some(sum) => bond = Some(sum),
                None => ctx.emit(
                    LB0097,
                    format!(
                        "cell `{}`: the pad slots add up to more than {}",
                        cell.name,
                        u32::MAX
                    ),
                    Some(b.span.loc(file)),
                ),
            }
        } else {
            ctx.emit(
                LB0097,
                format!("cell `{}`: {} {} is not a count", cell.name, b.name, v),
                Some(b.span.loc(file)),
            );
        }
    }
    let io = m.io.get_or_insert_with(MasterIo::default);
    io.pad_cell = cell.pad_cell;
    io.is_filler_cell = cell.is_filler_cell;
    io.dont_touch = cell.dont_touch;
    io.bond_pads = bond;
    for p in &cell.pins {
        let drive = p.drive_current.as_ref().and_then(|d| {
            if let Some(s) = cur {
                Some(s.apply(d))
            } else {
                ctx.emit(
                    LB0095,
                    format!(
                        "{file}: cell `{}` pin `{}` has drive_current and the library has no current_unit",
                        cell.name, p.name
                    ),
                    Some(p.span.loc(file)),
                );
                None
            }
        });
        let data = PinPad {
            is_pad: p.is_pad,
            drive_current_ma: drive,
            related_power: p.related_power_pin.clone(),
            related_ground: p.related_ground_pin.clone(),
            input_voltage: p.input_voltage.as_ref().map(|n| {
                volts.inputs.iter().find(|g| g.name == *n).cloned().unwrap_or_else(|| {
                    ctx.push(
                        Diagnostic::new(
                            LB0098,
                            format!(
                                "cell `{}` pin `{}` names the input_voltage group `{n}`, which the file does not define",
                                cell.name, p.name
                            ),
                        )
                        .at(p.span.loc(file)),
                    );
                    InputLevels { name: n.clone(), vil: None, vih: None, vimin: None, vimax: None }
                })
            }),
            output_voltage: p.output_voltage.as_ref().map(|n| {
                volts.outputs.iter().find(|g| g.name == *n).cloned().unwrap_or_else(|| {
                    ctx.push(
                        Diagnostic::new(
                            LB0098,
                            format!(
                                "cell `{}` pin `{}` names the output_voltage group `{n}`, which the file does not define",
                                cell.name, p.name
                            ),
                        )
                        .at(p.span.loc(file)),
                    );
                    OutputLevels { name: n.clone(), vol: None, voh: None, vomin: None, vomax: None }
                })
            }),
            voltage_name: None,
            volts: None,
            pg_pin: false,
            source,
        };
        if data != PinPad::default()
            && let Some(mp) = m.pins.iter_mut().find(|q| q.name == p.name)
        {
            mp.pad = Some(data);
        }
    }
    for g in &cell.pg_pins {
        let data = PinPad {
            is_pad: g.is_pad,
            voltage_name: g.voltage_name.clone(),
            volts: g
                .voltage_name
                .as_deref()
                .and_then(|n| volts.supplies.iter().find(|x| x.name == n))
                .map(|x| x.volts),
            pg_pin: true,
            source,
            ..PinPad::default()
        };
        if let Some(mp) = m.pins.iter_mut().find(|q| q.name == g.name) {
            mp.pad = Some(data);
        }
    }
    true
}

/// Reads the I/O data of all Liberty files into `masters` (sorted by name). `None` after an
/// error in a unit.
pub(crate) fn apply(
    libs: &[(&str, &Library)],
    masters: &mut [Master],
    ctx: &mut Ctx,
) -> Option<()> {
    let mut ok = true;
    let mut dropped = Dropped::default();
    for (index, &(file, lib)) in libs.iter().enumerate() {
        let source = u32::try_from(index).unwrap_or(u32::MAX);
        let (Some(volts), Some(cur)) = (voltages(lib, file, ctx), current_scale(lib, file, ctx))
        else {
            ok = false;
            continue;
        };
        let data = FileData { cur, volts, source };
        let mut seen: HashSet<&str> = HashSet::new();
        let mut any_io = false;
        for cell in &lib.cells {
            if !seen.insert(cell.name.as_str()) {
                continue;
            }
            if let Ok(i) = masters.binary_search_by(|m| m.name.as_str().cmp(&cell.name)) {
                agree(cell, file, &masters[i], ctx);
                any_io |= store(cell, file, &data, &mut dropped, &mut masters[i], ctx);
            }
        }
        if any_io {
            // The data is stored: the published default of the unit applies to it.
            if lib.voltage_unit.is_none()
                && (!lib.voltage_maps.is_empty()
                    || !lib.input_voltages.is_empty()
                    || !lib.output_voltages.is_empty())
            {
                ctx.emit(
                    LB0101,
                    format!("{file}: no voltage_unit; 1V applies, the published default (Liberty RM R-2020.09, p33)"),
                    Some(lib.span.loc(file)),
                );
            }
        } else {
            dropped.library(lib);
        }
    }
    if dropped.count > 0 {
        ctx.emit(
            LB0099,
            format!(
                "Liberty data that only I/O cells use is not stored for cells that are not I/O cells: {} statements ({})",
                dropped.count,
                dropped.names.iter().copied().collect::<Vec<_>>().join(", ")
            ),
            None,
        );
    }
    ok.then_some(())
}

#[cfg(test)]
mod tests {
    use sc_api::diag::{Diagnostic, Severity};

    use super::*;
    use crate::physical;
    use crate::physical::tests::{TECH, lef};

    fn masters_of(lef_src: &str) -> Vec<Master> {
        let tech_lef = lef(TECH);
        let cells = lef(lef_src);
        let mut ctx = Ctx::new();
        let (dbu, _, layers, sites) = physical::tech(&tech_lef, "t.tlef", &mut ctx).unwrap();
        let m = physical::masters(&[("c.lef", &cells)], dbu, &layers, &sites, &mut ctx);
        assert!(ctx.finish().iter().all(|d| d.severity() != Severity::Error));
        m
    }

    fn lef_macro(class: &str, pins: &str) -> String {
        format!("MACRO p\n CLASS {class} ;\n SIZE 1 BY 2 ;\n{pins}END p\n")
    }

    const SIG_PINS: &str = " PIN pad\n DIRECTION INOUT ;\n USE SIGNAL ;\n END pad\n PIN vdd\n DIRECTION INOUT ;\n USE POWER ;\n END vdd\n";

    fn run(header: &str, cell: &str, class: &str, pins: &str) -> (Vec<Master>, Vec<Diagnostic>) {
        let src = format!("library (t) {{\n{header}\n{cell}\n}}\n");
        let lib = sc_io::liberty::read(src.as_bytes(), "t.lib").unwrap().0;
        let mut masters = masters_of(&lef_macro(class, pins));
        let mut ctx = Ctx::new();
        let _ = apply(&[("t.lib", &lib)], &mut masters, &mut ctx);
        (masters, ctx.finish())
    }

    fn codes(d: &[Diagnostic]) -> Vec<&str> {
        d.iter().map(|d| d.code().as_str()).collect()
    }

    #[test]
    fn a_pad_cell_stores_its_flags_pins_and_scaled_values() {
        let header = "define_cell_area (bond_pads, pad_slots); voltage_unit : \"100mV\"; current_unit : \"1uA\"; voltage_map (vdd, 33); \
                      input_voltage (core) { vil : 5; vih : 20; vimin : 0; vimax : 33; }";
        let cell = "cell (p) { pad_cell : true; dont_touch : true; bond_pads : 1; \
                    pg_pin (vdd) { voltage_name : vdd; pg_type : primary_power; } \
                    pin (pad) { direction : inout; is_pad : true; drive_current : 4000; \
                    related_power_pin : vdd; input_voltage : core; } }";
        let (m, d) = run(header, cell, "PAD INOUT", SIG_PINS);
        assert!(d.is_empty(), "{d:?}");
        let io = m[0].io.as_ref().unwrap();
        assert!(io.pad_cell && io.dont_touch && !io.is_filler_cell);
        assert_eq!(io.bond_pads, Some(1));
        let pad = m[0]
            .pins
            .iter()
            .find(|p| p.name == "pad")
            .unwrap()
            .pad
            .clone()
            .unwrap();
        assert!(pad.is_pad);
        assert_eq!(pad.drive_current_ma, Some(4.0));
        assert_eq!(pad.related_power.as_deref(), Some("vdd"));
        let lv = pad.input_voltage.unwrap();
        assert_eq!(
            (lv.vil, lv.vih, lv.vimin, lv.vimax),
            (Some(0.5), Some(2.0), Some(0.0), Some(3.3))
        );
        let vdd = m[0]
            .pins
            .iter()
            .find(|p| p.name == "vdd")
            .unwrap()
            .pad
            .clone()
            .unwrap();
        assert!(vdd.pg_pin && !vdd.is_pad);
        assert_eq!(vdd.volts, Some(3.3));
    }

    #[test]
    fn pad_cell_on_a_cell_of_another_class_is_lb0090_with_both_values() {
        let (_, d) = run(
            "",
            "cell (p) { pad_cell : true; pin (pad) { direction : inout; is_pad : true; } }",
            "CORE",
            SIG_PINS,
        );
        assert_eq!(codes(&d), ["LB0090"]);
        assert!(
            d[0].message.contains("pad_cell true") && d[0].message.contains("Core"),
            "{}",
            d[0].message
        );
    }

    #[test]
    fn a_pad_subclass_without_pad_cell_is_lb0090() {
        let (_, d) = run(
            "",
            "cell (p) { pin (pad) { direction : inout; } }",
            "PAD OUTPUT",
            SIG_PINS,
        );
        assert_eq!(codes(&d), ["LB0090"]);
        assert!(
            d[0].message.contains("PAD OUTPUT") && d[0].message.contains("no pad_cell"),
            "{}",
            d[0].message
        );
    }

    #[test]
    fn a_pad_pin_direction_that_differs_from_the_subclass_is_lb0091() {
        let cell = "cell (p) { pad_cell : true; pin (pad) { direction : input; is_pad : true; } }";
        let (_, d) = run("", cell, "PAD OUTPUT", SIG_PINS);
        assert_eq!(codes(&d), ["LB0091"]);
        assert!(
            d[0].message.contains("PAD OUTPUT") && d[0].message.contains("direction input"),
            "{}",
            d[0].message
        );
    }

    #[test]
    fn a_pad_marker_of_the_wrong_kind_is_lb0092() {
        // A signal pad whose supply pin is the pad.
        let cell = "cell (p) { pad_cell : true; pin (vdd) { direction : inout; is_pad : true; } }";
        let (_, d) = run("", cell, "PAD INOUT", SIG_PINS);
        assert_eq!(codes(&d), ["LB0092"]);
        assert!(d[0].message.contains("`vdd`") && d[0].message.contains("power or ground"));
        // A supply pad whose signal pin is the pad.
        let cell = "cell (p) { pad_cell : true; pin (pad) { direction : inout; is_pad : true; } }";
        let (_, d) = run("", cell, "PAD POWER", SIG_PINS);
        assert_eq!(codes(&d), ["LB0092"]);
        assert!(d[0].message.contains("PAD POWER") && d[0].message.contains("signal pin"));
        // A signal pad whose pg_pin is the pad.
        let cell = "cell (p) { pad_cell : true; pg_pin (vdd) { pg_type : primary_power; is_pad : true; } }";
        let (_, d) = run("", cell, "PAD INOUT", SIG_PINS);
        assert_eq!(codes(&d), ["LB0092"]);
    }

    #[test]
    fn a_pad_cell_without_an_is_pad_pin_is_lb0093() {
        let (_, d) = run(
            "",
            "cell (p) { pad_cell : true; pin (pad) { direction : inout; } }",
            "PAD INOUT",
            SIG_PINS,
        );
        assert_eq!(codes(&d), ["LB0093"]);
        assert_eq!(d[0].severity(), Severity::Warning);
    }

    #[test]
    fn a_unit_that_is_not_published_is_lb0094() {
        let cell = "cell (p) { pad_cell : true; pin (pad) { direction : inout; is_pad : true; } }";
        let (_, d) = run("voltage_unit : \"2V\";", cell, "PAD INOUT", SIG_PINS);
        assert_eq!(codes(&d), ["LB0094"]);
        assert!(
            d[0].message.contains("voltage_unit `2V`"),
            "{}",
            d[0].message
        );
        let (_, d) = run("current_unit : \"3mA\";", cell, "PAD INOUT", SIG_PINS);
        assert_eq!(codes(&d), ["LB0094"]);
        assert!(
            d[0].message.contains("current_unit `3mA`"),
            "{}",
            d[0].message
        );
    }

    #[test]
    fn drive_current_without_a_current_unit_is_lb0095() {
        let cell = "cell (p) { pad_cell : true; pin (pad) { direction : inout; is_pad : true; drive_current : 4; } }";
        let (m, d) = run("", cell, "PAD INOUT", SIG_PINS);
        assert_eq!(codes(&d), ["LB0095"]);
        assert!(
            d[0].message.contains("cell `p` pin `pad`"),
            "{}",
            d[0].message
        );
        assert_eq!(
            m[0].pins
                .iter()
                .find(|p| p.name == "pad")
                .unwrap()
                .pad
                .as_ref()
                .unwrap()
                .drive_current_ma,
            None
        );
    }

    #[test]
    fn one_supply_name_with_two_voltages_in_a_file_is_lb0096() {
        let cell = "cell (p) { pad_cell : true; pin (pad) { direction : inout; is_pad : true; } }";
        let (_, d) = run(
            "voltage_unit : \"1V\"; voltage_map (vdd, 1.8); voltage_map (vdd, 3.3);",
            cell,
            "PAD INOUT",
            SIG_PINS,
        );
        assert_eq!(codes(&d), ["LB0096"]);
        assert!(
            d[0].message.contains("`vdd`")
                && d[0].message.contains("1.8 V")
                && d[0].message.contains("3.3 V"),
            "{}",
            d[0].message
        );
        // The same value twice is no conflict.
        let (_, d) = run(
            "voltage_unit : \"1V\"; voltage_map (vdd, 1.8); voltage_map (vdd, 1.8);",
            cell,
            "PAD INOUT",
            SIG_PINS,
        );
        assert!(d.is_empty(), "{d:?}");
    }

    #[test]
    fn bond_pads_that_is_not_a_count_is_lb0097() {
        let cell = "cell (p) { pad_cell : true; bond_pads : 1.5; pin (pad) { direction : inout; is_pad : true; } }";
        let (_, d) = run(
            "define_cell_area (bond_pads, pad_slots);",
            cell,
            "PAD INOUT",
            SIG_PINS,
        );
        assert_eq!(codes(&d), ["LB0097"]);
        assert!(d[0].message.contains("1.5"), "{}", d[0].message);
    }

    #[test]
    fn a_level_group_the_file_lacks_is_lb0098() {
        let cell = "cell (p) { pad_cell : true; pin (pad) { direction : inout; is_pad : true; output_voltage : nope; } }";
        let (m, d) = run("", cell, "PAD INOUT", SIG_PINS);
        assert_eq!(codes(&d), ["LB0098"]);
        assert!(
            d[0].message.contains("output_voltage group `nope`"),
            "{}",
            d[0].message
        );
        let lv = m[0]
            .pins
            .iter()
            .find(|p| p.name == "pad")
            .unwrap()
            .pad
            .clone()
            .unwrap()
            .output_voltage
            .unwrap();
        assert_eq!((lv.name.as_str(), lv.voh), ("nope", None));
    }

    #[test]
    fn a_filler_flag_on_a_core_cell_is_not_pad_data() {
        let (m, d) = run(
            "",
            "cell (p) { is_filler_cell : true; dont_touch : true; }",
            "CORE SPACER",
            "",
        );
        assert_eq!(codes(&d), ["LB0099"]);
        assert_eq!(d[0].severity(), Severity::Note);
        assert!(
            d[0].message
                .contains("2 statements (dont_touch, is_filler_cell)"),
            "{}",
            d[0].message
        );
        assert!(m[0].io.is_none());
    }

    #[test]
    fn library_data_of_a_library_without_io_cells_is_noted_once() {
        let header = "voltage_unit : \"1V\"; voltage_map (a, 1); voltage_map (b, 2);";
        let (_, d) = run(header, "cell (p) { }", "CORE", "");
        assert_eq!(codes(&d), ["LB0099"]);
        assert!(
            d[0].message
                .contains("3 statements (voltage_map, voltage_unit)"),
            "{}",
            d[0].message
        );
    }

    #[test]
    fn voltage_data_without_a_unit_notes_the_published_default() {
        let cell = "cell (p) { pad_cell : true; pin (pad) { direction : inout; is_pad : true; } }";
        let (_, d) = run("voltage_map (vdd, 1.8);", cell, "PAD INOUT", SIG_PINS);
        assert_eq!(codes(&d), ["LB0101"]);
        assert_eq!(d[0].severity(), Severity::Note);
        assert!(
            d[0].message.contains("1V") && d[0].message.contains("p33"),
            "{}",
            d[0].message
        );
    }

    #[test]
    fn bond_pads_are_the_pad_slots_resource_of_define_cell_area() {
        let cell = "cell (p) { pad_cell : true; slots : 2; extra : 3; pin (pad) { direction : inout; is_pad : true; } }";
        let header =
            "define_cell_area (slots, pad_slots); define_cell_area (extra, pad_driver_sites);";
        let (m, d) = run(header, cell, "PAD INOUT", SIG_PINS);
        assert!(d.is_empty(), "{d:?}");
        assert_eq!(m[0].io.as_ref().unwrap().bond_pads, Some(2));
        // The same cell without the defines has no bond pad count.
        let (m, _) = run("", cell, "PAD INOUT", SIG_PINS);
        assert_eq!(m[0].io.as_ref().unwrap().bond_pads, None);
    }

    #[test]
    fn a_pad_cell_without_pad_cell_keeps_its_pad_data() {
        let cell =
            "cell (p) { pin (pad) { direction : inout; is_pad : true; related_power_pin : vdd; } }";
        let (m, d) = run("", cell, "PAD", SIG_PINS);
        assert!(d.is_empty(), "{d:?}");
        let pad = m[0]
            .pins
            .iter()
            .find(|p| p.name == "pad")
            .unwrap()
            .pad
            .clone()
            .unwrap();
        assert!(pad.is_pad);
        assert_eq!(pad.related_power.as_deref(), Some("vdd"));
        assert!(m[0].io.is_some());
    }

    #[test]
    fn pad_slots_that_add_up_to_more_than_a_count_are_lb0097() {
        let cell = "cell (p) { pad_cell : true; a : 4294967295; b : 1; pin (pad) { direction : inout; is_pad : true; } }";
        let header = "define_cell_area (a, pad_slots); define_cell_area (b, pad_slots);";
        let (_, d) = run(header, cell, "PAD INOUT", SIG_PINS);
        assert_eq!(codes(&d), ["LB0097"]);
        assert!(
            d[0].message.contains("add up to more than"),
            "{}",
            d[0].message
        );
    }

    #[test]
    fn voltage_data_that_is_not_stored_gets_no_unit_note() {
        let (_, d) = run("voltage_map (a, 1);", "cell (p) { }", "CORE", "");
        assert_eq!(codes(&d), ["LB0099"]);
    }

    #[test]
    fn the_source_file_of_the_pad_data_is_its_index_in_the_build() {
        let lef = format!(
            "{}{}",
            lef_macro("PAD INOUT", SIG_PINS)
                .replace("MACRO p\n", "MACRO a\n")
                .replace("END p\n", "END a\n"),
            lef_macro("PAD POWER", SIG_PINS)
                .replace("MACRO p\n", "MACRO b\n")
                .replace("END p\n", "END b\n"),
        );
        let file = |cell: &str| {
            let src = format!(
                "library (t) {{\nvoltage_unit : \"1V\"; voltage_map (vdd, 1);\n{cell}\n}}\n"
            );
            sc_io::liberty::read(src.as_bytes(), "t.lib").unwrap().0
        };
        let a = file(
            "cell (a) { pad_cell : true; pg_pin (vdd) { voltage_name : vdd; pg_type : primary_power; } pin (pad) { direction : inout; is_pad : true; } }",
        );
        let b = file(
            "cell (b) { pad_cell : true; pg_pin (vdd) { voltage_name : vdd; pg_type : primary_power; is_pad : true; } }",
        );
        let mut masters = masters_of(&lef);
        let mut ctx = Ctx::new();
        let _ = apply(&[("a.lib", &a), ("b.lib", &b)], &mut masters, &mut ctx);
        let d = ctx.finish();
        assert!(d.is_empty(), "{d:?}");
        let source = |m: &Master| {
            m.pins
                .iter()
                .find(|p| p.name == "vdd")
                .unwrap()
                .pad
                .as_ref()
                .unwrap()
                .source
        };
        assert_eq!((source(&masters[0]), source(&masters[1])), (0, 1));
    }

    #[test]
    fn is_filler_cell_on_a_pad_subclass_is_lb0102() {
        let cell = "cell (p) { pad_cell : true; is_filler_cell : true; pin (pad) { direction : inout; is_pad : true; } }";
        let (_, d) = run("", cell, "PAD INOUT", SIG_PINS);
        assert_eq!(codes(&d), ["LB0102"]);
        assert!(
            d[0].message.contains("PAD INOUT") && d[0].message.contains("is_filler_cell true"),
            "{}",
            d[0].message
        );
    }

    #[test]
    fn is_pad_on_a_spacer_or_a_corner_is_lb0103() {
        let cell = "cell (p) { pin (vdd) { direction : inout; is_pad : true; } }";
        for class in ["PAD SPACER", "ENDCAP TOPLEFT"] {
            let (_, d) = run("", cell, class, SIG_PINS);
            assert_eq!(codes(&d), ["LB0103"], "{class}");
            assert_eq!(d[0].locations.len(), 1, "{class}");
            assert!(
                d[0].message.contains(class) && d[0].message.contains("`vdd`"),
                "{}",
                d[0].message
            );
        }
    }

    #[test]
    fn a_pg_pin_pad_on_a_spacer_gets_one_error() {
        let cell = "cell (p) { pg_pin (pad) { pg_type : primary_power; is_pad : true; } }";
        let (_, d) = run("", cell, "PAD SPACER", SIG_PINS);
        assert_eq!(codes(&d), ["LB0103"]);
    }

    #[test]
    fn a_pg_pin_marked_as_the_pad_on_a_signal_lef_pin_is_lb0104() {
        let cell = "cell (p) { pad_cell : true; pg_pin (pad) { pg_type : primary_power; is_pad : true; } }";
        // One statement, one error, whatever the subclass.
        let (_, d) = run("", cell, "PAD INOUT", SIG_PINS);
        assert_eq!(codes(&d), ["LB0104"]);
        let (_, d) = run("", cell, "PAD POWER", SIG_PINS);
        assert_eq!(codes(&d), ["LB0104"]);
        assert!(
            d[0].message.contains("pg_pin `pad`")
                && d[0].message.contains("LEF pin is a signal pin"),
            "{}",
            d[0].message
        );
    }
}
